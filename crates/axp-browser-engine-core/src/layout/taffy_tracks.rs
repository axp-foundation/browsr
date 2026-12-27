//! CSS Grid track-list translation to `taffy::GridTemplateComponent`, deferred auto-repeat
//! expansion, and named grid line placement resolution.

use taffy::NodeId;
use taffy::prelude::{GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction};
use taffy::style::TrackSizingFunction;
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{
    ComputedStyle, ExpandedGridTracks, GridLine, GridTrack, GridTrackBound, Length, StyleMap,
    resolve_named_grid_placement,
};

use super::layout_arena::{LayoutArena, LayoutNodeCtx};
use super::taffy_extract::map_grid_placement;

/// Expand a grid container's explicit track template against its final cascaded size and gap.
pub(super) fn expand_grid_axis(style: &ComputedStyle, is_col: bool) -> ExpandedGridTracks {
    let tpl = style.grid_tracks.as_deref().and_then(|gt| {
        if is_col {
            gt.col_template.as_ref()
        } else {
            gt.row_template.as_ref()
        }
    });
    let avail = match if is_col { style.width } else { style.height } {
        Length::Px(px) if px.is_finite() && px >= 0.0 => Some(px),
        _ => None,
    };
    let gap = if is_col {
        style.column_gap
    } else {
        style.row_gap
    }
    .max(0.0);
    if let Some(template) = tpl {
        return template.expand_for_space(avail, gap);
    }
    let tracks = if is_col {
        style.grid_template_columns()
    } else {
        style.grid_template_rows()
    };
    ExpandedGridTracks {
        auto_fit_flags: vec![false; tracks.len()],
        line_names: vec![Vec::new(); tracks.len().saturating_add(1)],
        tracks: tracks.to_vec(),
    }
}

/// Resolve deferred `auto-fit`/`auto-fill` templates on `taffy_style` and rewrite child
/// named-line placements against the expanded line names.
pub(super) fn resolve_grid_container_and_children(
    style: &ComputedStyle,
    is_vertical: bool,
    taffy_style: &mut taffy::Style,
    child_ids: &[NodeId],
    arena: &mut LayoutArena,
    styles: &StyleMap,
) {
    let cols = expand_grid_axis(style, !is_vertical);
    let rows = expand_grid_axis(style, is_vertical);
    let areas = style.grid_template_areas.as_deref();
    let has_named_col = cols.line_names.iter().any(|g| !g.is_empty());
    let has_named_row = rows.line_names.iter().any(|g| !g.is_empty());

    let mut col_occupied = vec![false; cols.tracks.len()];
    let mut row_occupied = vec![false; rows.tracks.len()];
    let mut all_cols_definite = true;
    let mut all_rows_definite = true;

    for &child_id in child_ids {
        let (c_def, r_def) = resolve_single_grid_child(
            child_id,
            is_vertical,
            &cols,
            &rows,
            areas,
            has_named_col,
            has_named_row,
            arena,
            styles,
            &mut col_occupied,
            &mut row_occupied,
        );
        all_cols_definite &= c_def;
        all_rows_definite &= r_def;
    }

    let mut col_tracks = cols.tracks;
    if all_cols_definite && !child_ids.is_empty() {
        collapse_empty_auto_fit(&mut col_tracks, &cols.auto_fit_flags, &col_occupied);
    }
    let mut row_tracks = rows.tracks;
    if all_rows_definite && !child_ids.is_empty() {
        collapse_empty_auto_fit(&mut row_tracks, &rows.auto_fit_flags, &row_occupied);
    }

    taffy_style.grid_template_columns = translate_tracks(&col_tracks);
    taffy_style.grid_template_rows = translate_tracks(&row_tracks);
}

