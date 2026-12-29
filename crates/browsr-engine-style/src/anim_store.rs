//! Running transitions, `@keyframes` animations, and script animation effects of each document.
//!
//! Scripts and painting compute styles on different threads. Both read the same record of a
//! document here, and only [`run_animation_frame`] moves its time.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::at_rules::MediaEnv;
use super::cascade::compute_styles_with_state_and_extra;
use super::pseudo_props::PseudoElementKind;
use super::running_keyframes::ActiveCssAnim;
use super::running_transitions::ActiveTransition;
use super::script_keyframes::ScriptKeyframes;
use super::style_map::{FxHashMap, StyleMap};
use super::transition_pass::{PaintStylesGuard, TransitionCache};
use super::types::{ComputedStyle, InteractionState};
use crate::dom::SlabDom;

/// Time between two frames of a running animation.
const FRAME_MS: f64 = 16.0;

/// How the time of a document moves to the next frame.
#[derive(Clone, Copy, Debug)]
pub enum FrameTime {
    /// Time that `document.timeline` shows in this frame.
    Timeline(f64),
    /// Milliseconds since the last frame of a document without scripts.
    Advance(f64),
}

/// Kind of a transition or animation event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationNewsKind {
    /// Fired when a CSS transition is created and enters its delay or active phase.
    TransitionRun,
    /// Fired when a CSS transition starts after any delay expires.
    TransitionStart,
    /// Fired when a CSS transition finishes normally.
    TransitionEnd,
    /// Fired when a CSS transition is cancelled before completion.
    TransitionCancel,
    /// Fired when a CSS animation starts.
    AnimationStart,
    /// Fired when a CSS animation finishes an iteration and begins another.
    AnimationIteration,
    /// Fired when a CSS animation finishes all iterations.
    AnimationEnd,
    /// Fired when a CSS animation is cancelled before completion.
    AnimationCancel,
}

impl AnimationNewsKind {
    /// Return the type of the event, for example `transitionend`.
    pub const fn event_type(self) -> &'static str {
        match self {
            Self::TransitionRun => "transitionrun",
            Self::TransitionStart => "transitionstart",
            Self::TransitionEnd => "transitionend",
            Self::TransitionCancel => "transitioncancel",
            Self::AnimationStart => "animationstart",
            Self::AnimationIteration => "animationiteration",
            Self::AnimationEnd => "animationend",
            Self::AnimationCancel => "animationcancel",
        }
    }

    /// Return `true` for the events of a CSS transition.
    pub const fn is_transition(self) -> bool {
        matches!(
            self,
            Self::TransitionRun
                | Self::TransitionStart
                | Self::TransitionEnd
                | Self::TransitionCancel
        )
    }
}

/// Event that the next frame sends to an element.
#[derive(Clone, Debug)]
pub struct AnimationNews {
    /// Kind of transition or animation event.
    pub kind: AnimationNewsKind,
    /// Slab DOM slot index of the target element.
    pub slot: u32,
    /// Slot generation identifying the target element instance.
    pub generation: u32,
    /// Optional pseudo-element targeted by the animation or transition.
    pub pseudo: Option<PseudoElementKind>,
    /// Property of the transition, or name of the `@keyframes` rule.
    pub name: String,
    /// Number of the transition or animation in its document.
    pub id: u64,
    /// Elapsed time in seconds reported on the DOM event.
    pub elapsed_s: f64,
}

/// Element or pseudo-element that a script animation changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectTarget {
    /// Slab DOM slot index of the target element.
    pub slot: u32,
    /// Slot generation identifying the target element instance.
    pub generation: u32,
    /// Optional pseudo-element targeted by the effect.
    pub pseudo: Option<PseudoElementKind>,
}

/// Property values that a script animation has at the current time.
struct ScriptEffect {
    /// Later animations have a higher number and win.
    id: u64,
    target: EffectTarget,
    keyframes: Arc<ScriptKeyframes>,
    /// Position between the first and the last keyframe.
    progress: f64,
}

