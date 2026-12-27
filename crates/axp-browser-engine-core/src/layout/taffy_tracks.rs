//! CSS Grid track-list translation to `taffy::GridTemplateComponent`, deferred auto-repeat
//! expansion, and named grid line placement resolution.

use taffy::NodeId;
use taffy::prelude::{
    GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction, RepetitionCount,
};
use taffy::style::{GridTemplateRepetition, TrackSizingFunction};
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{
    ComputedStyle, ExpandedGridTracks, GridTrack, GridTrackBound, GridTrackTemplate, Length,
    StyleMap, resolve_named_grid_placement,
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

    for &child_id in child_ids {
        resolve_single_grid_child(
            child_id,
            is_vertical,
            &cols,
            &rows,
            areas,
            has_named_col,
            has_named_row,
            arena,
            styles,
        );
    }

    let col_tpl = style.grid_tracks.as_deref().and_then(|gt| {
        if !is_vertical {
            gt.col_template.as_ref()
        } else {
            gt.row_template.as_ref()
        }
    });
    let row_tpl = style.grid_tracks.as_deref().and_then(|gt| {
        if is_vertical {
            gt.col_template.as_ref()
        } else {
            gt.row_template.as_ref()
        }
    });
    taffy_style.grid_template_columns = match col_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl),
        None => translate_tracks(&cols.tracks),
    };
    taffy_style.grid_template_rows = match row_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl),
        None => translate_tracks(&rows.tracks),
    };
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
) {
    let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(child_id) else {
        return;
    };
    let Some(c_style) = styles.get(&slot_idx) else {
        return;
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
}

fn translate_template(tpl: &GridTrackTemplate) -> Vec<GridTemplateComponent<String>> {
    let Some(rep) = tpl.auto_repeat.as_ref() else {
        return translate_tracks(&tpl.tracks);
    };
    let insert_at = rep.insert_at.min(tpl.tracks.len());
    let mut out = translate_tracks(&tpl.tracks[..insert_at]);
    out.push(GridTemplateComponent::Repeat(GridTemplateRepetition {
        count: if rep.is_auto_fit {
            RepetitionCount::AutoFit
        } else {
            RepetitionCount::AutoFill
        },
        tracks: rep.tracks.iter().copied().map(translate_track).collect(),
        line_names: Vec::new(),
    }));
    out.extend(translate_tracks(&tpl.tracks[insert_at..]));
    out
}

/// Return whether `style` is a floated or inline grid container with automatic width.
pub(super) fn is_shrink_to_fit_grid(style: &ComputedStyle) -> bool {
    style.display == crate::css::Display::Grid
        && (style.float != crate::css::Float::None
            || style.display_computed.as_deref() == Some("inline-grid"))
        && style.width == Length::Auto
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_NONE
}

pub(super) fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .copied()
        .map(|track| GridTemplateComponent::Single(translate_track(track)))
        .collect()
}

fn translate_track(track: GridTrack) -> TrackSizingFunction {
    match track {
        GridTrack::Px(px) => taffy_length(px.max(0.0)),
        GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
        GridTrack::Auto => taffy_auto(),
        GridTrack::MinMax { min, max } => taffy_minmax(
            match min {
                GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
                GridTrackBound::Percent(p) => MinTrackSizingFunction::percent((p / 100.0).max(0.0)),
                GridTrackBound::Fr(_) | GridTrackBound::Auto => MinTrackSizingFunction::auto(),
            },
            match max {
                GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
                GridTrackBound::Percent(p) => MaxTrackSizingFunction::percent((p / 100.0).max(0.0)),
                GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
                GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::GridAutoRepeat;

    #[test]
    fn translate_template_emits_native_auto_fit_repeat() {
        let tpl = GridTrackTemplate {
            tracks: vec![GridTrack::Px(10.0), GridTrack::Fr(1.0)],
            line_names: vec![Vec::new(); 3],
            auto_repeat: Some(GridAutoRepeat {
                insert_at: 1,
                is_auto_fit: true,
                tracks: vec![GridTrack::Px(30.0)],
                line_names: vec![Vec::new(); 2],
                trailing_line_names: Vec::new(),
            }),
        };
        let translated = translate_template(&tpl);
        assert_eq!(translated.len(), 3);
        assert!(matches!(translated[0], GridTemplateComponent::Single(_)));
        assert!(matches!(
            &translated[1],
            GridTemplateComponent::Repeat(r) if r.count == RepetitionCount::AutoFit && r.tracks.len() == 1
        ));
        assert!(matches!(translated[2], GridTemplateComponent::Single(_)));
    }
}
