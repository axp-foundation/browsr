//! Sound of one media player: keeps a voice of the output filled and tells the page what a
//! person hears.

use std::time::{Duration, Instant};

use axp_browser_ipc::{WireMediaSound, WireSoundBlock, WireSoundStart};

use crate::sound_out::{RATE, SoundOutput, Voice, VoiceStatus};

/// Frames decoded at once: 200 ms.
pub(crate) const BLOCK_FRAMES: u32 = RATE / 5;
/// Frames that wait for the device before decoding pauses: 400 ms.
const ENOUGH_FRAMES: usize = RATE as usize * 2 / 5;
/// Time between reports to the page.
const REPORT_EVERY: Duration = Duration::from_millis(500);
/// Pause between two looks at a voice that plays, and at one that is not heard yet.
const LOOK_EVERY: Duration = Duration::from_millis(50);
const FIRST_LOOK_EVERY: Duration = Duration::from_millis(5);
/// Pause before another try when a page did not append the next sound yet.
const RETRY_EVERY: Duration = Duration::from_millis(100);

/// Join `next` with an order that the player did not take yet.
pub(crate) fn merge_orders(waiting: &mut Option<WireMediaSound>, next: Option<WireMediaSound>) {
    let start = waiting.as_ref().and_then(|order| {
        next.filter(|next| next.run == order.run && next.start.is_none())
            .map(|_| (order.start, order.clock_waits))
    });
    *waiting = next.map(|mut next| {
        if let Some((start, clock_waits)) = start {
            next.start = start;
            next.clock_waits = clock_waits;
        }
        next
    });
}

/// What the player must do next for its sound.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SoundWork {
    /// Decode a block, from a new position when `start` is set.
    Decode { start: Option<WireSoundStart> },
    /// Tell the page the position, or `None` when no sound follows.
    Report { run: u32, time_us: Option<u64> },
}

/// Sound of one player.
pub(crate) struct PlayerSound {
    output: Option<SoundOutput>,
    playing: Option<Playing>,
}

struct Playing {
    run: u32,
    from: WireSoundStart,
    voice: Option<Voice>,
    /// Voice of the run before, which sounds until this one has data.
    before: Option<Voice>,
    volume: f32,
    /// Set when the clock of the page runs already.
    late_since: Option<Instant>,
    /// The first block must come from a new position.
    starts: bool,
    complete: bool,
    /// The page did not append the next sound. Decoding goes on at this time.
    retry_at: Option<Instant>,
    reported_at: Option<Instant>,
}

impl PlayerSound {
    /// `None` for sessions without a window, which play no sound.
    pub(crate) fn new(output: Option<SoundOutput>) -> Self {
        Self {
            output,
            playing: None,
        }
    }

    /// Take a new order of the page.
    pub(crate) fn follow(&mut self, order: Option<WireMediaSound>) {
        let Some(order) = order else {
            self.playing = None;
            return;
        };
        let volume = order.volume_milli.min(1000) as f32 / 1000.0;
        if let Some(playing) = self.playing.as_mut().filter(|p| p.run == order.run) {
            playing.volume = volume;
            if let Some(voice) = &playing.voice {
                voice.set_volume(volume);
            }
            return;
        }
        let Some(from) = order.start else {
            return;
        };
        let before = self.playing.take().and_then(|playing| playing.voice);
        self.playing = Some(Playing {
            run: order.run,
            from,
            voice: None,
            before: before.filter(|_| !order.clock_waits),
            volume,
            late_since: (!order.clock_waits).then(Instant::now),
            starts: true,
            complete: false,
            retry_at: None,
            reported_at: None,
        });
    }

    /// The next work, or `None` when nothing is due.
    pub(crate) fn next_work(&mut self) -> Option<SoundWork> {
        let playing = self.playing.as_mut()?;
        let run = playing.run;
        if self.output.is_none() {
            self.playing = None;
            return Some(SoundWork::Report { run, time_us: None });
        }
        if std::mem::take(&mut playing.starts) {
            return Some(SoundWork::Decode {
                start: Some(playing.from),
            });
        }
        let status = playing
            .voice
            .as_ref()
            .map_or(VoiceStatus::Broken, Voice::status);
        let VoiceStatus::Playing { heard, queued } = status else {
            self.playing = None;
            return Some(SoundWork::Report { run, time_us: None });
        };
        let dry = playing.retry_at.is_some_and(|at| Instant::now() < at);
        if queued < ENOUGH_FRAMES && !playing.complete && !dry {
            return Some(SoundWork::Decode { start: None });
        }
        let due = playing
            .reported_at
            .is_none_or(|reported_at| reported_at.elapsed() >= REPORT_EVERY);
        let heard = heard.filter(|_| due)?;
        playing.reported_at = Some(Instant::now());
        let media_us =
            u128::from(heard) * 1000 * u128::from(playing.from.speed_milli) / u128::from(RATE);
        let media_us = u64::try_from(media_us).unwrap_or(u64::MAX);
        Some(SoundWork::Report {
            run,
            time_us: Some(playing.from.time_us.saturating_add(media_us)),
        })
    }

