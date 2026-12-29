//! Post-layout CSS Flexbox baseline alignment, multicol baseline propagation,
//! and CSS Flexbox 2 §9.3 clamped negative-margin line breaking.

use taffy::{
    AvailableSpace, CoreStyle, Layout, LayoutFlexboxContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, MaybeResolve, NodeId, RunMode, Size, SizingMode as TaffySizingMode, Style,
    TraversePartialTree, compute_flexbox_layout,
};

use crate::css::{AlignKeyword, Alignment, ComputedStyle, FlexDirection, StyleMap};
use crate::layout::layout_arena::CalcTable;
use crate::layout::multicol::ColumnFlowResult;
use crate::layout::multicol::ColumnItem;

use super::block_fc::{BoxEdgesResolved, resolve_edges};
use super::fc::{ConstraintSpace, PlacedChild};
use super::tree::{BoxId, BoxTree};

/// Resolve `(first_baseline, last_baseline)` for a laid-out flex container.
pub(super) fn resolve_flex_baselines(
    children: &[PlacedChild],
    out_baselines: taffy::Baselines,
) -> (Option<f32>, Option<f32>) {
    let first = out_baselines.first.or_else(|| {
        children
            .first()
            .and_then(|c| c.fragment.baseline.map(|b| c.y + b))
    });
    let last = out_baselines.last.or_else(|| {
        children.last().and_then(|c| {
            c.fragment
                .last_baseline
                .or(c.fragment.baseline)
                .map(|b| c.y + b)
        })
    });
    (first, last)
}

/// Resolve `(first_baseline, last_baseline)` for a laid-out multicol container.
///
/// For `vertical-rl` / `sideways-rl` (`block_rtl`), block progression runs from right to left,
/// so the first baseline is the rightmost (`max`) baseline in the first column row (or leading
/// `column-span: all` element) and the last baseline is the leftmost (`min`) baseline in the
/// last column row (or trailing `column-span: all` element).
pub(super) fn resolve_multicol_baselines(
    placed: &[PlacedChild],
    items: &[ColumnItem],
    flow: &ColumnFlowResult,
    is_vertical: bool,
    block_rtl: bool,
) -> (Option<f32>, Option<f32>) {
    if placed.len() != flow.placements.len() || placed.is_empty() {
        return (None, None);
    }
    let pos_of = |c: &PlacedChild, b: f32| if is_vertical { c.x + b } else { c.y + b };
    let first_end = items
        .iter()
        .position(|i| i.column_span_all)
        .map_or(placed.len(), |idx| if idx == 0 { 1 } else { idx });
    let first_bl = placed[..first_end]
        .iter()
        .filter_map(|c| c.fragment.baseline.map(|b| pos_of(c, b)))
        .reduce(|prev, v| if block_rtl { prev.max(v) } else { prev.min(v) });
    let last_start = items
        .iter()
        .rposition(|i| i.column_span_all)
        .map_or(0, |idx| {
            if idx + 1 == placed.len() {
                idx
            } else {
                idx + 1
            }
        });
    let last_bl = placed[last_start..]
        .iter()
        .filter_map(|c| {
            c.fragment
                .last_baseline
                .or(c.fragment.baseline)
                .map(|b| pos_of(c, b))
        })
        .reduce(|prev, v| if block_rtl { prev.min(v) } else { prev.max(v) });
    (first_bl, last_bl)
}

/// Return the effective CSS `align-self` (falling back to container `align-items`) for a flex item.
fn effective_flex_align(container: &ComputedStyle, item: &ComputedStyle) -> Alignment {
    if item.align_self.keyword != AlignKeyword::Auto {
        item.align_self
    } else {
        container.align_items
    }
}

