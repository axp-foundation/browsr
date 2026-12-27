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
    ComputedStyle, ExpandedGridTracks, GridBoundKeyword, GridTrack, GridTrackBound, GridTrackKind,
    GridTrackTemplate, Length, StyleMap, kind_at, resolve_named_grid_placement,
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
        kinds: Vec::new(),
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

    let is_rtl = style.direction == Some(crate::TextDirection::Rtl);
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
        if is_vertical || is_rtl {
            let cs = arena.style_mut(child_id);
            if is_vertical {
                std::mem::swap(&mut cs.align_self, &mut cs.justify_self);
            }
            if is_rtl {
                if is_vertical {
                    std::mem::swap(&mut cs.margin.top, &mut cs.margin.bottom);
                } else {
                    std::mem::swap(&mut cs.margin.left, &mut cs.margin.right);
                }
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
    taffy_style.grid_template_columns = match col_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl),
        None => translate_tracks_with_kinds(&cols.tracks, &cols.kinds),
    };
    taffy_style.grid_template_rows = match row_tpl.filter(|t| t.auto_repeat.is_some()) {
        Some(tpl) => translate_template(tpl),
        None => translate_tracks_with_kinds(&rows.tracks, &rows.kinds),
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
        return translate_tracks_with_kinds(&tpl.tracks, &tpl.kinds);
    };
    let insert_at = rep.insert_at.min(tpl.tracks.len());
    let mut out = translate_tracks_with_kinds(
        &tpl.tracks[..insert_at],
        &tpl.kinds[..tpl.kinds.len().min(insert_at)],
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
            .map(|(i, t)| translate_track_with_kind(t, kind_at(&rep.kinds, i)))
            .collect(),
        line_names: Vec::new(),
    }));
    let tail_kinds = tpl.kinds.get(insert_at..).unwrap_or(&[]);
    out.extend(translate_tracks_with_kinds(
        &tpl.tracks[insert_at..],
        tail_kinds,
    ));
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
    translate_tracks_with_kinds(tracks, &[])
}

pub(super) fn translate_tracks_with_kinds(
    tracks: &[GridTrack],
    kinds: &[GridTrackKind],
) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .copied()
        .enumerate()
        .map(|(i, track)| {
            GridTemplateComponent::Single(translate_track_with_kind(track, kind_at(kinds, i)))
        })
        .collect()
}

pub(super) fn translate_track(track: GridTrack) -> TrackSizingFunction {
    translate_auto_track(track, false)
}

/// Translate a `grid-auto-*` track, treating percentages on an indefinite axis as `auto`.
pub(super) fn translate_auto_track(track: GridTrack, indefinite: bool) -> TrackSizingFunction {
    match track {
        GridTrack::Px(px) => taffy_length(px.max(0.0)),
        GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
        GridTrack::Auto => taffy_auto(),
        GridTrack::MinMax { min, max } => taffy_minmax(
            translate_min_bound_opt(min, indefinite),
            translate_max_bound_opt(max, indefinite),
        ),
    }
}

fn translate_track_with_kind(track: GridTrack, kind: GridTrackKind) -> TrackSizingFunction {
    match kind {
        GridTrackKind::Standard => translate_track(track),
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
                    None => translate_min_bound(min_b),
                },
                match max {
                    Some(GridBoundKeyword::MinContent) => MaxTrackSizingFunction::min_content(),
                    Some(GridBoundKeyword::MaxContent) => MaxTrackSizingFunction::max_content(),
                    None => translate_max_bound(max_b),
                },
            ),
            other => translate_track(other),
        },
    }
}

fn translate_min_bound(min: GridTrackBound) -> MinTrackSizingFunction {
    translate_min_bound_opt(min, false)
}

fn translate_min_bound_opt(min: GridTrackBound, indefinite: bool) -> MinTrackSizingFunction {
    match min {
        GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(_) if indefinite => MinTrackSizingFunction::auto(),
        GridTrackBound::Percent(p) => MinTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Fr(_) | GridTrackBound::Auto => MinTrackSizingFunction::auto(),
    }
}

fn translate_max_bound(max: GridTrackBound) -> MaxTrackSizingFunction {
    translate_max_bound_opt(max, false)
}

fn translate_max_bound_opt(max: GridTrackBound, indefinite: bool) -> MaxTrackSizingFunction {
    match max {
        GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(_) if indefinite => MaxTrackSizingFunction::auto(),
        GridTrackBound::Percent(p) => MaxTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
        GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
    }
}

