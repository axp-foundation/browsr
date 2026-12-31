//! CSS transitions that run in a document: their time, their reversal, and their events.

use super::anim_eval_props::{extract_computed_prop, is_sizing_prop, logical_to_physical_prop};
use super::anim_eval_transitions::{box_shorthand_sides, sizing_kw_override};
use super::anim_store::{
    AnimationNews, AnimationNewsKind, DocAnimations, read_animations, with_animations,
};
use super::keyframes_interp::interpolate_css_value_with_options;
use super::pseudo_props::PseudoElementKind;
use super::running_key::{RunningAnimation, RunningChange, RunningKind, RunningTime, is_over};
use super::style_map::FxHashMap;
use super::transitions::{
    TimingFunction, TransitionBehavior, TransitionSpec, format_timing_function_list,
};
use super::types::{ComputedStyle, Display};

/// Largest number of transitions that run in one document.
const MAX_ACTIVE_TRANSITIONS: usize = 4096;

/// Target identity for a tracked CSS transition or animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransitionTarget {
    pub(super) doc: usize,
    pub(super) slot_index: u32,
    pub(super) generation: u32,
    pub(super) pseudo: Option<PseudoElementKind>,
}

/// Transition of one property.
pub(super) struct ActiveTransition {
    pub(super) id: u64,
    pub(super) target: TransitionTarget,
    pub(super) property: String,
    from_val: String,
    to_val: String,
    duration_ms: f64,
    delay_ms: f64,
    timing_function: TimingFunction,
    behavior: TransitionBehavior,
    current_time_ms: f64,
    allow_keywords: bool,
    scrubbed: bool,
    pub(super) finished: bool,
    /// Script stopped the time of the transition.
    paused: bool,
    /// A frame showed the first value.
    started: bool,
    /// The `transitionstart` event is out.
    start_reported: bool,
    /// Value that a change back to it shortens the next transition for.
    reversing_start: String,
    /// Part of the full way that this transition covers.
    shortening: f64,
    /// Speed and direction of the time.
    rate: f64,
}

impl ActiveTransition {
    fn end_time_ms(&self) -> f64 {
        (self.delay_ms + self.duration_ms.max(0.0)).max(0.0)
    }

    fn is_over(&self) -> bool {
        is_over(self.current_time_ms, self.end_time_ms(), self.rate)
    }

    fn progress_at(&self, time_ms: f64) -> f32 {
        let raw = if self.duration_ms <= 0.0 || time_ms >= self.delay_ms + self.duration_ms {
            1.0
        } else if time_ms < self.delay_ms {
            0.0
        } else {
            ((time_ms - self.delay_ms) / self.duration_ms).clamp(0.0, 1.0)
        };
        self.timing_function.eval(raw as f32)
    }

    /// Return the value that the property has now.
    fn current_value(&self) -> String {
        interpolate_css_value_with_options(
            &self.property,
            &self.from_val,
            &self.to_val,
            self.progress_at(self.current_time_ms),
            self.allow_keywords,
        )
    }

    /// Return the transition as scripts see it, or `None` after its end.
    pub(super) fn to_running(&self) -> Option<RunningAnimation> {
        (!self.finished && !self.is_over()).then(|| RunningAnimation {
            id: self.id,
            doc: self.target.doc,
            kind: RunningKind::Transition,
            slot_index: self.target.slot_index,
            generation: self.target.generation,
            pseudo: self.target.pseudo,
            name: self.property.clone(),
            duration_ms: self.duration_ms,
            delay_ms: self.delay_ms,
            iterations: 1.0,
            easing: format_timing_function_list(&[self.timing_function]),
            fill: "backwards",
            direction: "normal",
            values: Some((self.from_val.clone(), self.to_val.clone())),
        })
    }

    pub(super) fn time(&self) -> RunningTime {
        RunningTime {
            current_ms: self.current_time_ms,
            end_ms: self.end_time_ms(),
            paused: self.paused,
            pending: !self.started,
            rate: self.rate,
        }
    }

    /// Apply a change that a script made.
    pub(super) fn change(&mut self, change: RunningChange) {
        match change {
            RunningChange::Seek(time_ms) => {
                self.current_time_ms = time_ms;
                self.scrubbed = true;
            }
            RunningChange::Pause => self.paused = true,
            RunningChange::Play => {
                self.paused = false;
                if self.is_over() {
                    self.current_time_ms = if self.rate < 0.0 {
                        self.end_time_ms()
                    } else {
                        0.0
                    };
                }
            }
            RunningChange::Rate(rate) => self.rate = rate,
            RunningChange::Cancel => {}
        }
    }