/// Apply post-taffy baseline alignment to direct children of a flex container when needed.
///
/// `taffy` 0.17 maps `align-items: last baseline` to `AlignItems::END` and does not compute
/// vertical writing-mode baselines. This aligns participating items along the flex cross axis
/// using each child's `Fragment::baseline` / `Fragment::last_baseline` (synthesizing a central
/// midpoint baseline for orthogonal items).
///
/// Returns updated `(overflow_width, overflow_height)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_flex_baseline_alignment(
    tree: &BoxTree,
    root_id: BoxId,
    styles: &StyleMap,
    container_edges: BoxEdgesResolved,
    space: ConstraintSpace,
    children: &mut [PlacedChild],
    root_size: Size<f32>,
    overflow_w: f32,
    overflow_h: f32,
) -> (f32, f32) {
    if children.len() < 2 {
        return (overflow_w, overflow_h);
    }
    let default_style = ComputedStyle::default();
    let container_style = tree.box_style_of(root_id, styles, &default_style);
    let container_vert = container_style.writing_mode.is_vertical();
    let is_cross_horizontal = container_vert
        && matches!(
            container_style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
    let has_needed = children.iter().any(|c| {
        let cs = tree.box_style_of(c.box_id, styles, &default_style);
        let eff = effective_flex_align(container_style, cs);
        eff.keyword == AlignKeyword::LastBaseline
            || (container_vert && eff.keyword == AlignKeyword::Baseline)
    });
    if !has_needed {
        return (overflow_w, overflow_h);
    }

    let mut ow = overflow_w;
    let mut oh = overflow_h;
    if is_cross_horizontal {
        align_flex_cross_x(
            tree,
            styles,
            &default_style,
            container_style,
            container_edges,
            space,
            children,
        );
    } else {
        align_flex_cross_y(
            tree,
            styles,
            &default_style,
            container_style,
            container_edges,
            space,
            children,
            root_size.height,
        );
    }
    for c in children.iter() {
        ow = ow.max(c.x + c.fragment.overflow_width.max(c.fragment.width));
        oh = oh.max(c.y + c.fragment.overflow_height.max(c.fragment.height));
    }
    (ow, oh)
}

fn align_flex_cross_x(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    container_style: &ComputedStyle,
    container_edges: BoxEdgesResolved,
    space: ConstraintSpace,
    children: &mut [PlacedChild],
) {
    let mut group: Vec<(usize, f32, f32)> = Vec::new();
    for (idx, child) in children.iter().enumerate() {
        let cs = tree.box_style_of(child.box_id, styles, default_style);
        let eff = effective_flex_align(container_style, cs);
        let is_last = eff.keyword == AlignKeyword::LastBaseline;
        if !is_last && eff.keyword != AlignKeyword::Baseline {
            continue;
        }
        let edges = resolve_edges(cs, space);
        let bl = if cs.writing_mode.is_vertical() {
            let raw = if is_last {
                child.fragment.last_baseline.or(child.fragment.baseline)
            } else {
                child.fragment.baseline
            };
            raw.unwrap_or(child.fragment.width * 0.5)
        } else {
            child.fragment.width * 0.5
        };
        group.push((idx, edges.margin[3], bl));
    }
    if group.len() < 2 {
        return;
    }
    let max_mbl = group
        .iter()
        .map(|&(_, ml, bl)| ml + bl)
        .fold(f32::NEG_INFINITY, f32::max);
    let content_left = container_edges.border[3] + container_edges.padding[3];
    for (idx, _, bl) in group {
        children[idx].x = content_left + (max_mbl - bl);
    }
}

#[allow(clippy::too_many_arguments)]
fn align_flex_cross_y(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    container_style: &ComputedStyle,
    container_edges: BoxEdgesResolved,
    space: ConstraintSpace,
    children: &mut [PlacedChild],
    root_height: f32,
) {
    let mut group: Vec<(usize, f32, f32, f32, bool)> = Vec::new();
    let mut any_last = false;
    for (idx, child) in children.iter().enumerate() {
        let cs = tree.box_style_of(child.box_id, styles, default_style);
        let eff = effective_flex_align(container_style, cs);
        let is_last = eff.keyword == AlignKeyword::LastBaseline;
        if !is_last && eff.keyword != AlignKeyword::Baseline {
            continue;
        }
        any_last |= is_last;
        let edges = resolve_edges(cs, space);
        let bl = if cs.writing_mode.is_vertical() {
            child.fragment.height * 0.5
        } else {
            let raw = if is_last {
                child.fragment.last_baseline.or(child.fragment.baseline)
            } else {
                child.fragment.baseline
            };
            raw.unwrap_or(child.fragment.height)
        };
        group.push((idx, edges.margin[0], edges.margin[2], bl, is_last));
    }
    if group.len() < 2 {
        return;
    }
    let max_mbl = group
        .iter()
        .map(|&(_, mt, _, bl, _)| mt + bl)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_below = group
        .iter()
        .map(|&(idx, _, mb, bl, _)| mb + children[idx].fragment.height - bl)
        .fold(f32::NEG_INFINITY, f32::max);
    let content_top = container_edges.border[0] + container_edges.padding[0];
    let content_h = (root_height - container_edges.v_bp()).max(0.0);
    let group_h = max_mbl + max_below;
    let bl_line_y = if any_last && content_h > group_h {
        content_top + content_h - max_below
    } else {
        content_top + max_mbl
    };
    for (idx, _, _, bl, _) in group {
        children[idx].y = bl_line_y - bl;
    }
}

/// Resolve a `taffy::LengthPercentageAuto` against `basis`, returning `0.0` for `auto`.
fn resolve_lpa(val: taffy::LengthPercentageAuto, basis: f32, calc: &CalcTable) -> f32 {
    val.maybe_resolve(Some(basis), |h, b| calc.resolve(h, b))
        .unwrap_or(0.0)
}

/// Resolve a `taffy::Dimension` against `basis`.
fn resolve_dim(val: taffy::Dimension, basis: f32, calc: &CalcTable) -> Option<f32> {
    val.maybe_resolve(Some(basis), |h, b| calc.resolve(h, b))
}

/// Relayout a wrapping flex container when negative main-axis margins cause `taffy` 0.17's
/// unclamped line breaking to diverge from CSS Flexbox 2 §9.3 (where hypothetical outer main
/// sizes are clamped to `>= 0` during line breaking, then kept unclamped during flexing).
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_relayout_negative_margin_wrap(
    root_id: NodeId,
    root_style: &Style,
    ordered_children: &[NodeId],
    child_styles: &[Style],
    child_layouts: &mut [Layout],
    container_edges: BoxEdgesResolved,
    root_size: Size<f32>,
    calc: &CalcTable,
) {
    if !matches!(
        root_style.flex_wrap,
        taffy::FlexWrap::Wrap | taffy::FlexWrap::WrapReverse
    ) || ordered_children.len() < 2
    {
        return;
    }
    let is_row = matches!(
        root_style.flex_direction,
        taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse
    );
    let content_main = if is_row {
        (root_size.width - container_edges.h_bp()).max(0.0)
    } else {
        (root_size.height - container_edges.v_bp()).max(0.0)
    };
    let has_neg_margin = child_styles.iter().any(|cs| {
        let (m0, m1) = if is_row {
            (cs.margin.left, cs.margin.right)
        } else {
            (cs.margin.top, cs.margin.bottom)
        };
        resolve_lpa(m0, content_main, calc) + resolve_lpa(m1, content_main, calc) < 0.0
    });
    if !has_neg_margin {
        return;
    }

    let main_gap = resolve_axis_gap(root_style, is_row, content_main, calc);
    let hyp_outers = compute_hyp_outers(child_styles, child_layouts, is_row, content_main, calc);
    let unclamped_lines = break_lines(&hyp_outers, content_main, main_gap, false);
    let mut clamped_lines = break_lines(&hyp_outers, content_main, main_gap, true);
    if unclamped_lines == clamped_lines {
        return;
    }
    if root_style.flex_wrap == taffy::FlexWrap::WrapReverse {
        clamped_lines.reverse();
    }
    relayout_flex_lines(
        root_id,
        root_style,
        ordered_children,
        child_styles,
        child_layouts,
        container_edges,
        root_size,
        is_row,
        &clamped_lines,
        calc,
    );
}

fn resolve_axis_gap(root_style: &Style, is_row: bool, basis: f32, calc: &CalcTable) -> f32 {
    let lp = if is_row {
        root_style.gap.width
    } else {
        root_style.gap.height
    };
    lp.maybe_resolve(Some(basis), |h, b| calc.resolve(h, b))
        .unwrap_or(0.0)
}

fn compute_hyp_outers(
    child_styles: &[Style],
    child_layouts: &[Layout],
    is_row: bool,
    content_main: f32,
    calc: &CalcTable,
) -> Vec<f32> {
    child_styles
        .iter()
        .enumerate()
        .map(|(i, cs)| {
            let (dim, min_d, max_d, m0, m1) = if is_row {
                (
                    cs.size.width,
                    cs.min_size.width,
                    cs.max_size.width,
                    cs.margin.left,
                    cs.margin.right,
                )
            } else {
                (
                    cs.size.height,
                    cs.min_size.height,
                    cs.max_size.height,
                    cs.margin.top,
                    cs.margin.bottom,
                )
            };
            let fallback = if is_row {
                child_layouts[i].size.width
            } else {
                child_layouts[i].size.height
            };
            let mut inner = resolve_dim(dim, content_main, calc).unwrap_or(fallback);
            if let Some(mx) = resolve_dim(max_d.into(), content_main, calc) {
                inner = inner.min(mx);
            }
            if let Some(mn) = resolve_dim(min_d.into(), content_main, calc) {
                inner = inner.max(mn);
            }
            let margin_sum =
                resolve_lpa(m0, content_main, calc) + resolve_lpa(m1, content_main, calc);
            inner + margin_sum
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn relayout_flex_lines(
    root_id: NodeId,
    root_style: &Style,
    ordered_children: &[NodeId],
    child_styles: &[Style],
    child_layouts: &mut [Layout],
    container_edges: BoxEdgesResolved,
    root_size: Size<f32>,
    is_row: bool,
    lines: &[(usize, usize)],
    calc: &CalcTable,
) {
    let content_cross = if is_row {
        (root_size.height - container_edges.v_bp()).max(0.0)
    } else {
        (root_size.width - container_edges.h_bp()).max(0.0)
    };
    let cross_gap = resolve_axis_gap(root_style, !is_row, content_cross, calc);
    let cross_start = if is_row {
        container_edges.border[0] + container_edges.padding[0]
    } else {
        container_edges.border[3] + container_edges.padding[3]
    };
    let line_count = lines.len();
    let total_gaps = cross_gap * line_count.saturating_sub(1) as f32;
    let stretched_cross = (content_cross - total_gaps).max(0.0) / line_count.max(1) as f32;
    let mut cursor_cross = cross_start;

    for &(start, end) in lines {
        let mut line_style = root_style.clone();
        line_style.flex_wrap = taffy::FlexWrap::NoWrap;
        if is_row {
            line_style.size.height = taffy::Dimension::length(stretched_cross);
            line_style.padding.top = taffy::LengthPercentage::length(0.0);
            line_style.padding.bottom = taffy::LengthPercentage::length(0.0);
            line_style.border.top = taffy::LengthPercentage::length(0.0);
            line_style.border.bottom = taffy::LengthPercentage::length(0.0);
        } else {
            line_style.size.width = taffy::Dimension::length(stretched_cross);
            line_style.padding.left = taffy::LengthPercentage::length(0.0);
            line_style.padding.right = taffy::LengthPercentage::length(0.0);
            line_style.border.left = taffy::LengthPercentage::length(0.0);
            line_style.border.right = taffy::LengthPercentage::length(0.0);
        }
        let mut sub = SingleLineAdapter {
            root_id,
            root_style: line_style,
            child_ids: &ordered_children[start..end],
            child_styles: &child_styles[start..end],
            child_layouts: child_layouts[start..end].to_vec(),
            calc,
        };
        let (lw, lh) = if is_row {
            (root_size.width, stretched_cross)
        } else {
            (stretched_cross, root_size.height)
        };
        let inp = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: TaffySizingMode::InherentSize,
            axis: taffy::RequestedAxis::Both,
            known_dimensions: Size {
                width: Some(lw),
                height: Some(lh),
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: AvailableSpace::Definite(lw),
                height: AvailableSpace::Definite(lh),
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        let _ = compute_flexbox_layout(&mut sub, root_id, inp);
        for (offset, mut l) in sub.child_layouts.into_iter().enumerate() {
            if is_row {
                l.location.y += cursor_cross;
            } else {
                l.location.x += cursor_cross;
            }
            child_layouts[start + offset] = l;
        }
        cursor_cross += stretched_cross + cross_gap;
    }
}

fn break_lines(hyp_outers: &[f32], avail: f32, gap: f32, clamp_zero: bool) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < hyp_outers.len() {
        let mut len = 0.0_f32;
        let mut end = hyp_outers.len();
        for (i, &raw) in hyp_outers[start..].iter().enumerate() {
            let item_w = if clamp_zero { raw.max(0.0) } else { raw };
            let g = if i == 0 { 0.0 } else { gap };
            len += item_w + g;
            if len > avail && i != 0 {
                end = start + i;
                break;
            }
        }
        lines.push((start, end));
        start = end;
    }
    lines
}

struct SingleLineAdapter<'a> {
    root_id: NodeId,
    root_style: Style,
    child_ids: &'a [NodeId],
    child_styles: &'a [Style],
    child_layouts: Vec<Layout>,
    calc: &'a CalcTable,
}

impl TraversePartialTree for SingleLineAdapter<'_> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        if parent == self.root_id {
            self.child_ids.iter().copied()
        } else {
            [].iter().copied()
        }
    }

    fn child_count(&self, parent: NodeId) -> usize {
        if parent == self.root_id {
            self.child_ids.len()
        } else {
            0
        }
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        if parent == self.root_id {
            self.child_ids[index]
        } else {
            parent
        }
    }
}

