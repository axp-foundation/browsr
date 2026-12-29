//! `@keyframes` animations that run in a document: their time and their events.

use super::anim_store::{AnimationNews, AnimationNewsKind, read_animations, with_animations};
use super::effect_timing::EffectTiming;
use super::keyframes::{AnimationSpec, KeyframeMap};
use super::running_key::{RunningAnimation, RunningChange, RunningKind, RunningTime, is_over};
use super::running_transitions::TransitionTarget;
use super::transitions::{AnimationDirection, AnimationPlayState};

/// Animation of one element or pseudo-element.
pub(super) struct ActiveCssAnim {
    pub(super) id: u64,
    pub(super) target: TransitionTarget,
    name: String,
    timing: EffectTiming,
    current_time_ms: f64,
    finished: bool,
    /// Script set the time, so the animation has one without a frame.
    scrubbed: bool,
    /// The style asks for a pause.
    style_paused: bool,
    /// What script asked for with `pause()` or `play()`. It wins over the style.
    script_paused: Option<bool>,
    /// A frame showed the first value.
    started: bool,
    /// The element has no box.
    hidden: bool,
    /// Script cancelled the animation. It has no effect, although the style still names it.
    cancelled: bool,
    start_reported: bool,
    iterations_reported: f64,
    /// Speed and direction of the time.
    rate: f64,
}

impl ActiveCssAnim {
    fn new(id: u64, target: TransitionTarget, name: &str, spec: &AnimationSpec) -> Self {
        Self {
            id,
            target,
            name: name.to_owned(),
            timing: EffectTiming::of_spec(spec),
            current_time_ms: 0.0,
            finished: false,
            scrubbed: false,
            style_paused: is_paused(spec),
            script_paused: None,
            started: false,
            hidden: false,
            cancelled: false,
            start_reported: false,
            iterations_reported: 0.0,
            rate: 1.0,
        }
    }

    fn is_over(&self) -> bool {
        is_over(self.current_time_ms, self.timing.end_ms(), self.rate)
    }

    fn is_paused(&self) -> bool {
        self.script_paused.unwrap_or(self.style_paused)
    }

    /// Return the animation as scripts see it, or `None` when it has no effect any more.
    pub(super) fn to_running(&self) -> Option<RunningAnimation> {
        let timing = &self.timing;
        let is_over = self.is_over()
            && !if self.rate < 0.0 {
                timing.fills_backwards
            } else {
                timing.fills_forwards
            };
        (!self.hidden && !self.cancelled && !is_over).then(|| RunningAnimation {
            id: self.id,
            doc: self.target.doc,
            kind: RunningKind::Keyframes,
            slot_index: self.target.slot_index,
            generation: self.target.generation,
            pseudo: self.target.pseudo,
            name: self.name.clone(),
            duration_ms: timing.duration_ms,
            delay_ms: timing.delay_ms,
            iterations: timing.iterations,
            easing: "linear".to_owned(),
            fill: match (timing.fills_backwards, timing.fills_forwards) {
                (false, false) => "none",
                (true, false) => "backwards",
                (false, true) => "forwards",
                (true, true) => "both",
            },
            direction: match timing.direction {
                AnimationDirection::Normal => "normal",
                AnimationDirection::Reverse => "reverse",
                AnimationDirection::Alternate => "alternate",
                AnimationDirection::AlternateReverse => "alternate-reverse",
            },
            values: None,
        })
    }

    /// Return the time, or `None` when script cancelled the animation.
    pub(super) fn time(&self) -> Option<RunningTime> {
        (!self.cancelled).then(|| RunningTime {
            current_ms: self.current_time_ms,
            end_ms: self.timing.end_ms(),
            paused: self.is_paused(),
            pending: !self.started,
            rate: self.rate,
        })
    }

    /// Apply a change that a script made. Returns the event that follows from it.
    pub(super) fn change(&mut self, change: RunningChange) -> Option<AnimationNews> {
        match change {
            RunningChange::Seek(time_ms) => {
                self.cancelled = false;
                self.current_time_ms = time_ms;
                self.scrubbed = true;
                self.finished &= self.is_over();
            }
            RunningChange::Pause => self.script_paused = Some(true),
            RunningChange::Play => {
                if self.cancelled || self.is_over() {
                    self.restart();
                }
                self.cancelled = false;
                self.script_paused = Some(false);
            }
            RunningChange::Rate(rate) => {
                self.rate = rate;
                self.finished &= self.is_over();
            }
            RunningChange::Cancel => {
                let was_shown = self.start_reported && !self.finished && !self.cancelled;
                let news = self.news(AnimationNewsKind::AnimationCancel);
                self.cancelled = true;
                return was_shown.then_some(news);
            }
        }
        None
    }

    fn restart(&mut self) {
        self.current_time_ms = if self.rate < 0.0 {
            self.timing.end_ms()
        } else {
            0.0
        };
        self.finished = false;
        self.started = false;
        self.start_reported = false;
        self.iterations_reported = 0.0;
    }