/// Transitions, animations, and script effects of one document.
#[derive(Default)]
pub(super) struct DocAnimations {
    /// Time of the last frame. It is `None` before the first frame.
    time_ms: Option<f64>,
    /// A style sheet that the first frame needs is not here yet.
    blocked: bool,
    next_id: u64,
    pub(super) transitions: Vec<ActiveTransition>,
    pub(super) keyframes: Vec<ActiveCssAnim>,
    pub(super) before: TransitionCache,
    effects: Vec<ScriptEffect>,
    news: Vec<AnimationNews>,
    /// Milliseconds until a script animation needs a frame.
    script_due_ms: Option<f64>,
    styled_seq: Option<u64>,
    /// Last styles of a document that nobody else keeps styles for.
    styles: Option<KeptStyles>,
}

/// Styles of a whole document with what they depend on.
struct KeptStyles {
    seq: u64,
    epoch: u64,
    viewport: (u32, u32),
    state: InteractionState,
    styles: Arc<StyleMap>,
}

impl DocAnimations {
    /// Return `true` after the first frame. Style changes start transitions from then on.
    pub(super) const fn is_live(&self) -> bool {
        self.time_ms.is_some()
    }

    pub(super) const fn time_ms(&self) -> Option<f64> {
        self.time_ms
    }

    pub(super) fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub(super) fn report(&mut self, news: AnimationNews) {
        self.news.push(news);
    }

    /// Return `true` when the style of `slot` is not only a result of its rules.
    fn is_animating(&self, slot: u32) -> bool {
        self.transitions.iter().any(|t| t.target.slot_index == slot)
            || self.keyframes.iter().any(|k| k.target.slot_index == slot)
            || self.effects.iter().any(|e| e.target.slot == slot)
            || self.before.knows(slot)
    }

    fn due_ms(&self) -> Option<f64> {
        self.transitions
            .iter()
            .filter_map(ActiveTransition::due_ms)
            .chain(self.keyframes.iter().filter_map(ActiveCssAnim::due_ms))
            .chain(self.script_due_ms)
            .chain((!self.news.is_empty()).then_some(0.0))
            .map(|due| due.max(FRAME_MS))
            .reduce(f64::min)
    }
}

static DOCUMENTS: LazyLock<Mutex<FxHashMap<usize, DocAnimations>>> =
    LazyLock::new(|| Mutex::new(FxHashMap::default()));

/// Return the number that names the record of `dom`.
pub fn animation_key(dom: &SlabDom) -> usize {
    dom.instance_id() as usize
}

/// Run `f` on the record of document `key`. `f` must not call this module again.
pub(super) fn with_animations<R>(key: usize, f: impl FnOnce(&mut DocAnimations) -> R) -> R {
    let mut documents = DOCUMENTS.lock().unwrap_or_else(PoisonError::into_inner);
    f(documents.entry(key).or_default())
}

/// Run `f` on the record of document `key`, if it has one. `f` must not call this module again.
pub(super) fn read_animations<R: Default>(key: usize, f: impl FnOnce(&DocAnimations) -> R) -> R {
    let documents = DOCUMENTS.lock().unwrap_or_else(PoisonError::into_inner);
    documents.get(&key).map(f).unwrap_or_default()
}

/// Remove the record of a document that no longer exists.
pub fn forget_animations(id: u64) {
    let mut documents = DOCUMENTS.lock().unwrap_or_else(PoisonError::into_inner);
    let old = documents.remove(&(id as usize));
    drop(documents);
    drop(old);
}

/// Return `true` when an animation, a transition, or a script gives `slot` its own style.
pub(super) fn has_own_animation(dom: &SlabDom, slot: u32) -> bool {
    read_animations(animation_key(dom), |doc| doc.is_animating(slot))
}

/// Keep the time of `dom` at zero until its style sheets are here, so that no element starts a
/// transition away from the default look.
pub fn block_animations(dom: &SlabDom, blocked: bool) {
    let key = animation_key(dom);
    if blocked || read_animations(key, |doc| doc.blocked) {
        with_animations(key, |doc| doc.blocked = blocked);
    }
}

/// Return the time of the last frame of `dom` in milliseconds.
pub fn frame_time_ms(dom: &SlabDom) -> Option<f64> {
    read_animations(animation_key(dom), DocAnimations::time_ms)
}

/// Return the milliseconds until an animation of `dom` needs a frame.
pub fn animations_due_ms(dom: &SlabDom) -> Option<u64> {
    read_animations(animation_key(dom), DocAnimations::due_ms).map(|due| due.ceil() as u64)
}

