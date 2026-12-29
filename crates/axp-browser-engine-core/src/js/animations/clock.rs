//! Time of a script animation: start, pause, seek, speed, and finish.

/// Change that the next frame completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pending {
    Play,
    Pause,
}

/// Value of `Animation.playState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlayState {
    Idle,
    Running,
    Paused,
    Finished,
}

impl PlayState {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Finished => "finished",
        }
    }
}

/// The operation needs an end, and the animation has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NoEnd;

/// Time of an animation as a function of the timeline.
///
/// `now` is the time of the timeline and `end` the end of the effect, both in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(super) struct Clock {
    pub(super) start: Option<f64>,
    /// Time that the animation keeps while it does not run.
    hold: Option<f64>,
    pub(super) rate: f64,
    pub(super) pending: Option<Pending>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            start: None,
            hold: None,
            rate: 1.0,
            pending: None,
        }
    }
}

impl Clock {
    pub(super) fn current(&self, now: f64) -> Option<f64> {
        self.hold
            .or_else(|| self.start.map(|start| (now - start) * self.rate))
    }

    pub(super) fn state(&self, now: f64, end: f64) -> PlayState {
        let Some(current) = self.current(now) else {
            return if self.pending.is_some() {
                PlayState::Running
            } else {
                PlayState::Idle
            };
        };
        if self.pending == Some(Pending::Pause) || (self.start.is_none() && self.pending.is_none())
        {
            PlayState::Paused
        } else if self.is_past(current, end) {
            PlayState::Finished
        } else {
            PlayState::Running
        }
    }

    fn is_past(&self, current: f64, end: f64) -> bool {
        (self.rate > 0.0 && current >= end) || (self.rate < 0.0 && current <= 0.0)
    }

    /// Start or continue. At the end the animation starts again from the other side.
    pub(super) fn play(&mut self, now: f64, end: f64) -> Result<(), NoEnd> {
        let current = self.current(now);
        let mut hold = self.hold;
        if self.rate >= 0.0 {
            if current.is_none_or(|t| t < 0.0 || (self.rate > 0.0 && t >= end)) {
                hold = Some(0.0);
            }
        } else if current.is_none_or(|t| t <= 0.0 || t > end) {
            if !end.is_finite() {
                return Err(NoEnd);
            }
            hold = Some(end);
        }
        let was_pausing = self.pending == Some(Pending::Pause);
        if hold.is_none() && !was_pausing {
            return Ok(());
        }
        self.hold = hold.or(current);
        self.start = None;
        self.pending = Some(Pending::Play);
        Ok(())
    }

    pub(super) fn pause(&mut self, now: f64, end: f64) -> Result<(), NoEnd> {
        if matches!(self.state(now, end), PlayState::Paused) {
            return Ok(());
        }
        if self.current(now).is_none() {
            if self.rate < 0.0 && !end.is_finite() {
                return Err(NoEnd);
            }
            self.hold = Some(if self.rate < 0.0 { end } else { 0.0 });
        }
        self.pending = Some(Pending::Pause);
        Ok(())
    }

    /// Complete the pending change in the frame at `now`. Returns `true` when there was one.
    pub(super) fn run_pending(&mut self, now: f64) -> bool {
        match self.pending.take() {
            None => return false,
            Some(Pending::Play) => {
                if let Some(hold) = self.hold {
                    if self.rate == 0.0 {
                        self.start = Some(now);
                    } else {
                        self.start = Some(now - hold / self.rate);
                        self.hold = None;
                    }
                }
            }
            Some(Pending::Pause) => {
                self.hold = self.current(now);
                self.start = None;
            }
        }
        true
    }

    /// Go to `time`. Returns `true` when that completed a pending pause.
    pub(super) fn seek(&mut self, time: f64, now: f64, end: f64) -> bool {
        self.set_time(time, now);
        let pauses = self.pending == Some(Pending::Pause);
        if pauses {
            self.hold = Some(time);
            self.start = None;
            self.pending = None;
        }
        self.settle(now, end, true);
        pauses
    }

    fn set_time(&mut self, time: f64, now: f64) {
        match self.start {
            Some(_) if self.hold.is_none() && self.rate != 0.0 => {
                self.start = Some(now - time / self.rate);
            }
            _ => self.hold = Some(time),
        }
    }

