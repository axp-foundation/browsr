//! Block Formatting Context (BFC) layout: margin collapsing, `margin: auto`, floats, and sizing.

use std::sync::Arc;

use crate::css::{ComputedStyle, Length, Position, StyleMap};
use crate::text_shaping::TextDirection;

use super::cache::FragmentCache;
use super::fc::{ConstraintSpace, FloatSpace, Fragment, PlacedChild};
use super::flex_grid_fc::{FlexGridContainerSize, layout_flex_grid_box};
use super::inline_fc::layout_inline_box_with_memo;
use super::memo::LayoutMemo;
use super::multicol_fc::layout_multicol_box;
use super::positioned_fc::{
    OutOfFlowEntry, apply_relative_offset, is_abs_containing_block, layout_out_of_flow_box,
    padding_box_rect, shift_oof_entries,
};
use super::replaced_fc::apply_aspect_ratio_to_block;
pub use super::sizing::FontContext;
pub(super) use super::sizing::{BoxEdgesResolved, resolve_edges};
use super::sizing::{
    MarginCollapse, advance_block_y, compute_auto_margin_x, resolve_content_width,
    resolve_explicit_height, resolve_float_side, stretch_height_border_box, style_calc_size_raw,
};
use super::table_fc::layout_table_box;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext};

/// Lay out the entire [`BoxTree`] starting at its root box within `space`.
#[must_use]
pub fn layout_box_tree(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
) -> Option<PlacedChild> {
    layout_box_tree_impl(tree, styles, space, FontContext::default(), None)
}

/// Lay out the entire [`BoxTree`] starting at its root box using `fonts`.
#[must_use]
pub fn layout_box_tree_with_fonts(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> Option<PlacedChild> {
    layout_box_tree_impl(tree, styles, space, fonts, None)
}

pub(super) fn layout_box_tree_impl(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    cache: Option<&mut FragmentCache>,
) -> Option<PlacedChild> {
    let root_id = tree.root()?;
    let (mut floats, mut deferred_oof, mut memo) =
        (FloatSpace::new(), Vec::new(), LayoutMemo::new());
    let mut fragment = layout_block_box_inner_cached(
        tree,
        root_id,
        styles,
        space,
        &mut floats,
        fonts,
        None,
        false,
        &mut deferred_oof,
        cache,
        &mut memo,
    );
    let (vp_w, vp_h) = (space.viewport.width, space.viewport.height);
    let mut i = 0;
    while i < deferred_oof.len() {
        let entry = deferred_oof[i];
        i += 1;
        let (cb_ox, cb_oy) = if entry.position == Position::Fixed {
            (space.viewport.scroll_x, space.viewport.scroll_y)
        } else {
            (0.0, 0.0)
        };
        let mut nested_oof = Vec::new();
        let placed = layout_out_of_flow_box(
            tree,
            entry,
            cb_ox,
            cb_oy,
            vp_w,
            vp_h,
            styles,
            space,
            fonts,
            &mut nested_oof,
            &mut memo,
        );
        deferred_oof.extend(nested_oof);
        fragment.overflow_width = fragment
            .overflow_width
            .max(placed.x + placed.fragment.overflow_width.max(placed.fragment.width));
        fragment.overflow_height = fragment
            .overflow_height
            .max(placed.y + placed.fragment.overflow_height.max(placed.fragment.height));
        fragment.children.push(placed);
    }
    Some(PlacedChild {
        box_id: root_id,
        x: 0.0,
        y: 0.0,
        fragment: Arc::new(fragment),
    })
}

/// Lay out a single box in a Block Formatting Context (or dispatch to inline/flex/grid/table/multicol/replaced).
#[must_use]
pub fn layout_block_box(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
) -> Fragment {
    let mut ignored_oof = Vec::new();
    let mut memo = LayoutMemo::new();
    layout_block_box_inner_cached(
        tree,
        box_id,
        styles,
        space,
        parent_floats,
        fonts,
        None,
        false,
        &mut ignored_oof,
        None,
        &mut memo,
    )
}

/// Lay out a single box reusing clean entries from `cache`.
#[must_use]
pub fn layout_block_box_cached(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    cache: &mut FragmentCache,
) -> Fragment {
    cache.ensure_capacity(tree.len());
    let mut ignored_oof = Vec::new();
    let mut memo = LayoutMemo::new();
    layout_block_box_inner_cached(
        tree,
        box_id,
        styles,
        space,
        parent_floats,
        fonts,
        None,
        false,
        &mut ignored_oof,
        Some(cache),
        &mut memo,
    )
}

/// Lay out a single box sharing the active per-pass [`LayoutMemo`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_block_box_with_memo(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> Fragment {
    layout_block_box_inner_cached(
        tree,
        box_id,
        styles,
        space,
        parent_floats,
        fonts,
        None,
        false,
        parent_oof,
        None,
        memo,
    )
}

