//! Block Formatting Context (BFC) layout: margin collapsing, `margin: auto`, floats, and sizing.

use skrifa::FontRef;

use crate::css::{ComputedStyle, Position, StyleMap};
use crate::fonts::FontId;
use crate::text_shaping::TextDirection;

use super::cache::FragmentCache;
use super::fc::{
    AvailableSize, ConstraintSpace, FloatRect, FloatSide, FloatSpace, Fragment, PlacedChild,
    SizingMode,
};
use super::flex_grid_fc::{FlexGridContainerSize, layout_flex_grid_box};
use super::inline_fc::layout_inline_box_with_memo;
use super::memo::LayoutMemo;
use super::multicol_fc::layout_multicol_box;
use super::positioned_fc::{
    OutOfFlowEntry, apply_relative_offset, is_abs_containing_block, layout_out_of_flow_box,
    padding_box_rect, shift_oof_entries,
};
use super::replaced_fc::{apply_aspect_ratio_to_block, layout_replaced_box};
pub(super) use super::sizing::{BoxEdgesResolved, resolve_edges};
use super::sizing::{
    MarginCollapse, clamp_height, collapse_pair, compute_auto_margin_x, resolve_content_width,
    resolve_explicit_height, resolve_float_side,
};
use super::table_fc::layout_table_box;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext};

/// Optional font context forwarded to inline formatting and text measurement.
#[derive(Clone, Copy, Default)]
pub struct FontContext<'a> {
    /// Active font reference, if loaded.
    pub font: Option<&'a FontRef<'a>>,
    /// Stable font identifier for shaping caches.
    pub font_id: Option<FontId>,
    /// Optional per-node font resolver returning `(FontId, sfnt bytes)`.
    pub resolve_font: Option<super::super::entry::LayoutFontResolver<'a, 'a>>,
}

