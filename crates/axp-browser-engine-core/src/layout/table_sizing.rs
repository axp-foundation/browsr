//! Column sizing, row height distribution, caption placement, and helper math for table layout.

#![allow(dead_code)]

use crate::css::{
    BorderCollapse, BorderSide, BorderSideStyle, BorderSides, CaptionSide, ComputedStyle,
    EmptyCells, Length, StyleMap, TableLayoutMode, TableStyleProps,
};
use crate::dom::SlabDom;

use super::table_layout::{
    GridGeometry, PlacedCell, PlacedRow, RawCaption, RawCol, TableCaptionPlacement,
    TableCellPlacement, TableColPlacement, TableIntrinsicSize, TableRowPlacement, TableSection,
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
    if mode == TableLayoutMode::Fixed && explicit_w {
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
        let inset = if cell.raw.border_box_sizing {
            0.0
        } else {
            cell_insets_x(cell)
        };
        let share = (w + inset - span.saturating_sub(1) as f32 * h_space).max(0.0) / span as f32;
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
    let (mut min_w, mut max_w, mut pct, mut fixed) = (
        vec![0.0_f32; cc],
        vec![0.0_f32; cc],
        vec![None::<f32>; cc],
        vec![false; cc],
    );
    for (c, &hint) in hints.iter().enumerate().take(cc) {
        match hint {
            Length::Px(px) => {
                let v = clean_pos(px);
                min_w[c] = min_w[c].max(v);
                max_w[c] = max_w[c].max(v);
                fixed[c] = true;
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
            distribute_colspan_deficit(
                &mut min_w[cell.col..end],
                &fixed[cell.col..end],
                lo - cur_lo,
            );
        }
        let cur_hi = max_w[cell.col..end].iter().copied().sum::<f32>() + gap;
        if hi > cur_hi {
            distribute_colspan_deficit(
                &mut max_w[cell.col..end],
                &fixed[cell.col..end],
                hi - cur_hi,
            );
        }
    }
    if explicit_w {
        for (c, &p_opt) in pct.iter().enumerate() {
            if let Some(p) = p_opt {
                max_w[c] = max_w[c].max((avail_w * p / 100.0).max(min_w[c]));
            }
        }
        return resolve_auto_widths_with_pct(&min_w, &max_w, &pct, &fixed, avail_w);
    }
    let total_pct: f32 = pct.iter().flatten().copied().sum();
    if total_pct > 0.0 && total_pct <= 100.0 {
        let mut req_total = 0.0_f32;
        for (c, &p_opt) in pct.iter().enumerate() {
            if let Some(p) = p_opt {
                req_total = req_total.max(max_w[c] / (p / 100.0));
            }
        }
        if req_total > 0.0 && req_total <= avail_w {
            let mut out = max_w.clone();
            let pct_used: f32 = pct
                .iter()
                .enumerate()
                .filter_map(|(c, p)| p.map(|pv| (req_total * pv / 100.0).max(min_w[c])))
                .sum();
            let rem_non_pct = (req_total - pct_used).max(0.0);
            let non_pct_sum: f32 = pct
                .iter()
                .enumerate()
                .filter(|(_, p)| p.is_none())
                .map(|(c, _)| max_w[c])
                .sum();
            for (c, &p_opt) in pct.iter().enumerate() {
                if let Some(pv) = p_opt {
                    out[c] = (req_total * pv / 100.0).max(min_w[c]);
                } else if non_pct_sum > 0.0 {
                    out[c] = max_w[c].max(rem_non_pct * (max_w[c] / non_pct_sum));
                } else {
                    out[c] = max_w[c].max(rem_non_pct);
                }
            }
            return out;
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
    let (lo, mut hi) = (
        clean_pos(m.min_width) + inset_x,
        clean_pos(m.max_width).max(clean_pos(m.min_width)) + inset_x,
    );
    if let Length::Px(px) = cell.raw.style_width {
        let fixed = if cell.raw.border_box_sizing {
            clean_pos(px)
        } else {
            clean_pos(px) + inset_x
        };
        hi = hi.max(fixed);
    }
    (lo, hi)
}

fn resolve_auto_widths_with_pct(
    min_w: &[f32],
    max_w: &[f32],
    pct: &[Option<f32>],
    fixed: &[bool],
    avail_w: f32,
) -> Vec<f32> {
    let total_max: f32 = max_w.iter().copied().sum();
    if total_max <= avail_w {
        let mut out = max_w.to_vec();
        let extra = avail_w - total_max;
        if extra > 0.0 {
            let auto_idx: Vec<usize> = pct
                .iter()
                .zip(fixed)
                .enumerate()
                .filter(|(_, (p, f))| p.is_none() && !**f)
                .map(|(i, _)| i)
                .collect();
            let non_pct_idx: Vec<usize> = if !auto_idx.is_empty() {
                auto_idx
            } else {
                pct.iter()
                    .enumerate()
                    .filter(|(_, p)| p.is_none())
                    .map(|(i, _)| i)
                    .collect()
            };
            if non_pct_idx.is_empty() {
                distribute_proportional(&mut out, extra);
            } else {
                distribute_to_indices(&mut out, &non_pct_idx, extra);
            }
        }
        return out;
    }
    resolve_auto_widths(min_w, max_w, avail_w, true)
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
    let (mut heights, mut fixed_row) = (vec![0.0_f32; rows.len()], vec![false; rows.len()]);
    for row in rows {
        if let Some(h) = resolve_length_px(row.style_height, explicit_h.unwrap_or(0.0))
            && let Some(slot) = heights.get_mut(row.row_index)
        {
            *slot = slot.max(h);
            fixed_row[row.row_index] |=
                matches!(row.style_height, Length::Px(_) | Length::Calc { .. });
        }
    }
    for cell in cells
        .iter()
        .filter(|c| c.rowspan == 1 && c.row < rows.len())
    {
        heights[cell.row] = heights[cell.row].max(measure_cell_height(
            cell,
            col_widths,
            geom.h_space,
            explicit_h,
            measure,
        ));
    }
    for cell in cells.iter().filter(|c| c.rowspan > 1 && c.row < rows.len()) {
        let h = measure_cell_height(cell, col_widths, geom.h_space, explicit_h, measure);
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
            let auto: Vec<usize> = fixed_row
                .iter()
                .enumerate()
                .filter_map(|(i, f)| (!f).then_some(i))
                .collect();
            if auto.is_empty() {
                distribute_proportional(&mut heights, avail_h - sum_h);
            } else {
                distribute_to_indices(&mut heights, &auto, avail_h - sum_h);
            }
        }
    }
    heights
}

fn measure_cell_height(
    c: &PlacedCell,
    col_w: &[f32],
    h_space: f32,
    explicit_h: Option<f32>,
    measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> f32 {
    let cw = (span_extent(col_w, c.col, c.raw.colspan, h_space) - cell_insets_x(c)).max(0.0);
    let m = c
        .raw
        .slot_index
        .map_or_else(TableIntrinsicSize::default, |s| measure(s, Some(cw)));
    let base = clean_pos(m.height) + cell_insets_y(c);
    let resolved = match c.raw.style_height {
        Length::Px(px) if px.is_finite() => Some(clean_pos(px)),
        Length::Percent(p) if p.is_finite() => explicit_h.map(|th| (th * p / 100.0).max(0.0)),
        Length::Calc { px, pct } if px.is_finite() && pct.is_finite() => {
            Some((px + explicit_h.unwrap_or(0.0) * pct / 100.0).max(0.0))
        }
        _ => None,
    };
    if let Some(h) = resolved {
        base.max(if c.raw.border_box_sizing {
            h
        } else {
            h + cell_insets_y(c)
        })
    } else {
        base
    }
}

pub(super) fn caption_min_width(
    cap: &RawCaption,
    m: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> f32 {
    let horiz = cap.margins[1] + cap.margins[3];
    match cap.width {
        Length::Px(px) if px.is_finite() => clean_pos(px) + horiz,
        Length::Percent(_) => 0.0,
        _ => clean_pos(m(cap.slot_index, None).min_width) + horiz,
    }
}

pub(super) fn layout_captions(
    raw: &[RawCaption],
    gw: f32,
    gh: f32,
    m: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> (Vec<TableCaptionPlacement>, f32, f32) {
    let (mut out, mut y) = (Vec::with_capacity(raw.len()), 0.0_f32);
    let place_one = |cap: &RawCaption, cur_y: &mut f32| -> TableCaptionPlacement {
        let (mt, mr, mb, ml) = (
            cap.margins[0],
            cap.margins[1],
            cap.margins[2],
            cap.margins[3],
        );
        let cap_w = match cap.width {
            Length::Px(px) if px.is_finite() => clean_pos(px),
            Length::Percent(p) if p.is_finite() && gw > 0.0 => (gw * p / 100.0).max(0.0),
            _ => (gw - ml - mr).max(0.0),
        };
        let x = if cap.margin_left_auto && cap.margin_right_auto {
            ((gw - cap_w) * 0.5).max(0.0)
        } else {
            ml
        };
        let measured_h = clean_pos(m(cap.slot_index, Some(cap_w)).height);
        let cap_h = match cap.height {
            Length::Px(px) if px.is_finite() => measured_h.max(clean_pos(px)),
            _ => measured_h,
        };
        let y_pos = *cur_y + mt;
        *cur_y = y_pos + cap_h + mb;
        TableCaptionPlacement {
            slot_index: cap.slot_index,
            side: cap.side,
            rect: Rect {
                x,
                y: y_pos,
                width: cap_w,
                height: cap_h,
            },
        }
    };
    for cap in raw.iter().filter(|c| c.side == CaptionSide::Top) {
        out.push(place_one(cap, &mut y));
    }
    let grid_y = y;
    y += gh;
    for cap in raw.iter().filter(|c| c.side == CaptionSide::Bottom) {
        out.push(place_one(cap, &mut y));
    }
    (out, grid_y, y)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_col_placements(
    raw: &[RawCol],
    col_x: &[f32],
    col_widths: &[f32],
    grid_y: f32,
    grid_h: f32,
    geom: &GridGeometry,
    pad_x: f32,
    pad_y: f32,
) -> Vec<TableColPlacement> {
    let col_body_y = grid_y + geom.outer[0] + pad_y;
    let col_body_h = (grid_h
        - geom.outer[0]
        - geom.outer[2]
        - if geom.collapse {
            0.0
        } else {
            geom.pad[0] + geom.pad[2] + 2.0 * geom.v_space
        })
    .max(0.0);
    raw.iter()
        .map(|rc| TableColPlacement {
            slot_index: rc.slot_index,
            col_start: rc.col_start,
            span: rc.span,
            rect: Rect {
                x: col_x
                    .get(rc.col_start)
                    .copied()
                    .unwrap_or(geom.outer[3] + pad_x),
                y: col_body_y,
                width: span_extent(col_widths, rc.col_start, rc.span, geom.h_space),
                height: col_body_h,
            },
        })
        .collect()
}

pub(super) use super::table_helpers::{
    is_caption_node, is_cell_node, is_col_node, is_colgroup_node, is_replaced_table_child,
    is_row_node, match_section_for,
};

pub(super) fn build_row_placements(
    rows: &[PlacedRow],
    row_y: &[f32],
    row_h: &[f32],
    gw: f32,
    geom: &GridGeometry,
) -> Vec<TableRowPlacement> {
    let (pad_l, pad_r) = if geom.collapse {
        (0.0, 0.0)
    } else {
        (geom.pad[3] + geom.h_space, geom.pad[1] + geom.h_space)
    };
    let rx = geom.outer[3] + pad_l;
    let rw = (gw - geom.outer[1] - geom.outer[3] - pad_l - pad_r).max(0.0);
    rows.iter()
        .map(|r| TableRowPlacement {
            slot_index: r.slot_index,
            row_index: r.row_index,
            section: r.section,
            rect: Rect {
                x: rx,
                y: row_y.get(r.row_index).copied().unwrap_or(0.0),
                width: rw,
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

pub(super) fn span_extent(sizes: &[f32], start: usize, span: usize, gap: f32) -> f32 {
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

fn distribute_colspan_deficit(slice: &mut [f32], fixed: &[bool], deficit: f32) {
    if fixed.iter().all(|&f| f) {
        distribute_proportional(slice, deficit);
    } else {
        distribute_deficit(slice, deficit);
    }
}

fn distribute_to_indices(slice: &mut [f32], idxs: &[usize], extra: f32) {
    let sum: f32 = idxs.iter().map(|&i| slice[i]).sum();
    if sum > 0.0 {
        for &i in idxs {
            slice[i] += extra * (slice[i] / sum);
        }
    } else if !idxs.is_empty() {
        let each = extra / idxs.len() as f32;
        for &i in idxs {
            slice[i] += each;
        }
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

/// Share `extra` width among the columns in proportion to their width.
pub(super) fn widen_columns(mut col_widths: Vec<f32>, extra: f32) -> Vec<f32> {
    if extra > 0.0 && !col_widths.is_empty() {
        let sum: f32 = col_widths.iter().copied().sum();
        if sum > 0.0 {
            for w in &mut col_widths {
                *w += extra * (*w / sum);
            }
        } else {
            let each = extra / col_widths.len() as f32;
            for w in &mut col_widths {
                *w += each;
            }
        }
    }
    col_widths
}

/// Apply one cell or table border edge into the collapsed-border edge matrix.
pub(super) fn apply_edge(
    edges: &mut [Vec<f32>],
    hidden: &mut [Vec<bool>],
    r: usize,
    c: usize,
    side: BorderSide,
) {
    let (Some(w), Some(h)) = (
        edges.get_mut(r).and_then(|row| row.get_mut(c)),
        hidden.get_mut(r).and_then(|row| row.get_mut(c)),
    ) else {
        return;
    };
    if side.style == BorderSideStyle::Hidden {
        (*h, *w) = (true, 0.0);
    } else if !*h {
        *w = w.max(side.used_width());
    }
}

/// Measure intrinsic size of a table cell/caption containing a vertical writing-mode descendant.
pub(super) fn measure_orthogonal_table_slot<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<super::taffy_bridge::LayoutFontResolver<'_, 'f>>,
    slot_idx: u32,
    cell_style: &ComputedStyle,
    desc_w: f32,
    desc_h: f32,
) -> Option<TableIntrinsicSize> {
    let ortho_slot = find_vertical_descendant(dom, styles, slot_idx, 0)?;
    let st = styles.get(&ortho_slot).unwrap_or(cell_style);
    let [_, br, _, bl] = st.border_sides.used_widths();
    let horiz_insets = (st.padding.left + st.padding.right + bl + br).max(0.0);
    let text = super::table_bridge::collect_slot_text(dom, ortho_slot, 0);
    let font_ref = resolve_font
        .and_then(|res| res(st, &text))
        .and_then(|bytes| skrifa::FontRef::new(bytes).ok())
        .or_else(|| super::taffy_style::cached_bundled_font(st).cloned());
    let axes = crate::shaping_metrics::VariableAxisConfig::default();
    let lh = super::text_measure::resolve_line_height_px(
        font_ref.as_ref(),
        st.font_size,
        axes,
        st.line_height,
    )
    .max(1.0);
    let props = super::text_measure::TextLayoutProps {
        line_height: st.line_height,
        text_transform: st.text_transform,
        letter_spacing: st.letter_spacing,
        word_spacing: st.word_spacing,
        text_indent: 0.0,
        features: &[],
    };
    let text_len = if text.is_empty() {
        0.0
    } else {
        super::text_measure::measure_text_block_with_props(
            font_ref.as_ref(),
            &text,
            st.font_size,
            None,
            axes,
            st.white_space,
            props,
        )
        .0
    };
    let avail_h = match st.height {
        Length::Px(px) if px.is_finite() => Some(px.max(0.0)),
        _ => None,
    };
    let cols = match avail_h {
        Some(h) if h > 0.0 && text_len > 0.0 => ((text_len - 1e-3).max(0.0) / h).ceil().max(1.0),
        _ => 1.0,
    };
    let w = (cols * lh + horiz_insets).max(desc_w).max(0.0);
    let h = avail_h.unwrap_or(text_len).max(desc_h).max(0.0);
    Some(TableIntrinsicSize {
        min_width: w,
        max_width: w,
        height: h,
    })
}

fn find_vertical_descendant(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    depth: usize,
) -> Option<u32> {
    if depth > 16 {
        return None;
    }
    let slot = dom.get(slot_idx)?;
    for &child_idx in &slot.children {
        if styles
            .get(&child_idx)
            .is_some_and(|s| s.writing_mode.is_vertical())
        {
            return Some(child_idx);
        }
        if let Some(found) = find_vertical_descendant(dom, styles, child_idx, depth + 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    #[test]
    fn padded_content_box_cell_does_not_grow_fixed_width_table() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            table { border-collapse: collapse; border-spacing: 0; width: 200px; }
            td { box-sizing: content-box; padding: 0; border: 0; }
            #c1 { padding: 0 20px; width: 100px; }
            #c2 { width: 100px; }
        </style><table id="t"><tr><td id="c1"></td><td id="c2"></td></tr></table>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let rect = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        assert!((rect("t").width - 200.0).abs() < 0.5, "t={:?}", rect("t"));
        assert!(
            (rect("c1").width - 120.0).abs() < 0.5,
            "c1={:?} c2={:?}",
            rect("c1"),
            rect("c2")
        );
        assert!((rect("c2").width - 80.0).abs() < 0.5, "c2={:?}", rect("c2"));
    }

    #[test]
    fn replaced_elements_ignore_table_internal_display_values() {
        use crate::css::ComputedStyle;
        for tag in ["input", "img"] {
            for disp in [
                "table-caption",
                "table-column-group",
                "table-column",
                "table-header-group",
                "table-row-group",
                "table-footer-group",
            ] {
                let st = ComputedStyle {
                    display_computed: Some(disp.into()),
                    ..Default::default()
                };
                assert!(!super::is_caption_node(tag, Some(&st)), "{tag} {disp}");
                assert!(!super::is_colgroup_node(tag, Some(&st)), "{tag} {disp}");
                assert!(!super::is_col_node(tag, Some(&st)), "{tag} {disp}");
                assert!(
                    super::match_section_for(tag, Some(&st)).is_none(),
                    "{tag} {disp}"
                );
            }
        }
    }

    #[test]
    fn orthogonal_table_cell_shrinks_to_vertical_column_width() {
        let html = r#"<!doctype html><style>
            body { margin: 0; font: 20px/1 sans-serif; }
            .target { writing-mode: vertical-rl; height: 60px; border-right: 10px solid blue; }
            table { border-spacing: 0; }
            td { padding: 0; }
        </style><table><tr>
            <td id="c_blk"><div class="target">HHH</div></td>
            <td id="c_inl"><span class="target">HH</span></td>
            <td id="c_ib"><div style="display:inline-block"><span class="target">HHH</span></div></td>
        </tr></table>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let slot = |id: &str| {
            (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot")
        };
        for id in ["c_blk", "c_inl", "c_ib"] {
            let s = slot(id);
            let st = styles.get(&s).expect("style");
            let m = super::measure_orthogonal_table_slot(&dom, &styles, None, s, st, 0.0, 0.0)
                .expect("orthogonal measurement");
            assert!(
                (m.max_width - 30.0).abs() < 1.0,
                "{id} expected width ~30, got {m:?}"
            );
        }
    }

    #[test]
    fn fixed_col_width_applies_only_col_and_colgroup_zoom() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            table { width: 400px; border-spacing: 0; }
            td { padding: 0; height: 10px; }
            .content { width: 10px; height: 10px; }
        </style>
        <table id="t1"><col style="width: 50px"><tr><td style="zoom: 2"></td><td id="c1"><div class="content"></div></td></tr></table>
        <table id="t2"><col style="width: 50px; zoom: 3"><tr><td style="zoom: 2"></td><td id="c2"><div class="content"></div></td></tr></table>
        <table id="t3"><colgroup style="zoom: 3"><col style="width: 50px"></colgroup><tr><td style="zoom: 2"></td><td id="c3"><div class="content"></div></td></tr></table>
        <table id="t4" style="width: auto; zoom: 2"><col style="width: 50px"><tr><td></td><td><div class="content"></div></td></tr></table>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let width_of = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds.width
        };
        assert!(
            (width_of("c1") - 350.0).abs() < 0.5,
            "c1={}",
            width_of("c1")
        );
        assert!(
            (width_of("c2") - 250.0).abs() < 0.5,
            "c2={}",
            width_of("c2")
        );
        assert!(
            (width_of("c3") - 250.0).abs() < 0.5,
            "c3={}",
            width_of("c3")
        );
        assert!(
            (width_of("t4") - 120.0).abs() < 0.5,
            "t4={}",
            width_of("t4")
        );
    }

    #[test]
    fn colspan_fixed_col_zoom_distributes_proportionally() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            table { border-spacing: 0; }
            td { padding: 0; height: 10px; }
            .wrapper { width: 0; }
            .content { width: 400px; height: 10px; }
        </style>
        <div class="wrapper"><table>
            <col style="width: 50px">
            <col style="width: 50px; zoom: 3">
            <tr><td id="s1" colspan="2"><div class="content"></div></td></tr>
            <tr><td id="a1"></td><td id="b1"></td></tr>
        </table></div>
        <div class="wrapper"><table>
            <col style="width: 50px; zoom: 3">
            <col style="width: 50px">
            <tr><td id="s2" colspan="2"><div class="content"></div></td></tr>
            <tr><td id="a2"></td><td id="b2"></td></tr>
        </table></div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let width_of = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds.width
        };
        assert!(
            (width_of("s1") - 400.0).abs() < 0.5,
            "s1={}",
            width_of("s1")
        );
        assert!(
            (width_of("a1") - 100.0).abs() < 0.5,
            "a1={}",
            width_of("a1")
        );
        assert!(
            (width_of("b1") - 300.0).abs() < 0.5,
            "b1={}",
            width_of("b1")
        );
        assert!(
            (width_of("s2") - 400.0).abs() < 0.5,
            "s2={}",
            width_of("s2")
        );
        assert!(
            (width_of("a2") - 300.0).abs() < 0.5,
            "a2={}",
            width_of("a2")
        );
        assert!(
            (width_of("b2") - 100.0).abs() < 0.5,
            "b2={}",
            width_of("b2")
        );
    }

    #[test]
    fn row_fixed_height_percent_cell_matches_all_7_cases() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            table { border-spacing: 0; width: 100px; }
            td { padding: 0; }
        </style>
        <table id="t1"><tr id="r1" style="height: 50px"><td style="height: 50%"></td></tr></table>
        <table id="t2" style="height: 300px"><tr id="r2a" style="height: 50px"><td style="height: 10%"></td></tr><tr id="r2b"><td></td></tr></table>
        <table id="t3" style="height: 300px"><tr id="r3a" style="height: 50px"><td style="height: 50%"></td></tr><tr id="r3b"><td></td></tr></table>
        <table id="t4"><tr id="r4" style="height: calc(40px + 10px)"><td style="height: 100%"></td></tr></table>
        <table id="t5"><tr id="r5" height="50"><td height="100%"></td></tr></table>
        <table id="t6" style="writing-mode: vertical-lr; width: auto; height: 100px"><tr id="r6" style="width: 50px"><td style="width: 100%"></td></tr></table>
        <table id="t7"><tr id="r7" style="height: 30px"><td style="height: 100%"></td><td style="height: 50px"></td></tr></table>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let box_of = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        assert!((box_of("r1").height - 50.0).abs() < 0.5);
        assert!((box_of("r2a").height - 50.0).abs() < 0.5);
        assert!((box_of("r2b").height - 250.0).abs() < 0.5);
        assert!((box_of("r3a").height - 150.0).abs() < 0.5);
        assert!((box_of("r3b").height - 150.0).abs() < 0.5);
        assert!((box_of("r4").height - 50.0).abs() < 0.5);
        assert!((box_of("r5").height - 50.0).abs() < 0.5);
        assert!((box_of("r6").width - 50.0).abs() < 0.5);
        assert!((box_of("r7").height - 50.0).abs() < 0.5);
    }
}
