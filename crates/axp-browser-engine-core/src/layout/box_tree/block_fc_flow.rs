//! Block child flow state, margin collapsing, float placement, and in-flow child layout.

use std::sync::Arc;

use crate::css::{ComputedStyle, Length, Position, StyleMap};

use super::block_fc::{BlockChildrenOutput, FontContext, layout_block_box_inner_cached};
use super::cache::FragmentCache;
use super::fc::{ConstraintSpace, FloatSpace, Fragment, PlacedChild};
use super::margin_collapse::{MarginCollapse, advance_block_y};
use super::memo::LayoutMemo;
use super::positioned_fc::{
    OutOfFlowEntry, apply_relative_offset, is_abs_containing_block, is_fixed_containing_block,
    layout_out_of_flow_box, padding_box_rect, shift_oof_entries,
};
use super::sizing::{
    BoxEdgesResolved, compute_auto_margin_x, resolve_float_side, stretch_height_border_box,
    style_calc_size_raw,
};
use super::tree::{BoxId, BoxTree};

#[allow(clippy::too_many_arguments)]
pub(super) fn flush_deferred_oof(
    tree: &BoxTree,
    frag: &mut Fragment,
    local_oof: Vec<OutOfFlowEntry>,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) {
    let (is_abs_cb, is_fixed_cb) = (
        is_abs_containing_block(style),
        is_fixed_containing_block(style),
    );
    if (!is_abs_cb && !is_fixed_cb) || local_oof.is_empty() {
        parent_oof.extend(local_oof);
        return;
    }
    let (cb_x, cb_y, cb_w, cb_h) = padding_box_rect(frag.width, frag.height, edges);
    for entry in local_oof {
        let captured = if entry.position == Position::Fixed {
            is_fixed_cb
        } else {
            is_abs_cb
        };
        if !captured {
            parent_oof.push(entry);
        } else {
            let mut nested_oof = Vec::new();
            let placed = layout_out_of_flow_box(
                tree,
                entry,
                cb_x,
                cb_y,
                cb_w,
                cb_h,
                styles,
                space,
                fonts,
                &mut nested_oof,
                memo,
            );
            parent_oof.extend(nested_oof);
            frag.overflow_width = frag
                .overflow_width
                .max(placed.x + placed.fragment.overflow_width.max(placed.fragment.width));
            frag.overflow_height = frag
                .overflow_height
                .max(placed.y + placed.fragment.overflow_height.max(placed.fragment.height));
            frag.children.push(placed);
        }
    }
}

