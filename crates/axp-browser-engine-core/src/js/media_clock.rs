//! Timeline of one media element: moves its clock, shows pictures in time, and asks for more.

use axp_browser_ipc::WireMediaPicture;

use crate::js::media_state::{
    HAVE_CURRENT_DATA, HAVE_ENOUGH_DATA, HAVE_FUTURE_DATA, HAVE_NOTHING, MediaElementState,
    MediaFeed,
};

/// Time between `timeupdate` events during playback.
const TIMEUPDATE_MS: f64 = 250.0;
/// Seconds that the clock runs past a requested picture before playback waits for it.
const LATE_LIMIT_S: f64 = 0.5;

/// Attributes that decide how an element plays.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PlayFlags {
    pub(crate) looped: bool,
    pub(crate) has_poster: bool,
    /// Nobody sees the box, so the clock runs without new pictures.
    pub(crate) out_of_view: bool,
}

/// What one clock step asks its caller to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StepResult {
    /// Picture that is on screen from now on.
    pub(crate) show: Option<WireMediaPicture>,
    /// Time in microseconds of the picture to decode next.
    pub(crate) ask_us: Option<u64>,
    /// Milliseconds until the next step has work.
    pub(crate) due_ms: Option<u64>,
}

impl MediaElementState {
    fn is_running(&self) -> bool {
        let has_data = match self.feed {
            MediaFeed::None => false,
            MediaFeed::Object => true,
            MediaFeed::File => self.player.as_ref().is_some_and(|p| p.info.is_some()),
        };
        has_data
            && !self.paused
            && !self.ended
            && !self.seeking
            && self.ready_state >= HAVE_FUTURE_DATA
    }

    /// Bring the element to page time `now_ms`.
    pub(crate) fn step(&mut self, now_ms: f64, flags: PlayFlags) -> StepResult {
        let elapsed_ms = self
            .last_step_ms
            .map_or(0.0, |last| (now_ms - last).max(0.0));
        self.last_step_ms = Some(now_ms);
        if self.is_running() {
            self.started = true;
            self.advance(elapsed_ms / 1000.0 * self.playback_rate, flags.looped);
            if now_ms - self.last_timeupdate_ms >= TIMEUPDATE_MS {
                self.last_timeupdate_ms = now_ms;
                self.queue("timeupdate");
            }
        }
        let show = self.take_due_picture(flags);
        let ask_us = self.next_request(flags);
        StepResult {
            show,
            ask_us,
            due_ms: self.due_ms(now_ms),
        }
    }

    fn advance(&mut self, delta_s: f64, looped: bool) {
        let mut next = self.current_time + delta_s;
        if let Some(player) = &self.player
            && let Some(asked) = player.asked_us
            && !player.next_round
        {
            let limit = (asked as f64 / 1e6 + LATE_LIMIT_S).max(self.current_time);
            if next > limit {
                next = limit;
                self.stalled = true;
                self.ready_state = HAVE_CURRENT_DATA;
                self.queue("waiting");
            }
        }
        if !self.duration.is_finite() || self.duration <= 0.0 || next < self.duration {
            self.current_time = next;
            return;
        }
        if !looped {
            self.current_time = self.duration;
            self.ended = true;
            self.paused = true;
            for event in ["timeupdate", "pause", "ended"] {
                self.queue(event);
            }
            return;
        }
        match self.player.as_mut().filter(|player| player.next_round) {
            Some(player) => {
                player.next_round = false;
                player.shown_until = None;
                self.current_time = (next - self.duration) % self.duration;
                for event in ["seeking", "timeupdate", "seeked"] {
                    self.queue(event);
                }
            }
            None => self.seek(0.0),
        }
    }

    /// Jump to `target_s`, inside the known duration.
    pub(crate) fn seek(&mut self, target_s: f64) {
        let end = if self.duration.is_finite() {
            self.duration.max(0.0)
        } else {
            f64::MAX
        };
        self.current_time = target_s.clamp(0.0, end);
        if self.ready_state == HAVE_NOTHING {
            return;
        }
        self.ended = false;
        self.queue("seeking");
        if self.feed != MediaFeed::File {
            self.queue("timeupdate");
            self.queue("seeked");
            return;
        }
        self.seeking = true;
        self.wants_data = true;
        if let Some(player) = &mut self.player {
            player.skip_answer = player.asked_us.is_some();
            player.ready = None;
            player.shown_until = None;
            player.next_round = false;
        }
    }

    /// Take the answer of the decoder. Return `true` when playback can go on from now.
    pub(crate) fn receive(&mut self, picture: WireMediaPicture) -> bool {
        let Some(player) = &mut self.player else {
            return false;
        };
        player.asked_us = None;
        if std::mem::take(&mut player.skip_answer) {
            return false;
        }
        player.ready = Some(picture);
        let first = self.ready_state < HAVE_CURRENT_DATA;
        let stalled = std::mem::take(&mut self.stalled);
        self.ready_state = HAVE_ENOUGH_DATA;
        if first {
            for event in ["loadeddata", "canplay", "canplaythrough"] {
                self.queue(event);
            }
        }
        if std::mem::take(&mut self.seeking) {
            self.queue("timeupdate");
            self.queue("seeked");
        }
        let resumes = !self.paused && (first || stalled);
        if resumes {
            self.queue("playing");
        }
        resumes
    }