/// Lay out a single box with an optional parent-resolved border-box `(width, height)`.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_block_box_with_known_size(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    compute_size_only: bool,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    layout_block_box_inner_cached(
        tree,
        box_id,
        styles,
        space,
        parent_floats,
        fonts,
        known_size,
        compute_size_only,
        parent_oof,
        cache,
        memo,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_block_dimensions(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    memo: &mut LayoutMemo,
) -> (f32, bool, Option<f32>, f32) {
    let (raw_content_w, is_auto_w) = if let Some((Some(kw), _)) = known_size {
        ((kw - edges.h_bp()).max(0.0), false)
    } else {
        resolve_content_width(tree, box_id, style, edges, styles, space, fonts, memo)
    };
    let raw_explicit_h = match known_size {
        Some((_, Some(kh))) => Some((kh - edges.v_bp()).max(0.0)),
        _ if style_calc_size_raw(style, false).is_some() => None,
        _ => resolve_explicit_height(style, edges, space),
    };
    let (content_w, explicit_h) =
        apply_aspect_ratio_to_block(raw_content_w, is_auto_w, raw_explicit_h, style, edges);
    (content_w, is_auto_w, explicit_h, content_w + edges.h_bp())
}

/// Internal recursive box layout with optional incremental [`FragmentCache`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_block_box_inner_cached(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    compute_size_only: bool,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    mut cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let Some(node) = tree.get(box_id) else {
        return Fragment::default();
    };
    if let Some(fc) = cache.as_deref_mut()
        && let Some(cached) = fc.get_if_clean(box_id, space, known_size, !parent_floats.is_empty())
    {
        return (*cached).clone();
    }
    if let Some(fc) = cache.as_deref_mut() {
        fc.record_relayout();
    }
    let default_style = ComputedStyle::default();
    let style = tree.node_style(node, styles, &default_style);
    let edges = resolve_edges(style, space);
    let oof_before = parent_oof.len();
    if node.formatting_context == FormattingContext::Replaced || node.kind == BoxKind::Replaced {
        return super::replaced_fc::layout_replaced_with_oof(
            tree,
            box_id,
            style,
            edges,
            styles,
            space,
            fonts,
            known_size,
            compute_size_only,
            parent_floats,
            parent_oof,
            oof_before,
            cache,
            memo,
        );
    }
    let (content_w, is_auto_w, explicit_h, border_box_w) = resolve_block_dimensions(
        tree, box_id, style, edges, styles, space, fonts, known_size, memo,
    );
    let mut local_oof = Vec::new();
    let (mut frag, grid_info) = dispatch_container_layout(
        tree,
        box_id,
        node.formatting_context,
        node.is_bfc,
        style,
        edges,
        content_w,
        border_box_w,
        is_auto_w,
        explicit_h,
        styles,
        space,
        parent_floats,
        fonts,
        known_size,
        compute_size_only,
        &mut local_oof,
        cache.as_deref_mut(),
        memo,
    );

    if !compute_size_only {
        super::grid_abspos::flush_deferred_oof(
            tree,
            &mut frag,
            local_oof,
            grid_info.as_ref(),
            style,
            edges,
            styles,
            space,
            fonts,
            parent_oof,
            memo,
        );
    }
    if !compute_size_only
        && parent_oof.len() == oof_before
        && parent_floats.is_empty()
        && let Some(fc) = cache
    {
        let _ = fc.store(box_id, space, known_size, frag.clone());
    }
    frag
}

