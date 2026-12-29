//! Position of an animation inside its iterations, for `@keyframes` and script animations.

use super::keyframes::AnimationSpec;
use super::transitions::{AnimationDirection, AnimationIterationCount};

/// Part of an animation that a time belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Before,
    Active,
    After,
}

/// Timing of an animation effect, without its easing.
#[derive(Clone, Copy, Debug)]
pub struct EffectTiming {
    /// Start delay in milliseconds before the active interval begins.
    pub delay_ms: f64,
    /// End delay in milliseconds after the active interval ends.
    pub end_delay_ms: f64,
    /// Duration of one iteration in milliseconds.
    pub duration_ms: f64,
    /// Number of iterations to play.
    pub iterations: f64,
    /// Progress offset into the first iteration.
    pub iteration_start: f64,
    /// Playback direction across iterations.
    pub direction: AnimationDirection,
    /// The first value shows before the start.
    pub fills_backwards: bool,
    /// The last value stays after the end.
    pub fills_forwards: bool,
}

impl EffectTiming {
    /// Return the timing of a CSS animation.
    pub fn of_spec(spec: &AnimationSpec) -> Self {
        Self {
            delay_ms: f64::from(spec.delay_ms),
            end_delay_ms: 0.0,
            duration_ms: f64::from(spec.duration_ms.max(0.0)),
            iterations: match spec.iteration_count {
                AnimationIterationCount::Infinite => f64::INFINITY,
                AnimationIterationCount::Finite(n) => f64::from(n.max(0.0)),
            },
            iteration_start: 0.0,
            direction: spec.direction,
            fills_backwards: spec.fills_backwards(),
            fills_forwards: spec.fills_forwards(),
        }
    }

    fn active_ms(&self) -> f64 {
        if self.duration_ms == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            self.duration_ms * self.iterations
        }
    }

    /// Return the time at which the animation finishes.
    pub fn end_ms(&self) -> f64 {
        (self.delay_ms + self.active_ms() + self.end_delay_ms).max(0.0)
    }

    fn phase_at(&self, time_ms: f64, backwards: bool) -> Phase {
        let end = self.end_ms();
        let active_from = self.delay_ms.max(0.0).min(end);
        let active_to = (self.delay_ms + self.active_ms()).max(0.0).min(end);
        if time_ms < active_from || (backwards && time_ms == active_from) {
            Phase::Before
        } else if time_ms > active_to || (!backwards && time_ms == active_to) {
            Phase::After
        } else {
            Phase::Active
        }
    }

    /// Return the progress at `time_ms` between the first and the last keyframe.
    ///
    /// It is `None` when the animation has no effect then. `backwards` is `true` for an
    /// animation with a negative playback rate.
    pub fn progress_at(&self, time_ms: f64, backwards: bool) -> Option<f64> {
        let phase = self.phase_at(time_ms, backwards);
        let active_ms = self.active_ms();
        let local = time_ms - self.delay_ms;
        let active_time = match phase {
            Phase::Before if self.fills_backwards => local.max(0.0),
            Phase::Active => local,
            Phase::After if self.fills_forwards => local.clamp(0.0, active_ms),
            _ => return None,
        };
        let whole = if self.duration_ms != 0.0 {
            active_time / self.duration_ms
        } else if phase == Phase::Before {
            0.0
        } else {
            self.iterations
        } + self.iteration_start;
        let mut simple = if whole.is_finite() {
            whole.rem_euclid(1.0)
        } else {
            self.iteration_start.rem_euclid(1.0)
        };
        if simple == 0.0
            && phase != Phase::Before
            && active_time == active_ms
            && self.iterations != 0.0
        {
            simple = 1.0;
        }
        let is_odd = if !whole.is_finite() {
            false
        } else {
            let iteration = whole.floor() - if simple == 1.0 { 1.0 } else { 0.0 };
            iteration.rem_euclid(2.0) == 1.0
        };
        let is_reversed = match self.direction {
            AnimationDirection::Normal => false,
            AnimationDirection::Reverse => true,
            AnimationDirection::Alternate => is_odd,
            AnimationDirection::AlternateReverse => !is_odd,
        };
        Some(if is_reversed { 1.0 - simple } else { simple })
    }

    /// Return the number of whole iterations that are over at `time_ms`.
    pub fn iterations_done(&self, time_ms: f64) -> f64 {
        let local = (time_ms - self.delay_ms).max(0.0);
        if self.duration_ms > 0.0 {
            (local / self.duration_ms).floor()
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(iterations: f64, direction: AnimationDirection) -> EffectTiming {
        EffectTiming {
            delay_ms: 100.0,
            end_delay_ms: 0.0,
            duration_ms: 200.0,
            iterations,
            iteration_start: 0.0,
            direction,
            fills_backwards: true,
            fills_forwards: true,
        }
    }

    #[test]
    fn progress_follows_iterations_and_direction() {
        let twice = timing(2.0, AnimationDirection::Alternate);
        assert_eq!(twice.end_ms(), 500.0);
        for (time, expected) in [
            (0.0, 0.0),
            (150.0, 0.25),
            (300.0, 1.0),
            (350.0, 0.75),
            (500.0, 0.0),
            (900.0, 0.0),
        ] {
            assert_eq!(twice.progress_at(time, false), Some(expected), "at {time}");
        }
        let half = timing(1.5, AnimationDirection::Normal);
        assert_eq!(half.progress_at(900.0, false), Some(0.5));
        let reverse = timing(1.0, AnimationDirection::Reverse);
        assert_eq!(reverse.progress_at(0.0, false), Some(1.0));
        assert_eq!(reverse.progress_at(900.0, false), Some(0.0));
    }

    #[test]
    fn an_animation_without_fill_has_no_effect_outside_its_time() {
        let mut once = timing(1.0, AnimationDirection::Normal);
        once.fills_backwards = false;
        once.fills_forwards = false;
        assert_eq!(once.progress_at(99.0, false), None);
        assert_eq!(once.progress_at(100.0, false), Some(0.0));
        assert_eq!(once.progress_at(300.0, false), None);
        assert_eq!(once.progress_at(300.0, true), Some(1.0));
        let forever = timing(f64::INFINITY, AnimationDirection::Normal);
        assert_eq!(forever.progress_at(1_150.0, false), Some(0.25));
        assert_eq!(forever.iterations_done(1_150.0), 5.0);
    }
}
