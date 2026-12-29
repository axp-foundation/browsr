//! CSS Grid track-list translation to `taffy::GridTemplateComponent`, deferred auto-repeat
//! expansion, and named grid line placement resolution.

use taffy::prelude::{
    GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction, RepetitionCount,
};
use taffy::style::{GridTemplateRepetition, TrackSizingFunction};
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{
    ComputedStyle, ExpandedGridTracks, GridAutoRepeatKind, GridBoundKeyword, GridPlacement,
    GridTrack, GridTrackBound, GridTrackKind, GridTrackTemplate, Length, kind_at,
    resolve_named_grid_placement,
};

use super::layout_arena::CalcTable;

pub(super) fn translate_tracks_with_repeat(
    tracks: &[GridTrack],
    auto_repeat: Option<&(usize, crate::css::GridAutoRepeat)>,
    calc: &mut CalcTable,
) -> Vec<GridTemplateComponent<String>> {
    let mut out = Vec::with_capacity(tracks.len() + usize::from(auto_repeat.is_some()));
    for (idx, track) in tracks.iter().enumerate() {
        if let Some((insert_idx, repeat)) = auto_repeat
            && idx == *insert_idx
        {
            out.push(translate_auto_repeat(repeat, calc));
        }
        out.push(GridTemplateComponent::Single(translate_track(*track, calc)));
    }
    if let Some((insert_idx, repeat)) = auto_repeat
        && *insert_idx >= tracks.len()
    {
        out.push(translate_auto_repeat(repeat, calc));
    }
    out
}

fn translate_auto_repeat(
    repeat: &crate::css::GridAutoRepeat,
    calc: &mut CalcTable,
) -> GridTemplateComponent<String> {
    let count = match repeat.kind {
        GridAutoRepeatKind::AutoFill => RepetitionCount::AutoFill,
        GridAutoRepeatKind::AutoFit => RepetitionCount::AutoFit,
    };
    let tracks = repeat
        .tracks
        .iter()
        .copied()
        .map(|t| translate_track(t, calc))
        .collect();
    GridTemplateComponent::Repeat(GridTemplateRepetition {
        count,
        tracks,
        line_names: Vec::new(),
    })
}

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
        kinds: Vec::new(),
        line_names: vec![Vec::new(); tracks.len().saturating_add(1)],
        tracks: tracks.to_vec(),
    }
}

/// Resolve deferred `auto-fit`/`auto-fill` templates on `root_style` and rewrite child
/// named-line placements against the expanded line names for the box-tree grid adapter.
pub(super) fn resolve_box_grid_container_and_children(
    style: &ComputedStyle,
    is_vertical: bool,
    root_style: &mut taffy::Style,
    child_cstyles: &[&ComputedStyle],
    child_styles: &mut [taffy::Style],
    calc: &mut CalcTable,
) {
    use super::taffy_style::map_grid_placement;

    let cols = expand_grid_axis(style, !is_vertical);
    let rows = expand_grid_axis(style, is_vertical);
    let areas = style.grid_template_areas.as_deref();
    let has_named_col = cols.line_names.iter().any(|g| !g.is_empty());
    let has_named_row = rows.line_names.iter().any(|g| !g.is_empty());

    for (c_style, tstyle) in child_cstyles.iter().zip(child_styles.iter_mut()) {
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
        if needs_col || has_named_col || areas.is_some() {
            let (cs, ce) = resolve_named_grid_placement(
                col_s_raw,
                col_e_raw,
                col_fb.start,
                col_fb.end,
                &cols.line_names,
                cols.tracks.len(),
                areas,
                is_vertical,
            );
            if needs_col {
                tstyle.grid_column = map_grid_placement(GridPlacement { start: cs, end: ce });
            }
        }
        if needs_row || has_named_row || areas.is_some() {
            let (rs, re) = resolve_named_grid_placement(
                row_s_raw,
                row_e_raw,
                row_fb.start,
                row_fb.end,
                &rows.line_names,
                rows.tracks.len(),
                areas,
                !is_vertical,
            );
            if needs_row {
                tstyle.grid_row = map_grid_placement(GridPlacement { start: rs, end: re });
            }
        }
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
    root_style.grid_template_columns = match col_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl, calc),
        None => translate_tracks_with_kinds(&cols.tracks, &cols.kinds, calc),
    };
    root_style.grid_template_rows = match row_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl, calc),
        None => translate_tracks_with_kinds(&rows.tracks, &rows.kinds, calc),
    };
}