#[allow(clippy::too_many_arguments)]
fn dispatch_container_layout(
    tree: &BoxTree,
    box_id: BoxId,
    fc: FormattingContext,
    is_bfc: bool,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    border_box_w: f32,
    is_auto_w: bool,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    compute_size_only: bool,
    local_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> (Fragment, Option<taffy::DetailedGridInfo>) {
    match fc {
        FormattingContext::Flex | FormattingContext::Grid => layout_flex_grid_box(
            tree,
            box_id,
            styles,
            space,
            fonts,
            FlexGridContainerSize {
                border_box_w,
                is_auto_w,
                explicit_h,
                edges,
                known_size,
            },
            compute_size_only,
            local_oof,
            cache,
            memo,
        ),
        FormattingContext::Table => (
            layout_table_box(
                tree, box_id, style, edges, content_w, is_auto_w, explicit_h, styles, space, fonts,
                memo,
            ),
            None,
        ),
        FormattingContext::Columns => (
            layout_multicol_box(
                tree, box_id, style, edges, content_w, explicit_h, styles, space, fonts, memo,
            ),
            None,
        ),
        _ => (
            layout_bfc_or_inline_fragment(
                tree,
                box_id,
                style,
                edges,
                is_bfc,
                fc,
                content_w,
                border_box_w,
                is_auto_w,
                explicit_h,
                styles,
                space,
                parent_floats,
                fonts,
                local_oof,
                cache,
                memo,
            ),
            None,
        ),
    }
}

pub(super) struct BlockChildrenOutput {
    pub(super) content_h: f32,
    pub(super) children: Vec<PlacedChild>,
    pub(super) inline_runs: Vec<crate::layout::tree::InlineRun>,
    pub(super) inline_fragments: Vec<crate::layout::tree::InlineElementFragment>,
    pub(super) collapsed_top: f32,
    pub(super) collapsed_bottom: f32,
    pub(super) baseline: Option<f32>,
}

#[allow(clippy::too_many_arguments)]
fn layout_inline_children(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    is_effective_bfc: bool,
    content_w: f32,
    border_box_w: &mut f32,
    is_auto_w: bool,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    local_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> BlockChildrenOutput {
    let (content_x0, content_y0) = (
        edges.border[3] + edges.padding[3],
        edges.border[0] + edges.padding[0],
    );
    let saved_origin = (!is_effective_bfc && (content_x0 != 0.0 || content_y0 != 0.0))
        .then(|| floats.push_origin(content_x0, content_y0));
    let inline_space = space.for_child(content_w, explicit_h);
    let oof_start = local_oof.len();
    let mut f = layout_inline_box_with_memo(
        tree,
        box_id,
        styles,
        inline_space,
        floats,
        fonts,
        local_oof,
        memo,
    );
    if style.writing_mode.is_vertical() && is_auto_w {
        *border_box_w = f.width + edges.h_bp();
    }
    if let Some(prev) = saved_origin {
        floats.pop_origin(prev);
    }
    if content_x0 != 0.0 || content_y0 != 0.0 {
        shift_oof_entries(&mut local_oof[oof_start..], content_x0, content_y0);
        for run in &mut f.inline_runs {
            run.x += content_x0;
            run.y += content_y0;
        }
        for frag in &mut f.inline_fragments {
            frag.rect.x += content_x0;
            frag.rect.y += content_y0;
        }
        for child in &mut f.children {
            child.x += content_x0;
            child.y += content_y0;
        }
    }
    BlockChildrenOutput {
        content_h: f.height,
        children: f.children,
        inline_runs: f.inline_runs,
        inline_fragments: f.inline_fragments,
        collapsed_top: 0.0,
        collapsed_bottom: 0.0,
        baseline: f.baseline.map(|b| content_y0 + b),
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_bfc_or_inline_fragment(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    is_bfc: bool,
    fc: FormattingContext,
    content_w: f32,
    mut border_box_w: f32,
    is_auto_w: bool,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    local_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let has_align_content = super::fc_emit::has_block_align_content(style);
    let is_effective_bfc = is_bfc || has_align_content;
    let mut local_floats = FloatSpace::new();
    let floats = if is_effective_bfc {
        &mut local_floats
    } else {
        parent_floats
    };
    let out = if fc == FormattingContext::Inline && !tree.children(box_id).is_empty() {
        layout_inline_children(
            tree,
            box_id,
            style,
            edges,
            is_effective_bfc,
            content_w,
            &mut border_box_w,
            is_auto_w,
            explicit_h,
            styles,
            space,
            floats,
            fonts,
            local_oof,
            memo,
        )
    } else {
        layout_block_children(
            tree,
            box_id,
            style,
            edges,
            is_effective_bfc,
            content_w,
            explicit_h,
            styles,
            space,
            floats,
            fonts,
            local_oof,
            cache,
            memo,
        )
    };
    super::fc_emit::finalize_block_fragment(
        tree,
        box_id,
        style,
        edges,
        border_box_w,
        explicit_h,
        space,
        is_effective_bfc,
        has_align_content,
        &local_floats,
        local_oof,
        out,
    )
}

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
    if !is_abs_containing_block(style) || local_oof.is_empty() {
        parent_oof.extend(local_oof);
        return;
    }
    let (cb_x, cb_y, cb_w, cb_h) = padding_box_rect(frag.width, frag.height, edges);
    for entry in local_oof {
        if entry.position == Position::Fixed {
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

#[allow(clippy::too_many_arguments)]
fn layout_block_children(
    tree: &BoxTree,
    box_id: BoxId,
    parent_style: &ComputedStyle,
    parent_edges: BoxEdgesResolved,
    parent_is_bfc: bool,
    content_w: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<OutOfFlowEntry>,
    mut cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> BlockChildrenOutput {
    let default_style = ComputedStyle::default();
    let is_rtl = parent_style.direction == Some(TextDirection::Rtl);
    let s = super::fc_emit::setup_block_children(
        tree,
        box_id,
        parent_style,
        parent_is_bfc,
        parent_edges.border,
        parent_edges.padding,
        content_w,
        explicit_h,
        space,
        floats,
    );
    let (mut flow, mut hidden_flow) = (BlockFlowState::default(), None::<BlockFlowState>);
    let (mut first_legend_h, mut checked_legend, mut seen_summary) = (0.0f32, false, false);
    let children = tree.children(box_id);
    let prev_parent = if !s.is_fieldset && !s.is_closed_details && floats.is_empty() {
        cache
            .as_deref()
            .and_then(|fc| fc.get_cached_fragment(box_id).cloned())
    } else {
        None
    };
    for (tree_idx, &cid) in children.iter().enumerate() {
        let Some(cnode) = tree.get(cid) else { continue };
        if super::fc_emit::push_oof_if_needed(
            cnode,
            cid,
            s.content_x0,
            s.content_y0 + flow.y,
            deferred_oof,
        ) {
            continue;
        }
        let cstyle = tree.node_style(cnode, styles, &default_style);
        let cedges = resolve_edges(cstyle, s.child_space);
        let is_hidden_details_child = s.is_closed_details
            && !super::fc_emit::claim_first_summary(tree, cid, &mut seen_summary);
        let target_flow = select_target_flow(is_hidden_details_child, &mut flow, &mut hidden_flow);
        if layout_single_block_child(
            tree,
            cnode,
            cid,
            cstyle,
            cedges,
            content_w,
            explicit_h,
            is_rtl,
            is_hidden_details_child,
            &s,
            &default_style,
            styles,
            space,
            floats,
            fonts,
            deferred_oof,
            cache.as_deref_mut(),
            memo,
            target_flow,
            &mut checked_legend,
            &mut first_legend_h,
            prev_parent.as_deref(),
            &children[tree_idx + 1..],
        ) {
            break;
        }
    }
    if let Some(prev) = s.saved_origin {
        floats.pop_origin(prev);
    }
    finish_block_children(
        flow,
        hidden_flow,
        s.can_collapse_bottom,
        s.is_fieldset,
        first_legend_h,
        parent_edges.border[0],
    )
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
}

fn select_target_flow<'a>(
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

fn finish_block_children(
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
fn layout_single_block_child(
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
        && super::fc_emit::try_reuse_tail_after_dirty(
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
        super::fc_emit::vertical_justify_self_stretch(s, cstyle, cedges).or_else(|| {
            if cstyle.height == Length::Auto
                && cstyle.intrinsic_size_for(3) == ComputedStyle::INTRINSIC_STRETCH
                && style_calc_size_raw(cstyle, false).is_none()
            {
                child_space.pct_base_height.map(|bh| {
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
        });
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
    if flow.baseline.is_none() {
        flow.baseline = frag.baseline.map(|b| content_y0 + y_pos + b);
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
    let mut pc = PlacedChild {
        box_id: cid,
        x: content_x0 + margin_x,
        y: content_y0 + y_pos + align_dy,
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

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::Viewport;
    use crate::layout::box_tree::{
        ConstraintSpace, build_box_tree, fragment_to_layout_tree, layout_box_tree,
    };

    fn layout_html(html: &str) -> (crate::dom::SlabDom, crate::layout::LayoutTree) {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let box_tree = build_box_tree(&dom, &styles);
        let viewport = Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let placed =
            layout_box_tree(&box_tree, &styles, ConstraintSpace::from_viewport(viewport)).unwrap();
        let layout = fragment_to_layout_tree(&box_tree, &placed, &dom, &styles, viewport);
        (dom, layout)
    }

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| s.slot_index)
            .unwrap()
    }

    fn count_red_pixels(rgba: &[u8]) -> usize {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 200 && px[1] < 50 && px[2] < 50 && px[3] > 200)
            .count()
    }

    #[test]
    fn closed_details_keeps_child_layout_box_without_expanding_or_painting() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <details id="d">
                <summary id="s" style="height:32px;margin:0;padding:0">Toggle</summary>
                <ol id="c" style="margin:0;padding:0;height:120px;background:rgb(255,0,0)">
                    <li id="item" style="height:40px">Entry</li>
                </ol>
            </details>
        </body></html>"#;
        let (dom, layout) = layout_html(html);
        let d_box = layout.get(slot_by_id(&dom, "d")).unwrap();
        let s_box = layout.get(slot_by_id(&dom, "s")).unwrap();
        let c_box = layout.get(slot_by_id(&dom, "c")).unwrap();
        let item_box = layout.get(slot_by_id(&dom, "item")).unwrap();

        assert!((s_box.bounds.height - 32.0).abs() < 0.1);
        assert!((d_box.bounds.height - 32.0).abs() < 0.1);
        assert!(d_box.visible);
        assert!(s_box.visible);

        // Non-`<summary>` child retains a real layout box positioned below `<summary>`.
        assert!((c_box.bounds.y - (s_box.bounds.y + s_box.bounds.height)).abs() < 0.1);
        assert!((c_box.bounds.height - 120.0).abs() < 0.1);
        assert!(!c_box.visible);
        assert!(!item_box.visible);

        let (_w, _h, rgba) = layout.render_rgba(400, 300);
        assert_eq!(count_red_pixels(&rgba), 0);
    }

    #[test]
    fn open_details_includes_child_height_and_paints_content() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <details id="d" open>
                <summary id="s" style="height:32px;margin:0;padding:0">Toggle</summary>
                <ol id="c" style="margin:0;padding:0;height:120px;background:rgb(255,0,0)">
                    <li id="item" style="height:40px">Entry</li>
                </ol>
            </details>
        </body></html>"#;
        let (dom, layout) = layout_html(html);
        let d_box = layout.get(slot_by_id(&dom, "d")).unwrap();
        let c_box = layout.get(slot_by_id(&dom, "c")).unwrap();
        let item_box = layout.get(slot_by_id(&dom, "item")).unwrap();

        assert!((d_box.bounds.height - 152.0).abs() < 0.1);
        assert!(d_box.visible);
        assert!(c_box.visible);
        assert!(item_box.visible);

        let (_w, _h, rgba) = layout.render_rgba(400, 300);
        assert!(count_red_pixels(&rgba) > 100);
    }

    fn slot_by_tag(dom: &crate::dom::SlabDom, tag: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
            .map(|s| s.slot_index)
            .unwrap()
    }

    #[test]
    fn empty_div_and_whitespace_do_not_trap_child_margin_top() {
        let html = concat!(
            r#"<!doctype html><html><body style="margin:0">"#,
            r#"<div id="p1"><div></div><div id="c1" style="margin-top:24px;height:40px"></div></div>"#,
            r#"<div id="p2">   <div id="c2" style="margin-top:30px;height:50px"></div></div>"#,
            r#"</body></html>"#,
        );
        let (dom, layout) = layout_html(html);
        let p1 = layout.get(slot_by_id(&dom, "p1")).unwrap();
        let c1 = layout.get(slot_by_id(&dom, "c1")).unwrap();
        let p2 = layout.get(slot_by_id(&dom, "p2")).unwrap();
        let c2 = layout.get(slot_by_id(&dom, "c2")).unwrap();

        assert!((p1.bounds.y - 24.0).abs() < 0.1);
        assert!((p1.bounds.height - 40.0).abs() < 0.1);
        assert!((c1.bounds.y - p1.bounds.y).abs() < 0.1);

        assert!((p2.bounds.y - (64.0 + 30.0)).abs() < 0.1);
        assert!((p2.bounds.height - 50.0).abs() < 0.1);
        assert!((c2.bounds.y - p2.bounds.y).abs() < 0.1);
    }

    #[test]
    fn negative_margin_top_on_first_child_collapses_into_body_not_html() {
        let html = r#"<!doctype html><html><body style="margin:0"><div id="c" style="margin-top:-18px;height:40px"></div></body></html>"#;
        let (dom, layout) = layout_html(html);
        let html_box = layout.get(slot_by_tag(&dom, "html")).unwrap();
        let body_box = layout.get(slot_by_tag(&dom, "body")).unwrap();
        let child_box = layout.get(slot_by_id(&dom, "c")).unwrap();

        assert!((html_box.bounds.y - 0.0).abs() < 0.1);
        assert!((body_box.bounds.y - (-18.0)).abs() < 0.1);
        assert!((child_box.bounds.y - body_box.bounds.y).abs() < 0.1);
    }

    #[test]
    fn consecutive_empty_children_collapse_without_double_counting() {
        let html = concat!(
            r#"<!doctype html><html><body style="margin:0"><div id="p">"#,
            r#"<div style="margin-top:20px;margin-bottom:10px"></div>"#,
            r#"<div style="margin-top:30px;margin-bottom:15px"></div>"#,
            r#"<div style="margin-top:10px;margin-bottom:-12px"></div>"#,
            r#"<div id="c" style="margin-top:5px;height:40px"></div>"#,
            r#"</div></body></html>"#,
        );
        let (dom, layout) = layout_html(html);
        let parent = layout.get(slot_by_id(&dom, "p")).unwrap();
        let child = layout.get(slot_by_id(&dom, "c")).unwrap();

        // max(20, 10, 30, 15, 10, 5) + min(-12) = 18.0
        assert!((parent.bounds.y - 18.0).abs() < 0.1);
        assert!((parent.bounds.height - 40.0).abs() < 0.1);
        assert!((child.bounds.y - parent.bounds.y).abs() < 0.1);
    }
}
