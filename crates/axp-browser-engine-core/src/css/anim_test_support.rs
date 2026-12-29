//! Helpers for tests that run one step of the animation code without a cascade.

use super::keyframes::{AnimationSpec, KeyframeMap, animation_elapsed_ms};
use super::running_key::{RunningAnimation, RunningChange, running_animations};
use super::running_transitions::{
    NextStyle, TransitionOverride, TransitionTarget, matching_active_overrides,
};
use super::style_map::FxHashMap;
use super::transition_pass::{KeyframeSource, StyleBefore, StyledBox, apply_css_transitions};
use super::types::{ComputedStyle, InheritedFlags};
use crate::dom::{NodeSlot, SlabDom};
use crate::layout::Viewport;

/// Run `with` with a source of `keyframes` whose element is a child of `parent`.
pub(super) fn with_source<T>(
    keyframes: &KeyframeMap,
    parent: &ComputedStyle,
    with: impl FnOnce(KeyframeSource<'_>) -> T,
) -> T {
    with(KeyframeSource {
        keyframes,
        props: None,
        viewport: Viewport::default(),
        parent,
        ua: &ComputedStyle::default(),
    })
}

/// Give `style` the values of its `@keyframes` animations at `elapsed_ms`.
pub(super) fn apply_active_keyframes(
    style: &mut ComputedStyle,
    keyframes: &KeyframeMap,
    elapsed_ms: Option<f64>,
) {
    let elapsed = elapsed_ms.or_else(animation_elapsed_ms);
    let layers = style.animation.as_deref().map(AnimationSpec::layers);
    with_source(keyframes, &ComputedStyle::default(), |source| {
        for layer in layers.unwrap_or_default() {
            super::anim_eval::apply_keyframe_layer(style, &layer, source, elapsed, &|_| false);
        }
    });
}

/// Give the element at `slot` its new `style`, as a style pass does.
pub(super) fn set_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &mut ComputedStyle,
    flags: InheritedFlags,
) {
    let styled = StyledBox {
        dom,
        slot,
        pseudo: None,
    };
    apply_css_transitions(styled, style, flags, None, StyleBefore::New);
}

/// Return the running transitions that end at the values of `next`.
pub(super) fn overrides_for(
    target: TransitionTarget,
    next: &ComputedStyle,
) -> Vec<TransitionOverride> {
    let empty = FxHashMap::default();
    let next = NextStyle {
        style: next,
        custom: &empty,
        sizing: &empty,
    };
    matching_active_overrides(target, &next, false)
}

/// Return the running animation `name` of `target`.
pub(super) fn running(target: TransitionTarget, name: &str) -> Option<RunningAnimation> {
    running_animations(target.doc).into_iter().find(|r| {
        r.name == name
            && (r.slot_index, r.generation) == (target.slot_index, target.generation)
            && r.pseudo == target.pseudo
    })
}

/// Apply `change` to the running animation `name` of `target`.
pub(super) fn change(target: TransitionTarget, name: &str, change: RunningChange) {
    running(target, name)
        .expect("a running animation")
        .change(change);
}
