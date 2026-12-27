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
    ComputedStyle, ExpandedGridTracks, GridAutoRepeatKind, GridBoundKeyword, GridTrack,
    GridTrackBound, GridTrackKind, GridTrackTemplate, Length, kind_at,
};

pub(super) fn translate_tracks_with_repeat(
    tracks: &[GridTrack],
    auto_repeat: Option<&(usize, crate::css::GridAutoRepeat)>,
) -> Vec<GridTemplateComponent<String>> {
    let mut out = Vec::with_capacity(tracks.len() + usize::from(auto_repeat.is_some()));
    for (idx, track) in tracks.iter().enumerate() {
        if let Some((insert_idx, repeat)) = auto_repeat
            && idx == *insert_idx
        {
            out.push(translate_auto_repeat(repeat));
        }
        out.push(GridTemplateComponent::Single(translate_track(*track)));
    }
    if let Some((insert_idx, repeat)) = auto_repeat
        && *insert_idx >= tracks.len()
    {
        out.push(translate_auto_repeat(repeat));
    }
    out
}

fn translate_auto_repeat(repeat: &crate::css::GridAutoRepeat) -> GridTemplateComponent<String> {
    let count = match repeat.kind {
        GridAutoRepeatKind::AutoFill => RepetitionCount::AutoFill,
        GridAutoRepeatKind::AutoFit => RepetitionCount::AutoFit,
    };
    let tracks = repeat.tracks.iter().copied().map(translate_track).collect();
    GridTemplateComponent::Repeat(GridTemplateRepetition {
        count,
        tracks,
        line_names: Vec::new(),
    })
}

/// Expand a grid container's explicit track template against its final cascaded size and gap.
#[allow(dead_code)]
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

#[allow(dead_code)]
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
#[allow(dead_code)]
pub(super) fn is_shrink_to_fit_grid(style: &ComputedStyle) -> bool {
    style.display == crate::css::Display::Grid
        && (style.float != crate::css::Float::None
            || style.display_computed.as_deref() == Some("inline-grid"))
        && style.width == Length::Auto
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_NONE
}

#[allow(dead_code)]
pub(super) fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    translate_tracks_with_kinds(tracks, &[])
}

#[allow(dead_code)]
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
    let mut out = taffy::Style {
        display,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size: taffy::Size {
            width: dimension_from_length(style.width, viewport, calc),
            height: dimension_from_length(style.height, viewport, calc),
        },
        min_size: taffy::Size {
            width: to_size_limit(style.min_width, viewport, calc),
            height: to_size_limit(style.min_height, viewport, calc),
        },
        max_size: taffy::Size {
            width: to_size_limit(style.max_width, viewport, calc),
            height: to_size_limit(style.max_height, viewport, calc),
        },
        overflow: taffy::Point {
            x: map_overflow(style.overflow_x),
            y: map_overflow(style.overflow_y),
        },
        aspect_ratio: style.aspect_ratio.map(|r| r.ratio),
        grid_column: map_grid_placement(style.grid_column),
        grid_row: map_grid_placement(style.grid_row),
        ..Default::default()
    };
    let margin = if is_root {
        [Length::Px(0.0); 4]
    } else {
        style.margin_lengths
    };
    apply_box_edges_with_borders(
        &mut out,
        style.border_sides.used_widths(),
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

fn dimension_from_length(
    len: Length,
    viewport: super::tree::Viewport,
    calc: &mut super::layout_arena::CalcTable,
) -> taffy::Dimension {
    use taffy::Dimension;
    match len {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Math(id) => Dimension::calc(calc.insert_math(id, true)),
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            Dimension::auto()
        }
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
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