    fn news(&self, kind: AnimationNewsKind) -> AnimationNews {
        let timing = &self.timing;
        let active_ms = (timing.end_ms() - timing.delay_ms).max(0.0);
        let elapsed_ms = match kind {
            AnimationNewsKind::AnimationStart => (-timing.delay_ms).clamp(0.0, active_ms),
            AnimationNewsKind::AnimationIteration => self.iterations_reported * timing.duration_ms,
            AnimationNewsKind::AnimationEnd => active_ms,
            _ => (self.current_time_ms - timing.delay_ms).clamp(0.0, active_ms),
        };
        AnimationNews {
            kind,
            slot: self.target.slot_index,
            generation: self.target.generation,
            pseudo: self.target.pseudo,
            name: self.name.clone(),
            id: self.id,
            elapsed_s: elapsed_ms / 1000.0,
        }
    }

    /// Move the time by `delta_ms`. Returns `true` when the style of the element changes.
    pub(super) fn advance(&mut self, delta_ms: f64, news: &mut Vec<AnimationNews>) -> bool {
        if self.finished || self.hidden || self.cancelled {
            return false;
        }
        if self.started && !self.is_paused() {
            self.current_time_ms += delta_ms * self.rate;
        }
        self.started = true;
        if self.current_time_ms < self.timing.delay_ms && self.rate >= 0.0 {
            return false;
        }
        if !self.start_reported {
            self.start_reported = true;
            self.iterations_reported = self.timing.iterations_done(self.current_time_ms);
            news.push(self.news(AnimationNewsKind::AnimationStart));
        }
        if self.is_over() {
            self.finished = true;
            news.push(self.news(AnimationNewsKind::AnimationEnd));
            return true;
        }
        let done = self.timing.iterations_done(self.current_time_ms);
        if done > self.iterations_reported {
            self.iterations_reported = done;
            news.push(self.news(AnimationNewsKind::AnimationIteration));
        }
        !self.is_paused()
    }

    /// Return the milliseconds until the animation needs a frame.
    pub(super) fn due_ms(&self) -> Option<f64> {
        if self.finished || self.hidden || self.cancelled {
            return None;
        }
        if self.started && (self.is_paused() || self.rate == 0.0) && !self.is_over() {
            return None;
        }
        let delay = (self.timing.delay_ms - self.current_time_ms).max(0.0);
        Some(if self.started && self.rate > 0.0 {
            delay / self.rate
        } else {
            0.0
        })
    }

    /// Record whether the element has a box. The animation starts again with a new box.
    pub(super) fn set_hidden(&mut self, hidden: bool, news: &mut Vec<AnimationNews>) {
        if self.hidden == hidden {
            return;
        }
        if hidden && self.start_reported && !self.finished {
            news.push(self.news(AnimationNewsKind::AnimationCancel));
        }
        self.hidden = hidden;
        self.restart();
    }
}

fn is_paused(spec: &AnimationSpec) -> bool {
    matches!(spec.play_state, AnimationPlayState::Paused)
}

/// Start the animations that `spec` gives `target`, and cancel the ones that it no longer has.
///
/// `known` holds the `@keyframes` rules. An animation without a rule does not run.
pub(super) fn sync_keyframe_animations(
    target: TransitionTarget,
    spec: Option<&AnimationSpec>,
    known: Option<&KeyframeMap>,
) {
    let has_old = read_animations(target.doc, |doc| {
        doc.keyframes.iter().any(|e| e.target == target)
    });
    let layers: Vec<AnimationSpec> = spec
        .filter(|s| s.has_name())
        .map(AnimationSpec::layers)
        .unwrap_or_default()
        .into_iter()
        .filter(|layer| {
            layer
                .name
                .as_ref()
                .is_some_and(|name| known.is_none_or(|k| k.contains_key(name)))
        })
        .collect();
    if layers.is_empty() && !has_old {
        return;
    }
    with_animations(target.doc, |doc| {
        let mut cancelled = Vec::new();
        doc.keyframes.retain(|e| {
            let kept = e.target != target
                || layers
                    .iter()
                    .any(|l| l.name.as_deref() == Some(e.name.as_str()));
            if !kept && e.start_reported && !e.finished {
                cancelled.push(e.news(AnimationNewsKind::AnimationCancel));
            }
            kept
        });
        for news in cancelled {
            doc.report(news);
        }
        for layer in &layers {
            let Some(name) = layer.name.as_deref() else {
                continue;
            };
            let old = doc
                .keyframes
                .iter_mut()
                .find(|e| e.target == target && e.name == name);
            if let Some(old) = old {
                old.timing = EffectTiming::of_spec(layer);
                old.style_paused = is_paused(layer);
            } else {
                let id = doc.new_id();
                doc.keyframes
                    .push(ActiveCssAnim::new(id, target, name, layer));
            }
        }
    });
}

/// Time of an animation in the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum KeyframeTime {
    /// The document has no time for the animation.
    #[default]
    Unknown,
    /// The animation has no effect.
    Idle,
    /// Milliseconds since the start.
    At(f64),
}

/// Return the time of animation `name` of `target`.
///
/// `only_scrubbed` leaves out an animation whose time no script set.
pub(super) fn keyframe_time(
    target: TransitionTarget,
    name: &str,
    only_scrubbed: bool,
) -> KeyframeTime {
    read_animations(target.doc, |doc| {
        doc.keyframes
            .iter()
            .find(|e| e.target == target && e.name == name)
            .map_or(KeyframeTime::Unknown, |e| {
                if e.cancelled {
                    KeyframeTime::Idle
                } else if e.scrubbed || !only_scrubbed {
                    KeyframeTime::At(e.current_time_ms)
                } else {
                    KeyframeTime::Unknown
                }
            })
    })
}
