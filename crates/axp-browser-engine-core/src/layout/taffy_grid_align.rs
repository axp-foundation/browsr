//! CSS Grid self-baseline alignment (§10.5) for row and column axes,
//! including orthogonal writing-mode items and intrinsic track sizing adjustments.

use std::cell::RefCell;

use crate::css::{AlignKeyword, ComputedStyle, Display, Length, StyleMap};
use crate::dom::SlabDom;

use super::float_layout::FloatChildRecord;
use super::taffy_bridge::{LayoutFontResolver, finite_or};
use super::taffy_grid_baseline::{
    TrackIntrinsicKind, classify_axis_track_kind, effective_item_align, find_item_text,
    infer_track_index, is_any_baseline, measure_text_extents, resolve_baseline_metrics,
};
use super::taffy_style::FontRefCache;
use super::tree::{LayoutBox, Rect};

fn shift_subtree(boxes: &mut [LayoutBox], rec: &FloatChildRecord, dx: f32, dy: f32) {
    if dx.abs() <= f32::EPSILON && dy.abs() <= f32::EPSILON {
        return;
    }
    for b in boxes
        .get_mut(rec.start_idx..rec.end_idx)
        .into_iter()
        .flatten()
    {
        b.bounds.x += dx;
        b.bounds.y += dy;
    }
}

/// Apply self-baseline alignment along both column and row axes of a CSS Grid container.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_grid_item_baseline_alignment<'f>(
    dom: &SlabDom,
    grid_style: &ComputedStyle,
    box_idx: usize,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) {
    if grid_style.display != Display::Grid {
        return;
    }
    let Some(grid_box) = boxes.get(box_idx).map(|b| b.bounds) else {
        return;
    };
    for is_col in [true, false] {
        align_grid_axis_baseline(
            dom,
            grid_style,
            box_idx,
            grid_box,
            styles,
            recs,
            boxes,
            is_col,
            resolve_font,
            font_cache,
        );
    }
}

struct AxisItemInfo {
    rec_idx: usize,
    track_idx: i16,
    is_vertical: bool,
    is_orthogonal: bool,
    ascent: f32,
    descent: f32,
    size: f32,
    start: f32,
    intrinsic_ortho_size: f32,
    max_ortho_size: f32,
}

