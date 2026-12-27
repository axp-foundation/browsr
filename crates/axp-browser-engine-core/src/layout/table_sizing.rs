//! Column sizing, row height distribution, caption placement, and helper math for table layout.

#![allow(dead_code)]

use crate::css::{
    BorderCollapse, BorderSideStyle, BorderSides, CaptionSide, ComputedStyle, EmptyCells, Length,
    TableLayoutMode, TableStyleProps,
};

use super::table_layout::{
    GridGeometry, PlacedCell, PlacedRow, TableCaptionPlacement, TableCellPlacement,
    TableIntrinsicSize, TableRowPlacement, TableSection,
};
use super::tree::Rect;

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_columns(
    cc: usize,
    avail_w: f32,
    explicit_w: bool,
    hints: &[Length],
    cells: &[PlacedCell],
    geom: &GridGeometry,
    mode: TableLayoutMode,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> Vec<f32> {
    if cc == 0 {
        return Vec::new();
    }
    if mode == TableLayoutMode::Fixed {
        compute_fixed_cols(cc, avail_w, explicit_w, hints, cells, geom.h_space)
    } else {
        compute_auto_cols(cc, avail_w, explicit_w, hints, cells, geom.h_space, measure)
    }
}

fn compute_fixed_cols(
    cc: usize,
    avail_w: f32,
    explicit_w: bool,
    hints: &[Length],
    cells: &[PlacedCell],
    h_space: f32,
) -> Vec<f32> {
    let mut fixed: Vec<Option<f32>> = vec![None; cc];
    for (c, &hint) in hints.iter().enumerate().take(cc) {
        fixed[c] = resolve_length_px(hint, avail_w);
    }
    for cell in cells.iter().filter(|c| c.row == 0) {
        let Some(w) = resolve_length_px(cell.raw.style_width, avail_w) else {
            continue;
        };
        let span = cell.raw.colspan.max(1);
        let share = (w + cell_insets_x(cell) - span.saturating_sub(1) as f32 * h_space).max(0.0)
            / span as f32;
        for slot in fixed
            .iter_mut()
            .take((cell.col + span).min(cc))
            .skip(cell.col)
        {
            slot.get_or_insert(share);
        }
    }
    let used: f32 = fixed.iter().flatten().copied().sum();
    let autos = fixed.iter().filter(|w| w.is_none()).count();
    let each = if autos > 0 {
        (avail_w - used).max(0.0) / autos as f32
    } else {
        0.0
    };
    let mut out: Vec<f32> = fixed.into_iter().map(|s| s.unwrap_or(each)).collect();
    if autos == 0 && explicit_w && used < avail_w {
        distribute_deficit(&mut out, avail_w - used);
    }
    out
}

fn compute_auto_cols(
    cc: usize,
    avail_w: f32,
    explicit_w: bool,
    hints: &[Length],
    cells: &[PlacedCell],
    h_space: f32,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> Vec<f32> {
    let (mut min_w, mut max_w, mut pct) =
        (vec![0.0_f32; cc], vec![0.0_f32; cc], vec![None::<f32>; cc]);
    for (c, &hint) in hints.iter().enumerate().take(cc) {
        match hint {
            Length::Px(px) => {
                let v = clean_pos(px);
                min_w[c] = min_w[c].max(v);
                max_w[c] = max_w[c].max(v);
            }
            Length::Percent(p) if p.is_finite() && p > 0.0 => {
                pct[c] = Some(pct[c].unwrap_or(0.0).max(p));
            }
            _ => {}
        }
    }
    for cell in cells.iter().filter(|c| c.raw.colspan == 1 && c.col < cc) {
        let (lo, hi) = measure_cell_widths(cell, measure);
        min_w[cell.col] = min_w[cell.col].max(lo);
        max_w[cell.col] = max_w[cell.col].max(hi);
        if let Length::Percent(p) = cell.raw.style_width
            && p.is_finite()
            && p > 0.0
        {
            pct[cell.col] = Some(pct[cell.col].unwrap_or(0.0).max(p));
        }
    }
    for cell in cells.iter().filter(|c| c.raw.colspan > 1 && c.col < cc) {
        let (lo, hi) = measure_cell_widths(cell, measure);
        let end = (cell.col + cell.raw.colspan).min(cc);
        let gap = (end - cell.col).saturating_sub(1) as f32 * h_space;
        let cur_lo = min_w[cell.col..end].iter().copied().sum::<f32>() + gap;
        if lo > cur_lo {
            distribute_deficit(&mut min_w[cell.col..end], lo - cur_lo);
        }
        let cur_hi = max_w[cell.col..end].iter().copied().sum::<f32>() + gap;
        if hi > cur_hi {
            distribute_deficit(&mut max_w[cell.col..end], hi - cur_hi);
        }
    }
    for (c, &p_opt) in pct.iter().enumerate() {
        if let Some(p) = p_opt {
            max_w[c] = max_w[c].max((avail_w * p / 100.0).max(min_w[c]));
        }
    }
    resolve_auto_widths(&min_w, &max_w, avail_w, explicit_w)
}

fn measure_cell_widths(
    cell: &PlacedCell,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> (f32, f32) {
    let inset_x = cell_insets_x(cell);
    let m = cell
        .raw
        .slot_index
        .map_or_else(TableIntrinsicSize::default, |s| measure(s, None));
    let (mut lo, mut hi) = (
        clean_pos(m.min_width) + inset_x,
        clean_pos(m.max_width).max(clean_pos(m.min_width)) + inset_x,
    );
    if let Length::Px(px) = cell.raw.style_width {
        let fixed = clean_pos(px) + inset_x;
        (lo, hi) = (lo.max(fixed), hi.max(fixed));
    }
    (lo, hi)
}

fn resolve_auto_widths(min_w: &[f32], max_w: &[f32], avail_w: f32, explicit_w: bool) -> Vec<f32> {
    let (total_min, total_max): (f32, f32) =
        (min_w.iter().copied().sum(), max_w.iter().copied().sum());
    if total_max <= avail_w {
        let mut out = max_w.to_vec();
        if explicit_w && avail_w > total_max {
            distribute_proportional(&mut out, avail_w - total_max);
        }
        return out;
    }
    if total_min >= avail_w {
        return min_w.to_vec();
    }
    let ratio = (avail_w - total_min) / (total_max - total_min).max(f32::EPSILON);
    min_w
        .iter()
        .zip(max_w)
        .map(|(&lo, &hi)| lo + (hi - lo).max(0.0) * ratio)
        .collect()
}

pub(super) fn compute_row_heights(
    rows: &[PlacedRow],
    cells: &[PlacedCell],
    col_widths: &[f32],
    geom: &GridGeometry,
    explicit_h: Option<f32>,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> Vec<f32> {
    let mut heights = vec![0.0_f32; rows.len()];
    for row in rows {
        if let Length::Px(px) = row.style_height
            && let Some(h) = heights.get_mut(row.row_index)
        {
            *h = h.max(clean_pos(px));
        }
    }
    for cell in cells
        .iter()
        .filter(|c| c.rowspan == 1 && c.row < rows.len())
    {
        heights[cell.row] =
            heights[cell.row].max(measure_cell_height(cell, col_widths, geom.h_space, measure));
    }
    for cell in cells.iter().filter(|c| c.rowspan > 1 && c.row < rows.len()) {
        let h = measure_cell_height(cell, col_widths, geom.h_space, measure);
        let end = (cell.row + cell.rowspan).min(rows.len());
        let cur = heights[cell.row..end].iter().copied().sum::<f32>()
            + (end - cell.row).saturating_sub(1) as f32 * geom.v_space;
        if h > cur {
            distribute_deficit(&mut heights[cell.row..end], h - cur);
        }
    }
    if let Some(target_h) = explicit_h {
        let avail_h = (target_h - geom.gaps_y).max(0.0);
        let sum_h: f32 = heights.iter().copied().sum();
        if avail_h > sum_h && !heights.is_empty() {
            distribute_proportional(&mut heights, avail_h - sum_h);
        }
    }
    heights
}

fn measure_cell_height(
    c: &PlacedCell,
    col_w: &[f32],
    h_space: f32,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> f32 {
    let cw = (span_extent(col_w, c.col, c.raw.colspan, h_space) - cell_insets_x(c)).max(0.0);
    let m = c
        .raw
        .slot_index
        .map_or_else(TableIntrinsicSize::default, |s| measure(s, Some(cw)));
    let base = clean_pos(m.height) + cell_insets_y(c);
    if let Length::Px(px) = c.raw.style_height {
        base.max(clean_pos(px) + cell_insets_y(c))
    } else {
        base
    }
}

pub(super) fn layout_captions(
    raw: &[(u32, CaptionSide)],
    gw: f32,
    gh: f32,
    m: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> (Vec<TableCaptionPlacement>, f32, f32) {
    let (mut out, mut y) = (Vec::with_capacity(raw.len()), 0.0_f32);
    for &(slot, side) in raw.iter().filter(|(_, s)| *s == CaptionSide::Top) {
        let h = clean_pos(m(slot, Some(gw)).height);
        out.push(TableCaptionPlacement {
            slot_index: slot,
            side,
            rect: Rect {
                x: 0.0,
                y,
                width: gw,
                height: h,
            },
        });
        y += h;
    }
    let grid_y = y;
    y += gh;
    for &(slot, side) in raw.iter().filter(|(_, s)| *s == CaptionSide::Bottom) {
        let h = clean_pos(m(slot, Some(gw)).height);
        out.push(TableCaptionPlacement {
            slot_index: slot,
            side,
            rect: Rect {
                x: 0.0,
                y,
                width: gw,
                height: h,
            },
        });
        y += h;
    }
    (out, grid_y, y)
}

pub(super) fn build_row_placements(
    rows: &[PlacedRow],
    row_y: &[f32],
    row_h: &[f32],
    gw: f32,
) -> Vec<TableRowPlacement> {
    rows.iter()
        .map(|r| TableRowPlacement {
            slot_index: r.slot_index,
            row_index: r.row_index,
            section: r.section,
            rect: Rect {
                x: 0.0,
                y: row_y.get(r.row_index).copied().unwrap_or(0.0),
                width: gw,
                height: row_h.get(r.row_index).copied().unwrap_or(0.0),
            },
        })
        .collect()
}

pub(super) fn build_cell_placements(
    cells: &[PlacedCell],
    col_x: &[f32],
    col_w: &[f32],
    row_y: &[f32],
    row_h: &[f32],
    geom: &GridGeometry,
    props: TableStyleProps,
) -> Vec<TableCellPlacement> {
    let hide_empty =
        props.border_collapse == BorderCollapse::Separate && props.empty_cells == EmptyCells::Hide;
    cells
        .iter()
        .map(|c| TableCellPlacement {
            slot_index: c.raw.slot_index,
            row: c.row,
            col: c.col,
            colspan: c.raw.colspan,
            rowspan: c.rowspan,
            rect: Rect {
                x: col_x.get(c.col).copied().unwrap_or(0.0),
                y: row_y.get(c.row).copied().unwrap_or(0.0),
                width: span_extent(col_w, c.col, c.raw.colspan, geom.h_space),
                height: span_extent(row_h, c.row, c.rowspan, geom.v_space),
            },
            border_widths: c.used_borders,
            is_empty: c.raw.is_empty,
            paint_box: !(hide_empty && c.raw.is_empty),
            in_header: c.section == TableSection::Header,
            in_footer: c.section == TableSection::Footer,
        })
        .collect()
}

pub(super) fn cell_borders(style: Option<&ComputedStyle>) -> BorderSides {
    let Some(s) = style else {
        return BorderSides::default();
    };
    if s.border_sides.used_widths().iter().any(|&w| w > 0.0) {
        return s.border_sides;
    }
    let bw = clean_pos(s.border_width);
    if bw == 0.0 {
        return s.border_sides;
    }
    let mut sides = s.border_sides;
    for edge in [
        &mut sides.top,
        &mut sides.right,
        &mut sides.bottom,
        &mut sides.left,
    ] {
        edge.width = bw;
        if edge.style == BorderSideStyle::None {
            edge.style = BorderSideStyle::Solid;
        }
    }
    sides
}

fn cell_insets_x(c: &PlacedCell) -> f32 {
    c.raw.padding[1] + c.raw.padding[3] + c.used_borders[1] + c.used_borders[3]
}

fn cell_insets_y(c: &PlacedCell) -> f32 {
    c.raw.padding[0] + c.raw.padding[2] + c.used_borders[0] + c.used_borders[2]
}

pub(super) fn prefix_positions(sizes: &[f32], start: f32, gap: f32) -> Vec<f32> {
    let (mut out, mut cur) = (Vec::with_capacity(sizes.len()), start);
    for &sz in sizes {
        out.push(cur);
        cur += sz + gap;
    }
    out
}

fn span_extent(sizes: &[f32], start: usize, span: usize, gap: f32) -> f32 {
    let end = (start + span).min(sizes.len());
    if start >= end {
        return 0.0;
    }
    sizes[start..end].iter().copied().sum::<f32>() + (end - start).saturating_sub(1) as f32 * gap
}

fn distribute_deficit(slice: &mut [f32], deficit: f32) {
    if slice.is_empty() || deficit <= 0.0 {
        return;
    }
    let each = deficit / slice.len() as f32;
    for v in slice {
        *v += each;
    }
}

fn distribute_proportional(slice: &mut [f32], extra: f32) {
    let sum: f32 = slice.iter().copied().sum();
    if sum > 0.0 && extra > 0.0 {
        for v in slice {
            *v += extra * (*v / sum);
        }
    } else {
        distribute_deficit(slice, extra);
    }
}

pub(super) fn resolve_length_px(len: Length, basis: f32) -> Option<f32> {
    match len {
        Length::Px(px) if px.is_finite() => Some(px.max(0.0)),
        Length::Percent(p) if p.is_finite() && basis > 0.0 => Some((basis * p / 100.0).max(0.0)),
        Length::Calc { px, pct } if px.is_finite() && pct.is_finite() => {
            Some((px + basis * pct / 100.0).max(0.0))
        }
        _ => None,
    }
}

pub(super) fn clean_pos(val: f32) -> f32 {
    if val.is_finite() { val.max(0.0) } else { 0.0 }
}