#[derive(Default)]
pub(super) struct BlockFlowState {
    pub(super) placed: Vec<PlacedChild>,
    pub(super) y: f32,
    pub(super) pending_margin: MarginCollapse,
    pub(super) seen_in_flow: bool,
    pub(super) top_collapse_closed: bool,
    pub(super) first_collapsed_top: f32,
    pub(super) baseline: Option<f32>,
    pub(super) last_baseline: Option<f32>,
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
        last_baseline: flow.last_baseline,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_single_block_child(
    tree: &BoxTree,
    cnode: &super::tree::LayoutBoxNode,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    content_w: f32,
    explicit_h: Option<f32>,
    is_rtl: bool,
    is_hidden_details_child: bool,
    s: &super::fc_emit::BlockChildrenSetup,
    default_style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<OutOfFlowEntry>,
    mut cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
    target_flow: &mut BlockFlowState,
    checked_legend: &mut bool,
    first_legend_h: &mut f32,
    prev_parent: Option<&Fragment>,
    trailing_ids: &[BoxId],
) -> bool {
    if let Some(side) = resolve_float_side(cnode.float, is_rtl) {
        super::fc_emit::place_block_float_child(
            tree,
            cid,
            cstyle,
            cedges,
            side,
            content_w,
            explicit_h,
            s,
            is_rtl,
            styles,
            space,
            floats,
            fonts,
            deferred_oof,
            memo,
            target_flow,
        );
        return false;
    }
    let is_first_legend =
        super::fc_emit::claim_first_legend(tree, s.is_fieldset, cid, checked_legend);
    let placed_idx = target_flow.placed.len();
    let oof_before = deferred_oof.len();
    let was_dirty = cache.as_deref().is_some_and(|fc| fc.is_dirty(cid));
    place_in_flow_child(
        tree,
        cid,
        cstyle,
        cedges,
        content_w,
        s,
        is_rtl,
        is_hidden_details_child,
        styles,
        floats,
        fonts,
        deferred_oof,
        cache.as_deref_mut(),
        memo,
        target_flow,
    );
    if is_first_legend && let Some(pc) = target_flow.placed.last() {
        *first_legend_h = pc.fragment.height;
    }
    was_dirty
        && !is_hidden_details_child
        && !s.is_fieldset
        && !s.is_closed_details
        && floats.is_empty()
        && deferred_oof.len() == oof_before
        && try_reuse_tail_after_dirty(
            tree,
            styles,
            default_style,
            s.child_space,
            s.content_y0,
            prev_parent,
            placed_idx,
            cid,
            trailing_ids,
            target_flow,
            cache,
        )
}

fn resolve_in_flow_stretch_known(
    s: &super::fc_emit::BlockChildrenSetup,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    can_collapse_top: bool,
    can_collapse_bottom: bool,
) -> Option<(Option<f32>, Option<f32>)> {
    super::fc_emit::vertical_justify_self_stretch(s, cstyle, cedges).or_else(|| {
        if cstyle.height == Length::Auto
            && cstyle.intrinsic_size_for(3) == ComputedStyle::INTRINSIC_STRETCH
            && style_calc_size_raw(cstyle, false).is_none()
        {
            s.child_space.pct_base_height.map(|bh| {
                let h = stretch_height_border_box(
                    bh,
                    cstyle,
                    cedges,
                    can_collapse_top,
                    can_collapse_bottom,
                );
                (None, Some(h))
            })
        } else {
            None
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn place_in_flow_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    content_w: f32,
    s: &super::fc_emit::BlockChildrenSetup,
    is_rtl: bool,
    is_hidden_details_child: bool,
    styles: &StyleMap,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<OutOfFlowEntry>,
    mut cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
    flow: &mut BlockFlowState,
) {
    let (content_x0, content_y0, child_space) = (s.content_x0, s.content_y0, s.child_space);
    let can_collapse_top =
        s.can_collapse_top && !is_hidden_details_child && !flow.top_collapse_closed;
    let can_collapse_bottom = s.can_collapse_stretch_bottom && !is_hidden_details_child;
    let cleared_y = floats.clear_y(cstyle.clear, flow.y, is_rtl);
    let est_y = if can_collapse_top {
        cleared_y
    } else if cleared_y > flow.y {
        cleared_y + cedges.margin[0]
    } else {
        let mut m = flow.pending_margin;
        m.push(cedges.margin[0]);
        flow.y + m.resolve()
    };
    let prev_origin = tree
        .get(cid)
        .is_some_and(|n| !n.is_bfc)
        .then(|| floats.push_origin(cedges.margin[3], est_y));
    let stretch_known =
        resolve_in_flow_stretch_known(s, cstyle, cedges, can_collapse_top, can_collapse_bottom);
    let mut child_oof = Vec::new();
    let frag = if stretch_known.is_none()
        && floats.is_empty()
        && let Some(fc) = cache.as_deref_mut()
        && let Some(cached_arc) = fc.get_if_clean(cid, child_space, None, false)
    {
        cached_arc
    } else {
        Arc::new(layout_block_box_inner_cached(
            tree,
            cid,
            styles,
            child_space,
            floats,
            fonts,
            stretch_known,
            false,
            &mut child_oof,
            cache,
            memo,
        ))
    };
    if let Some(prev) = prev_origin {
        floats.pop_origin(prev);
    }
    let (y_pos, next_flow, next_pending, top_collapse, closes_top) = advance_block_y(
        &mut flow.pending_margin,
        flow.y,
        cleared_y,
        frag.height,
        cedges,
        &frag,
        can_collapse_top,
    );
    if let Some(tc) = top_collapse {
        flow.first_collapsed_top = tc;
    }
    flow.y = next_flow;
    flow.pending_margin = next_pending;
    flow.seen_in_flow = true;
    if closes_top {
        flow.top_collapse_closed = true;
    }
    let (band_l, band_w) = child_band_bounds(tree, cid, floats, y_pos, frag.height, content_w);
    let margin_x = child_margin_x(band_l, band_w, frag.width, s.is_center_tag, cstyle, cedges);
    let align_dy = super::fc_emit::vertical_justify_self_offset(s, cstyle, cedges, frag.height);
    let (child_x, child_y) = (content_x0 + margin_x, content_y0 + y_pos + align_dy);
    let bl_off = if s.is_vertical { child_x } else { child_y };
    if flow.baseline.is_none() {
        flow.baseline = frag.baseline.map(|b| bl_off + b);
    }
    if let Some(lb) = frag.last_baseline.or(frag.baseline) {
        flow.last_baseline = Some(bl_off + lb);
    }
    let mut pc = PlacedChild {
        box_id: cid,
        x: child_x,
        y: child_y,
        fragment: frag,
    };
    apply_relative_offset(&mut pc, cstyle, child_space);
    shift_oof_entries(&mut child_oof, pc.x, pc.y);
    deferred_oof.extend(child_oof);
    flow.placed.push(pc);
}

fn child_band_bounds(
    tree: &BoxTree,
    cid: BoxId,
    floats: &FloatSpace,
    y_pos: f32,
    height: f32,
    content_w: f32,
) -> (f32, f32) {
    if tree.get(cid).is_some_and(|n| n.is_bfc) && !floats.is_empty() {
        let (l, r) = floats.band_edges(y_pos, height.max(1.0), content_w);
        (l, (r - l).max(0.0))
    } else {
        (0.0, content_w)
    }
}

fn child_margin_x(
    band_l: f32,
    band_w: f32,
    width: f32,
    is_center_tag: bool,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
) -> f32 {
    if is_center_tag && !cstyle.margin_auto.left && !cstyle.margin_auto.right {
        let remaining = (band_w - width - cedges.h_margin()).max(0.0);
        band_l + cedges.margin[3] + remaining * 0.5
    } else {
        band_l + compute_auto_margin_x(band_w, width, cstyle, cedges)
    }
}

#[allow(clippy::too_many_arguments)]
fn try_reuse_tail_after_dirty(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    child_space: ConstraintSpace,
    content_y0: f32,
    prev_parent: Option<&Fragment>,
    placed_idx: usize,
    cid: BoxId,
    trailing_ids: &[BoxId],
    target_flow: &mut BlockFlowState,
    cache: Option<&mut FragmentCache>,
) -> bool {
    if !target_flow.top_collapse_closed {
        return false;
    }
    let (Some(prev_frag), Some(new_pc), Some(fc)) = (prev_parent, target_flow.placed.last(), cache)
    else {
        return false;
    };
    let Some(rest_prev) = super::cache::reusable_tail_after_dirty_child(
        tree,
        fc,
        prev_frag,
        placed_idx,
        cid,
        new_pc,
        trailing_ids,
        child_space,
    ) else {
        return false;
    };
    super::fc_emit::reuse_tail_siblings(
        tree,
        styles,
        default_style,
        child_space,
        content_y0,
        rest_prev,
        target_flow,
        fc,
    );
    true
}