    /// Take the answer to [`SoundWork::Decode`]. `None` when the sound cannot play.
    pub(crate) fn decoded(&mut self, block: Option<WireSoundBlock>) {
        let (Some(playing), Some(output)) = (self.playing.as_mut(), self.output.as_ref()) else {
            return;
        };
        let Some(block) = block else {
            // Without a voice the next work is the report that no sound comes.
            playing.voice = None;
            return;
        };
        let voice = playing
            .voice
            .get_or_insert_with(|| output.voice(playing.volume, playing.late_since));
        voice.push(&block.samples);
        let is_short = block.samples.len() < BLOCK_FRAMES as usize * 2 && !block.ended;
        playing.retry_at = is_short.then(|| Instant::now() + RETRY_EVERY);
        playing.before = None;
        if block.ended {
            playing.complete = true;
            voice.complete();
        }
    }

    /// The page appended data, so decoding goes on at once.
    pub(crate) fn more_can_follow(&mut self) {
        if let Some(playing) = &mut self.playing {
            playing.retry_at = None;
        }
    }

    /// Time until the next look at the voice. `None` when no sound plays.
    pub(crate) fn look_after(&self) -> Option<Duration> {
        let playing = self.playing.as_ref()?;
        Some(if playing.reported_at.is_none() {
            FIRST_LOOK_EVERY
        } else {
            LOOK_EVERY
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_out::test_device::output;

    fn order(run: u32, time_us: Option<u64>) -> WireMediaSound {
        WireMediaSound {
            run,
            start: time_us.map(|time_us| WireSoundStart {
                time_us,
                speed_milli: 2000,
                keep_pitch: true,
            }),
            clock_waits: true,
            volume_milli: 1000,
        }
    }

    #[test]
    fn a_session_without_a_window_frees_the_clock_at_once() {
        let mut sound = PlayerSound::new(None);
        sound.follow(Some(order(3, Some(0))));
        let gone = SoundWork::Report {
            run: 3,
            time_us: None,
        };
        assert_eq!(sound.next_work(), Some(gone));
        assert_eq!(sound.next_work(), None);
        assert_eq!(sound.look_after(), None);
    }

    #[test]
    fn sound_fills_reports_its_place_and_ends() {
        let mut sound = PlayerSound::new(Some(output().0));
        sound.follow(Some(order(1, Some(1_000_000))));
        let mut blocks = 0;
        let mut reports = Vec::new();
        let start = Instant::now();
        while let Some(pause) = sound.look_after() {
            assert!(start.elapsed() < Duration::from_secs(10), "{reports:?}");
            match sound.next_work() {
                Some(SoundWork::Decode { start }) => {
                    assert_eq!(start.is_some(), blocks == 0);
                    blocks += 1;
                    sound.decoded(Some(WireSoundBlock {
                        samples: vec![1000; BLOCK_FRAMES as usize * 2],
                        ended: blocks == 5,
                    }));
                }
                Some(SoundWork::Report { run, time_us }) => {
                    assert_eq!(run, 1);
                    reports.push(time_us);
                }
                None => std::thread::sleep(pause),
            }
        }
        assert_eq!(blocks, 5);
        // One second at double speed covers two seconds of the file.
        assert_eq!(reports.last(), Some(&None));
        assert!(reports.len() >= 3, "{reports:?}");
        assert!(reports[0].is_some_and(|us| (1_000_000..1_200_000).contains(&us)));
        assert!(
            reports[1].is_some_and(|us| (1_900_000..2_400_000).contains(&us)),
            "{reports:?}"
        );
    }

    #[test]
    fn a_stream_without_data_waits_without_spinning() {
        let mut sound = PlayerSound::new(Some(output().0));
        sound.follow(Some(order(1, Some(0))));
        let start = Some(order(1, Some(0)).start.expect("start"));
        assert_eq!(sound.next_work(), Some(SoundWork::Decode { start }));
        let nothing = || {
            Some(WireSoundBlock {
                samples: Vec::new(),
                ended: false,
            })
        };
        sound.decoded(nothing());
        assert_eq!(sound.next_work(), None);
        sound.more_can_follow();
        let again = Some(SoundWork::Decode { start: None });
        assert_eq!(sound.next_work(), again);
        sound.decoded(nothing());
        assert_eq!(sound.next_work(), None);
        std::thread::sleep(RETRY_EVERY);
        assert_eq!(sound.next_work(), again);
    }

    #[test]
    fn a_file_that_does_not_play_reports_that() {
        let mut sound = PlayerSound::new(Some(output().0));
        sound.follow(Some(order(1, Some(0))));
        assert!(matches!(
            sound.next_work(),
            Some(SoundWork::Decode { start: Some(_) })
        ));
        sound.decoded(None);
        let gone = SoundWork::Report {
            run: 1,
            time_us: None,
        };
        assert_eq!(sound.next_work(), Some(gone));
    }

    #[test]
    fn waiting_orders_join() {
        let mut waiting = None;
        merge_orders(&mut waiting, Some(order(1, Some(5))));
        let quiet = WireMediaSound {
            volume_milli: 100,
            clock_waits: false,
            ..order(1, None)
        };
        merge_orders(&mut waiting, Some(quiet));
        let joined = waiting.expect("order");
        assert_eq!(
            (joined.start, joined.volume_milli),
            (order(1, Some(5)).start, 100)
        );
        assert!(joined.clock_waits);
        merge_orders(&mut waiting, Some(order(2, Some(9))));
        assert_eq!(waiting, Some(order(2, Some(9))));
        merge_orders(&mut waiting, None);
        assert_eq!(waiting, None);
    }
}
