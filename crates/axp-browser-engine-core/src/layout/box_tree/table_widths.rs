//! Table column-width computation (`table-layout: fixed` and `auto`, `<col>`, `colspan`).

use crate::css::{ComputedStyle, Length, StyleMap};

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, SizingMode};
use super::intrinsic_sizing::measure_intrinsic_width;
use super::memo::LayoutMemo;
use super::sizing::resolve_edges;
use super::table_fc::{GridCell, TableParts};
use super::tree::{BoxId, BoxTree};

enum ResolvedColLen {
    Px(f32),
    Pct(f32),
    Auto,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_column_widths(
    tree: &BoxTree,
    table_id: BoxId,
    parts: &mut TableParts,
    avail_w: f32,
    has_explicit_w: bool,
    is_fixed: bool,
    gap_h: f32,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Vec<f32> {
    let cols_spec = tree.table_cols(table_id);
    let spec_cols: usize = cols_spec.iter().map(|c| c.span.max(1) as usize).sum();
    let num_cols = parts.num_cols.max(spec_cols);
    parts.num_cols = num_cols;
    if num_cols == 0 {
        return Vec::new();
    }
    let total_gap = gap_h * (num_cols + 1) as f32;
    let inner_avail = (avail_w - total_gap).max(0.0);

    let mut col_pref: Vec<Option<f32>> = vec![None; num_cols];
    let mut col_pct: Vec<Option<f32>> = vec![None; num_cols];
    let mut c_idx = 0usize;
    for spec in cols_spec {
        let span = spec.span.max(1) as usize;
        let resolved = resolve_col_length(spec.width, inner_avail, space);
        for k in 0..span {
            if c_idx + k < num_cols {
                match resolved {
                    ResolvedColLen::Px(px) => col_pref[c_idx + k] = Some(px),
                    ResolvedColLen::Pct(pct) => col_pct[c_idx + k] = Some(pct),
                    ResolvedColLen::Auto => {}
                }
            }
        }
        c_idx += span;
    }

    if is_fixed {
        return solve_fixed_widths(
            tree,
            parts,
            num_cols,
            inner_avail,
            &mut col_pref,
            &col_pct,
            styles,
            space,
        );
    }
    solve_auto_widths(
        tree,
        parts,
        num_cols,
        inner_avail,
        has_explicit_w,
        gap_h,
        &mut col_pref,
        &mut col_pct,
        styles,
        space,
        fonts,
        memo,
    )
}

fn resolve_col_length(len: Length, avail: f32, space: ConstraintSpace) -> ResolvedColLen {
    match len {
        Length::Px(px) if px.is_finite() => ResolvedColLen::Px(px.max(0.0)),
        Length::Percent(pct) if pct.is_finite() => ResolvedColLen::Pct(pct.clamp(0.0, 100.0)),
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            ResolvedColLen::Auto
        }
        other => other
            .resolve_with_viewport(avail, space.viewport.width, space.viewport.height)
            .map_or(ResolvedColLen::Auto, |px| ResolvedColLen::Px(px.max(0.0))),
    }
}

#[allow(clippy::too_many_arguments)]
fn solve_fixed_widths(
    tree: &BoxTree,
    parts: &TableParts,
    num_cols: usize,
    inner_avail: f32,
    col_pref: &mut [Option<f32>],
    col_pct: &[Option<f32>],
    styles: &StyleMap,
    space: ConstraintSpace,
) -> Vec<f32> {
    let default_style = ComputedStyle::default();
    if let Some(first_row) = parts.rows.first() {
        for &ci in &first_row.cell_indices {
            let cell = &parts.cells[ci];
            let cstyle = tree.box_style_of(cell.box_id, styles, &default_style);
            let h_bp = cell_content_box_h_bp(cstyle, inner_avail, space);
            let span = cell.colspan.max(1) as f32;
            let per = match resolve_col_length(cell.pref_width, inner_avail, space) {
                ResolvedColLen::Px(px) => Some((px + h_bp) / span),
                ResolvedColLen::Pct(pct) => Some((inner_avail * (pct / 100.0) + h_bp) / span),
                ResolvedColLen::Auto => None,
            };
            if let Some(w) = per {
                let end = (cell.col + cell.colspan).min(num_cols);
                for slot in col_pref.iter_mut().take(end).skip(cell.col) {
                    if slot.is_none() {
                        *slot = Some(w);
                    }
                }
            }
        }
    }
    let mut widths = vec![0.0f32; num_cols];
    let mut assigned = 0.0f32;
    let mut auto_count = 0usize;
    for c in 0..num_cols {
        if let Some(px) = col_pref[c] {
            widths[c] = px.max(0.0);
            assigned += widths[c];
        } else if let Some(pct) = col_pct[c] {
            let px = (inner_avail * pct / 100.0).max(0.0);
            widths[c] = px;
            assigned += px;
        } else {
            auto_count += 1;
        }
    }
    if auto_count > 0 {
        let share = ((inner_avail - assigned).max(0.0)) / auto_count as f32;
        for c in 0..num_cols {
            if col_pref[c].is_none() && col_pct[c].is_none() {
                widths[c] = share;
            }
        }
    }
    widths
}

#[allow(clippy::too_many_arguments)]
fn solve_auto_widths(
    tree: &BoxTree,
    parts: &mut TableParts,
    num_cols: usize,
    inner_avail: f32,
    has_explicit_w: bool,
    gap_h: f32,
    col_pref: &mut [Option<f32>],
    col_pct: &mut [Option<f32>],
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Vec<f32> {
    let mut min_w = vec![0.0f32; num_cols];
    let mut max_w = vec![0.0f32; num_cols];
    let default_style = ComputedStyle::default();

    for cell in &mut parts.cells {
        let (cmin, cmax) = measure_cell_widths(tree, cell.box_id, styles, space, fonts, memo);
        cell.min_w = cmin;
        cell.max_w = cmax.max(cmin);
        if cell.colspan == 1 && cell.col < num_cols {
            let c = cell.col;
            min_w[c] = min_w[c].max(cell.min_w);
            max_w[c] = max_w[c].max(cell.max_w);
            match resolve_col_length(cell.pref_width, inner_avail, space) {
                ResolvedColLen::Px(px) => {
                    let cstyle = tree.box_style_of(cell.box_id, styles, &default_style);
                    let border_box_px = px + cell_content_box_h_bp(cstyle, inner_avail, space);
                    col_pref[c] =
                        Some(col_pref[c].map_or(border_box_px, |old| old.max(border_box_px)));
                }
                ResolvedColLen::Pct(pct) => {
                    col_pct[c] = Some(col_pct[c].map_or(pct, |old| old.max(pct)));
                }
                ResolvedColLen::Auto => {}
            }
        }
    }

    for c in 0..num_cols {
        if let Some(px) = col_pref[c] {
            max_w[c] = max_w[c].max(px);
        }
    }

    distribute_colspan_widths_with_prefs(
        &parts.cells,
        num_cols,
        gap_h,
        col_pref,
        &mut min_w,
        &mut max_w,
    );

    let sum_min: f32 = min_w.iter().sum();
    let sum_max: f32 = max_w.iter().sum();
    let any_pct = col_pct.iter().any(Option::is_some);

    if sum_min >= inner_avail && has_explicit_w {
        return min_w;
    }
    if sum_max <= inner_avail && !has_explicit_w && !any_pct {
        return max_w;
    }
    let target_w = if has_explicit_w {
        inner_avail
    } else {
        compute_pct_target_width(&max_w, col_pct, sum_max, inner_avail)
    };
    if sum_max < target_w {
        return expand_auto_widths(max_w, col_pref, col_pct, target_w, sum_max);
    }

    let diff = (sum_max - sum_min).max(0.001);
    let t = ((target_w - sum_min) / diff).clamp(0.0, 1.0);
    min_w
        .iter()
        .zip(max_w.iter())
        .map(|(&lo, &hi)| lo + (hi - lo) * t)
        .collect()
}

fn cell_content_box_h_bp(style: &ComputedStyle, avail_w: f32, space: ConstraintSpace) -> f32 {
    if style.border_box_sizing {
        return 0.0;
    }
    resolve_edges(style, space.for_child(avail_w, None))
        .h_bp()
        .max(0.0)
}

fn compute_pct_target_width(
    max_w: &[f32],
    col_pct: &[Option<f32>],
    sum_max: f32,
    inner_avail: f32,
) -> f32 {
    let mut target = sum_max;
    let mut total_pct = 0.0f32;
    let mut non_pct_max = 0.0f32;
    for (i, &w) in max_w.iter().enumerate() {
        if let Some(pct) = col_pct[i] {
            total_pct += pct;
            if pct > 0.0 {
                target = target.max(w / (pct / 100.0));
            }
        } else {
            non_pct_max += w;
        }
    }
    let rem_pct = (100.0 - total_pct).max(0.0);
    if rem_pct > 0.0 && non_pct_max > 0.0 {
        target = target.max(non_pct_max / (rem_pct / 100.0));
    }
    target.min(inner_avail)
}

fn expand_auto_widths(
    mut widths: Vec<f32>,
    col_pref: &[Option<f32>],
    col_pct: &[Option<f32>],
    target_w: f32,
    sum_max: f32,
) -> Vec<f32> {
    let extra = (target_w - sum_max).max(0.0);
    if extra <= 0.0 {
        return widths;
    }
    let mut total_pct_want = 0.0f32;
    let pct_wants: Vec<(usize, f32)> = col_pct
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let pct = (*p)?;
            let want = (target_w * (pct / 100.0) - widths[i]).max(0.0);
            total_pct_want += want;
            (want > 0.0).then_some((i, want))
        })
        .collect();
    if total_pct_want > 0.0 {
        let scale = (extra / total_pct_want).min(1.0);
        for (i, want) in pct_wants {
            widths[i] += want * scale;
        }
    }