    fn matches_prop(&self, target: TransitionTarget, prop: &str) -> bool {
        self.target == target && self.property == prop
    }

    /// Return the event of `kind` with the time that the transition reached.
    pub(super) fn news(&self, kind: AnimationNewsKind) -> AnimationNews {
        let elapsed_ms = match kind {
            AnimationNewsKind::TransitionEnd => self.duration_ms,
            AnimationNewsKind::TransitionCancel => {
                (self.current_time_ms - self.delay_ms).clamp(0.0, self.duration_ms)
            }
            _ => (-self.delay_ms).clamp(0.0, self.duration_ms),
        };
        AnimationNews {
            kind,
            slot: self.target.slot_index,
            generation: self.target.generation,
            pseudo: self.target.pseudo,
            name: self.property.clone(),
            id: self.id,
            elapsed_s: elapsed_ms / 1000.0,
        }
    }

    /// Move the time by `delta_ms`. Returns `true` when the value of the property changes.
    pub(super) fn advance(&mut self, delta_ms: f64, news: &mut Vec<AnimationNews>) -> bool {
        if self.started && !self.paused {
            self.current_time_ms += delta_ms * self.rate;
        }
        self.started = true;
        if self.current_time_ms < self.delay_ms && self.rate >= 0.0 {
            return false;
        }
        if !self.start_reported {
            self.start_reported = true;
            news.push(self.news(AnimationNewsKind::TransitionStart));
        }
        if self.is_over() {
            self.finished = true;
            news.push(self.news(AnimationNewsKind::TransitionEnd));
        }
        self.finished || !self.paused
    }

    /// Return the milliseconds until the transition needs a frame.
    pub(super) fn due_ms(&self) -> Option<f64> {
        if !self.started || self.is_over() {
            return Some(0.0);
        }
        let delay = (self.delay_ms - self.current_time_ms).max(0.0);
        if !self.paused && self.rate != 0.0 {
            Some(if self.rate > 0.0 {
                delay / self.rate
            } else {
                0.0
            })
        } else {
            None
        }
    }
}

fn spec_matches_values(
    existing: &ActiveTransition,
    from_val: &str,
    to_val: &str,
    spec: &TransitionSpec,
) -> bool {
    existing.from_val == from_val
        && existing.to_val == to_val
        && (f64::from(spec.duration_ms.max(0.0)) - existing.duration_ms).abs() < 1e-6
        && (f64::from(spec.delay_ms) - existing.delay_ms).abs() < 1e-6
        && spec.timing_function.eq_bits(&existing.timing_function)
        && spec.behavior.eq_bits(&existing.behavior)
}

fn spec_covers_property(next: &ComputedStyle, spec_prop: &str, entry_prop: &str) -> bool {
    spec_prop.eq_ignore_ascii_case(entry_prop)
        || spec_prop.eq_ignore_ascii_case("all")
        || logical_to_physical_prop(next, spec_prop).eq_ignore_ascii_case(entry_prop)
        || (spec_prop.eq_ignore_ascii_case("padding") && entry_prop.starts_with("padding-"))
        || box_shorthand_sides(spec_prop)
            .iter()
            .any(|&s| logical_to_physical_prop(next, s).eq_ignore_ascii_case(entry_prop))
}

/// Return `true` when the transitions of `next` still list the property of `entry`.
fn covers_property(next: &ComputedStyle, entry: &ActiveTransition) -> bool {
    next.transitions.iter().any(|spec| {
        !spec.property.eq_ignore_ascii_case("none")
            && spec_covers_property(next, &spec.property, &entry.property)
    })
}

fn has_matching_spec(next: &ComputedStyle, entry: &ActiveTransition) -> bool {
    next.transitions.iter().any(|spec| {
        !spec.property.eq_ignore_ascii_case("none")
            && spec.duration_ms > 0.0
            && spec.duration_ms + spec.delay_ms > 0.0
            && spec_covers_property(next, &spec.property, &entry.property)
            && (f64::from(spec.duration_ms.max(0.0)) - entry.duration_ms).abs() < 1e-6
            && (f64::from(spec.delay_ms) - entry.delay_ms).abs() < 1e-6
            && spec.timing_function.eq_bits(&entry.timing_function)
            && spec.behavior.eq_bits(&entry.behavior)
    })
}