    fn take_due_picture(&mut self, flags: PlayFlags) -> Option<WireMediaPicture> {
        let now_us = self.current_us();
        if flags.has_poster && !self.started {
            return None;
        }
        let player = self.player.as_mut()?;
        if player.next_round {
            return None;
        }
        let is_first = player.shown_until.is_none();
        let picture = player
            .ready
            .take_if(|picture| is_first || picture.start_us <= now_us)?;
        player.shown_until = Some(picture.next_us);
        Some(picture)
    }

    fn next_request(&mut self, flags: PlayFlags) -> Option<u64> {
        let now_us = self.current_us();
        let playing = !self.paused;
        let player = self.player.as_mut()?;
        if player.info.is_none() || player.ready.is_some() || player.asked_us.is_some() {
            return None;
        }
        // The first picture after a load or a seek decides about `readyState` and events.
        if flags.out_of_view && player.shown_until.is_some() {
            return None;
        }
        let target = match player.shown_until {
            None => now_us,
            // A late decoder skips the pictures that are over already.
            Some(Some(next_us)) => next_us.max(now_us),
            Some(None) if flags.looped && playing => {
                player.next_round = true;
                0
            }
            Some(None) => return None,
        };
        player.asked_us = Some(target);
        Some(target)
    }

    fn due_ms(&self, now_ms: f64) -> Option<u64> {
        if !self.is_running() {
            return None;
        }
        let until = |time_s: f64| (time_s - self.current_time).max(0.0) / self.playback_rate * 1e3;
        let mut due = (TIMEUPDATE_MS - (now_ms - self.last_timeupdate_ms)).max(0.0);
        if self.duration.is_finite() {
            due = due.min(until(self.duration));
        }
        if let Some(player) = &self.player
            && !player.next_round
            && let Some(picture) = &player.ready
        {
            due = due.min(until(picture.start_us as f64 / 1e6));
        }
        Some(due.ceil() as u64)
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::WireMediaInfo;

    use super::*;
    use crate::js::media_state::{HAVE_METADATA, MediaPlayer};

    const PICTURE_US: u64 = 40_000;

    /// Element that plays a file of `count` pictures of 40 ms each.
    fn playing(count: u64) -> MediaElementState {
        let duration_us = count * PICTURE_US;
        MediaElementState {
            feed: MediaFeed::File,
            paused: false,
            ready_state: HAVE_METADATA,
            duration: duration_us as f64 / 1e6,
            player: Some(MediaPlayer {
                info: Some(WireMediaInfo {
                    duration_us,
                    width: 1,
                    height: 1,
                    has_audio: false,
                }),
                ..MediaPlayer::default()
            }),
            ..MediaElementState::default()
        }
    }

    fn picture_at(time_us: u64, count: u64) -> WireMediaPicture {
        let index = (time_us / PICTURE_US).min(count - 1);
        WireMediaPicture {
            start_us: index * PICTURE_US,
            next_us: (index + 1 < count).then(|| (index + 1) * PICTURE_US),
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }
    }

    fn events(state: &mut MediaElementState) -> Vec<&'static str> {
        state.events.drain(..).collect()
    }

    /// Run `turns` turns of 10 ms. The decoder answers after `delay` turns. Return the number
    /// of each picture shown.
    fn run(
        state: &mut MediaElementState,
        flags: PlayFlags,
        count: u64,
        turns: u64,
        delay: u64,
    ) -> Vec<u64> {
        let mut shown = Vec::new();
        let mut asked: Option<(u64, u64)> = None;
        let start = state.last_step_ms.map_or(0, |ms| ms as u64 / 10 + 1);
        for turn in start..start + turns {
            if let Some((_, time)) = asked.take_if(|(at, _)| *at <= turn) {
                state.receive(picture_at(time, count));
            }
            let result = state.step((turn * 10) as f64, flags);
            shown.extend(result.show.map(|p| p.start_us / PICTURE_US));
            if let Some(time) = result.ask_us {
                assert!(asked.is_none(), "two requests at once");
                asked = Some((turn + delay, time));
            }
        }
        shown
    }

    #[test]
    fn shows_every_picture_in_time_and_ends_once() {
        let mut state = playing(10);
        let shown = run(&mut state, PlayFlags::default(), 10, 60, 1);
        assert_eq!(shown, (0..10).collect::<Vec<_>>());
        assert!(state.ended && state.paused);
        assert!((state.current_time - 0.4).abs() < 1e-9);
        assert_eq!(
            events(&mut state),
            [
                "loadeddata",
                "canplay",
                "canplaythrough",
                "playing",
                "timeupdate",
                "timeupdate",
                "pause",
                "ended"
            ]
        );
    }