    let remaining = (target_w - widths.iter().sum::<f32>()).max(0.0);
    if remaining <= 0.0 {
        return widths;
    }
    let auto_indices: Vec<usize> = (0..widths.len())
        .filter(|&i| col_pref[i].is_none() && col_pct[i].is_none())
        .collect();
    if !auto_indices.is_empty() {
        distribute_excess(&mut widths, &auto_indices, remaining);
        return widths;
    }
    let fixed_indices: Vec<usize> = (0..widths.len())
        .filter(|&i| col_pref[i].is_some() && col_pct[i].is_none())
        .collect();
    if !fixed_indices.is_empty() {
        distribute_excess(&mut widths, &fixed_indices, remaining);
        return widths;
    }
    let all_indices: Vec<usize> = (0..widths.len()).collect();
    distribute_excess(&mut widths, &all_indices, remaining);
    widths
}

fn distribute_excess(widths: &mut [f32], indices: &[usize], extra: f32) {
    let base_sum: f32 = indices.iter().map(|&i| widths[i].max(0.0)).sum();
    if base_sum > 0.0 {
        for &i in indices {
            widths[i] += extra * (widths[i].max(0.0) / base_sum);
        }
    } else {
        let share = extra / indices.len() as f32;
        for &i in indices {
            widths[i] += share;
        }
    }
}