/// Way that a new transition has to go when a running one turns around.
struct TurnAround {
    shortening: f64,
    reversing_start: String,
}

impl TurnAround {
    /// Return the way back from `old` to `to_val`, or the full way when `to_val` is a new value.
    fn from_old(old: Option<&ActiveTransition>, from_val: &str, to_val: &str) -> Self {
        match old.filter(|e| e.started && !e.finished && e.reversing_start == to_val) {
            Some(e) => {
                let done = f64::from(e.progress_at(e.current_time_ms));
                Self {
                    shortening: (done * e.shortening + (1.0 - e.shortening))
                        .abs()
                        .clamp(0.0, 1.0),
                    reversing_start: e.to_val.clone(),
                }
            }
            None => Self {
                shortening: 1.0,
                reversing_start: from_val.to_owned(),
            },
        }
    }
}

/// Record a newly started CSS transition if not already tracking the same transition.
///
/// Returns `Some(progress)` using the active transition's current time when an existing
/// active transition matches `(from_val, to_val, duration, delay, timing, behavior)`,
/// or `None` if a fresh transition was recorded.
pub(super) fn record_or_sample_transition(
    target: TransitionTarget,
    property: &str,
    from_val: &str,
    to_val: &str,
    spec: &TransitionSpec,
    allow_keywords: bool,
) -> Option<f32> {
    with_animations(target.doc, |doc| {
        let at = doc
            .transitions
            .iter()
            .position(|e| e.matches_prop(target, property));
        let old = at.and_then(|i| doc.transitions.get(i));
        if let Some(ex) = old.filter(|ex| spec_matches_values(ex, from_val, to_val, spec)) {
            return Some(ex.progress_at(ex.current_time_ms));
        }
        let TurnAround {
            shortening,
            reversing_start,
        } = TurnAround::from_old(old, from_val, to_val);
        let delay_ms = f64::from(spec.delay_ms);
        let entry = ActiveTransition {
            id: doc.new_id(),
            target,
            property: property.to_owned(),
            from_val: from_val.to_owned(),
            to_val: to_val.to_owned(),
            duration_ms: f64::from(spec.duration_ms.max(0.0)) * shortening,
            delay_ms: if delay_ms < 0.0 {
                delay_ms * shortening
            } else {
                delay_ms
            },
            timing_function: spec.timing_function,
            behavior: spec.behavior,
            current_time_ms: 0.0,
            allow_keywords,
            scrubbed: false,
            finished: false,
            paused: false,
            started: false,
            start_reported: false,
            reversing_start,
            shortening,
            rate: 1.0,
        };
        insert_transition(doc, at, entry);
        None
    })
}

/// Put `entry` in the place of the old transition at `at`, or add it.
fn insert_transition(doc: &mut DocAnimations, at: Option<usize>, entry: ActiveTransition) {
    if doc.is_live() {
        let old = at.and_then(|i| doc.transitions.get(i));
        if let Some(cancel) = old
            .filter(|e| !e.finished)
            .map(|e| e.news(AnimationNewsKind::TransitionCancel))
        {
            doc.report(cancel);
        }
        doc.report(entry.news(AnimationNewsKind::TransitionRun));
    }
    if let Some(at) = at {
        doc.transitions.remove(at);
    } else if doc.transitions.len() >= MAX_ACTIVE_TRANSITIONS {
        let oldest = doc.transitions.iter().position(|e| e.finished).unwrap_or(0);
        doc.transitions.remove(oldest);
    }
    doc.transitions.push(entry);
}

/// Active transition override entry for applying during cascade.
pub(super) struct TransitionOverride {
    pub(super) property: String,
    pub(super) from_val: String,
    pub(super) to_val: String,
    pub(super) eased: f32,
    pub(super) allow_keywords: bool,
    pub(super) behavior: TransitionBehavior,
}

/// New computed style of an element with the values that only its attribute shows.
pub(super) struct NextStyle<'a> {
    pub(super) style: &'a ComputedStyle,
    pub(super) custom: &'a FxHashMap<String, String>,
    pub(super) sizing: &'a FxHashMap<String, String>,
}

