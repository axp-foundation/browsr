//! Sound of one media element: tells the host what to play, and keeps the element's clock on
//! what a person hears.

use axp_browser_ipc::{WireMediaSound, WireSoundStart};

/// Time that the clock waits for the first sound. A slow device then joins later.
const WAIT_LIMIT_MS: f64 = 1000.0;
/// Time in seconds in which the clock takes up a difference to the sound.
const FOLLOW_S: f64 = 0.5;
/// Playback speeds with sound.
const AUDIBLE_RATES: std::ops::RangeInclusive<f64> = 0.25..=4.0;

/// Volume, speed, and pitch rule that the host plays with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tone {
    speed_milli: u32,
    keep_pitch: bool,
    volume_milli: u32,
}

/// What an element wants to hear now.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SoundWish {
    pub(crate) rate: f64,
    pub(crate) keep_pitch: bool,
    /// 0 when the element is muted.
    pub(crate) volume: f64,
}

impl SoundWish {
    fn tone(self) -> Option<Tone> {
        let volume_milli = (self.volume.clamp(0.0, 1.0) * 1000.0).round() as u32;
        (volume_milli > 0 && AUDIBLE_RATES.contains(&self.rate)).then(|| Tone {
            speed_milli: (self.rate * 1000.0).round() as u32,
            keep_pitch: self.keep_pitch,
            volume_milli,
        })
    }
}

/// Sound state of a player.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlayerSound {
    /// What the host plays, as last told.
    sent: Option<Tone>,
    /// Number of the last start. Reports about earlier ones mean nothing.
    run: u32,
    /// The clock jumped, so the sound must start again.
    jumped: bool,
    /// The clock moved in the last step.
    clock_ran: bool,
    /// Page time in milliseconds since which the clock waits for the first sound.
    waits_since_ms: Option<f64>,
    /// Position in seconds that the host reported and no step used yet.
    heard_s: Option<f64>,
    /// Seconds by which the sound is ahead of the clock.
    ahead_s: f64,
}

impl PlayerSound {
    /// The clock jumped to another position.
    pub(crate) fn jump(&mut self) {
        self.jumped = true;
        self.clock_ran = false;
        self.waits_since_ms = None;
        self.heard_s = None;
        self.ahead_s = 0.0;
    }

    /// A loop began again without a stop of the clock.
    pub(crate) fn wrap(&mut self) {
        self.jump();
        self.clock_ran = true;
    }

    /// The end of the file plays out by itself.
    pub(crate) fn play_out(&mut self) {
        self.jump();
        self.sent = None;
    }

    /// Take the position that a person hears. `None` means that no sound will come.
    pub(crate) fn hear(&mut self, run: u32, time_us: Option<u64>) {
        if run != self.run || self.sent.is_none() || self.jumped {
            return;
        }
        self.waits_since_ms = None;
        self.heard_s = time_us.map(|us| us as f64 / 1e6);
        if time_us.is_none() {
            self.ahead_s = 0.0;
        }
    }

    /// `true` while the clock must not move.
    pub(crate) fn holds_clock(&mut self, now_ms: f64) -> bool {
        let waits = self
            .waits_since_ms
            .is_some_and(|since| now_ms - since < WAIT_LIMIT_MS);
        if !waits {
            self.waits_since_ms = None;
        }
        waits
    }

    /// Seconds by which the clock moves from `at_s` when `delta_s` passed on the page.
    pub(crate) fn follow(&mut self, at_s: f64, delta_s: f64) -> f64 {
        if let Some(heard_s) = self.heard_s.take() {
            self.ahead_s = heard_s - (at_s + delta_s);
        }
        let shift = (self.ahead_s * (delta_s / FOLLOW_S).min(1.0)).clamp(-delta_s, delta_s);
        self.ahead_s -= shift;
        delta_s + shift
    }