    #[test]
    fn a_slow_decoder_skips_pictures_and_keeps_the_time() {
        let mut state = playing(100);
        let shown = run(&mut state, PlayFlags::default(), 100, 200, 10);
        assert!(shown.len() < 30, "{shown:?}");
        assert!(shown.is_sorted_by(|a, b| a < b), "{shown:?}");
        assert!(
            (state.current_time - 1.88).abs() < 0.05,
            "{}",
            state.current_time
        );
        assert!(!events(&mut state).contains(&"waiting"));
    }

    #[test]
    fn a_video_out_of_view_keeps_its_time_and_shows_the_present_picture_later() {
        let hidden = PlayFlags {
            out_of_view: true,
            ..PlayFlags::default()
        };
        let mut state = playing(100);
        assert_eq!(run(&mut state, hidden, 100, 100, 1), [0]);
        assert!((state.current_time - 0.98).abs() < 0.02);
        assert!(!events(&mut state).contains(&"waiting"));
        let shown = run(&mut state, PlayFlags::default(), 100, 20, 1);
        assert!((23..=26).contains(&shown[0]), "{shown:?}");

        let mut state = playing(10);
        assert_eq!(run(&mut state, hidden, 10, 60, 1), [0]);
        assert!(state.ended && events(&mut state).contains(&"ended"));

        let mut state = playing(10);
        let looped = PlayFlags {
            looped: true,
            ..hidden
        };
        let shown = run(&mut state, looped, 10, 200, 1);
        assert_eq!(shown, vec![0; shown.len()]);
        assert!((4..=6).contains(&shown.len()), "{shown:?}");
        assert!(!state.ended && !state.paused);
    }

    #[test]
    fn a_missing_picture_stops_the_clock() {
        let mut state = playing(100);
        run(&mut state, PlayFlags::default(), 100, 10, 1);
        state.events.clear();
        // The answer to the running request comes only after two seconds.
        let asked = state.player.as_ref().and_then(|p| p.asked_us);
        let ready = state.player.as_ref().and_then(|p| p.ready.clone());
        assert!(asked.is_some() || ready.is_some());
        run(&mut state, PlayFlags::default(), 100, 200, 1000);
        assert!(state.stalled);
        assert!(state.current_time < 0.8, "{}", state.current_time);
        assert!(state.receive(picture_at(400_000, 100)));
        let events = events(&mut state);
        assert_eq!(events.iter().filter(|e| **e == "waiting").count(), 1);
        assert_eq!(events.last(), Some(&"playing"));
    }

    #[test]
    fn a_loop_continues_without_a_gap() {
        let mut state = playing(5);
        let flags = PlayFlags {
            looped: true,
            ..PlayFlags::default()
        };
        let shown = run(&mut state, flags, 5, 62, 1);
        assert_eq!(shown[..12], [0, 1, 2, 3, 4, 0, 1, 2, 3, 4, 0, 1]);
        assert!(!state.ended && !state.paused);
        assert!(!events(&mut state).contains(&"ended"));
    }

    #[test]
    fn a_seek_drops_the_answer_that_was_on_its_way() {
        let mut state = playing(100);
        run(&mut state, PlayFlags::default(), 100, 6, 1);
        state.step(60.0, PlayFlags::default());
        if state.player.as_ref().is_some_and(|p| p.asked_us.is_none()) {
            state.player.as_mut().expect("player").ready = None;
            assert!(state.step(60.0, PlayFlags::default()).ask_us.is_some());
        }
        state.seek(2.0);
        assert!(state.seeking);
        assert!(!state.receive(picture_at(40_000, 100)));
        assert!(state.seeking);
        assert_eq!(
            state.step(70.0, PlayFlags::default()).ask_us,
            Some(2_000_000)
        );
        state.receive(picture_at(2_000_000, 100));
        assert!(!state.seeking);
        let step = state.step(80.0, PlayFlags::default());
        assert_eq!(step.show.map(|p| p.start_us), Some(2_000_000));
        state.seek(1e9);
        assert!((state.current_time - 4.0).abs() < 1e-9);
    }

    #[test]
    fn a_poster_stays_until_playback() {
        let mut state = playing(3);
        state.paused = true;
        let flags = PlayFlags {
            has_poster: true,
            ..PlayFlags::default()
        };
        assert_eq!(run(&mut state, flags, 3, 20, 1), [0_u64; 0]);
        state.paused = false;
        assert_eq!(run(&mut state, flags, 3, 20, 1), [0, 1, 2]);
        let mut plain = playing(3);
        plain.paused = true;
        assert_eq!(run(&mut plain, PlayFlags::default(), 3, 20, 1), [0]);
    }
}