impl NextStyle<'_> {
    /// Return `true` when `entry` still ends at the value of this style.
    fn is_end_of(&self, entry: &ActiveTransition) -> bool {
        let prop = &entry.property;
        let value = if prop.starts_with("--") {
            self.custom.get(prop).cloned()
        } else if is_sizing_prop(prop) {
            sizing_kw_override(self.sizing, self.style, prop)
                .map(str::to_owned)
                .or_else(|| extract_computed_prop(self.style, prop))
        } else {
            extract_computed_prop(self.style, prop)
        };
        value.as_deref() == Some(entry.to_val.as_str())
    }
}

/// Return active (non-finished) transition overrides matching `next` for an element.
///
/// `only_scrubbed` leaves out the transitions whose time no script set.
pub(super) fn matching_active_overrides(
    target: TransitionTarget,
    next: &NextStyle<'_>,
    only_scrubbed: bool,
) -> Vec<TransitionOverride> {
    read_animations(target.doc, |doc| {
        let live = doc.is_live();
        doc.transitions
            .iter()
            .filter(|e| e.target == target && !e.finished && (e.scrubbed || !only_scrubbed))
            .filter(|e| {
                next.is_end_of(e)
                    && (e.scrubbed
                        || (live && covers_property(next.style, e))
                        || has_matching_spec(next.style, e))
            })
            .map(|e| TransitionOverride {
                property: e.property.clone(),
                from_val: e.from_val.clone(),
                to_val: e.to_val.clone(),
                eased: e.progress_at(e.current_time_ms),
                allow_keywords: e.allow_keywords,
                behavior: e.behavior,
            })
            .collect()
    })
}

/// Remove non-scrubbed active transitions whose spec no longer matches `next`.
pub(super) fn prune_stale_transitions(target: TransitionTarget, next: &ComputedStyle) {
    with_animations(target.doc, |doc| {
        let live = doc.is_live();
        let mut cancelled = Vec::new();
        doc.transitions.retain(|e| {
            let kept = e.target != target
                || e.scrubbed
                || (e.shortening < 1.0 && live && covers_property(next, e))
                || has_matching_spec(next, e);
            if !kept && live && !e.finished {
                cancelled.push(e.news(AnimationNewsKind::TransitionCancel));
            }
            kept
        });
        for news in cancelled {
            doc.report(news);
        }
    });
}

/// Cancel the transitions of `target` that `next` no longer asks for.
pub(super) fn retire_transitions(target: TransitionTarget, next: &NextStyle<'_>) {
    with_animations(target.doc, |doc| {
        let mut cancelled = Vec::new();
        let is_shown = next.style.display != Display::None;
        doc.transitions.retain(|e| {
            let kept = e.target != target
                || (next.is_end_of(e)
                    && covers_property(next.style, e)
                    && (is_shown || e.property == "display"));
            if !kept && !e.finished {
                cancelled.push(e.news(AnimationNewsKind::TransitionCancel));
            }
            kept
        });
        for news in cancelled {
            doc.report(news);
        }
    });
}

/// Return the value that running transition `phys` of `target` has now, when it ends at
/// `from_val` and the new value is another one.
pub(super) fn retarget_from_active(
    target: TransitionTarget,
    phys: &str,
    from_val: &str,
    to_val: &str,
) -> Option<String> {
    read_animations(target.doc, |doc| {
        doc.transitions
            .iter()
            .find(|e| e.matches_prop(target, phys))
            .filter(|e| !e.finished && e.to_val == from_val && e.to_val != to_val)
            .map(ActiveTransition::current_value)
    })
}

/// Return whether an element or pseudo-element has any non-finished tracked CSS transition.
pub(super) fn has_active_transition(target: TransitionTarget) -> bool {
    read_animations(target.doc, |doc| {
        doc.transitions
            .iter()
            .any(|e| e.target == target && !e.finished)
    })
}

impl DocAnimations {
    /// Remove transition `id`. The next frame sends `transitioncancel`.
    pub(super) fn cancel_transition(&mut self, id: u64) {
        if let Some(at) = self.transitions.iter().position(|t| t.id == id) {
            let old = self.transitions.remove(at);
            if self.is_live() && !old.finished {
                self.report(old.news(AnimationNewsKind::TransitionCancel));
            }
        }
    }
}