fn translate_template(
    tpl: &GridTrackTemplate,
    calc: &mut CalcTable,
) -> Vec<GridTemplateComponent<String>> {
    let Some(rep) = tpl.auto_repeat.as_ref() else {
        return translate_tracks_with_kinds(&tpl.tracks, &tpl.kinds, calc);
    };
    let insert_at = rep.insert_at.min(tpl.tracks.len());
    let mut out = translate_tracks_with_kinds(
        &tpl.tracks[..insert_at],
        &tpl.kinds[..tpl.kinds.len().min(insert_at)],
        calc,
    );
    out.push(GridTemplateComponent::Repeat(GridTemplateRepetition {
        count: if rep.is_auto_fit {
            RepetitionCount::AutoFit
        } else {
            RepetitionCount::AutoFill
        },
        tracks: rep
            .tracks
            .iter()
            .copied()
            .enumerate()
            .map(|(i, t)| translate_track_with_kind(t, kind_at(&rep.kinds, i), calc))
            .collect(),
        line_names: Vec::new(),
    }));
    let tail_kinds = tpl.kinds.get(insert_at..).unwrap_or(&[]);
    out.extend(translate_tracks_with_kinds(
        &tpl.tracks[insert_at..],
        tail_kinds,
        calc,
    ));
    out
}

/// Return whether `style` is a floated or inline grid container with automatic width.
#[allow(dead_code)]
pub(super) fn is_shrink_to_fit_grid(style: &ComputedStyle) -> bool {
    style.display == crate::css::Display::Grid
        && (style.float != crate::css::Float::None
            || style.display_computed.as_deref() == Some("inline-grid"))
        && style.width == Length::Auto
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_NONE
}

#[allow(dead_code)]
pub(super) fn translate_tracks(
    tracks: &[GridTrack],
    calc: &mut CalcTable,
) -> Vec<GridTemplateComponent<String>> {
    translate_tracks_with_kinds(tracks, &[], calc)
}

pub(super) fn translate_tracks_with_kinds(
    tracks: &[GridTrack],
    kinds: &[GridTrackKind],
    calc: &mut CalcTable,
) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .copied()
        .enumerate()
        .map(|(i, track)| {
            GridTemplateComponent::Single(translate_track_with_kind(track, kind_at(kinds, i), calc))
        })
        .collect()
}

pub(super) fn translate_track(track: GridTrack, calc: &mut CalcTable) -> TrackSizingFunction {
    translate_auto_track(track, false, calc)
}

/// Translate a `grid-auto-*` track, treating percentages on an indefinite axis as `auto`.
pub(super) fn translate_auto_track(
    track: GridTrack,
    indefinite: bool,
    calc: &mut CalcTable,
) -> TrackSizingFunction {
    match track {
        GridTrack::Px(px) => taffy_length(px.max(0.0)),
        GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
        GridTrack::Auto => taffy_auto(),
        GridTrack::MinMax { min, max } => taffy_minmax(
            translate_min_bound_opt(min, indefinite, calc),
            translate_max_bound_opt(max, indefinite, calc),
        ),
    }
}

fn translate_track_with_kind(
    track: GridTrack,
    kind: GridTrackKind,
    calc: &mut CalcTable,
) -> TrackSizingFunction {
    match kind {
        GridTrackKind::Standard => translate_track(track, calc),
        GridTrackKind::MinContent => taffy_minmax(
            MinTrackSizingFunction::min_content(),
            MaxTrackSizingFunction::min_content(),
        ),
        GridTrackKind::MaxContent => taffy_minmax(
            MinTrackSizingFunction::max_content(),
            MaxTrackSizingFunction::max_content(),
        ),
        GridTrackKind::FitContentPx(px) => taffy_minmax(
            MinTrackSizingFunction::auto(),
            MaxTrackSizingFunction::fit_content_px(px.max(0.0)),
        ),
        GridTrackKind::FitContentPercent(p) => taffy_minmax(
            MinTrackSizingFunction::auto(),
            MaxTrackSizingFunction::fit_content_percent((p / 100.0).max(0.0)),
        ),
        GridTrackKind::MinMaxIntrinsic { min, max } => match track {
            GridTrack::MinMax {
                min: min_b,
                max: max_b,
            } => taffy_minmax(
                match min {
                    Some(GridBoundKeyword::MinContent) => MinTrackSizingFunction::min_content(),
                    Some(GridBoundKeyword::MaxContent) => MinTrackSizingFunction::max_content(),
                    None => translate_min_bound(min_b, calc),
                },
                match max {
                    Some(GridBoundKeyword::MinContent) => MaxTrackSizingFunction::min_content(),
                    Some(GridBoundKeyword::MaxContent) => MaxTrackSizingFunction::max_content(),
                    None => translate_max_bound(max_b, calc),
                },
            ),
            other => translate_track(other, calc),
        },
    }
}