#[allow(clippy::too_many_arguments)]
fn collect_axis_participants<'f>(
    dom: &SlabDom,
    grid_style: &ComputedStyle,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &[LayoutBox],
    is_column_axis: bool,
    axis_is_y: bool,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> Vec<AxisItemInfo> {
    let grid_vert = grid_style.writing_mode.is_vertical();
    let (mut clusters, mut out) = (Vec::new(), Vec::new());
    for (rec_idx, rec) in recs.iter().enumerate() {
        if rec.is_out_of_flow {
            continue;
        }
        let Some(cs) = styles.get(&rec.slot_idx) else {
            continue;
        };
        let kw = effective_item_align(grid_style, cs, is_column_axis);
        if !is_any_baseline(kw) {
            continue;
        }
        let Some(bounds) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        let (start, size) = if axis_is_y {
            (bounds.y, bounds.height)
        } else {
            (bounds.x, bounds.width)
        };
        let explicit = if is_column_axis {
            cs.grid_row.start
        } else {
            cs.grid_column.start
        };
        let track_idx = infer_track_index(explicit, start, &mut clusters);
        let is_vertical = cs.writing_mode.is_vertical();
        let is_orthogonal = is_vertical != grid_vert;
        let (ascent, descent, intrinsic_ortho_size, max_ortho_size) = measure_axis_item_baseline(
            dom,
            styles,
            rec.slot_idx,
            cs,
            bounds,
            axis_is_y,
            kw == AlignKeyword::LastBaseline,
            resolve_font,
            font_cache,
        );
        out.push(AxisItemInfo {
            rec_idx,
            track_idx,
            is_vertical,
            is_orthogonal,
            ascent,
            descent,
            size,
            start,
            intrinsic_ortho_size,
            max_ortho_size,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn align_grid_axis_baseline<'f>(
    dom: &SlabDom,
    grid_style: &ComputedStyle,
    box_idx: usize,
    grid_box: Rect,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    is_column_axis: bool,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) {
    let grid_vert = grid_style.writing_mode.is_vertical();
    let is_vrl = grid_style.writing_mode.is_block_rtl();
    let axis_is_y = (is_column_axis && !grid_vert) || (!is_column_axis && grid_vert);
    let track_kind = classify_axis_track_kind(grid_style, !is_column_axis);
    let definite = if axis_is_y {
        matches!(grid_style.height, Length::Px(_))
    } else {
        matches!(grid_style.width, Length::Px(_))
    };
    let parts = collect_axis_participants(
        dom,
        grid_style,
        styles,
        recs,
        boxes,
        is_column_axis,
        axis_is_y,
        resolve_font,
        font_cache,
    );
    if parts.len() < 2 {
        return;
    }
    let mut track_ids: Vec<i16> = parts.iter().map(|p| p.track_idx).collect();
    track_ids.sort_unstable();
    track_ids.dedup();
    for tid in track_ids {
        let group: Vec<&AxisItemInfo> = parts.iter().filter(|p| p.track_idx == tid).collect();
        if group.len() >= 2 {
            apply_track_group_baseline(
                &group,
                box_idx,
                grid_box,
                recs,
                boxes,
                axis_is_y,
                definite,
                track_kind,
                is_vrl && !axis_is_y,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_axis_item_baseline<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    item_style: &ComputedStyle,
    bounds: Rect,
    axis_is_y: bool,
    last: bool,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> (f32, f32, f32, f32) {
    let borders = item_style.border_sides.used_widths();
    let pad = item_style.padding;
    let text = find_item_text(dom, styles, slot_idx, last);
    let size = if axis_is_y {
        bounds.height
    } else {
        bounds.width
    };
    let (min_ext, max_ext) = text.as_deref().map_or((size, size), |t| {
        let (mn, mx) = measure_text_extents(item_style, t, resolve_font, font_cache);
        let inset = if axis_is_y {
            borders[0]
                + borders[2]
                + finite_or(pad.top, 0.0).max(0.0)
                + finite_or(pad.bottom, 0.0).max(0.0)
        } else {
            borders[3]
                + borders[1]
                + finite_or(pad.left, 0.0).max(0.0)
                + finite_or(pad.right, 0.0).max(0.0)
        };
        (mn + inset, mx + inset)
    });
    if axis_is_y {
        if let Some(txt) = text
            && !item_style.writing_mode.is_vertical()
        {
            let m = resolve_baseline_metrics(item_style, &txt, resolve_font, font_cache);
            let asc = borders[0] + finite_or(pad.top, 0.0).max(0.0) + m.offset_from_top();
            return (asc, (size - asc).max(0.0), min_ext, max_ext);
        }
        return (size, 0.0, min_ext, max_ext);
    }
    if item_style.writing_mode.is_vertical() {
        if let Some(txt) = text {
            let m = resolve_baseline_metrics(item_style, &txt, resolve_font, font_cache);
            let asc =
                borders[3] + finite_or(pad.left, 0.0).max(0.0) + m.offset_from_left_sideways();
            return (asc, (size - asc).max(0.0), min_ext, max_ext);
        }
        return (size, 0.0, min_ext, max_ext);
    }
    (0.0, size, min_ext, max_ext)
}

fn compute_track_baseline_extents(
    group: &[&AxisItemInfo],
    old_track_size: f32,
    axis_is_y: bool,
    definite: bool,
    track_kind: TrackIntrinsicKind,
) -> (f32, f32) {
    let has_ortho = group.iter().any(|p| p.is_orthogonal);
    if has_ortho && !axis_is_y && !definite {
        let vert_asc = group
            .iter()
            .filter(|p| p.is_vertical)
            .map(|p| p.ascent)
            .fold(0.0_f32, f32::max);
        let use_max = matches!(
            track_kind,
            TrackIntrinsicKind::MaxContent
                | TrackIntrinsicKind::FitContent
                | TrackIntrinsicKind::Flex
        );
        let horiz_w = group
            .iter()
            .filter(|p| !p.is_vertical)
            .map(|p| {
                if use_max {
                    p.max_ortho_size
                } else {
                    p.intrinsic_ortho_size
                }
            })
            .fold(0.0_f32, f32::max);
        return (vert_asc, vert_asc + horiz_w);
    }
    if has_ortho && axis_is_y && !definite {
        let non_desc = group
            .iter()
            .filter(|p| !p.is_orthogonal)
            .map(|p| p.descent)
            .fold(0.0_f32, f32::max);
        let ortho_min = group
            .iter()
            .filter(|p| p.is_orthogonal)
            .map(|p| p.intrinsic_ortho_size)
            .fold(0.0_f32, f32::max);
        let non_asc = group
            .iter()
            .filter(|p| !p.is_orthogonal)
            .map(|p| p.ascent)
            .fold(0.0_f32, f32::max);
        let req = ortho_min.max(non_asc) + non_desc;
        return (req, req);
    }
    let ma = group.iter().map(|p| p.ascent).fold(0.0_f32, f32::max);
    let md = group.iter().map(|p| p.descent).fold(0.0_f32, f32::max);
    (ma, (ma + md).max(old_track_size))
}

fn apply_vrl_x_group(
    group: &[&AxisItemInfo],
    track_start: f32,
    new_track_size: f32,
    definite: bool,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let vrl_asc = group
        .iter()
        .filter(|p| p.is_vertical)
        .map(|p| p.ascent)
        .fold(0.0_f32, f32::max);
    for p in group {
        let rec = &recs[p.rec_idx];
        if !p.is_vertical {
            if !definite && let Some(b) = boxes.get_mut(rec.start_idx) {
                b.bounds.width = new_track_size;
            }
            shift_subtree(boxes, rec, (track_start + vrl_asc) - p.start, 0.0);
        } else {
            shift_subtree(boxes, rec, track_start - p.start, 0.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn shift_following_tracks(
    group: &[&AxisItemInfo],
    track_start: f32,
    old_track_end: f32,
    new_track_end: f32,
    track_delta: f32,
    box_idx: usize,
    grid_box: Rect,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    axis_is_y: bool,
) {
    let group_ids: Vec<usize> = group.iter().map(|p| p.rec_idx).collect();
    for (ri, rec) in recs.iter().enumerate() {
        if rec.is_out_of_flow || group_ids.contains(&ri) {
            continue;
        }
        let Some(pos) = boxes
            .get(rec.start_idx)
            .map(|b| if axis_is_y { b.bounds.y } else { b.bounds.x })
        else {
            continue;
        };
        let shift = if pos >= old_track_end - 0.5 {
            track_delta
        } else if pos > track_start + 0.5 && pos < new_track_end - 0.5 {
            new_track_end - pos
        } else {
            0.0
        };
        if shift.abs() > 0.25 {
            let (dx, dy) = if axis_is_y {
                (0.0, shift)
            } else {
                (shift, 0.0)
            };
            shift_subtree(boxes, rec, dx, dy);
        }
    }
    if track_delta.abs() > 0.25
        && let Some(gb) = boxes.get_mut(box_idx)
    {
        if axis_is_y {
            gb.bounds.height = (grid_box.height + track_delta).max(0.0);
        } else {
            gb.bounds.width = (grid_box.width + track_delta).max(0.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_track_group_baseline(
    group: &[&AxisItemInfo],
    box_idx: usize,
    grid_box: Rect,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    axis_is_y: bool,
    definite: bool,
    track_kind: TrackIntrinsicKind,
    is_vrl_x: bool,
) {
    let track_start = group.iter().map(|p| p.start).fold(f32::INFINITY, f32::min);
    let old_track_end = group
        .iter()
        .map(|p| p.start + p.size)
        .fold(f32::NEG_INFINITY, f32::max);
    let old_track_size = (old_track_end - track_start).max(0.0);
    let has_ortho = group.iter().any(|p| p.is_orthogonal);
    let (max_asc, new_track_size) =
        compute_track_baseline_extents(group, old_track_size, axis_is_y, definite, track_kind);
    if is_vrl_x {
        apply_vrl_x_group(group, track_start, new_track_size, definite, recs, boxes);
        return;
    }
    let track_delta = if !definite && (new_track_size - old_track_size).abs() > 0.25 {
        new_track_size - old_track_size
    } else {
        0.0
    };
    let effective_asc = if has_ortho && axis_is_y {
        old_track_size + track_delta
    } else {
        max_asc
    };
    for p in group {
        let rec = &recs[p.rec_idx];
        if p.is_orthogonal && axis_is_y {
            if let Some(b) = boxes.get_mut(rec.start_idx) {
                b.bounds.height = old_track_size + track_delta;
            }
            shift_subtree(boxes, rec, 0.0, track_start - p.start);
        } else if !axis_is_y && has_ortho && !p.is_vertical {
            if !definite && let Some(b) = boxes.get_mut(rec.start_idx) {
                b.bounds.width = match track_kind {
                    TrackIntrinsicKind::MaxContent
                    | TrackIntrinsicKind::FitContent
                    | TrackIntrinsicKind::Flex => p.max_ortho_size,
                    _ => new_track_size,
                };
            }
            shift_subtree(boxes, rec, (track_start + effective_asc) - p.start, 0.0);
        } else if !axis_is_y && has_ortho && p.is_vertical {
            shift_subtree(boxes, rec, track_start - p.start, 0.0);
        } else {
            let delta = (track_start + (effective_asc - p.ascent)) - p.start;
            let (dx, dy) = if axis_is_y {
                (0.0, delta)
            } else {
                (delta, 0.0)
            };
            shift_subtree(boxes, rec, dx, dy);
        }
    }
    let new_track_end = track_start + old_track_size + track_delta;
    shift_following_tracks(
        group,
        track_start,
        old_track_end,
        new_track_end,
        track_delta,
        box_idx,
        grid_box,
        recs,
        boxes,
        axis_is_y,
    );
}