/// Return flex and grid children sorted by CSS `order`, leaving other children untouched.
pub(super) fn children_in_order<'c>(
    styles: &StyleMap,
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
pub(super) fn apply_grid_tracks_and_flow(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    vertical_grid: bool,
) {
    use super::taffy_bridge::finite_or;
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
    out.grid_template_columns = translate_tracks(tpl_cols);
    out.grid_template_rows = translate_tracks(tpl_rows);
    let w_indef = style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
        && style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_STRETCH
        || is_shrink_to_fit_grid(style);
    let h_indef = style.height == Length::Auto
        && style.intrinsic_size_for(3) != ComputedStyle::INTRINSIC_STRETCH;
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
        .map(|t| translate_auto_track(t, col_indef))
        .collect();
    out.grid_auto_rows = auto_rows
        .iter()
        .copied()
        .map(|t| translate_auto_track(t, row_indef))
        .collect();
    let col_flow = style.grid_auto_flow.column ^ vertical_grid;
    out.grid_auto_flow = match (col_flow, style.grid_auto_flow.dense) {
        (false, false) => taffy::GridAutoFlow::Row,
        (true, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::RowDense,
        (true, true) => taffy::GridAutoFlow::ColumnDense,
    };
}

/// Run post-extract reflow and mirror in-flow children for RTL grid containers.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_children_post_extract(
    flags: super::taffy_measure::PostExtractFlags,
    is_rtl_grid: bool,
    style: &ComputedStyle,
    box_idx: usize,
    x: f32,
    y: f32,
    container_w: f32,
    container_h: f32,
    styles: &StyleMap,
    recs: &[super::float_layout::FloatChildRecord],
    boxes: &mut [super::tree::LayoutBox],
) {
    super::taffy_measure::apply_post_extract_reflow(
        flags,
        style,
        box_idx,
        x,
        y,
        container_w,
        container_h,
        styles,
        recs,
        boxes,
    );
    if is_rtl_grid {
        mirror_rtl_grid_children(style, box_idx, recs, boxes);
    }
}

/// Mirror in-flow grid children along the inline axis for `direction: rtl` grids.
pub(super) fn mirror_rtl_grid_children(
    grid_style: &ComputedStyle,
    grid_box_idx: usize,
    recs: &[super::float_layout::FloatChildRecord],
    boxes: &mut [super::tree::LayoutBox],
) {
    let Some(gbox) = boxes.get(grid_box_idx).map(|b| b.bounds) else {
        return;
    };
    let vertical = grid_style.writing_mode.is_vertical();
    let borders = grid_style.border_sides.used_widths();
    let pad = grid_style.padding;
    let content_x = gbox.x + borders[3] + pad.left;
    let content_w = (gbox.width - borders[3] - borders[1] - pad.left - pad.right).max(0.0);
    let content_y = gbox.y + borders[0] + pad.top;
    let content_h = (gbox.height - borders[0] - borders[2] - pad.top - pad.bottom).max(0.0);
    for rec in recs {
        if rec.is_out_of_flow {
            continue;
        }
        let Some(cbox) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        if vertical {
            let dy = (content_y + content_h - (cbox.y - content_y) - cbox.height) - cbox.y;
            if dy.abs() > f32::EPSILON {
                for b in boxes
                    .get_mut(rec.start_idx..rec.end_idx)
                    .into_iter()
                    .flatten()
                {
                    b.bounds.y += dy;
                }
            }
        } else {
            let dx = (content_x + content_w - (cbox.x - content_x) - cbox.width) - cbox.x;
            if dx.abs() > f32::EPSILON {
                for b in boxes
                    .get_mut(rec.start_idx..rec.end_idx)
                    .into_iter()
                    .flatten()
                {
                    b.bounds.x += dx;
                }
            }
        }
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
        let translated = translate_template(&tpl);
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
        let out = translate_tracks_with_kinds(&tracks, &kinds);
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
        assert_eq!(
            translate_auto_track(track, true),
            taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::auto()
            )
        );
        assert_eq!(
            translate_auto_track(track, false),
            taffy_minmax(
                MinTrackSizingFunction::percent(0.25),
                MaxTrackSizingFunction::percent(0.5),
            )
        );
    }
}