fn translate_min_bound(min: GridTrackBound, calc: &mut CalcTable) -> MinTrackSizingFunction {
    translate_min_bound_opt(min, false, calc)
}

fn translate_min_bound_opt(
    min: GridTrackBound,
    indefinite: bool,
    calc: &mut CalcTable,
) -> MinTrackSizingFunction {
    match min {
        GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(_) if indefinite => MinTrackSizingFunction::auto(),
        GridTrackBound::Percent(p) => MinTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Calc { .. } if indefinite => MinTrackSizingFunction::auto(),
        GridTrackBound::Calc { px, pct } => {
            MinTrackSizingFunction::calc(calc.insert(px, pct, true))
        }
        GridTrackBound::Fr(_) | GridTrackBound::Auto => MinTrackSizingFunction::auto(),
    }
}

fn translate_max_bound(max: GridTrackBound, calc: &mut CalcTable) -> MaxTrackSizingFunction {
    translate_max_bound_opt(max, false, calc)
}

fn translate_max_bound_opt(
    max: GridTrackBound,
    indefinite: bool,
    calc: &mut CalcTable,
) -> MaxTrackSizingFunction {
    match max {
        GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(_) if indefinite => MaxTrackSizingFunction::auto(),
        GridTrackBound::Percent(p) => MaxTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Calc { .. } if indefinite => MaxTrackSizingFunction::auto(),
        GridTrackBound::Calc { px, pct } => {
            MaxTrackSizingFunction::calc(calc.insert(px, pct, true))
        }
        GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
        GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
    }
}

/// Return flex and grid children sorted by CSS `order`, leaving other children untouched.
#[allow(dead_code)]
pub(super) fn children_in_order<'c>(
    styles: &crate::css::StyleMap,
    children: &'c [u32],
    display: crate::css::Display,
) -> std::borrow::Cow<'c, [u32]> {
    let order = |slot: &u32| styles.get(slot).map_or(0, |style| style.order);
    if !matches!(
        display,
        crate::css::Display::Flex | crate::css::Display::Grid
    ) || children.iter().all(|slot| order(slot) == 0)
    {
        return std::borrow::Cow::Borrowed(children);
    }
    let mut sorted = children.to_vec();
    sorted.sort_by_key(order);
    std::borrow::Cow::Owned(sorted)
}

/// Populate grid gaps, explicit/auto track lists, and `grid-auto-flow` on `out`.
#[allow(dead_code)]
pub(super) fn apply_grid_tracks_and_flow(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    vertical_grid: bool,
    calc: &mut CalcTable,
) {
    use super::entry::finite_or;
    let (col_gap, row_gap) = if vertical_grid {
        (style.row_gap, style.column_gap)
    } else {
        (style.column_gap, style.row_gap)
    };
    out.gap = taffy::Size {
        width: taffy::LengthPercentage::length(finite_or(col_gap, 0.0).max(0.0)),
        height: taffy::LengthPercentage::length(finite_or(row_gap, 0.0).max(0.0)),
    };
    let (tpl_cols, tpl_rows) = if vertical_grid {
        (style.grid_template_rows(), style.grid_template_columns())
    } else {
        (style.grid_template_columns(), style.grid_template_rows())
    };
    out.grid_template_columns = translate_tracks(tpl_cols, calc);
    out.grid_template_rows = translate_tracks(tpl_rows, calc);
    let w_indef = matches!(
        style.width,
        Length::MinContent | Length::MaxContent | Length::FitContent(_)
    ) || (style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
        && style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_STRETCH)
        || is_shrink_to_fit_grid(style);
    let h_indef = matches!(
        style.height,
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_)
    ) && style.intrinsic_size_for(3) != ComputedStyle::INTRINSIC_STRETCH;
    let (auto_cols, auto_rows, col_indef, row_indef) = if vertical_grid {
        (
            &style.grid_auto_rows,
            &style.grid_auto_columns,
            h_indef,
            w_indef,
        )
    } else {
        (
            &style.grid_auto_columns,
            &style.grid_auto_rows,
            w_indef,
            h_indef,
        )
    };
    out.grid_auto_columns = auto_cols
        .iter()
        .copied()
        .map(|t| translate_auto_track(t, col_indef, calc))
        .collect();
    out.grid_auto_rows = auto_rows
        .iter()
        .copied()
        .map(|t| translate_auto_track(t, row_indef, calc))
        .collect();
    let col_flow = style.grid_auto_flow.column ^ vertical_grid;
    out.grid_auto_flow = match (col_flow, style.grid_auto_flow.dense) {
        (false, false) => taffy::GridAutoFlow::Row,
        (true, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::RowDense,
        (true, true) => taffy::GridAutoFlow::ColumnDense,
    };
}

