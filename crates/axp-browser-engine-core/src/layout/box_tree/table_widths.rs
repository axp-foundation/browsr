//! Table column-width computation (`table-layout: fixed` and `auto`, `<col>`, `colspan`).

use crate::css::{Length, StyleMap};

use super::block_fc::{FontContext, layout_block_box_with_memo};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, SizingMode};
use super::memo::LayoutMemo;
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
        return solve_fixed_widths(parts, num_cols, inner_avail, &mut col_pref, &col_pct, space);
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

fn solve_fixed_widths(
    parts: &TableParts,
    num_cols: usize,
    inner_avail: f32,
    col_pref: &mut [Option<f32>],
    col_pct: &[Option<f32>],
    space: ConstraintSpace,
) -> Vec<f32> {
    if let Some(first_row) = parts.rows.first() {
        for &ci in &first_row.cell_indices {
            let cell = &parts.cells[ci];
            let per = match resolve_col_length(cell.pref_width, inner_avail, space) {
                ResolvedColLen::Px(px) => Some(px / cell.colspan.max(1) as f32),
                ResolvedColLen::Pct(pct) => {
                    Some(inner_avail * (pct / 100.0) / cell.colspan.max(1) as f32)
                }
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
                    col_pref[c] = Some(col_pref[c].map_or(px, |old| old.max(px)));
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

    distribute_colspan_widths(&parts.cells, num_cols, gap_h, &mut min_w, &mut max_w);

    let sum_min: f32 = min_w.iter().sum();
    let sum_max: f32 = max_w.iter().sum();
    let any_pct = col_pct.iter().any(Option::is_some);

    if sum_min >= inner_avail && has_explicit_w {
        return min_w;
    }
    if sum_max <= inner_avail && !has_explicit_w && !any_pct {
        return max_w;
    }
    if sum_max < inner_avail && (has_explicit_w || any_pct) {
        return expand_auto_widths(max_w, col_pct, inner_avail, sum_max, num_cols);
    }

    let diff = (sum_max - sum_min).max(0.001);
    let t = ((inner_avail - sum_min) / diff).clamp(0.0, 1.0);
    min_w
        .iter()
        .zip(max_w.iter())
        .map(|(&lo, &hi)| lo + (hi - lo) * t)
        .collect()
}

fn expand_auto_widths(
    mut widths: Vec<f32>,
    col_pct: &[Option<f32>],
    inner_avail: f32,
    sum_max: f32,
    num_cols: usize,
) -> Vec<f32> {
    let extra = (inner_avail - sum_max).max(0.0);
    let pct_indices: Vec<usize> = col_pct
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.map(|_| i))
        .collect();
    if !pct_indices.is_empty() {
        let pct_sum: f32 = pct_indices
            .iter()
            .filter_map(|&i| col_pct[i])
            .sum::<f32>()
            .max(1.0);
        for i in pct_indices {
            widths[i] += extra * (col_pct[i].unwrap_or(0.0) / pct_sum);
        }
        return widths;
    }
    let total_w = sum_max.max(0.0);
    for w in &mut widths {
        *w += if total_w > 0.0 {
            extra * (*w / total_w)
        } else {
            extra / num_cols as f32
        };
    }
    widths
}

pub(super) fn distribute_colspan_widths(
    cells: &[GridCell],
    num_cols: usize,
    gap_h: f32,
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
        let cur_min: f32 = min_w[cell.col..end].iter().sum::<f32>() + span_gap;
        if cell.min_w > cur_min {
            let extra = (cell.min_w - cur_min) / span as f32;
            for w in &mut min_w[cell.col..end] {
                *w += extra;
            }
        }
        let cur_max: f32 = max_w[cell.col..end].iter().sum::<f32>() + span_gap;
        if cell.max_w > cur_max {
            let extra = (cell.max_w - cur_max) / span as f32;
            for w in &mut max_w[cell.col..end] {
                *w += extra;
            }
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
    let mut floats_min = FloatSpace::new();
    let min_space = ConstraintSpace {
        available_width: AvailableSize::MinContent,
        available_height: AvailableSize::Indefinite,
        pct_base_width: None,
        pct_base_height: None,
        sizing_mode: SizingMode::MinContent,
        viewport: space.viewport,
    };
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
    let max_space = ConstraintSpace {
        available_width: AvailableSize::MaxContent,
        available_height: AvailableSize::Indefinite,
        pct_base_width: None,
        pct_base_height: None,
        sizing_mode: SizingMode::MaxContent,
        viewport: space.viewport,
    };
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
