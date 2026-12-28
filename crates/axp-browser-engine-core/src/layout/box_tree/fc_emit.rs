//! Helper functions for emitting `LayoutBox` entries and computing overflow clips.

use crate::css::{ComputedStyle, Overflow, Position, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{BoxPaintEffects, HitLayer, LayoutBox, Rect};

use super::block_fc::{BlockChildrenOutput, resolve_edges};
use super::cache::FragmentCache;
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::sizing::{MarginCollapse, advance_block_y};
use super::tree::{BoxId, BoxKind, BoxTree, LayoutBoxNode};

#[derive(Default)]
pub(super) struct BlockFlowState {
    pub(super) placed: Vec<PlacedChild>,
    pub(super) y: f32,
    pub(super) pending_margin: MarginCollapse,
    pub(super) seen_in_flow: bool,
    pub(super) first_collapsed_top: f32,
    pub(super) baseline: Option<f32>,
}

pub(super) fn select_target_flow<'a>(
    is_hidden: bool,
    flow: &'a mut BlockFlowState,
    hidden_flow: &'a mut Option<BlockFlowState>,
) -> &'a mut BlockFlowState {
    if is_hidden {
        hidden_flow.get_or_insert_with(BlockFlowState::default)
    } else {
        flow
    }
}

pub(super) fn finish_block_children(
    mut flow: BlockFlowState,
    hidden_flow: Option<BlockFlowState>,
    can_collapse_bottom: bool,
    is_fieldset: bool,
    first_legend_h: f32,
    border_top: f32,
) -> BlockChildrenOutput {
    if let Some(hidden) = hidden_flow {
        let offset_y = flow.y + flow.pending_margin.resolve();
        for mut pc in hidden.placed {
            pc.y += offset_y;
            flow.placed.push(pc);
        }
    }
    let trailing_collapsed = if can_collapse_bottom && flow.seen_in_flow {
        flow.pending_margin.resolve()
    } else {
        flow.y += flow.pending_margin.resolve();
        0.0
    };
    if is_fieldset && first_legend_h > 0.0 && border_top > 0.0 {
        let overlap = first_legend_h.min(border_top);
        for pc in &mut flow.placed {
            pc.y -= overlap;
        }
        flow.y = (flow.y - overlap).max(0.0);
    }
    BlockChildrenOutput {
        content_h: flow.y.max(0.0),
        children: flow.placed,
        inline_runs: Vec::new(),
        inline_fragments: Vec::new(),
        collapsed_top: flow.first_collapsed_top,
        collapsed_bottom: trailing_collapsed,
        baseline: flow.baseline,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reuse_tail_siblings(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    child_space: ConstraintSpace,
    content_y0: f32,
    rest_prev: &[PlacedChild],
    flow: &mut BlockFlowState,
    fc: &mut FragmentCache,
) {
    for prev_pc in rest_prev {
        let Some(node) = tree.get(prev_pc.box_id) else {
            continue;
        };
        let cedges = resolve_edges(tree.node_style(node, styles, default_style), child_space);
        let (y_pos, next_flow, next_pending, _) = advance_block_y(
            &mut flow.pending_margin,
            flow.y,
            flow.y,
            prev_pc.fragment.height,
            cedges,
            &prev_pc.fragment,
            false,
        );
        if flow.baseline.is_none() {
            flow.baseline = prev_pc.fragment.baseline.map(|b| content_y0 + y_pos + b);
        }
        flow.y = next_flow;
        flow.pending_margin = next_pending;
        flow.seen_in_flow = true;
        flow.placed.push(prev_pc.clone());
    }
    fc.record_cache_hits(rest_prev.len() as u64);
}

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

pub(super) fn closed_details_first_summary(
    tree: &super::tree::BoxTree,
    box_id: super::tree::BoxId,
    children: &[super::fc::PlacedChild],
) -> (bool, Option<super::tree::BoxId>) {
    let is_closed = tree.html_hint(box_id) == Some(super::tree::HtmlLayoutHint::ClosedDetails);
    let first_summary = is_closed
        .then(|| {
            children
                .iter()
                .find(|c| tree.html_hint(c.box_id) == Some(super::tree::HtmlLayoutHint::Summary))
                .map(|c| c.box_id)
        })
        .flatten();
    (is_closed, first_summary)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_frame_flags(
    parent_layer: HitLayer,
    parent_z: i32,
    parent_inert: bool,
    parent_sensitive: bool,
    dom_slot: Option<u32>,
    node_style: &ComputedStyle,
    dom: &SlabDom,
) -> (HitLayer, i32, bool, bool) {
    let dom_slot_ref = dom_slot.and_then(|s| dom.get(s));
    let is_top_layer = dom_slot_ref.is_some_and(|slot| {
        crate::layout::taffy_style::is_open_dialog_slot(slot) || slot.attr("popover").is_some()
    }) || dom_slot.is_some_and(|s| has_dom_ancestor_top_layer(dom, s));
    let node_layer = if is_top_layer {
        HitLayer::TopLayer
    } else {
        parent_layer
    };
    let creates_stacking =
        node_style.z_index.is_some() && (node_style.position != Position::Static || is_top_layer);
    let node_z = if is_top_layer {
        node_style.z_index.unwrap_or(0)
    } else if creates_stacking {
        node_style.z_index.unwrap_or(parent_z)
    } else {
        parent_z
    };
    let node_inert =
        parent_inert || dom_slot.is_some_and(|s| has_dom_ancestor_inert_or_disabled(dom, s));
    let node_sensitive = parent_sensitive
        || node_style.webkit_text_security
        || dom_slot_ref.is_some_and(crate::layout::taffy_style::is_sensitive_slot);
    (node_layer, node_z, node_inert, node_sensitive)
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

pub(super) struct BlockChildrenSetup {
    pub(super) content_x0: f32,
    pub(super) content_y0: f32,
    pub(super) saved_origin: Option<(f32, f32)>,
    pub(super) can_collapse_top: bool,
    pub(super) can_collapse_bottom: bool,
    pub(super) child_space: super::fc::ConstraintSpace,
    pub(super) is_center_tag: bool,
    pub(super) is_fieldset: bool,
    pub(super) is_closed_details: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn setup_block_children(
    tree: &BoxTree,
    box_id: BoxId,
    parent_is_bfc: bool,
    border: [f32; 4],
    padding: [f32; 4],
    content_w: f32,
    explicit_h: Option<f32>,
    space: super::fc::ConstraintSpace,
    floats: &mut super::fc::FloatSpace,
) -> BlockChildrenSetup {
    let content_x0 = border[3] + padding[3];
    let content_y0 = border[0] + padding[0];
    let saved_origin = (!parent_is_bfc).then(|| floats.push_origin(content_x0, content_y0));
    let can_collapse_top = !parent_is_bfc && border[0] == 0.0 && padding[0] == 0.0;
    let can_collapse_bottom =
        !parent_is_bfc && border[2] == 0.0 && padding[2] == 0.0 && explicit_h.is_none();
    let child_pct_h =
        explicit_h.or_else(|| (Some(box_id) == tree.root()).then_some(space.viewport.height));
    let child_space = space.for_child(content_w, child_pct_h);
    let hint = tree.html_hint(box_id);
    BlockChildrenSetup {
        content_x0,
        content_y0,
        saved_origin,
        can_collapse_top,
        can_collapse_bottom,
        child_space,
        is_center_tag: hint == Some(super::tree::HtmlLayoutHint::Center),
        is_fieldset: hint == Some(super::tree::HtmlLayoutHint::Fieldset),
        is_closed_details: hint == Some(super::tree::HtmlLayoutHint::ClosedDetails),
    }
}

pub(super) fn push_oof_if_needed(
    cnode: &LayoutBoxNode,
    cid: BoxId,
    static_x: f32,
    static_y: f32,
    deferred_oof: &mut Vec<super::positioned_fc::OutOfFlowEntry>,
) -> bool {
    let Some(pos) = cnode.out_of_flow else {
        return false;
    };
    deferred_oof.push(super::positioned_fc::OutOfFlowEntry {
        box_id: cid,
        position: pos,
        static_x,
        static_y,
    });
    true
}

pub(super) fn claim_first_summary(tree: &BoxTree, cid: BoxId, seen_summary: &mut bool) -> bool {
    let is_summary = tree.html_hint(cid) == Some(super::tree::HtmlLayoutHint::Summary);
    if !*seen_summary && is_summary {
        *seen_summary = true;
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_svg_children_if_needed(
    tree: &BoxTree,
    placed: &PlacedChild,
    dom: &crate::dom::SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    slot_idx: u32,
    abs_pos: (f32, f32),
    offset_parent: Option<u32>,
    clip_rect: Option<Rect>,
    flags: (HitLayer, i32, bool, bool),
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    if tree
        .replaced_meta(placed.box_id)
        .is_some_and(|m| m.kind == super::tree::ReplacedKind::Svg)
    {
        super::svg_shapes::emit_svg_for_frame(
            dom,
            styles,
            default_style,
            slot_idx,
            abs_pos.0,
            abs_pos.1,
            placed.fragment.width,
            placed.fragment.height,
            offset_parent,
            clip_rect,
            flags.0,
            flags.1,
            flags.2,
            flags.3,
            paint_order,
            boxes,
        );
    }
}