/// Swap `align_self`/`justify_self` for vertical grids and inline margins for RTL grids.
pub(super) fn adjust_grid_child_style(
    tstyle: &mut taffy::Style,
    is_vertical_grid: bool,
    is_rtl_grid: bool,
) {
    if is_vertical_grid {
        std::mem::swap(&mut tstyle.align_self, &mut tstyle.justify_self);
    }
    if is_rtl_grid {
        if is_vertical_grid {
            std::mem::swap(&mut tstyle.margin.top, &mut tstyle.margin.bottom);
        } else {
            std::mem::swap(&mut tstyle.margin.left, &mut tstyle.margin.right);
        }
    }
}

/// Mirror a grid child's border-box origin along the inline axis for `direction: rtl` grids.
pub(super) fn mirror_rtl_grid_child_pos(
    loc: taffy::Point<f32>,
    size: taffy::Size<f32>,
    container_size: taffy::Size<f32>,
    border: [f32; 4],
    padding: [f32; 4],
    is_vertical_grid: bool,
) -> (f32, f32) {
    if is_vertical_grid {
        let cy0 = border[0] + padding[0];
        let ch = (container_size.height - border[0] - border[2] - padding[0] - padding[2]).max(0.0);
        (loc.x, cy0 + ch - (loc.y - cy0) - size.height)
    } else {
        let cx0 = border[3] + padding[3];
        let cw = (container_size.width - border[3] - border[1] - padding[3] - padding[1]).max(0.0);
        (cx0 + cw - (loc.x - cx0) - size.width, loc.y)
    }
}

/// Translate a [`ComputedStyle`] into a `taffy::Style` for direct box-tree flex/grid layout.
pub(super) fn translate_box_style(
    style: &ComputedStyle,
    parent_style: Option<&ComputedStyle>,
    parent_display: Option<crate::css::Display>,
    is_root: bool,
    viewport: super::tree::Viewport,
    calc: &mut super::layout_arena::CalcTable,
) -> taffy::Style {
    use super::taffy_style::{
        apply_box_edges_with_borders, apply_flex_grid_style, apply_named_grid_area,
        map_grid_placement, map_overflow, to_size_limit,
    };
    use crate::css::Display;
    let display = match style.display_computed.as_deref() {
        Some("inline-flex") => taffy::Display::Flex,
        Some("inline-grid") => taffy::Display::Grid,
        _ => match style.display {
            Display::Flex => taffy::Display::Flex,
            Display::Grid => taffy::Display::Grid,
            Display::FlowRoot => taffy::Display::FlowRoot,
            Display::None | Display::Contents => taffy::Display::None,
            _ => taffy::Display::Block,
        },
    };
    let parent_vertical_grid = parent_display == Some(Display::Grid)
        && parent_style.is_some_and(|p| p.writing_mode.is_vertical());
    let (grid_col, grid_row) = if parent_vertical_grid {
        (style.grid_row, style.grid_column)
    } else {
        (style.grid_column, style.grid_row)
    };
    let margin = if is_root {
        [Length::Px(0.0); 4]
    } else {
        style.margin_lengths
    };
    let borders = style.border_sides.used_widths();
    let width = dimension_from_length(style.width, style.intrinsic_size_for(0), viewport, calc);
    let height = dimension_from_length(style.height, style.intrinsic_size_for(3), viewport, calc);
    let mut size_limit = |bit: u8, len: Length, horizontal: bool| {
        if style.stretch_size_flags & bit != 0 {
            stretch_size_limit(style, margin, borders, horizontal, viewport, calc)
        } else {
            to_size_limit(len, viewport, calc)
        }
    };
    let mut out = taffy::Style {
        display,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size: taffy::Size { width, height },
        min_size: taffy::Size {
            width: size_limit(1 << 0, style.min_width, true),
            height: size_limit(1 << 2, style.min_height, false),
        },
        max_size: taffy::Size {
            width: size_limit(1 << 1, style.max_width, true),
            height: size_limit(1 << 3, style.max_height, false),
        },
        overflow: taffy::Point {
            x: map_overflow(style.overflow_x),
            y: map_overflow(style.overflow_y),
        },
        aspect_ratio: style.aspect_ratio.map(|r| r.ratio),
        grid_column: map_grid_placement(grid_col),
        grid_row: map_grid_placement(grid_row),
        ..Default::default()
    };
    apply_box_edges_with_borders(
        &mut out,
        borders,
        margin,
        style.padding_lengths,
        viewport,
        calc,
    );
    apply_flex_grid_style(&mut out, style, parent_display, viewport, calc);
    if !is_root {
        apply_named_grid_area(&mut out, style, parent_style, parent_display);
    }
    out
}

