//! Helper functions for emitting `LayoutBox` entries and computing overflow clips.

use crate::css::{ComputedStyle, Overflow, Position, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{BoxPaintEffects, HitLayer, LayoutBox, Rect};

use super::fc::Fragment;
use super::tree::{BoxKind, LayoutBoxNode};

pub(super) fn has_dom_ancestor_inert_or_disabled(dom: &SlabDom, mut slot_idx: u32) -> bool {
    let mut guard = 0usize;
    while guard < 256 {
        let Some(slot) = dom.get(slot_idx) else {
            return false;
        };
        if slot.attr("inert").is_some() || slot.attr("disabled").is_some() {
            return true;
        }
        if slot.parent == crate::dom::NO_NODE {
            return false;
        }
        slot_idx = slot.parent;
        guard += 1;
    }
    false
}

pub(super) fn has_dom_ancestor_top_layer(dom: &SlabDom, mut slot_idx: u32) -> bool {
    let mut guard = 0usize;
    while guard < 256 {
        let Some(slot) = dom.get(slot_idx) else {
            return false;
        };
        if crate::layout::taffy_style::is_open_dialog_slot(slot) || slot.attr("popover").is_some() {
            return true;
        }
        if slot.parent == crate::dom::NO_NODE {
            return false;
        }
        slot_idx = slot.parent;
        guard += 1;
    }
    false
}

pub(super) fn compute_overflow_clip(
    style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    width: f32,
    height: f32,
    parent_clip: Option<Rect>,
) -> Option<Rect> {
    let clips_x = style.overflow_x != Overflow::Visible;
    let clips_y = style.overflow_y != Overflow::Visible;
    if !clips_x && !clips_y {
        return parent_clip;
    }
    let unbound = 1.0e9_f32;
    let own = Rect {
        x: if clips_x { abs_x } else { -unbound },
        y: if clips_y { abs_y } else { -unbound },
        width: if clips_x {
            width.max(0.0)
        } else {
            2.0 * unbound
        },
        height: if clips_y {
            height.max(0.0)
        } else {
            2.0 * unbound
        },
    };
    match parent_clip {
        Some(prev) => prev.intersect(&own).or(Some(Rect {
            x: own.x,
            y: own.y,
            width: 0.0,
            height: 0.0,
        })),
        None => Some(own),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_layout_box(
    node: &LayoutBoxNode,
    slot_idx: u32,
    style: Option<&ComputedStyle>,
    frag: &Fragment,
    abs_x: f32,
    abs_y: f32,
    parent_slot: Option<u32>,
    offset_parent_slot: Option<u32>,
    clip_rect: Option<Rect>,
    paint_order: u32,
    layer: HitLayer,
    z_index: i32,
    inert_or_disabled: bool,
    is_sensitive: bool,
) -> Option<LayoutBox> {
    let default_style = ComputedStyle::default();
    let s = style.unwrap_or(&default_style);
    let mut effects = BoxPaintEffects::from_style(s);
    if !frag.inline_runs.is_empty() || !frag.inline_fragments.is_empty() {
        let eff = effects.get_or_insert_with(|| Box::new(BoxPaintEffects::default()));
        eff.inline_runs.clone_from(&frag.inline_runs);
        eff.inline_fragments.clone_from(&frag.inline_fragments);
    }
    Some(LayoutBox {
        slot_index: slot_idx,
        slot_generation: node.slot_generation,
        parent_slot,
        offset_parent_slot,
        bounds: Rect {
            x: abs_x,
            y: abs_y,
            width: frag.width,
            height: frag.height,
        },
        clip_rect,
        layer,
        z_index,
        paint_order,
        visible: s.visibility == Visibility::Visible,
        pointer_events_none: s.pointer_events_none,
        is_text: node.kind == BoxKind::Text,
        is_pseudo: node.pseudo.is_some(),
        inert_or_disabled,
        is_sensitive,
        is_sticky: s.position == Position::Sticky,
        is_fixed: s.position == Position::Fixed,
        background: s.background,
        color: s.color,
        border_color: s.border_color,
        border_width: s.border_width,
        border_radius: s.border_radius,
        font_size: s.font_size,
        opacity: s.opacity,
        effects,
    })
}