pub(super) fn distribute_colspan_widths(
    cells: &[GridCell],
    num_cols: usize,
    gap_h: f32,
    min_w: &mut [f32],
    max_w: &mut [f32],
) {
    distribute_colspan_widths_with_prefs(cells, num_cols, gap_h, &[], min_w, max_w);
}

fn distribute_colspan_widths_with_prefs(
    cells: &[GridCell],
    num_cols: usize,
    gap_h: f32,
    col_pref: &[Option<f32>],
    min_w: &mut [f32],
    max_w: &mut [f32],
) {
    for cell in cells {
        if cell.colspan <= 1 {
            continue;
        }
        let end = (cell.col + cell.colspan).min(num_cols);
        let span = end.saturating_sub(cell.col);
        if span == 0 {
            continue;
        }
        let span_gap = gap_h * span.saturating_sub(1) as f32;
        let pref_weights: Option<Vec<f32>> = (col_pref.len() >= end
            && col_pref[cell.col..end].iter().all(Option::is_some))
        .then(|| {
            col_pref[cell.col..end]
                .iter()
                .map(|p| p.unwrap_or(0.0).max(0.0))
                .collect()
        });
        let cur_min: f32 = min_w[cell.col..end].iter().sum::<f32>() + span_gap;
        if cell.min_w > cur_min {
            let extra = cell.min_w - cur_min;
            if let Some(prefs) = pref_weights.as_deref() {
                distribute_span_to_prefs(&mut min_w[cell.col..end], prefs, extra);
            } else {
                distribute_span_extra(&mut min_w[cell.col..end], &max_w[cell.col..end], extra);
            }
        }
        let cur_max: f32 = max_w[cell.col..end].iter().sum::<f32>() + span_gap;
        if cell.max_w > cur_max {
            let slice = &mut max_w[cell.col..end];
            let weights = if slice.iter().any(|&w| w > 0.0) {
                slice.to_vec()
            } else {
                pref_weights.clone().unwrap_or_default()
            };
            distribute_span_extra(slice, &weights, cell.max_w - cur_max);
        }
    }
}

