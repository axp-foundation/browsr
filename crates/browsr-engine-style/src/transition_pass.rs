//! Step of the cascade that compares the old and the new style of an element, starts its
//! transitions, and applies its animations.

use std::cell::Cell;
use std::collections::VecDeque;

use super::anim_eval::{apply_keyframe_layer, apply_stops, in_full_cascade, read_only_transitions};
use super::anim_eval_props::extract_inline_anim_props;
use super::anim_eval_transitions::{
    TransitionTarget, apply_interpolated_transition, apply_matching_transitions, is_discrete_prop,
};
use super::anim_store::{
    EffectTarget, animation_key, frame_time_ms, has_own_animation, is_first_transition_pass,
    read_animations, script_effects_of, with_animations,
};
use super::custom_props::CustomPropScope;
use super::keyframes::{AnimationSpec, KeyframeMap, animation_elapsed_ms};
use super::pseudo_props::PseudoElementKind;
use super::running_keyframes::{KeyframeTime, keyframe_time, sync_keyframe_animations};
use super::running_transitions::{
    NextStyle, has_active_transition, matching_active_overrides, prune_stale_transitions,
    retire_transitions,
};
use super::style_map::FxHashMap;
use super::transitions::{TimingFunction, TransitionBehavior};
use super::types::{ComputedStyle, Display, InheritedFlags};
use crate::dom::{NodeSlot, SlabDom};
use crate::geom::Viewport;

/// Largest number of elements whose last style a document keeps for transitions.
const MAX_KEPT_STYLES: usize = 8192;

/// Style of an element at the last style change, without its animations.
#[derive(Clone)]
struct KeptStyle {
    generation: u32,
    style: ComputedStyle,
    custom_props: FxHashMap<String, String>,
    sizing_kws: FxHashMap<String, String>,
}

type KeptStyleKey = (u32, Option<PseudoElementKind>);

/// Last styles of the elements that can start a transition.
#[derive(Default)]
pub(super) struct TransitionCache {
    entries: FxHashMap<KeptStyleKey, KeptStyle>,
    order: VecDeque<KeptStyleKey>,
}

impl TransitionCache {
    /// Return `true` when the document keeps a style of `slot`.
    pub(super) fn knows(&self, slot: u32) -> bool {
        [
            None,
            Some(PseudoElementKind::Before),
            Some(PseudoElementKind::After),
        ]
        .iter()
        .any(|&pseudo| self.entries.contains_key(&(slot, pseudo)))
    }

    fn get(&self, key: KeptStyleKey, generation: u32) -> Option<KeptStyle> {
        let kept = self.entries.get(&key);
        kept.filter(|e| e.generation == generation).cloned()
    }

    fn keep(&mut self, key: KeptStyleKey, kept: KeptStyle) {
        if !self.entries.contains_key(&key) {
            while self.order.len() >= MAX_KEPT_STYLES {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
            }
            self.order.push_back(key);
        }
        self.entries.insert(key, kept);
    }
}

/// What a style pass knows about the style that an element had before.
#[derive(Clone, Copy)]
pub(super) enum StyleBefore<'a> {
    /// The pass looks at one element and has no older styles.
    Unknown,
    /// The element had no style.
    New,
    /// The element had this style, with the values of its animations at that time.
    Was(&'a ComputedStyle),
}

impl<'a> StyleBefore<'a> {
    /// Return what `style`, the entry of an element in the older styles, says.
    pub(super) fn of(style: Option<&'a ComputedStyle>) -> Self {
        style.map_or(Self::New, Self::Was)
    }
}

thread_local! {
    static PAINT_PASS: Cell<bool> = const { Cell::new(false) };
}

/// Marks the styles that the current scope computes as styles for painting.
///
/// A page that shows no frames has no time, so its transitions are over at once there.
pub struct PaintStylesGuard(bool);

impl PaintStylesGuard {
    /// Enter a paint-style resolution scope and return a guard that restores the prior state.
    pub fn enter() -> Self {
        Self(PAINT_PASS.with(|c| c.replace(true)))
    }
}