impl LayoutPartialTree for SingleLineAdapter<'_> {
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = <Style as CoreStyle>::CustomIdent;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        if node_id == self.root_id {
            return &self.root_style;
        }
        self.child_ids
            .iter()
            .position(|&id| id == node_id)
            .map_or(&self.root_style, |i| &self.child_styles[i])
    }

    fn resolve_calc_value(&self, handle: taffy::CalcHandle, basis: f32) -> f32 {
        self.calc.resolve(handle, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        if let Some(i) = self.child_ids.iter().position(|&id| id == node_id) {
            self.child_layouts[i] = *layout;
        }
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let Some(i) = self.child_ids.iter().position(|&id| id == node_id) else {
            return LayoutOutput::HIDDEN;
        };
        let w = inputs
            .known_dimensions
            .width
            .unwrap_or(self.child_layouts[i].size.width);
        let h = inputs
            .known_dimensions
            .height
            .unwrap_or(self.child_layouts[i].size.height);
        LayoutOutput::from_outer_size(Size {
            width: w,
            height: h,
        })
    }
}

impl LayoutFlexboxContainer for SingleLineAdapter<'_> {
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_flexbox_child_style(&self, node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.get_core_container_style(node_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    #[test]
    fn break_lines_clamps_negative_outer_main_size() {
        let hyp = [150.0, -100.0, 0.0, 0.0];
        assert_eq!(break_lines(&hyp, 100.0, 10.0, false), vec![(0, 4)]);
        assert_eq!(break_lines(&hyp, 100.0, 10.0, true), vec![(0, 1), (1, 4)]);
    }

    #[test]
    fn flex_align_last_baseline_vertical_rl_column() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            #target {
                display: flex;
                flex-direction: column;
                height: 100px;
                align-items: last baseline;
                width: 200px;
                border: solid 3px;
                line-height: 0;
                writing-mode: vertical-rl;
            }
            span { display: inline-block; width: 1em; height: 1em; }
            #target > div { flex: none; }
            #a { margin-bottom: 20px; padding-bottom: 20px; font-size: 20px; writing-mode: horizontal-tb; }
            #b { font-size: 30px; writing-mode: horizontal-tb; }
            #c { font-size: 10px; }
        </style><div id="target">
            <div id="a"><span></span><br><span></span></div>
            <div id="b"><span></span><br><span></span></div>
            <div id="c"><span></span><br><span></span></div>
        </div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get_y = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            tree.get(slot).expect("box").bounds.y
        };
        let target_y = get_y("target") + 3.0;
        assert!((get_y("a") - target_y - 20.0).abs() < 1.0);
        assert!((get_y("b") - target_y - 0.0).abs() < 1.0);
        assert!((get_y("c") - target_y - 55.0).abs() < 1.0);
    }

    #[test]
    fn flex_wrap_negative_margin_clamps_line_breaking() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            #flex {
                display: flex;
                flex-wrap: wrap;
                width: 100px;
                height: 100px;
                padding: 10px;
                gap: 10px;
            }
            #flex > div { flex-grow: 1; }
        </style><div id="flex">
            <div id="i1" style="width: 150px;"></div>
            <div id="i2" style="width: 0px; max-width: 10px; margin-left: -50px; margin-right: -50px;"></div>
            <div id="i3" style="width: 0px;"></div>
            <div id="i4" style="max-width: 50px;"></div>
        </div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get_w = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            tree.get(slot).expect("box").bounds.width
        };
        assert!((get_w("i2") - 10.0).abs() < 1.0);
        assert!((get_w("i3") - 120.0).abs() < 1.0);
        assert!((get_w("i4") - 50.0).abs() < 1.0);
    }

    #[test]
    fn flex_align_baseline_vertical_rl_multicol() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .target {
                display: flex;
                inline-size: 200px;
                line-height: 0;
                padding: 10px;
                writing-mode: vertical-rl;
                align-items: first baseline;
            }
            .target > div { font-size: 20px; }
            .multicol { columns: 3; column-fill: auto; padding: 10px; border: solid 10px; }
            .multicol > div { break-inside: avoid; break-before: column; break-after: column; }
            span { display: inline-block; width: 1em; height: 1em; }
        </style><div class="target" id="t">
            <div id="sib"><span></span></div>
            <div class="multicol" id="mc">
                <div style="font-size: 10px;"><span></span><br><span></span><br><span></span></div>
                <div style="font-size: 30px;"><span></span><br><span></span><br><span></span></div>
                <div style="font-size: 20px;"><span></span><br><span></span><br><span></span></div>
            </div>
        </div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get_x = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            tree.get(slot).expect("box").bounds.x
        };
        assert!((get_x("mc") - get_x("t") - 10.0).abs() < 1.0);
        assert!((get_x("sib") - get_x("t") - 105.0).abs() < 1.0);
    }
}