fn distribute_span_to_prefs(slice: &mut [f32], prefs: &[f32], extra: f32) {
    let total_def: f32 = slice
        .iter()
        .zip(prefs)
        .map(|(&c, &p)| (p - c).max(0.0))
        .sum();
    if total_def >= extra && total_def > 0.0 {
        let scale = extra / total_def;
        for (s, &p) in slice.iter_mut().zip(prefs) {
            *s += (p - *s).max(0.0) * scale;
        }
        return;
    }
    for (s, &p) in slice.iter_mut().zip(prefs) {
        *s = s.max(p);
    }
    if extra > total_def {
        distribute_span_extra(slice, prefs, extra - total_def);
    }
}

fn distribute_span_extra(slice: &mut [f32], weights: &[f32], extra: f32) {
    let slice_sum: f32 = slice.iter().map(|w| w.max(0.0)).sum();
    let use_weights = weights.iter().map(|w| w.max(0.0)).sum::<f32>() > 0.0;
    if use_weights {
        let w_sum: f32 = weights.iter().map(|w| w.max(0.0)).sum();
        for (slot, &w) in slice.iter_mut().zip(weights.iter()) {
            *slot += extra * (w.max(0.0) / w_sum);
        }
    } else if slice_sum > 0.0 {
        let snapshot: Vec<f32> = slice.iter().map(|w| w.max(0.0)).collect();
        for (slot, w) in slice.iter_mut().zip(snapshot) {
            *slot += extra * (w / slice_sum);
        }
    } else {
        let share = extra / slice.len() as f32;
        for slot in slice {
            *slot += share;
        }
    }
}