    /// Order for the host at `time_us`, or `None` when it already plays the right thing.
    ///
    /// The inner `None` stops the sound. `wish` is `None` while the clock stands.
    pub(crate) fn order(
        &mut self,
        wish: Option<SoundWish>,
        time_us: u64,
        now_ms: f64,
    ) -> Option<Option<WireMediaSound>> {
        let clock_ran = std::mem::replace(&mut self.clock_ran, wish.is_some());
        let Some(tone) = wish.and_then(SoundWish::tone) else {
            self.jump();
            self.clock_ran = wish.is_some();
            return self.sent.take().map(|_| None);
        };
        let jumped = std::mem::take(&mut self.jumped);
        let same_line = self.sent.is_some_and(|sent| {
            (sent.speed_milli, sent.keep_pitch) == (tone.speed_milli, tone.keep_pitch)
        });
        let starts = jumped || !same_line;
        if !starts && self.sent == Some(tone) {
            return None;
        }
        self.sent = Some(tone);
        let clock_waits = starts && (!clock_ran || self.waits_since_ms.is_some());
        if starts {
            self.run = self.run.wrapping_add(1);
            self.heard_s = None;
            self.ahead_s = 0.0;
            self.waits_since_ms = clock_waits.then_some(now_ms);
        }
        Some(Some(WireMediaSound {
            run: self.run,
            start: starts.then_some(WireSoundStart {
                time_us,
                speed_milli: tone.speed_milli,
                keep_pitch: tone.keep_pitch,
            }),
            clock_waits,
            volume_milli: tone.volume_milli,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: SoundWish = SoundWish {
        rate: 1.0,
        keep_pitch: true,
        volume: 1.0,
    };

    #[test]
    fn the_clock_waits_for_the_first_sound_and_then_follows_it() {
        let mut sound = PlayerSound::default();
        let order = sound.order(Some(FULL), 0, 0.0).flatten().expect("start");
        assert!(order.clock_waits && order.start.is_some());
        assert!(sound.holds_clock(10.0));
        sound.hear(order.run + 1, Some(5));
        assert!(sound.holds_clock(20.0), "a report of another run");
        sound.hear(order.run, Some(0));
        assert!(!sound.holds_clock(30.0));
        // The sound is 100 ms behind the clock. The clock slows down until both agree.
        let mut at = 1.0;
        sound.hear(order.run, Some(910_000));
        for _ in 0..300 {
            let moved = sound.follow(at, 0.01);
            assert!((0.0..=0.02).contains(&moved));
            at += moved;
        }
        assert!((at - 3.9).abs() < 0.001, "{at}");
    }

    #[test]
    fn a_missing_device_frees_the_clock() {
        let mut sound = PlayerSound::default();
        let order = sound.order(Some(FULL), 0, 0.0).flatten().expect("start");
        sound.hear(order.run, None);
        assert!(!sound.holds_clock(1.0));
        assert_eq!(sound.follow(0.0, 0.01), 0.01);
        assert_eq!(sound.order(Some(FULL), 10_000, 11.0), None);
        // Without any answer the clock goes on after a second.
        let mut silent = PlayerSound::default();
        silent.order(Some(FULL), 0, 0.0);
        assert!(silent.holds_clock(999.0) && !silent.holds_clock(1000.0));
    }

    #[test]
    fn orders_go_out_only_for_changes() {
        let mut sound = PlayerSound::default();
        let first = sound.order(Some(FULL), 0, 0.0).flatten().expect("start");
        sound.hear(first.run, Some(0));
        assert_eq!(sound.order(Some(FULL), 10_000, 10.0), None);
        let quiet = SoundWish {
            volume: 0.5,
            ..FULL
        };
        let louder = sound
            .order(Some(quiet), 20_000, 20.0)
            .flatten()
            .expect("volume");
        assert_eq!((louder.run, louder.start), (first.run, None));
        assert_eq!(louder.volume_milli, 500);
        let fast = SoundWish { rate: 2.0, ..quiet };
        let faster = sound
            .order(Some(fast), 30_000, 30.0)
            .flatten()
            .expect("speed");
        assert!(faster.start.is_some() && !faster.clock_waits);
        // Mute stops the sound, and the way back joins the running clock.
        let muted = SoundWish {
            volume: 0.0,
            ..FULL
        };
        assert_eq!(sound.order(Some(muted), 40_000, 40.0), Some(None));
        assert_eq!(sound.order(Some(muted), 50_000, 50.0), None);
        let again = sound
            .order(Some(FULL), 60_000, 60.0)
            .flatten()
            .expect("again");
        assert!(again.start.is_some() && !again.clock_waits);
        // A pause stops the clock, so the next start waits.
        assert_eq!(sound.order(None, 70_000, 70.0), Some(None));
        let resumed = sound
            .order(Some(FULL), 70_000, 80.0)
            .flatten()
            .expect("resume");
        assert!(resumed.clock_waits);
        // A speed without sound.
        let slow = SoundWish { rate: 0.1, ..FULL };
        assert_eq!(sound.order(Some(slow), 80_000, 90.0), Some(None));
    }

    #[test]
    fn a_jump_starts_again_and_the_end_plays_out() {
        let mut sound = PlayerSound::default();
        sound.order(Some(FULL), 0, 0.0);
        sound.jump();
        let after = sound
            .order(Some(FULL), 5_000_000, 10.0)
            .flatten()
            .expect("jump");
        assert_eq!(after.start.map(|start| start.time_us), Some(5_000_000));
        assert!(after.clock_waits);
        // A start while the clock still waits keeps it waiting.
        let fast = SoundWish { rate: 2.0, ..FULL };
        let changed = sound
            .order(Some(fast), 5_000_000, 15.0)
            .flatten()
            .expect("speed");
        assert!(changed.clock_waits);
        sound.wrap();
        let round = sound.order(Some(FULL), 0, 20.0).flatten().expect("loop");
        assert!(round.start.is_some() && !round.clock_waits);
        sound.play_out();
        assert_eq!(sound.order(None, 0, 30.0), None);
    }
}