/// Record when a script animation of `dom` needs a frame.
pub fn set_script_animations_due(dom: &SlabDom, due_ms: Option<f64>) {
    let key = animation_key(dom);
    if due_ms.is_some() || read_animations(key, |doc| doc.script_due_ms.is_some()) {
        with_animations(key, |doc| doc.script_due_ms = due_ms);
    }
}

/// Return the styles of `dom`, which nobody else keeps, for a viewport of the size of `env`.
///
/// Nothing is computed again while the document stays the same. After a change, the old styles
/// tell which transitions start.
pub fn kept_document_styles(dom: &SlabDom, env: &MediaEnv) -> Arc<StyleMap> {
    let key = animation_key(dom);
    let (seq, epoch) = (dom.style_change_seq(), dom.mutation_epoch());
    let viewport = (env.viewport_width.to_bits(), env.viewport_height.to_bits());
    let state = dom.interaction_state();
    let (is_current, old) = read_animations(key, |doc| {
        doc.styles.as_ref().map_or((false, None), |kept| {
            let is_current = kept.seq == seq
                && kept.epoch == epoch
                && kept.viewport == viewport
                && kept.state == state;
            (is_current, Some(Arc::clone(&kept.styles)))
        })
    });
    if let Some(old) = old.as_ref().filter(|_| is_current) {
        return Arc::clone(old);
    }
    let _paint = PaintStylesGuard::enter();
    let styles = Arc::new(compute_styles_with_state_and_extra(
        dom,
        env,
        &[],
        &state,
        &[],
        old.as_deref(),
    ));
    let kept = KeptStyles {
        seq,
        epoch,
        viewport,
        state,
        styles: Arc::clone(&styles),
    };
    with_animations(key, |doc| doc.styles = Some(kept));
    styles
}

/// Return `true` when the styles of the live document `dom` changed since the last
/// [`finish_transition_pass`].
pub fn needs_transition_pass(dom: &SlabDom) -> bool {
    let seq = Some(dom.style_change_seq());
    read_animations(animation_key(dom), |doc| {
        doc.is_live() && doc.styled_seq != seq
    })
}

/// Record that the current styles of `dom` started their transitions and animations.
pub fn finish_transition_pass(dom: &SlabDom) {
    let seq = Some(dom.style_change_seq());
    with_animations(animation_key(dom), |doc| doc.styled_seq = seq);
}

/// Return `true` when the page has not looked for new transitions of document `key` yet.
pub(super) fn is_first_transition_pass(key: usize) -> bool {
    read_animations(key, |doc| doc.styled_seq.is_none())
}

/// Look again at the elements of `styles` that name a transition or an animation, because the
/// time of `dom` starts now.
pub fn mark_first_transition_pass(dom: &mut SlabDom, styles: &StyleMap) {
    if !is_first_transition_pass(animation_key(dom)) {
        return;
    }
    let is_moving = |style: &ComputedStyle| {
        !style.transitions.is_empty() || style.animation.as_deref().is_some_and(|a| a.has_name())
    };
    let slots: Vec<u32> = styles
        .iter()
        .filter(|(slot, style)| {
            is_moving(style)
                || styles.pseudo_before(*slot).is_some_and(is_moving)
                || styles.pseudo_after(*slot).is_some_and(is_moving)
        })
        .map(|(slot, _)| slot)
        .collect();
    for slot in slots {
        dom.mark_animated(slot);
    }
}

/// Show `target` as script animation `id` has it at a position between its keyframes.
///
/// `None` removes the effect of the animation. Returns `true` when the style changes.
pub fn set_script_effect(
    dom: &mut SlabDom,
    target: EffectTarget,
    id: u64,
    at: Option<(&Arc<ScriptKeyframes>, f64)>,
) -> bool {
    let key = animation_key(dom);
    let mut old_slot = None;
    let changed = with_animations(key, |doc| {
        let old = doc.effects.iter().position(|e| e.id == id);
        let Some((keyframes, progress)) = at else {
            old_slot = old.map(|i| doc.effects.remove(i).target.slot);
            return old.is_some();
        };
        let effect = ScriptEffect {
            id,
            target,
            keyframes: Arc::clone(keyframes),
            progress,
        };
        let Some(old) = old.and_then(|i| doc.effects.get_mut(i)) else {
            let at = doc.effects.partition_point(|e| e.id < id);
            doc.effects.insert(at, effect);
            return true;
        };
        if old.target == target
            && old.progress == progress
            && Arc::ptr_eq(&old.keyframes, keyframes)
        {
            return false;
        }
        old_slot = Some(old.target.slot);
        *old = effect;
        true
    });
    if changed {
        dom.mark_animated(target.slot);
        if let Some(slot) = old_slot.filter(|&slot| slot != target.slot) {
            dom.mark_animated(slot);
        }
    }
    changed
}