fn measure_cell_widths(
    tree: &BoxTree,
    cell_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (f32, f32) {
    let min_space = ConstraintSpace {
        available_width: AvailableSize::MinContent,
        available_height: AvailableSize::Indefinite,
        pct_base_width: None,
        pct_base_height: None,
        sizing_mode: SizingMode::MinContent,
        viewport: space.viewport,
    };
    let max_space = ConstraintSpace {
        available_width: AvailableSize::MaxContent,
        available_height: AvailableSize::Indefinite,
        pct_base_width: None,
        pct_base_height: None,
        sizing_mode: SizingMode::MaxContent,
        viewport: space.viewport,
    };
    let default_style = ComputedStyle::default();
    let cstyle = tree.box_style_of(cell_id, styles, &default_style);
    let has_pct_width = match cstyle.width {
        Length::Percent(_) => true,
        Length::Calc { pct, .. } => pct.abs() > 0.0,
        _ => false,
    };
    if has_pct_width {
        let edges = resolve_edges(cstyle, min_space);
        let min_inner = measure_intrinsic_width(tree, cell_id, styles, min_space, fonts, memo);
        let max_inner = measure_intrinsic_width(tree, cell_id, styles, max_space, fonts, memo);
        return (
            (min_inner + edges.h_bp()).max(0.0),
            (max_inner + edges.h_bp()).max(0.0),
        );
    }
    let mut floats_min = FloatSpace::new();
    let mut ignored_oof = Vec::new();
    let min_frag = layout_block_box_with_memo(
        tree,
        cell_id,
        styles,
        min_space,
        &mut floats_min,
        fonts,
        &mut ignored_oof,
        memo,
    );
    let mut floats_max = FloatSpace::new();
    ignored_oof.clear();
    let max_frag = layout_block_box_with_memo(
        tree,
        cell_id,
        styles,
        max_space,
        &mut floats_max,
        fonts,
        &mut ignored_oof,
        memo,
    );
    (min_frag.width.max(0.0), max_frag.width.max(0.0))
}

/// Expand solved column widths proportionally (or equally when all are zero)
/// so their sum matches `target_inner_w`.
pub(super) fn expand_columns_to_width(widths: &mut [f32], target_inner_w: f32) {
    if widths.is_empty() {
        return;
    }
    let current: f32 = widths.iter().sum();
    let extra = (target_inner_w - current).max(0.0);
    if extra <= 0.0 {
        return;
    }
    let all_indices: Vec<usize> = (0..widths.len()).collect();
    distribute_excess(widths, &all_indices, extra);
}

/// Measure the maximum min-content border+margin width contribution across captions.
///
/// An explicit pixel `width` overrides the caption's content min-content width.
/// Percentage widths resolve against the final table width and do not inflate auto tables.
pub(super) fn measure_caption_min_width(
    tree: &BoxTree,
    top_captions: &[BoxId],
    bottom_captions: &[BoxId],
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let default_style = ComputedStyle::default();
    let mut max_w = 0.0f32;
    for &cap_id in top_captions.iter().chain(bottom_captions.iter()) {
        let cap_style = tree.box_style_of(cap_id, styles, &default_style);
        let cap_edges = resolve_edges(cap_style, space.for_child(0.0, None));
        let h_margin = cap_edges.margin[3].max(0.0) + cap_edges.margin[1].max(0.0);
        let cap_w = caption_min_width_for(
            tree, cap_id, cap_style, cap_edges, h_margin, styles, space, fonts, memo,
        );
        max_w = max_w.max(cap_w);
    }
    max_w
}

#[allow(clippy::too_many_arguments)]
fn caption_min_width_for(
    tree: &BoxTree,
    cap_id: BoxId,
    cap_style: &ComputedStyle,
    cap_edges: BoxEdgesResolved,
    h_margin: f32,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    match cap_style.width {
        Length::Px(px) if px.is_finite() => {
            let border_box = if cap_style.border_box_sizing {
                px.max(0.0)
            } else {
                px.max(0.0) + cap_edges.h_bp()
            };
            border_box + h_margin
        }
        Length::Percent(_) => 0.0,
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            let mut local_floats = FloatSpace::new();
            let mut ignored_oof = Vec::new();
            let min_space = ConstraintSpace {
                available_width: AvailableSize::MinContent,
                available_height: AvailableSize::Indefinite,
                pct_base_width: None,
                pct_base_height: None,
                sizing_mode: SizingMode::MinContent,
                viewport: space.viewport,
            };
            let frag = layout_block_box_with_memo(
                tree,
                cap_id,
                styles,
                min_space,
                &mut local_floats,
                fonts,
                &mut ignored_oof,
                memo,
            );
            frag.width.max(0.0) + h_margin
        }
        other => {
            if let Some(px) =
                other.resolve_with_viewport(0.0, space.viewport.width, space.viewport.height)
                && px.is_finite()
            {
                let border_box = if cap_style.border_box_sizing {
                    px.max(0.0)
                } else {
                    px.max(0.0) + cap_edges.h_bp()
                };
                border_box + h_margin
            } else {
                0.0
            }
        }
    }
}

fn col_placed(
    box_id: BoxId,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    children: Vec<super::fc::PlacedChild>,
) -> super::fc::PlacedChild {
    super::fc::PlacedChild {
        box_id,
        x,
        y,
        fragment: std::sync::Arc::new(super::fc::Fragment {
            width: w,
            height: h,
            overflow_width: w,
            overflow_height: h,
            children,
            ..super::fc::Fragment::default()
        }),
    }
}