    pub(super) fn set_start(&mut self, start: Option<f64>, now: f64, end: f64) {
        let current = self.current(now);
        self.start = start;
        if start.is_none() {
            self.hold = current;
        } else if self.rate != 0.0 {
            self.hold = None;
        }
        self.pending = None;
        self.settle(now, end, true);
    }

    pub(super) fn set_rate(&mut self, rate: f64, now: f64, end: f64) {
        let current = self.current(now);
        self.rate = rate;
        if let Some(current) = current {
            self.set_time(current, now);
            self.settle(now, end, true);
        }
    }

    /// Go to the end in the direction of the time.
    pub(super) fn finish(&mut self, now: f64, end: f64) -> Result<(), NoEnd> {
        if self.rate == 0.0 || (self.rate > 0.0 && !end.is_finite()) {
            return Err(NoEnd);
        }
        let limit = if self.rate > 0.0 { end } else { 0.0 };
        self.pending = None;
        self.start = Some(now - limit / self.rate);
        self.hold = Some(limit);
        Ok(())
    }

    /// Hold the time at the end, or let it run on after a seek away from the end.
    pub(super) fn settle(&mut self, now: f64, end: f64, did_seek: bool) {
        let (Some(start), None) = (self.start, self.pending) else {
            return;
        };
        let current = match self.hold {
            Some(hold) if did_seek => hold,
            _ => (now - start) * self.rate,
        };
        if self.is_past(current, end) {
            let limit = if self.rate > 0.0 { end } else { 0.0 };
            self.hold = Some(if did_seek { current } else { limit });
        } else if self.rate != 0.0 {
            if did_seek && let Some(hold) = self.hold {
                self.start = Some(now - hold / self.rate);
            }
            self.hold = None;
        }
    }

    pub(super) fn cancel(&mut self) {
        self.start = None;
        self.hold = None;
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(at: f64) -> Clock {
        let mut clock = Clock::default();
        clock.play(at, 100.0).expect("plays");
        clock.run_pending(at);
        clock
    }

    #[test]
    fn the_time_starts_with_the_first_frame() {
        let mut clock = Clock::default();
        clock.play(10.0, 100.0).expect("plays");
        assert_eq!(clock.state(40.0, 100.0), PlayState::Running);
        assert_eq!(clock.current(40.0), Some(0.0));
        assert!(clock.run_pending(40.0));
        assert_eq!(clock.current(65.0), Some(25.0));
    }

    #[test]
    fn the_time_stops_at_the_end_and_play_starts_again() {
        let mut clock = played(0.0);
        clock.settle(150.0, 100.0, false);
        assert_eq!(clock.state(150.0, 100.0), PlayState::Finished);
        assert_eq!(clock.current(400.0), Some(100.0));
        clock.play(400.0, 100.0).expect("plays");
        clock.run_pending(400.0);
        assert_eq!(clock.current(410.0), Some(10.0));
    }

    #[test]
    fn a_pause_keeps_the_time_and_a_seek_moves_it() {
        let mut clock = played(0.0);
        clock.pause(30.0, 100.0).expect("pauses");
        assert_eq!(clock.state(30.0, 100.0), PlayState::Paused);
        clock.run_pending(35.0);
        assert_eq!(clock.current(90.0), Some(35.0));
        clock.seek(50.0, 90.0, 100.0);
        assert_eq!(clock.current(95.0), Some(50.0));
        clock.play(95.0, 100.0).expect("plays");
        clock.run_pending(100.0);
        assert_eq!(clock.current(110.0), Some(60.0));
    }

    #[test]
    fn a_new_speed_keeps_the_current_time() {
        let mut clock = played(0.0);
        clock.set_rate(-2.0, 50.0, 100.0);
        assert_eq!(clock.current(50.0), Some(50.0));
        assert_eq!(clock.current(60.0), Some(30.0));
        clock.settle(80.0, 100.0, false);
        assert_eq!(clock.state(80.0, 100.0), PlayState::Finished);
        assert_eq!(clock.current(80.0), Some(0.0));
    }

    #[test]
    fn an_endless_animation_cannot_finish_or_run_backwards_from_its_end() {
        let mut clock = played(0.0);
        assert_eq!(clock.finish(10.0, f64::INFINITY), Err(NoEnd));
        let mut backwards = Clock {
            rate: -1.0,
            ..Clock::default()
        };
        assert_eq!(backwards.play(0.0, f64::INFINITY), Err(NoEnd));
    }
}
