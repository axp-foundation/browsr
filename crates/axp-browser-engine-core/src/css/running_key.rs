//! Handle that scripts use for a running CSS transition or `@keyframes` animation.

use super::anim_store::{read_animations, with_animations};
use super::keyframes::AnimationSpec;
use super::pseudo_props::PseudoElementKind;
use super::running_keyframes::sync_keyframe_animations;
use super::running_transitions::TransitionTarget;

/// Kind of a running animation that CSS started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunningKind {
    /// A transition of one property.
    Transition,
    /// An animation with a `@keyframes` rule.
    Keyframes,
}

/// Running CSS transition or animation of an element.
#[derive(Clone, Debug)]
pub struct RunningAnimation {
    /// Number of the animation in its document. Later ones have a higher number.
    pub id: u64,
    /// Number that names the record of the owning document.
    pub doc: usize,
    /// Kind of the animation.
    pub kind: RunningKind,
    /// Slab index of the target element.
    pub slot_index: u32,
    /// Generation of the target element.
    pub generation: u32,
    /// Pseudo-element kind, or `None` for the element itself.
    pub pseudo: Option<PseudoElementKind>,
    /// Property of the transition, or name of the `@keyframes` rule.
    pub name: String,
    /// Duration of one iteration in milliseconds.
    pub duration_ms: f64,
    /// Delay in milliseconds.
    pub delay_ms: f64,
    /// Number of iterations.
    pub iterations: f64,
    /// Easing function as CSS text.
    pub easing: String,
    /// Fill mode as CSS text.
    pub fill: &'static str,
    /// Direction as CSS text.
    pub direction: &'static str,
    /// First and last value of a transition.
    pub values: Option<(String, String)>,
}

/// Time of a running CSS transition or animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunningTime {
    /// Current time in milliseconds.
    pub current_ms: f64,
    /// Time at which the animation finishes in milliseconds.
    pub end_ms: f64,
    /// Whether the time stands still.
    pub paused: bool,
    /// Whether no frame showed the animation yet.
    pub pending: bool,
    /// Speed and direction of the time. The normal value is 1.
    pub rate: f64,
}

impl RunningTime {
    /// Return `true` when the time reached the side that it moves to.
    #[must_use]
    pub fn is_over(&self) -> bool {
        is_over(self.current_ms, self.end_ms, self.rate)
    }
}

pub(super) fn is_over(current_ms: f64, end_ms: f64, rate: f64) -> bool {
    if rate < 0.0 {
        current_ms <= 0.0
    } else {
        current_ms >= end_ms
    }
}

/// Change that a script makes to a running CSS transition or animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RunningChange {
    /// Go to a time in milliseconds.
    Seek(f64),
    /// Stop the time.
    Pause,
    /// Continue, or start again after the end.
    Play,
    /// Set the speed and direction of the time.
    Rate(f64),
    /// Take the effect away. The animation stays away as long as the style names it.
    Cancel,
}

impl RunningAnimation {
    /// Return the time of the animation, or `None` when it no longer runs.
    #[must_use]
    pub fn time(&self) -> Option<RunningTime> {
        read_animations(self.doc, |doc| match self.kind {
            RunningKind::Transition => doc
                .transitions
                .iter()
                .find(|t| t.id == self.id)
                .map(|t| t.time()),
            RunningKind::Keyframes => doc
                .keyframes
                .iter()
                .find(|k| k.id == self.id)
                .and_then(|k| k.time()),
        })
    }

    /// Apply `change`. The next frame sends the events.
    pub fn change(&self, change: RunningChange) {
        with_animations(self.doc, |doc| match self.kind {
            RunningKind::Transition if change == RunningChange::Cancel => {
                doc.cancel_transition(self.id);
            }
            RunningKind::Transition => {
                if let Some(t) = doc.transitions.iter_mut().find(|t| t.id == self.id) {
                    t.change(change);
                }
            }
            RunningKind::Keyframes => {
                let changed = doc.keyframes.iter_mut().find(|k| k.id == self.id);
                if let Some(news) = changed.and_then(|k| k.change(change)) {
                    doc.report(news);
                }
            }
        });
    }
}

/// Return the CSS transitions and animations of document `doc`, transitions first.
#[must_use]
pub fn running_animations(doc: usize) -> Vec<RunningAnimation> {
    read_animations(doc, |doc| {
        doc.transitions
            .iter()
            .filter_map(|t| t.to_running())
            .chain(doc.keyframes.iter().filter_map(|k| k.to_running()))
            .collect()
    })
}

/// Start the `@keyframes` animations that `spec` gives an element of a document without frames.
///
/// In other documents the style pass did that already.
pub fn sync_still_animations(
    doc: usize,
    slot_index: u32,
    generation: u32,
    spec: Option<&AnimationSpec>,
) {
    if !read_animations(doc, |doc| doc.is_live()) {
        let target = TransitionTarget {
            doc,
            slot_index,
            generation,
            pseudo: None,
        };
        sync_keyframe_animations(target, spec, None);
    }
}