/// Return the script animations of `target` with their positions, the strongest last.
pub(super) fn script_effects_of(
    key: usize,
    target: EffectTarget,
) -> Vec<(Arc<ScriptKeyframes>, f64)> {
    read_animations(key, |doc| {
        doc.effects
            .iter()
            .filter(|e| e.target == target)
            .map(|e| (Arc::clone(&e.keyframes), e.progress))
            .collect()
    })
}

/// Move the animations of `dom` to a new frame and return the events of that frame.
///
/// Elements whose style changes with time get a new style. The first call starts the time.
pub fn run_animation_frame(dom: &mut SlabDom, time: FrameTime) -> Vec<AnimationNews> {
    let key = animation_key(dom);
    let (moved, news) = with_animations(key, |doc| {
        let Some(delta) = next_frame_delta(doc, time) else {
            return (Vec::new(), Vec::new());
        };
        let is_live = |slot: u32, generation: u32| {
            dom.get_checked(slot, generation).is_some() && dom.is_connected(slot)
        };
        let mut moved = Vec::new();
        let mut news = std::mem::take(&mut doc.news);
        doc.transitions.retain_mut(|t| {
            if t.finished || !is_live(t.target.slot_index, t.target.generation) {
                return false;
            }
            if t.advance(delta, &mut news) {
                moved.push(t.target.slot_index);
            }
            !t.finished
        });
        doc.keyframes.retain_mut(|k| {
            if !is_live(k.target.slot_index, k.target.generation) {
                return false;
            }
            if k.advance(delta, &mut news) {
                moved.push(k.target.slot_index);
            }
            true
        });
        doc.effects.retain(|e| {
            dom.get_checked(e.target.slot, e.target.generation)
                .is_some()
        });
        (moved, news)
    });
    for slot in moved {
        dom.mark_animated(slot);
    }
    news
}

/// Move the time of `doc` and return how far it moved.
fn next_frame_delta(doc: &mut DocAnimations, time: FrameTime) -> Option<f64> {
    let Some(old) = doc.time_ms else {
        if doc.blocked {
            // Styles without the style sheets are not the start of a transition.
            doc.before = TransitionCache::default();
        } else {
            doc.time_ms = Some(match time {
                FrameTime::Timeline(now) => now,
                FrameTime::Advance(_) => 0.0,
            });
        }
        return (!doc.blocked).then_some(0.0);
    };
    let delta = match time {
        FrameTime::Timeline(now) => now - old,
        FrameTime::Advance(ms) => ms,
    }
    .max(0.0);
    doc.time_ms = Some(match time {
        FrameTime::Timeline(now) => now,
        FrameTime::Advance(ms) => old + ms,
    });
    Some(delta)
}

/// Stop the animations of elements without a box, and start them again when the box is back.
pub fn follow_rendered_boxes(dom: &SlabDom, has_box: impl Fn(u32) -> bool) {
    let key = animation_key(dom);
    if !read_animations(key, |doc| {
        doc.is_live() && !(doc.transitions.is_empty() && doc.keyframes.is_empty())
    }) {
        return;
    }
    with_animations(key, |doc| {
        let mut news = Vec::new();
        doc.transitions.retain(|t| {
            let kept = t.property == "display" || has_box(t.target.slot_index);
            if !kept {
                news.push(t.news(AnimationNewsKind::TransitionCancel));
            }
            kept
        });
        for animation in &mut doc.keyframes {
            animation.set_hidden(!has_box(animation.target.slot_index), &mut news);
        }
        doc.news.append(&mut news);
    });
}