fn stretch_size_limit(
    style: &ComputedStyle,
    margin: [Length; 4],
    borders: [f32; 4],
    horizontal: bool,
    viewport: super::tree::Viewport,
    calc: &mut super::layout_arena::CalcTable,
) -> taffy::LengthPercentageAuto {
    let (s0, s1) = if horizontal { (3, 1) } else { (0, 2) };
    let mut px_deduct = 0.0_f32;
    let mut pct_deduct = 0.0_f32;
    let mut accum = |len: Length, clamp_non_neg: bool| match len {
        Length::Px(px) if px.is_finite() => {
            px_deduct += if clamp_non_neg { px.max(0.0) } else { px };
        }
        Length::Percent(pct) if pct.is_finite() => {
            pct_deduct += if clamp_non_neg { pct.max(0.0) } else { pct };
        }
        Length::Calc { px, pct } => {
            if px.is_finite() {
                px_deduct += px;
            }
            if pct.is_finite() {
                pct_deduct += pct;
            }
        }
        other => {
            if let Some(vp) = other.resolve_viewport_px(viewport.width, viewport.height)
                && vp.is_finite()
            {
                px_deduct += if clamp_non_neg { vp.max(0.0) } else { vp };
            }
        }
    };
    accum(margin[s0], false);
    accum(margin[s1], false);
    if !style.border_box_sizing {
        accum(style.padding_lengths[s0], true);
        accum(style.padding_lengths[s1], true);
        let b0 = if borders[s0].is_finite() {
            borders[s0].max(0.0)
        } else {
            0.0
        };
        let b1 = if borders[s1].is_finite() {
            borders[s1].max(0.0)
        } else {
            0.0
        };
        px_deduct += b0 + b1;
    }
    taffy::LengthPercentageAuto::calc(calc.insert(-px_deduct, 100.0 - pct_deduct, true))
}