fn collect_col_nodes(t: &BoxTree, table_id: BoxId, s: &StyleMap, d: &ComputedStyle) -> Vec<BoxId> {
    use super::table_fc::{is_anon_col_only_cell, is_col_or_group};
    let mut out = Vec::new();
    for &cid in t.children(table_id) {
        if is_col_or_group(t, cid, s, d) {
            out.push(cid);
        } else if t
            .get(cid)
            .is_some_and(|n| n.kind == super::tree::BoxKind::TableRow && n.dom_slot.is_none())
        {
            for &cell in t.children(cid) {
                if is_anon_col_only_cell(t, cell, s, d) {
                    out.extend(
                        t.children(cell)
                            .iter()
                            .copied()
                            .filter(|&g| is_col_or_group(t, g, s, d)),
                    );
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_table_col_boxes(
    tree: &BoxTree,
    table_id: BoxId,
    col_widths: &[f32],
    origin_x: f32,
    origin_y: f32,
    gap_h: f32,
    gap_v: f32,
    total_grid_h: f32,
    styles: &StyleMap,
    out: &mut Vec<super::fc::PlacedChild>,
) {
    let default_style = ComputedStyle::default();
    let col_h = (total_grid_h - 2.0 * gap_v).max(0.0);
    let col_y = origin_y + gap_v;
    let mut col_idx = 0usize;
    let mut cur_x = origin_x + gap_h;

    for cid in collect_col_nodes(tree, table_id, styles, &default_style) {
        let disp = tree
            .box_style_of(cid, styles, &default_style)
            .display_computed
            .as_deref();
        if disp == Some("table-column-group") {
            let group_cols: Vec<BoxId> = tree
                .children(cid)
                .iter()
                .copied()
                .filter(|&gid| {
                    tree.box_style_of(gid, styles, &default_style)
                        .display_computed
                        .as_deref()
                        == Some("table-column")
                })
                .collect();
            let mut group_w = 0.0f32;
            let mut group_children = Vec::with_capacity(group_cols.len());
            for (idx, col_id) in group_cols.iter().copied().enumerate() {
                if idx > 0 {
                    group_w += gap_h;
                }
                let cw = col_widths.get(col_idx).copied().unwrap_or(0.0);
                group_children.push(col_placed(col_id, group_w, 0.0, cw, col_h, Vec::new()));
                group_w += cw;
                col_idx += 1;
            }
            if group_cols.is_empty() {
                group_w = col_widths.get(col_idx).copied().unwrap_or(0.0);
                col_idx += 1;
            }
            out.push(col_placed(
                cid,
                cur_x,
                col_y,
                group_w,
                col_h,
                group_children,
            ));
            cur_x += group_w + gap_h;
        } else if disp == Some("table-column") {
            let cw = col_widths.get(col_idx).copied().unwrap_or(0.0);
            out.push(col_placed(cid, cur_x, col_y, cw, col_h, Vec::new()));
            cur_x += cw + gap_h;
            col_idx += 1;
        }
    }
}

pub(super) fn distribute_row_heights(
    cells: &[GridCell],
    cell_frags: &[super::fc::Fragment],
    row_heights: &mut [f32],
    row_fixed: &[bool],
    gap_v: f32,
    target_grid_h: Option<f32>,
) {
    let num_rows = row_heights.len();
    for (ci, cell) in cells.iter().enumerate() {
        if cell.rowspan <= 1 {
            continue;
        }
        let end_r = (cell.row + cell.rowspan).min(num_rows);
        let span_r = end_r.saturating_sub(cell.row);
        if span_r == 0 {
            continue;
        }
        let cur_h = row_heights[cell.row..end_r].iter().sum::<f32>()
            + gap_v * span_r.saturating_sub(1) as f32;
        if cell_frags[ci].height > cur_h {
            let extra = (cell_frags[ci].height - cur_h) / span_r as f32;
            for rh in &mut row_heights[cell.row..end_r] {
                *rh += extra;
            }
        }
    }
    let Some(target_h) = target_grid_h.filter(|_| num_rows > 0) else {
        return;
    };
    let cur_grid_h = row_heights.iter().sum::<f32>() + gap_v * (num_rows + 1) as f32;
    if target_h <= cur_grid_h {
        return;
    }
    let rem = target_h - cur_grid_h;
    let auto_count = row_fixed.iter().filter(|&&f| !f).count();
    let extra = rem / if auto_count > 0 { auto_count } else { num_rows } as f32;
    for (rh, &fixed) in row_heights.iter_mut().zip(row_fixed.iter()) {
        if auto_count == 0 || !fixed {
            *rh += extra;
        }
    }
}

pub(super) fn resolve_row_height_hint(len: Length, space: ConstraintSpace) -> Option<f32> {
    let vp = space.viewport;
    let px = match len {
        Length::Percent(_) => {
            len.resolve_with_viewport(space.pct_base_height?, vp.width, vp.height)?
        }
        Length::Calc { px, pct } => {
            if pct.abs() > 0.0 {
                space.pct_base_height? * pct / 100.0 + px
            } else {
                px
            }
        }
        other => other.resolve_with_viewport(0.0, vp.width, vp.height)?,
    };
    (px.is_finite() && px > 0.0).then_some(px)
}
