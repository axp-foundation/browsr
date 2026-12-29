//! Styles that depend on the focus and the mouse of the user.

use crate::dom::{NodeSlot, SlabDom};

use super::at_rules::MediaEnv;
use super::border_props::{Outline, OutlineStyle};
use super::rule_index::get_or_compile_ruleset;
use super::selector_match::is_focus_visible;
use super::types::{Color, InteractionState};

/// Outline that a focused element gets from the browser.
const FOCUS_RING: Outline = Outline {
    width: 1.0,
    style: OutlineStyle::Auto,
    color: Some(FOCUS_RING_COLOR),
    offset: 0.0,
};

/// Color of a focus ring without a color of the page.
pub(crate) const FOCUS_RING_COLOR: Color = Color {
    r: 0x10,
    g: 0x10,
    b: 0x10,
    a: 0xFF,
};

/// Return the outline that the browser gives to `slot`: a ring when it shows its focus.
pub(super) fn default_outline(
    dom: &SlabDom,
    slot: &NodeSlot,
    state: &InteractionState,
) -> Option<Outline> {
    is_focus_visible(dom, slot, state).then_some(FOCUS_RING)
}

/// Return whether the browser gives `slot` a look that depends on more than its tag.
pub(super) fn has_own_default_look(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    state: &InteractionState,
) -> bool {
    tag.eq_ignore_ascii_case("dialog")
        || slot.attr("popover").is_some()
        || state.focused_slot == Some(slot.slot_index)
        || dom.top_layer_place(slot.slot_index).is_some()
}

/// Prepare styles made for the state `old` for the state `new`.
///
/// Return whether every element needs new styles. Else add the elements that do to `roots`.
pub(crate) fn needs_full_restyle(
    dom: &SlabDom,
    env: &MediaEnv,
    extra_css: &[&str],
    old: &InteractionState,
    new: &InteractionState,
    roots: &mut Vec<u32>,
) -> bool {
    if old == new {
        return false;
    }
    if get_or_compile_ruleset(dom, env, extra_css)
        .rule_set
        .invalidation
        .has_user_pseudo
    {
        return true;
    }
    for slot in [old.focused_slot, new.focused_slot].into_iter().flatten() {
        if dom.get(slot).is_some() && !roots.contains(&slot) {
            roots.push(slot);
        }
    }
    false
}