fn dimension_from_length(
    len: Length,
    intrinsic_kind: u32,
    viewport: super::tree::Viewport,
    calc: &mut super::layout_arena::CalcTable,
) -> taffy::Dimension {
    use taffy::Dimension;
    match len {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Math(id) => Dimension::calc(calc.insert_math(id, true)),
        Length::Auto if intrinsic_kind == ComputedStyle::INTRINSIC_STRETCH => Dimension::stretch(),
        Length::Auto => Dimension::auto(),
        Length::MinContent => Dimension::min_content(),
        Length::MaxContent => Dimension::max_content(),
        Length::FitContent(None) => Dimension::fit_content(),
        Length::FitContent(Some(id)) => Dimension::fit_content_calc(calc.insert_math(id, true)),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

use super::box_tree::{AvailableSize, BoxId, BoxTree, Fragment, OutOfFlowEntry, PlacedChild};

/// Compute the first baseline of a horizontal grid container per CSS Grid §10.6.
///
/// Empty grids synthesize their baseline from the bottom margin edge (`height + margin_bottom`).
/// Non-empty grids pick the first-row baseline-aligned participating item if any, or otherwise
/// the first item in grid-modified document order `(row_start, column_start, order)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_grid_first_baseline(
    children: &[PlacedChild],
    grid_info: Option<&taffy::DetailedGridInfo>,
    child_styles: &[taffy::Style],
    root_align_items: taffy::AlignItems,
    container_height: f32,
    margin_bottom: f32,
    is_vertical_grid: bool,
    taffy_baseline: Option<f32>,
) -> Option<f32> {
    if is_vertical_grid {
        return taffy_baseline;
    }
    if children.is_empty() {
        return Some(container_height + margin_bottom);
    }
    let Some(info) = grid_info.filter(|i| i.items.len() == children.len()) else {
        return taffy_baseline.or_else(|| {
            children
                .first()
                .and_then(|c| c.fragment.baseline.map(|b| c.y + b))
        });
    };
    let first_row = info.items.iter().map(|it| it.row_start).min()?;
    let mut best: Option<(bool, u16, usize)> = None;
    for (idx, item) in info.items.iter().enumerate() {
        if item.row_start != first_row {
            continue;
        }
        let cstyle = &child_styles[idx];
        let eff_align = cstyle.align_self.unwrap_or(root_align_items);
        let participates = eff_align.keyword == taffy::style::AlignItemsKeyword::Baseline
            && !cstyle.margin.top.is_auto()
            && !cstyle.margin.bottom.is_auto();
        let candidate = (!participates, item.column_start, idx);
        if best.is_none_or(|b| candidate < b) {
            best = Some(candidate);
        }
    }
    let (_, _, chosen_idx) = best?;
    let child = &children[chosen_idx];
    Some(child.y + child.fragment.baseline.unwrap_or(child.fragment.height))
}

/// Partition a flex/grid container's direct children into `order`-sorted in-flow boxes and
/// deferred out-of-flow entries.
pub(super) fn collect_flex_grid_children(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &crate::css::StyleMap,
) -> (Vec<BoxId>, Vec<OutOfFlowEntry>) {
    let raw = tree.children(box_id);
    let mut direct_oof = Vec::new();
    let mut in_flow = Vec::with_capacity(raw.len());
    for &cid in raw {
        let Some(cnode) = tree.get(cid) else { continue };
        if let Some(position) = cnode.out_of_flow {
            direct_oof.push(OutOfFlowEntry {
                box_id: cid,
                position,
                static_x: 0.0,
                static_y: 0.0,
            });
        } else {
            in_flow.push(cid);
        }
    }
    let order_of = |cid: &BoxId| -> i32 {
        tree.get(*cid)
            .and_then(|n| n.dom_slot)
            .and_then(|s| styles.get(&s))
            .map_or(0, |s| s.order)
    };
    if in_flow.iter().any(|cid| order_of(cid) != 0) {
        in_flow.sort_by_key(order_of);
    }
    (in_flow, direct_oof)
}

/// Convert a box-tree [`Fragment`] into a `taffy::LayoutOutput`.
pub(super) fn fragment_to_layout_output(frag: &Fragment) -> taffy::LayoutOutput {
    let overflow = taffy::ScrollableOverflow::new(
        taffy::Rect {
            left: 0.0,
            top: 0.0,
            right: frag.overflow_width.max(0.0),
            bottom: frag.overflow_height.max(0.0),
        },
        taffy::Point { x: false, y: false },
    );
    taffy::LayoutOutput::from_sizes_and_baselines(
        taffy::Size {
            width: frag.width,
            height: frag.height,
        },
        overflow,
        taffy::Baselines {
            first: frag.baseline,
            last: frag.last_baseline.or(frag.baseline),
        },
    )
}

/// Convert a box-tree [`AvailableSize`] into a `taffy::AvailableSpace`.
pub(super) fn available_to_taffy(avail: AvailableSize) -> taffy::AvailableSpace {
    match avail {
        AvailableSize::Definite(px) => taffy::AvailableSpace::Definite(px.max(0.0)),
        AvailableSize::MinContent => taffy::AvailableSpace::MinContent,
        AvailableSize::MaxContent | AvailableSize::Indefinite => taffy::AvailableSpace::MaxContent,
    }
}

/// Convert a `taffy::AvailableSpace` into a box-tree [`AvailableSize`].
pub(super) fn taffy_to_available(avail: taffy::AvailableSpace) -> AvailableSize {
    match avail {
        taffy::AvailableSpace::Definite(px) => AvailableSize::Definite(px.max(0.0)),
        taffy::AvailableSpace::MinContent => AvailableSize::MinContent,
        taffy::AvailableSpace::MaxContent => AvailableSize::MaxContent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::TestGridAutoRepeat as GridAutoRepeat;

    #[test]
    fn translate_template_emits_native_auto_fit_repeat() {
        let tpl = GridTrackTemplate {
            tracks: vec![GridTrack::Px(10.0), GridTrack::Fr(1.0)],
            kinds: Vec::new(),
            line_names: vec![Vec::new(); 3],
            auto_repeat: Some(GridAutoRepeat {
                insert_at: 1,
                is_auto_fit: true,
                tracks: vec![GridTrack::Px(30.0)],
                kinds: Vec::new(),
                line_names: vec![Vec::new(); 2],
                trailing_line_names: Vec::new(),
            }),
        };
        let mut calc = CalcTable::default();
        let translated = translate_template(&tpl, &mut calc);
        assert_eq!(translated.len(), 3);
        assert!(matches!(translated[0], GridTemplateComponent::Single(_)));
        assert!(matches!(
            &translated[1],
            GridTemplateComponent::Repeat(r) if r.count == RepetitionCount::AutoFit && r.tracks.len() == 1
        ));
        assert!(matches!(translated[2], GridTemplateComponent::Single(_)));
    }

    #[test]
    fn translate_tracks_with_kinds_preserves_intrinsic_and_fit_content() {
        let tracks = [
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::MinMax {
                min: GridTrackBound::Auto,
                max: GridTrackBound::Fr(1.0),
            },
        ];
        let kinds = [
            GridTrackKind::MinContent,
            GridTrackKind::MaxContent,
            GridTrackKind::FitContentPx(120.0),
            GridTrackKind::FitContentPercent(40.0),
            GridTrackKind::MinMaxIntrinsic {
                min: Some(GridBoundKeyword::MinContent),
                max: None,
            },
        ];
        let mut calc = CalcTable::default();
        let out = translate_tracks_with_kinds(&tracks, &kinds, &mut calc);
        assert_eq!(out.len(), 5);
        assert_eq!(
            out[0],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::min_content(),
                MaxTrackSizingFunction::min_content(),
            ))
        );
        assert_eq!(
            out[1],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::max_content(),
                MaxTrackSizingFunction::max_content(),
            ))
        );
        assert_eq!(
            out[2],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::fit_content_px(120.0),
            ))
        );
        assert_eq!(
            out[3],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::fit_content_percent(0.4),
            ))
        );
        assert_eq!(
            out[4],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::min_content(),
                MaxTrackSizingFunction::fr(1.0),
            ))
        );
    }

    #[test]
    fn grid_align_content_vertical_lr_and_rtl() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .grid { display: grid; grid: 100px 100px / 50px 50px; position: relative; width: 300px; height: 200px; writing-mode: vertical-lr; }
            .cell { width: 20px; height: 40px; }
            .c { align-content: center; }
            .e { align-content: end; }
            .rtl { direction: rtl; }
        </style>
        <div class="grid c"><div id="lc" class="cell" style="grid-row:1;grid-column:1"></div></div>
        <div class="grid e"><div id="le" class="cell" style="grid-row:1;grid-column:1"></div></div>
        <div class="grid c rtl"><div id="rc" class="cell" style="grid-row:1;grid-column:1"></div></div>
        <div class="grid e rtl"><div id="re" class="cell" style="grid-row:1;grid-column:1"></div></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let off = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            let m = tree.offset_metrics(slot).expect("metrics");
            (m.offset_left, m.offset_top)
        };
        assert_eq!(off("lc"), (50.0, 0.0));
        assert_eq!(off("le"), (100.0, 0.0));
        assert_eq!(off("rc"), (50.0, 160.0));
        assert_eq!(off("re"), (100.0, 160.0));
    }

    #[test]
    fn grid_item_auto_margins_rtl() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .grid { display: grid; grid-template-columns: 100px 100px; grid-template-rows: 200px 200px; align-items: center; justify-items: center; direction: rtl; position: relative; width: 200px; }
            .item { width: 20px; height: 40px; }
        </style>
        <div class="grid">
            <div id="mt" class="item" style="grid-row:1;grid-column:1;margin-top:auto"></div>
            <div id="mr" class="item" style="grid-row:1;grid-column:2;margin-right:auto"></div>
            <div id="ml" class="item" style="grid-row:2;grid-column:1;margin-left:auto"></div>
            <div id="mb" class="item" style="grid-row:2;grid-column:2;margin-bottom:auto"></div>
        </div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let off = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            let m = tree.offset_metrics(slot).expect("metrics");
            (m.offset_left, m.offset_top)
        };
        assert_eq!(off("mt"), (140.0, 160.0));
        assert_eq!(off("mr"), (0.0, 80.0));
        assert_eq!(off("ml"), (180.0, 280.0));
        assert_eq!(off("mb"), (40.0, 200.0));
    }

    #[test]
    fn grid_percent_auto_track_indefinite_behaves_as_auto() {
        let track = GridTrack::MinMax {
            min: GridTrackBound::Percent(25.0),
            max: GridTrackBound::Percent(50.0),
        };
        let mut calc = CalcTable::default();
        assert_eq!(
            translate_auto_track(track, true, &mut calc),
            taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::auto()
            )
        );
        assert_eq!(
            translate_auto_track(track, false, &mut calc),
            taffy_minmax(
                MinTrackSizingFunction::percent(0.25),
                MaxTrackSizingFunction::percent(0.5),
            )
        );
    }

    #[test]
    fn vertical_grid_child_swaps_grid_row_and_column_span() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .grid {
                display: grid;
                writing-mode: vertical-lr;
                width: 50px;
                height: 50px;
                grid-template-columns: 25px 25px;
                grid-template-rows: 20px 20px;
            }
            .grid > div { grid-row: span 2; }
        </style>
        <div class="grid"><div id="item"></div></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("item"))
            .map(|s| s.slot_index)
            .expect("item slot");
        let rect = tree.get(slot).expect("item box").bounds;
        assert_eq!(rect.width, 40.0);
    }

    #[test]
    fn grid_auto_fit_rows_named_lines_resolve() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .grid {
                display: grid;
                border: 2px solid magenta;
                height: 200px;
                width: 25px;
                align-content: start;
                grid-auto-rows: 157px;
                grid-auto-columns: 25px;
                position: relative;
                grid-template-rows: [start] 20px [foo] 50% repeat(auto-fit, [bar] 20px [start foo]) [foo] 10% [end bar];
            }
        </style>
        <div class="grid"><div id="a" style="grid-row: foo 3 / 4 bar"></div></div>
        <div class="grid" style="grid-row-gap: 20px"><div id="b" style="grid-row: bar / foo 2"></div></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let rect_of = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            let m = tree.offset_metrics(slot).expect("metrics");
            let b = tree.get(slot).expect("box").bounds;
            (m.offset_top, b.height)
        };
        assert_eq!(rect_of("a"), (120.0, 40.0));
        assert_eq!(rect_of("b"), (160.0, 20.0));
    }

    #[test]
    fn grid_container_first_baseline_uses_grid_order_and_empty_margin_box() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .c { position: relative; font: 10px/1 Ahem; width: 500px; }
            .g { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; }
            .two { grid-template-rows: 50px 50px; }
            .item { height: 25px; border: solid gray; }
            .s1 { border-width: 5px 0 10px; padding: 10px 0 20px; }
            .s2 { border-width: 10px 0 5px; padding: 20px 0 10px; margin-top: 10px; }
            .s3 { border-width: 10px 0 20px; padding: 5px 0 10px; margin-top: 20px; }
            .c1 { grid-column: 1; grid-row: 1; }
            .c2 { grid-column: 2; grid-row: 1; }
            .c3 { grid-column: 3; grid-row: 1; }
            .empty { margin: 15px 0 30px; border-width: 5px 0 10px; border-style: solid; padding: 10px 0 20px; }
        </style>
        <div class="c">
            <div id="g1" class="g"><div class="item s1 c1"></div><div class="item s2 c2"></div><div class="item s3 c3"></div></div>
            <div id="g2" class="g"><div class="item s1 c3"></div><div class="item s2 c1"></div><div class="item s3 c2"></div></div>
            <div id="g3" class="g"><div class="item s1 c2"></div><div class="item s2 c3"></div><div class="item s3 c1"></div></div>
        </div>
        <div class="c">
            <div id="e1" class="g two"><div class="c1"></div></div>
            <div id="e2" class="g two empty"></div>
        </div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let off_y = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            tree.offset_metrics(slot).expect("metrics").offset_top
        };
        assert_eq!(off_y("g1"), 20.0);
        assert_eq!(off_y("g2"), 10.0);
        assert_eq!(off_y("g3"), 0.0);
        // e2 baseline = height(145) + margin_bottom(30) = 175, ascent = 15 + 175 = 190.
        // e1 baseline = 50, so e1 sits at 190 - 50 = 140.
        assert_eq!(off_y("e1"), 140.0);
    }

    #[test]
    fn dimension_from_length_preserves_intrinsic_keywords_and_stretch() {
        let mut calc = super::super::layout_arena::CalcTable::default();
        let vp = super::super::tree::Viewport::default();
        assert_eq!(
            dimension_from_length(
                Length::Auto,
                ComputedStyle::INTRINSIC_STRETCH,
                vp,
                &mut calc
            ),
            taffy::Dimension::stretch()
        );
        assert_eq!(
            dimension_from_length(
                Length::MinContent,
                ComputedStyle::INTRINSIC_NONE,
                vp,
                &mut calc
            ),
            taffy::Dimension::min_content()
        );
        assert_eq!(
            dimension_from_length(
                Length::MaxContent,
                ComputedStyle::INTRINSIC_NONE,
                vp,
                &mut calc
            ),
            taffy::Dimension::max_content()
        );
        assert_eq!(
            dimension_from_length(
                Length::FitContent(None),
                ComputedStyle::INTRINSIC_NONE,
                vp,
                &mut calc
            ),
            taffy::Dimension::fit_content()
        );
    }
}