impl FontContext<'_> {
    /// Run `f` with the resolved font for `(style, text)`, falling back to bundled fonts.
    pub(super) fn with_font<R>(
        self,
        style: &ComputedStyle,
        text: &str,
        f: impl FnOnce(Option<&FontRef<'_>>, Option<FontId>) -> R,
    ) -> R {
        if let Some(resolver) = self.resolve_font
            && let Some((id, bytes)) = resolver(style, text)
            && let Ok(parsed) = FontRef::new(bytes)
        {
            return f(Some(&parsed), Some(id));
        }
        if self.font.is_some() {
            return f(self.font, self.font_id);
        }
        let bundled = crate::layout::taffy_style::cached_bundled_font_identified(style);
        f(bundled.map(|(_, rf)| rf), bundled.map(|(id, _)| id))
    }
}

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
    for entry in deferred_oof {
        let (cb_ox, cb_oy) = if entry.position == Position::Fixed {
            (space.viewport.scroll_x, space.viewport.scroll_y)
        } else {
            (0.0, 0.0)
        };
        let placed = layout_out_of_flow_box(
            tree, entry, cb_ox, cb_oy, vp_w, vp_h, styles, space, fonts, &mut memo,
        );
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
        fragment,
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
#[must_use]
pub(super) fn layout_block_box_with_memo(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let mut ignored_oof = Vec::new();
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
    memo: &mut LayoutMemo,
) -> Fragment {
    let mut ignored_oof = Vec::new();
    layout_block_box_inner_cached(
        tree,
        box_id,
        styles,
        space,
        parent_floats,
        fonts,
        known_size,
        compute_size_only,
        &mut ignored_oof,
        None,
        memo,
    )
}

/// Internal recursive box layout with optional incremental [`FragmentCache`].
#[allow(clippy::too_many_arguments)]
#[must_use]
fn layout_block_box_inner_cached(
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
        let frag =
            layout_replaced_box(tree, box_id, style, edges, styles, space, fonts, known_size);
        if let Some(fc) = cache {
            let _ = fc.store(box_id, space, known_size, frag.clone());
        }
        return frag;
    }

    let (raw_content_w, is_auto_w) = if let Some((Some(kw), _)) = known_size {
        ((kw - edges.h_bp()).max(0.0), false)
    } else {
        resolve_content_width(tree, box_id, style, edges, styles, space, fonts, memo)
    };
    let raw_explicit_h = match known_size {
        Some((_, Some(kh))) => Some((kh - edges.v_bp()).max(0.0)),
        _ => resolve_explicit_height(style, edges, space),
    };
    let (content_w, explicit_h) =
        apply_aspect_ratio_to_block(raw_content_w, is_auto_w, raw_explicit_h, style, edges);
    let border_box_w = content_w + edges.h_bp();

    let mut local_oof = Vec::new();
    let mut frag = match node.formatting_context {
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
            memo,
        ),
        FormattingContext::Table => layout_table_box(
            tree, box_id, style, edges, content_w, is_auto_w, explicit_h, styles, space, fonts,
            memo,
        ),
        FormattingContext::Columns => layout_multicol_box(
            tree, box_id, style, edges, content_w, explicit_h, styles, space, fonts, memo,
        ),
        _ => layout_bfc_or_inline_fragment(
            tree,
            box_id,
            style,
            edges,
            node.is_bfc,
            node.formatting_context,
            content_w,
            border_box_w,
            explicit_h,
            styles,
            space,
            parent_floats,
            fonts,
            &mut local_oof,
            cache.as_deref_mut(),
            memo,
        ),
    };

    if !compute_size_only {
        flush_deferred_oof(
            tree, &mut frag, local_oof, style, edges, styles, space, fonts, parent_oof, memo,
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

struct BlockChildrenOutput {
    content_h: f32,
    children: Vec<PlacedChild>,
    inline_runs: Vec<crate::layout::tree::InlineRun>,
    inline_fragments: Vec<crate::layout::tree::InlineElementFragment>,
    collapsed_top: f32,
    collapsed_bottom: f32,
    baseline: Option<f32>,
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
    border_box_w: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    local_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let mut local_floats = FloatSpace::new();
    let floats = if is_bfc {
        &mut local_floats
    } else {
        parent_floats
    };
    let out = if fc == FormattingContext::Inline && !tree.children(box_id).is_empty() {
        let inline_space = space.for_child(content_w, explicit_h);
        let f =
            layout_inline_box_with_memo(tree, box_id, styles, inline_space, floats, fonts, memo);
        BlockChildrenOutput {
            content_h: f.height,
            children: f.children,
            inline_runs: f.inline_runs,
            inline_fragments: f.inline_fragments,
            collapsed_top: 0.0,
            collapsed_bottom: 0.0,
            baseline: f.baseline,
        }
    } else {
        layout_block_children(
            tree, box_id, style, edges, is_bfc, content_w, explicit_h, styles, space, floats,
            fonts, local_oof, cache, memo,
        )
    };
    let mut final_content_h = explicit_h.unwrap_or(out.content_h);
    if is_bfc && explicit_h.is_none() {
        let float_bottom = local_floats.max_any_bottom();
        if float_bottom > final_content_h {
            final_content_h = float_bottom;
        }
    }
    final_content_h = clamp_height(final_content_h, style, edges, space);
    let border_box_h = final_content_h + edges.v_bp();
    let (mut overflow_w, mut overflow_h) = (border_box_w, border_box_h);
    for child in &out.children {
        overflow_w =
            overflow_w.max(child.x + child.fragment.overflow_width.max(child.fragment.width));
        overflow_h =
            overflow_h.max(child.y + child.fragment.overflow_height.max(child.fragment.height));
    }
    Fragment {
        width: border_box_w,
        height: border_box_h,
        baseline: out.baseline,
        overflow_width: overflow_w,
        overflow_height: overflow_h,
        margin_collapsed_top: out.collapsed_top,
        margin_collapsed_bottom: out.collapsed_bottom,
        inline_runs: out.inline_runs,
        inline_fragments: out.inline_fragments,
        children: out.children,
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_deferred_oof(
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
            let placed = layout_out_of_flow_box(
                tree, entry, cb_x, cb_y, cb_w, cb_h, styles, space, fonts, memo,
            );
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
    let (content_x0, content_y0) = (
        parent_edges.border[3] + parent_edges.padding[3],
        parent_edges.border[0] + parent_edges.padding[0],
    );
    let can_collapse_top =
        !parent_is_bfc && parent_edges.border[0] == 0.0 && parent_edges.padding[0] == 0.0;
    let can_collapse_bottom = !parent_is_bfc
        && parent_edges.border[2] == 0.0
        && parent_edges.padding[2] == 0.0
        && explicit_h.is_none();
    let child_pct_h =
        explicit_h.or_else(|| (Some(box_id) == tree.root()).then_some(space.viewport.height));
    let child_space = space.for_child(content_w, child_pct_h);

    let parent_hint = tree.html_hint(box_id);
    let is_center_tag = parent_hint == Some(super::tree::HtmlLayoutHint::Center);
    let is_fieldset = parent_hint == Some(super::tree::HtmlLayoutHint::Fieldset);
    let mut flow = BlockFlowState::default();
    let mut first_legend_h = 0.0f32;
    let mut checked_legend = false;
    for &cid in tree.children(box_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if let Some(pos) = cnode.out_of_flow {
            deferred_oof.push(OutOfFlowEntry {
                box_id: cid,
                position: pos,
                static_x: content_x0,
                static_y: content_y0 + flow.y,
            });
            continue;
        }
        let cstyle = tree.node_style(cnode, styles, &default_style);
        let cedges = resolve_edges(cstyle, child_space);
        if let Some(side) = resolve_float_side(cnode.float, is_rtl) {
            let mut float_child = place_float_child(
                tree, cid, cstyle, cedges, side, content_w, explicit_h, content_x0, content_y0,
                flow.y, is_rtl, styles, space, floats, fonts, memo,
            );
            apply_relative_offset(&mut float_child, cstyle, child_space);
            flow.placed.push(float_child);
            continue;
        }
        let is_first_legend = is_fieldset
            && !checked_legend
            && tree.html_hint(cid) == Some(super::tree::HtmlLayoutHint::Legend);
        checked_legend = true;
        place_in_flow_child(
            tree,
            cid,
            cstyle,
            cedges,
            content_w,
            content_x0,
            content_y0,
            is_rtl,
            is_center_tag,
            can_collapse_top,
            styles,
            child_space,
            floats,
            fonts,
            deferred_oof,
            cache.as_deref_mut(),
            memo,
            &mut flow,
        );
        if is_first_legend && let Some(legend_pc) = flow.placed.last() {
            first_legend_h = legend_pc.fragment.height;
        }
    }

    let trailing_collapsed = if can_collapse_bottom && flow.seen_in_flow {
        flow.pending_margin.resolve()
    } else {
        flow.y += flow.pending_margin.resolve();
        0.0
    };
    if is_fieldset && first_legend_h > 0.0 && parent_edges.border[0] > 0.0 {
        let overlap = first_legend_h.min(parent_edges.border[0]);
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

#[derive(Default)]
struct BlockFlowState {
    placed: Vec<PlacedChild>,
    y: f32,
    pending_margin: MarginCollapse,
    seen_in_flow: bool,
    first_collapsed_top: f32,
    baseline: Option<f32>,
}

#[allow(clippy::too_many_arguments)]
fn place_in_flow_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    content_w: f32,
    content_x0: f32,
    content_y0: f32,
    is_rtl: bool,
    is_center_parent: bool,
    can_collapse_top: bool,
    styles: &StyleMap,
    child_space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
    flow: &mut BlockFlowState,
) {
    let mut child_oof = Vec::new();
    let frag = layout_block_box_inner_cached(
        tree,
        cid,
        styles,
        child_space,
        floats,
        fonts,
        None,
        false,
        &mut child_oof,
        cache,
        memo,
    );
    let cleared_y = floats.clear_y(cstyle.clear, flow.y, is_rtl);
    let (y_pos, next_flow, next_pending, top_collapse) = advance_block_y(
        &mut flow.pending_margin,
        flow.y,
        cleared_y,
        frag.height,
        cedges,
        &frag,
        can_collapse_top && !flow.seen_in_flow,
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
    let margin_x = if is_center_parent && !cstyle.margin_auto.left && !cstyle.margin_auto.right {
        let remaining = (content_w - frag.width - cedges.h_margin()).max(0.0);
        cedges.margin[3] + remaining * 0.5
    } else {
        compute_auto_margin_x(content_w, frag.width, cstyle, cedges)
    };
    let x = content_x0 + margin_x;
    let mut pc = PlacedChild {
        box_id: cid,
        x,
        y: content_y0 + y_pos,
        fragment: frag,
    };
    apply_relative_offset(&mut pc, cstyle, child_space);
    shift_oof_entries(&mut child_oof, pc.x, pc.y);
    deferred_oof.extend(child_oof);
    flow.placed.push(pc);
}

fn advance_block_y(
    pending_margin: &mut MarginCollapse,
    flow_y: f32,
    cleared_y: f32,
    frag_h: f32,
    cedges: BoxEdgesResolved,
    frag: &Fragment,
    collapse_first_top: bool,
) -> (f32, f32, MarginCollapse, Option<f32>) {
    let did_clear = cleared_y > flow_y;
    let is_empty = frag_h == 0.0
        && cedges.v_bp() == 0.0
        && frag.children.is_empty()
        && frag.inline_runs.is_empty();
    let eff_top = collapse_pair(cedges.margin[0], frag.margin_collapsed_top);
    let eff_bottom = collapse_pair(cedges.margin[2], frag.margin_collapsed_bottom);
    let (y_pos, top_collapse) = if collapse_first_top && !did_clear {
        (cleared_y, Some(eff_top))
    } else if did_clear {
        *pending_margin = MarginCollapse::default();
        (cleared_y + eff_top, None)
    } else {
        pending_margin.push(eff_top);
        (flow_y + pending_margin.resolve(), None)
    };
    if is_empty {
        pending_margin.push(eff_top);
        pending_margin.push(eff_bottom);
        let next_flow = if did_clear { cleared_y } else { flow_y };
        (y_pos, next_flow, *pending_margin, top_collapse)
    } else {
        (
            y_pos,
            y_pos + frag_h,
            MarginCollapse::from_margin(eff_bottom),
            top_collapse,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn place_float_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    side: FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    content_x0: f32,
    content_y0: f32,
    flow_y: f32,
    is_rtl: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> PlacedChild {
    let fspace = ConstraintSpace {
        available_width: AvailableSize::Definite(content_w),
        available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(content_w),
        pct_base_height: explicit_h,
        sizing_mode: SizingMode::FitContent,
        viewport: space.viewport,
    };
    let mut empty_floats = FloatSpace::new();
    let frag =
        layout_block_box_with_memo(tree, cid, styles, fspace, &mut empty_floats, fonts, memo);
    let fw = frag.width + cedges.h_margin();
    let fh = frag.height + cedges.v_margin();
    let start_y = floats
        .clear_y(cstyle.clear, flow_y, is_rtl)
        .max(floats.last_float_top());
    let (fx, fy) = floats.place_float(side, start_y, fw, fh, content_w);
    floats.push(FloatRect {
        x: fx,
        y: fy,
        width: fw,
        height: fh,
        side,
    });
    PlacedChild {
        box_id: cid,
        x: content_x0 + fx + cedges.margin[3],
        y: content_y0 + fy + cedges.margin[0],
        fragment: frag,
    }
}