impl Drop for PaintStylesGuard {
    fn drop(&mut self) {
        PAINT_PASS.with(|c| c.set(self.0));
    }
}

/// Element or pseudo-element whose style a pass computes.
#[derive(Clone, Copy)]
pub(super) struct StyledBox<'a> {
    pub(super) dom: &'a SlabDom,
    pub(super) slot: &'a NodeSlot,
    pub(super) pseudo: Option<PseudoElementKind>,
}

impl StyledBox<'_> {
    fn target(&self) -> TransitionTarget {
        TransitionTarget {
            doc: animation_key(self.dom),
            slot_index: self.slot.slot_index,
            generation: self.slot.generation,
            pseudo: self.pseudo,
        }
    }

    fn is_live(&self) -> bool {
        frame_time_ms(self.dom).is_some()
    }

    /// Return `true` when a page without frames is painted.
    fn is_still_picture(&self) -> bool {
        PAINT_PASS.with(Cell::get) && !self.is_live()
    }
}

/// Compare `style` with the style that the box had before, start the transitions that `style`
/// asks for, and give `style` the current values of the running ones.
///
/// `starting` is the style from `@starting-style`. It counts as the style before when the box
/// is new or had `display: none`.
pub(super) fn apply_css_transitions(
    styled: StyledBox<'_>,
    style: &mut ComputedStyle,
    mut flags: InheritedFlags,
    starting: Option<&ComputedStyle>,
    before: StyleBefore<'_>,
) {
    let slot = styled.slot;
    if !slot.is_real_element() {
        return;
    }
    let target = styled.target();
    let (live, read_only) = (styled.is_live(), read_only_transitions());
    let (full, paints) = (in_full_cascade(), PAINT_PASS.with(Cell::get));
    // A script made this style current between two frames, so a transition can start from it.
    let is_read_change =
        live && !paints && (!full || styled.dom.is_newer_than_paint(slot.slot_index));
    if live
        && style.transitions.is_empty()
        && !is_read_change
        && !has_own_animation(styled.dom, slot.slot_index)
    {
        return;
    }
    let still = styled.is_still_picture();
    let key: KeptStyleKey = (slot.slot_index, styled.pseudo);
    let kept = read_animations(target.doc, |doc| doc.before.get(key, slot.generation));
    if !live && full && style.transitions.is_empty() && kept.is_none() && starting.is_none() {
        return;
    }
    let next = style.clone();
    let (custom, sizing) = if styled.pseudo.is_some() {
        (FxHashMap::default(), FxHashMap::default())
    } else {
        extract_inline_anim_props(slot)
    };
    let next_style = NextStyle {
        style: &next,
        custom: &custom,
        sizing: &sizing,
    };
    if !read_only && !still {
        prune_stale_transitions(target, &next);
    }
    show_running(style, &mut flags, target, &next_style, still);
    if read_only || still {
        return;
    }
    let before = match before {
        // Nobody saw the styles from before the first frame.
        StyleBefore::Was(_) if paints && is_first_transition_pass(target.doc) => {
            StyleBefore::Unknown
        }
        known => known,
    };
    let was_kept = kept.is_some();
    let with_next_attributes = |style: &ComputedStyle| KeptStyle {
        generation: slot.generation,
        style: style.clone(),
        custom_props: custom.clone(),
        sizing_kws: sizing.clone(),
    };
    let old = kept.or_else(|| match before {
        StyleBefore::Was(old) if live && !next.transitions.is_empty() => {
            Some(with_next_attributes(old))
        }
        _ => None,
    });
    // A look at one element cannot tell a new element from one that a page pass knows.
    let is_unknown = live && old.is_none() && matches!(before, StyleBefore::Unknown);
    let is_new = !is_unknown
        && next.display != Display::None
        && old
            .as_ref()
            .is_none_or(|old| old.style.display == Display::None);
    let from = starting
        .filter(|_| is_new)
        .map(with_next_attributes)
        .or(old);
    if let Some(from) = from.filter(|_| !next.transitions.is_empty()) {
        apply_matching_transitions(
            target,
            &from.style,
            &next,
            &from.custom_props,
            &custom,
            &from.sizing_kws,
            &sizing,
            style,
            flags,
        );
    }
    if live {
        retire_transitions(target, &next_style);
    }
    let keeps = if live {
        was_kept || is_read_change || !next.transitions.is_empty()
    } else {
        !full || (next.transitions.is_empty() && !has_active_transition(target))
    };
    if keeps {
        let kept = KeptStyle {
            generation: slot.generation,
            style: next,
            custom_props: custom,
            sizing_kws: sizing,
        };
        with_animations(target.doc, |doc| doc.before.keep(key, kept));
    }
}