#[allow(clippy::too_many_arguments)]
fn resolve_single_grid_child(
    child_id: NodeId,
    is_vertical: bool,
    cols: &ExpandedGridTracks,
    rows: &ExpandedGridTracks,
    areas: Option<&crate::css::GridTemplateAreas>,
    has_named_col: bool,
    has_named_row: bool,
    arena: &mut LayoutArena,
    styles: &StyleMap,
    col_occupied: &mut [bool],
    row_occupied: &mut [bool],
) -> (bool, bool) {
    let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(child_id) else {
        return (false, false);
    };
    let Some(c_style) = styles.get(&slot_idx) else {
        return (false, false);
    };
    let refs = c_style.grid_named_lines.as_deref();
    let (col_fb, row_fb) = if is_vertical {
        (c_style.grid_row, c_style.grid_column)
    } else {
        (c_style.grid_column, c_style.grid_row)
    };
    let (col_s_raw, col_e_raw, row_s_raw, row_e_raw) = if let Some(r) = refs {
        if is_vertical {
            (
                r.row_start.as_deref(),
                r.row_end.as_deref(),
                r.col_start.as_deref(),
                r.col_end.as_deref(),
            )
        } else {
            (
                r.col_start.as_deref(),
                r.col_end.as_deref(),
                r.row_start.as_deref(),
                r.row_end.as_deref(),
            )
        }
    } else {
        (None, None, None, None)
    };
    let needs_col = col_s_raw.is_some() || col_e_raw.is_some();
    let needs_row = row_s_raw.is_some() || row_e_raw.is_some();
    let (cs, ce) = if needs_col || has_named_col || areas.is_some() {
        resolve_named_grid_placement(
            col_s_raw,
            col_e_raw,
            col_fb.start,
            col_fb.end,
            &cols.line_names,
            cols.tracks.len(),
            areas,
            is_vertical,
        )
    } else {
        (col_fb.start, col_fb.end)
    };
    let (rs, re) = if needs_row || has_named_row || areas.is_some() {
        resolve_named_grid_placement(
            row_s_raw,
            row_e_raw,
            row_fb.start,
            row_fb.end,
            &rows.line_names,
            rows.tracks.len(),
            areas,
            !is_vertical,
        )
    } else {
        (row_fb.start, row_fb.end)
    };
    if needs_col {
        arena.style_mut(child_id).grid_column =
            map_grid_placement(crate::css::GridPlacement { start: cs, end: ce });
    }
    if needs_row {
        arena.style_mut(child_id).grid_row =
            map_grid_placement(crate::css::GridPlacement { start: rs, end: re });
    }
    let c_def = mark_occupied(col_occupied, cs, ce, cols.tracks.len());
    let r_def = mark_occupied(row_occupied, rs, re, rows.tracks.len());
    (c_def, r_def)
}

fn mark_occupied(occupied: &mut [bool], start: GridLine, end: GridLine, count: usize) -> bool {
    let lines = count.saturating_add(1);
    let resolve = |l: i16| -> Option<usize> {
        if l > 0 {
            usize::try_from(l).ok()
        } else if l < 0 {
            lines
                .checked_add(1)?
                .checked_sub(usize::from(l.unsigned_abs()))
                .filter(|&v| v >= 1)
        } else {
            None
        }
    };
    let (s_idx, e_idx) = match (start, end) {
        (GridLine::Line(s), GridLine::Line(e)) => {
            let (Some(a), Some(b)) = (resolve(s), resolve(e)) else {
                return false;
            };
            (a.min(b), a.max(b))
        }
        (GridLine::Line(s), GridLine::Span(sp)) => {
            let Some(a) = resolve(s) else {
                return false;
            };
            (a, a.saturating_add(usize::from(sp.max(1))))
        }
        (GridLine::Span(sp), GridLine::Line(e)) => {
            let Some(b) = resolve(e) else {
                return false;
            };
            (b.saturating_sub(usize::from(sp.max(1))).max(1), b)
        }
        (GridLine::Line(s), GridLine::Auto) => {
            let Some(a) = resolve(s) else {
                return false;
            };
            (a, a.saturating_add(1))
        }
        (GridLine::Auto, GridLine::Line(e)) => {
            let Some(b) = resolve(e) else {
                return false;
            };
            (b.saturating_sub(1).max(1), b)
        }
        _ => return false,
    };
    let end = e_idx.saturating_sub(1).min(count);
    for cell in occupied.iter_mut().take(end).skip(s_idx.saturating_sub(1)) {
        *cell = true;
    }
    true
}

fn collapse_empty_auto_fit(tracks: &mut [GridTrack], auto_fit_flags: &[bool], occupied: &[bool]) {
    for (i, track) in tracks.iter_mut().enumerate() {
        if auto_fit_flags.get(i).copied().unwrap_or(false)
            && !occupied.get(i).copied().unwrap_or(false)
        {
            *track = GridTrack::Px(0.0);
        }
    }
}

pub(super) fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .map(|track| {
            let sizing: TrackSizingFunction = match *track {
                GridTrack::Px(px) => taffy_length(px.max(0.0)),
                GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
                GridTrack::Auto => taffy_auto(),
                GridTrack::MinMax { min, max } => taffy_minmax(
                    match min {
                        GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
                        GridTrackBound::Percent(p) => {
                            MinTrackSizingFunction::percent((p / 100.0).max(0.0))
                        }
                        GridTrackBound::Fr(_) | GridTrackBound::Auto => {
                            MinTrackSizingFunction::auto()
                        }
                    },
                    match max {
                        GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
                        GridTrackBound::Percent(p) => {
                            MaxTrackSizingFunction::percent((p / 100.0).max(0.0))
                        }
                        GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
                        GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
                    },
                ),
            };
            GridTemplateComponent::Single(sizing)
        })
        .collect()
}