/// Give `style` the current values of the running transitions of `target`.
fn show_running(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    target: TransitionTarget,
    next: &NextStyle<'_>,
    only_scrubbed: bool,
) {
    for ov in matching_active_overrides(target, next, only_scrubbed) {
        if ov.behavior == TransitionBehavior::AllowDiscrete || !is_discrete_prop(&ov.property) {
            apply_interpolated_transition(
                style,
                flags,
                &ov.property,
                &ov.from_val,
                &ov.to_val,
                ov.eased,
                ov.allow_keywords,
            );
        }
    }
}

/// Record that the pseudo-elements of `slot` have no box, because their element has none.
pub(super) fn mark_pseudo_styles_hidden(dom: &SlabDom, slot: &NodeSlot) {
    let doc = animation_key(dom);
    if !read_animations(doc, |doc| doc.before.knows(slot.slot_index)) {
        return;
    }
    with_animations(doc, |doc| {
        for kind in [PseudoElementKind::Before, PseudoElementKind::After] {
            if let Some(kept) = doc.before.entries.get_mut(&(slot.slot_index, Some(kind))) {
                kept.style.display = Display::None;
            }
        }
    });
}

/// Rules and variables that the keyframes of a box use.
#[derive(Clone, Copy)]
pub(super) struct KeyframeSource<'a> {
    pub(super) keyframes: &'a KeyframeMap,
    pub(super) props: Option<&'a CustomPropScope>,
    pub(super) viewport: Viewport,
    /// Parent and default styles, for `inherit`, `revert`, and other keywords.
    pub(super) parent: &'a ComputedStyle,
    pub(super) ua: &'a ComputedStyle,
}

/// Give `style` the current values of the `@keyframes` and script animations of the box.
///
/// `is_important` names the properties that an `!important` declaration sets. Animations do not
/// change those. Returns `true` when an animation applied.
pub(super) fn apply_animations(
    styled: StyledBox<'_>,
    style: &mut ComputedStyle,
    source: KeyframeSource<'_>,
    is_important: &dyn Fn(&str) -> bool,
) -> bool {
    let mut applied = false;
    let target = styled.target();
    let (live, still) = (styled.is_live(), styled.is_still_picture());
    if live && !read_only_transitions() && styled.slot.is_real_element() {
        let spec = style
            .animation
            .as_deref()
            .filter(|_| style.display != Display::None);
        sync_keyframe_animations(target, spec, Some(source.keyframes));
    }
    let layers = style
        .animation
        .as_deref()
        .filter(|spec| spec.has_name())
        .map(AnimationSpec::layers)
        .unwrap_or_default();
    for layer in &layers {
        let Some(name) = layer.name.as_deref() else {
            continue;
        };
        let elapsed = match keyframe_time(target, name, still) {
            KeyframeTime::Idle => continue,
            KeyframeTime::At(ms) => Some(ms),
            KeyframeTime::Unknown if live => Some(0.0),
            KeyframeTime::Unknown => animation_elapsed_ms(),
        };
        applied |= apply_keyframe_layer(style, layer, source, elapsed, is_important);
    }
    let effect_target = EffectTarget {
        slot: target.slot_index,
        generation: target.generation,
        pseudo: target.pseudo,
    };
    for (keyframes, progress) in script_effects_of(target.doc, effect_target) {
        apply_stops(
            style,
            &keyframes.stops,
            progress,
            TimingFunction::Linear,
            source,
            is_important,
        );
        applied = true;
    }
    applied
}
