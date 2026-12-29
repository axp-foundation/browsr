//! Translation from `ComputedStyle` and `NodeSlot` into `taffy::Style`.

use std::sync::OnceLock;

use skrifa::FontRef;
use taffy::style_helpers::{line as taffy_line, span as taffy_span};
use taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Size};

use crate::css::{
    AlignKeyword, Alignment, BoxEdges, ComputedStyle, Display, FlexDirection, FlexWrap, GridLine,
    GridPlacement, GridTrack, Length, Overflow,
};
use crate::dom::NodeSlot;
use crate::fonts::{
    BUNDLED_LIBERATION_FONTS, BUNDLED_ORLO_FONTS, FontId, resolve_bundled_web_font,
};

use super::entry::finite_or;
use super::layout_arena::CalcTable;
use super::tree::Viewport;

type BundledFontEntry = (FontId, &'static [u8], Option<FontRef<'static>>);

pub(super) fn cached_bundled_font_identified(
    style: &ComputedStyle,
) -> Option<(FontId, &'static FontRef<'static>)> {
    static BUNDLED_REFS: OnceLock<Vec<BundledFontEntry>> = OnceLock::new();
    let table = BUNDLED_REFS.get_or_init(|| {
        BUNDLED_ORLO_FONTS
            .iter()
            .chain(BUNDLED_LIBERATION_FONTS)
            .enumerate()
            .map(|(idx, face)| {
                (
                    FontId::bundled(idx),
                    face.bytes,
                    FontRef::new(face.bytes).ok(),
                )
            })
            .collect()
    });
    let target = resolve_bundled_web_font(
        style.font_family.as_deref(),
        style.font_weight,
        style.font_italic,
    );
    table
        .iter()
        .find(|(_, bytes, _)| std::ptr::eq(bytes.as_ptr(), target.as_ptr()))
        .and_then(|(id, _, font)| font.as_ref().map(|f| (*id, f)))
}

pub(super) struct FontRefCache<'f> {
    entries: Vec<(usize, usize, Option<FontRef<'f>>)>,
}

impl<'f> FontRefCache<'f> {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(super) fn get_or_parse(&mut self, bytes: &'f [u8]) -> Option<FontRef<'f>> {
        let key = (bytes.as_ptr() as usize, bytes.len());
        if let Some((_, _, cached)) = self
            .entries
            .iter()
            .find(|(ptr, len, _)| *ptr == key.0 && *len == key.1)
        {
            return cached.clone();
        }
        let parsed = FontRef::new(bytes).ok();
        self.entries.push((key.0, key.1, parsed.clone()));
        parsed
    }
}

#[allow(dead_code)] // Used by cis_cache (pending box_tree re-wire).
pub(super) struct BoxInsets {
    pub(super) x: f32,
    pub(super) y: f32,
}

#[allow(dead_code)] // Used by cis_cache (pending box_tree re-wire).
impl BoxInsets {
    pub(super) fn of(style: &ComputedStyle) -> Self {
        let edge = |px: f32| finite_or(px, 0.0).max(0.0);
        let [bt, br, bb, bl] = style.border_sides.used_widths();
        Self {
            x: edge(style.padding.left) + edge(style.padding.right) + bl + br,
            y: edge(style.padding.top) + edge(style.padding.bottom) + bt + bb,
        }
    }
}

#[allow(dead_code)] // Used by cis_cache (pending box_tree re-wire).
pub(super) fn content_to_style_px(content: f32, insets: f32, style: &ComputedStyle) -> f32 {
    if style.border_box_sizing {
        content + insets
    } else {
        content
    }
}

pub(super) fn cached_bundled_font(style: &ComputedStyle) -> Option<&'static FontRef<'static>> {
    cached_bundled_font_identified(style).map(|(_, f)| f)
}

pub(super) fn is_open_dialog_slot(slot: &NodeSlot) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("dialog") && slot.attr("open").is_some())
}

/// Return `true` when `slot` is a single-line collapsed `<select>` control
/// (no `multiple` attribute and `size <= 1` or omitted).
pub(crate) fn is_collapsed_select(slot: &NodeSlot) -> bool {
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
        return false;
    }
    if slot.attr("multiple").is_some() {
        return false;
    }
    let size = slot
        .attr("size")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(1);
    size <= 1
}

pub(super) fn is_sensitive_slot(slot: &NodeSlot) -> bool {
    if slot.attr("data-axp-sensitive").is_some() {
        return true;
    }
    if let Some(ac) = slot.attr("autocomplete")
        && ac
            .split_ascii_whitespace()
            .any(|tok| tok.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("cc-")))
    {
        return true;
    }
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("password"))
}

pub(super) fn apply_named_grid_area(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    parent_style: Option<&ComputedStyle>,
    parent_display: Option<Display>,
) {
    if parent_display != Some(Display::Grid) {
        return;
    }
    let Some(area_name) = style.grid_area.as_deref() else {
        return;
    };
    let Some(bounds) = parent_style
        .and_then(|p| p.grid_template_areas.as_deref())
        .and_then(|areas| areas.resolve_area(area_name))
    else {
        return;
    };
    out.grid_row = taffy::Line {
        start: taffy_line(i16::try_from(bounds.row_start).unwrap_or(1)),
        end: taffy_line(i16::try_from(bounds.row_end).unwrap_or(1)),
    };
    out.grid_column = taffy::Line {
        start: taffy_line(i16::try_from(bounds.col_start).unwrap_or(1)),
        end: taffy_line(i16::try_from(bounds.col_end).unwrap_or(1)),
    };
}

pub(super) fn map_overflow(value: Overflow) -> taffy::Overflow {
    match value {
        Overflow::Visible => taffy::Overflow::Visible,
        Overflow::Clip => taffy::Overflow::Clip,
        Overflow::Hidden => taffy::Overflow::Hidden,
        // Scrollbars overlay the content, so they take no layout space.
        Overflow::Scroll | Overflow::Auto => taffy::Overflow::Scroll,
    }
}

/// Convert a padding edge [`Length`] into a non-negative `taffy::LengthPercentage`.
///
/// Percentages and `calc()` expressions resolve against the containing block inline size
/// per CSS Box Model Level 3 §5.
pub(super) fn padding_length_to_lp(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> LengthPercentage {
    match len {
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            LengthPercentage::length(0.0)
        }
        Length::Px(px) => LengthPercentage::length(finite_or(px, 0.0).max(0.0)),
        Length::Percent(pct) => LengthPercentage::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
        Length::Calc { px, pct } => LengthPercentage::calc(calc.insert(px, pct, true)),
        Length::Math(id) => LengthPercentage::calc(calc.insert_math(id, true)),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(
                || LengthPercentage::length(0.0),
                |vp| LengthPercentage::length(finite_or(vp, 0.0).max(0.0)),
            ),
    }
}

/// Convert a margin edge [`Length`] into a signed `taffy::LengthPercentageAuto`.
///
/// Percentages and `calc()` expressions resolve against the containing block inline size
/// per CSS Box Model Level 3 §5. Negative margins are preserved.
pub(super) fn margin_length_to_lpa(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> LengthPercentageAuto {
    match len {
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            LengthPercentageAuto::auto()
        }
        Length::Px(px) => LengthPercentageAuto::length(finite_or(px, 0.0)),
        Length::Percent(pct) => LengthPercentageAuto::percent(finite_or(pct, 0.0) / 100.0),
        Length::Calc { px, pct } => LengthPercentageAuto::calc(calc.insert(px, pct, false)),
        Length::Math(id) => LengthPercentageAuto::calc(calc.insert_math(id, false)),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(LengthPercentageAuto::auto, |vp| {
                LengthPercentageAuto::length(finite_or(vp, 0.0))
            }),
    }
}

/// Apply `[top, right, bottom, left]` margin and padding [`Length`]s and uniform border width.
#[allow(dead_code)]
pub(super) fn apply_box_edges_lengths(
    out: &mut taffy::Style,
    border_width: f32,
    margin: [Length; 4],
    padding: [Length; 4],
    viewport: Viewport,
    calc: &mut CalcTable,
) {
    let bw = finite_or(border_width, 0.0).max(0.0);
    apply_box_edges_with_borders(out, [bw, bw, bw, bw], margin, padding, viewport, calc);
}

/// Apply `[top, right, bottom, left]` margin, padding, and per-side border widths to `out`.
pub(super) fn apply_box_edges_with_borders(
    out: &mut taffy::Style,
    borders: [f32; 4],
    margin: [Length; 4],
    padding: [Length; 4],
    viewport: Viewport,
    calc: &mut CalcTable,
) {
    let [bt, br, bb, bl] = borders.map(|w| finite_or(w, 0.0).max(0.0));
    out.margin = taffy::Rect {
        top: margin_length_to_lpa(margin[0], viewport, calc),
        right: margin_length_to_lpa(margin[1], viewport, calc),
        bottom: margin_length_to_lpa(margin[2], viewport, calc),
        left: margin_length_to_lpa(margin[3], viewport, calc),
    };
    out.padding = taffy::Rect {
        top: padding_length_to_lp(padding[0], viewport, calc),
        right: padding_length_to_lp(padding[1], viewport, calc),
        bottom: padding_length_to_lp(padding[2], viewport, calc),
        left: padding_length_to_lp(padding[3], viewport, calc),
    };
    out.border = taffy::Rect {
        top: LengthPercentage::length(bt),
        right: LengthPercentage::length(br),
        bottom: LengthPercentage::length(bb),
        left: LengthPercentage::length(bl),
    };
}

/// Evaluate a single padding [`Length`] in CSS pixels against `containing_width` (clamped `>= 0`).
#[allow(dead_code)]
pub(super) fn resolve_padding_edge_px(
    len: Length,
    containing_width: f32,
    viewport: Viewport,
) -> f32 {
    let cw = finite_or(containing_width, 0.0).max(0.0);
    let raw = match len {
        Length::Auto => 0.0,
        Length::Px(px) => px,
        Length::Percent(pct) => cw * pct / 100.0,
        Length::Calc { px, pct } => cw * pct / 100.0 + px,
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .unwrap_or(0.0),
    };
    finite_or(raw, 0.0).max(0.0)
}

/// Evaluate a single margin [`Length`] in CSS pixels against `containing_width` (`None` for `auto`).
#[allow(dead_code)]
pub(super) fn resolve_margin_edge_px(
    len: Length,
    containing_width: f32,
    viewport: Viewport,
) -> Option<f32> {
    let cw = finite_or(containing_width, 0.0).max(0.0);
    let raw = match len {
        Length::Auto => return None,
        Length::Px(px) => px,
        Length::Percent(pct) => cw * pct / 100.0,
        Length::Calc { px, pct } => cw * pct / 100.0 + px,
        other => other.resolve_viewport_px(viewport.width, viewport.height)?,
    };
    Some(finite_or(raw, 0.0))
}

/// Evaluate `[top, right, bottom, left]` margin and padding edges against `containing_width`.
#[allow(dead_code)]
pub(super) fn resolve_box_edges_px(
    margin: [Length; 4],
    padding: [Length; 4],
    containing_width: f32,
    viewport: Viewport,
) -> (BoxEdges, BoxEdges) {
    let m = margin.map(|e| resolve_margin_edge_px(e, containing_width, viewport).unwrap_or(0.0));
    let p = padding.map(|e| resolve_padding_edge_px(e, containing_width, viewport));
    (
        BoxEdges {
            top: m[0],
            right: m[1],
            bottom: m[2],
            left: m[3],
        },
        BoxEdges {
            top: p[0],
            right: p[1],
            bottom: p[2],
            left: p[3],
        },
    )
}

pub(super) fn apply_flex_grid_style(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    viewport: Viewport,
    calc: &mut CalcTable,
) {
    let is_flex =
        style.display == Display::Flex || style.display_computed.as_deref() == Some("inline-flex");
    if is_flex
        && !style.writing_mode.is_vertical()
        && style.direction == Some(crate::text_shaping::TextDirection::Rtl)
    {
        out.direction = taffy::Direction::Rtl;
    }
    out.flex_direction = if style.display == Display::TableRow {
        taffy::FlexDirection::Row
    } else if is_flex && style.writing_mode.is_vertical() {
        let block_rtl = style.writing_mode.is_block_rtl();
        match style.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::ColumnReverse,
            FlexDirection::Column if block_rtl => taffy::FlexDirection::RowReverse,
            FlexDirection::Column => taffy::FlexDirection::Row,
            FlexDirection::ColumnReverse if block_rtl => taffy::FlexDirection::Row,
            FlexDirection::ColumnReverse => taffy::FlexDirection::RowReverse,
        }
    } else {
        match style.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        }
    };
    out.flex_wrap = match style.flex_wrap {
        FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
        FlexWrap::Wrap => taffy::FlexWrap::Wrap,
        FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
    };
    let vertical_grid = style.display == Display::Grid && style.writing_mode.is_vertical();
    let (jc, ac, ji, ai) = if vertical_grid {
        (
            style.align_content,
            style.justify_content,
            style.align_items,
            style.justify_items,
        )
    } else {
        (
            style.justify_content,
            style.align_content,
            style.justify_items,
            style.align_items,
        )
    };
    out.justify_content = map_content_alignment(jc);
    out.align_content = map_content_alignment(ac);
    out.align_items = map_item_alignment(ai);
    out.justify_items = map_item_alignment(ji);
    out.align_self = map_self_alignment(style.align_self);
    out.justify_self = map_self_alignment(style.justify_self);
    out.flex_grow = if parent_display == Some(Display::TableRow) && style.width == Length::Auto {
        1.0
    } else {
        finite_or(style.flex_grow, 0.0).max(0.0)
    };
    out.flex_shrink = finite_or(style.flex_shrink, 1.0).max(0.0);
    out.flex_basis = match style.flex_basis {
        Length::Auto => Dimension::auto(),
        Length::MinContent => Dimension::min_content(),
        Length::MaxContent => Dimension::max_content(),
        Length::FitContent(None) => Dimension::fit_content(),
        Length::FitContent(Some(id)) => Dimension::fit_content_calc(calc.insert_math(id, true)),
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Math(id) => Dimension::calc(calc.insert_math(id, true)),
        other => Dimension::length(
            other
                .resolve_viewport_px(viewport.width, viewport.height)
                .unwrap_or(0.0)
                .max(0.0),
        ),
    };

    apply_grid_tracks(out, style, vertical_grid, calc);
}

fn apply_grid_tracks(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    vertical_grid: bool,
    calc: &mut CalcTable,
) {
    let (col_gap, row_gap) = if vertical_grid {
        (style.row_gap, style.column_gap)
    } else {
        (style.column_gap, style.row_gap)
    };
    out.gap = Size {
        width: LengthPercentage::length(finite_or(col_gap, 0.0).max(0.0)),
        height: LengthPercentage::length(finite_or(row_gap, 0.0).max(0.0)),
    };
    let gt = style.grid_tracks.as_deref();
    let (tpl_cols, tpl_rows, col_rep, row_rep) = if vertical_grid {
        (
            style.grid_template_rows(),
            style.grid_template_columns(),
            gt.and_then(|t| t.rows_auto_repeat.as_ref()),
            gt.and_then(|t| t.columns_auto_repeat.as_ref()),
        )
    } else {
        (
            style.grid_template_columns(),
            style.grid_template_rows(),
            gt.and_then(|t| t.columns_auto_repeat.as_ref()),
            gt.and_then(|t| t.rows_auto_repeat.as_ref()),
        )
    };
    out.grid_template_columns =
        super::taffy_tracks::translate_tracks_with_repeat(tpl_cols, col_rep, calc);
    out.grid_template_rows =
        super::taffy_tracks::translate_tracks_with_repeat(tpl_rows, row_rep, calc);
    let w_indef = matches!(
        style.width,
        Length::MinContent | Length::MaxContent | Length::FitContent(_)
    ) || (style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
        && style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_STRETCH)
        || super::taffy_tracks::is_shrink_to_fit_grid(style);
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
    out.grid_auto_columns = translate_auto_tracks(auto_cols, col_indef, calc);
    out.grid_auto_rows = translate_auto_tracks(auto_rows, row_indef, calc);
    let col_flow = style.grid_auto_flow.column ^ vertical_grid;
    out.grid_auto_flow = match (col_flow, style.grid_auto_flow.dense) {
        (false, false) => taffy::GridAutoFlow::Row,
        (true, false) => taffy::GridAutoFlow::Column,
        (false, true) => taffy::GridAutoFlow::RowDense,
        (true, true) => taffy::GridAutoFlow::ColumnDense,
    };
}

fn translate_auto_tracks(
    tracks: &[GridTrack],
    indefinite: bool,
    calc: &mut CalcTable,
) -> Vec<taffy::style::TrackSizingFunction> {
    tracks
        .iter()
        .copied()
        .map(|t| super::taffy_tracks::translate_auto_track(t, indefinite, calc))
        .collect()
}

fn map_content_alignment(value: Alignment) -> taffy::AlignContent {
    use taffy::AlignContent as Content;
    let safe = value.safe == Some(true);
    match value.keyword {
        AlignKeyword::Stretch => Content::STRETCH,
        AlignKeyword::Start
        | AlignKeyword::Left
        | AlignKeyword::SelfStart
        | AlignKeyword::Baseline
            if safe =>
        {
            Content::SAFE_START
        }
        AlignKeyword::Start
        | AlignKeyword::Left
        | AlignKeyword::SelfStart
        | AlignKeyword::Baseline => Content::START,
        AlignKeyword::End
        | AlignKeyword::Right
        | AlignKeyword::SelfEnd
        | AlignKeyword::LastBaseline
            if safe =>
        {
            Content::SAFE_END
        }
        AlignKeyword::End
        | AlignKeyword::Right
        | AlignKeyword::SelfEnd
        | AlignKeyword::LastBaseline => Content::END,
        AlignKeyword::FlexStart if safe => Content::SAFE_FLEX_START,
        AlignKeyword::FlexStart => Content::FLEX_START,
        AlignKeyword::FlexEnd if safe => Content::SAFE_FLEX_END,
        AlignKeyword::FlexEnd => Content::FLEX_END,
        AlignKeyword::Center if safe => Content::SAFE_CENTER,
        AlignKeyword::Center => Content::CENTER,
        AlignKeyword::SpaceBetween => Content::SPACE_BETWEEN,
        AlignKeyword::SpaceAround => Content::SPACE_AROUND,
        AlignKeyword::SpaceEvenly => Content::SPACE_EVENLY,
        AlignKeyword::Auto | AlignKeyword::Normal => Content::NORMAL,
    }
}

fn map_item_alignment(value: Alignment) -> taffy::AlignItems {
    use taffy::AlignItems as Items;
    let safe = value.safe == Some(true);
    match value.keyword {
        AlignKeyword::Stretch => Items::STRETCH,
        AlignKeyword::Start | AlignKeyword::Left if safe => Items::SAFE_START,
        AlignKeyword::Start | AlignKeyword::Left => Items::START,
        AlignKeyword::End | AlignKeyword::Right if safe => Items::SAFE_END,
        AlignKeyword::End | AlignKeyword::Right | AlignKeyword::LastBaseline => Items::END,
        AlignKeyword::FlexStart if safe => Items::SAFE_FLEX_START,
        AlignKeyword::FlexStart => Items::FLEX_START,
        AlignKeyword::FlexEnd if safe => Items::SAFE_FLEX_END,
        AlignKeyword::FlexEnd => Items::FLEX_END,
        AlignKeyword::SelfStart if safe => Items::SAFE_SELF_START,
        AlignKeyword::SelfStart => Items::SELF_START,
        AlignKeyword::SelfEnd if safe => Items::SAFE_SELF_END,
        AlignKeyword::SelfEnd => Items::SELF_END,
        AlignKeyword::Center if safe => Items::SAFE_CENTER,
        AlignKeyword::Center => Items::CENTER,
        AlignKeyword::Baseline => Items::BASELINE,
        AlignKeyword::Auto
        | AlignKeyword::Normal
        | AlignKeyword::SpaceBetween
        | AlignKeyword::SpaceAround
        | AlignKeyword::SpaceEvenly => Items::NORMAL,
    }
}

fn map_self_alignment(value: Alignment) -> Option<taffy::AlignSelf> {
    (value.keyword != AlignKeyword::Auto).then(|| map_item_alignment(value))
}

/// Compute static position `(static_x, static_y)` in a flex container's border-box coordinates
/// for a `position: absolute` child, handling both horizontal and vertical writing modes.
///
/// Returned coordinates omit start margins because `solve_axis_position` adds `margin_start`
/// when resolving `auto` inset pairs.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_flex_abspos_static_pos(
    pstyle: &ComputedStyle,
    cs: &ComputedStyle,
    child_w: f32,
    child_h: f32,
    child_margin: [f32; 4],
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
) -> (f32, f32) {
    let is_vert = pstyle.writing_mode.is_vertical();
    let is_row = matches!(
        pstyle.flex_direction,
        FlexDirection::Row | FlexDirection::RowReverse
    );
    let is_rev = matches!(
        pstyle.flex_direction,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    );
    let wrap_rev = pstyle.flex_wrap == FlexWrap::WrapReverse;
    let block_rtl = pstyle.writing_mode.is_block_rtl();
    let dir_rtl = pstyle.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let eff_align: Alignment = if cs.align_self.keyword == AlignKeyword::Auto {
        pstyle.align_items
    } else {
        cs.align_self
    };
    let [mt, mr, mb, ml] = child_margin;
    let (mut sx, mut sy) = (content_x, content_y);
    let main_is_y = is_row == is_vert;
    if main_is_y {
        if cs.top == Length::Auto && cs.bottom == Length::Auto {
            let start_high = if is_vert { dir_rtl ^ is_rev } else { is_rev };
            let mut free = content_h - (child_h + mt + mb);
            if pstyle.justify_content.safe == Some(true) {
                free = free.max(0.0);
            }
            sy = content_y
                + flex_main_align_offset(pstyle.justify_content.keyword, start_high, false, free);
        }
        if cs.left == Length::Auto && cs.right == Length::Auto {
            let mut free = content_w - (child_w + ml + mr);
            if eff_align.safe == Some(true) {
                free = free.max(0.0);
            }
            let container_start_high = if is_vert {
                block_rtl ^ wrap_rev
            } else {
                dir_rtl ^ wrap_rev
            };
            let child_start_high = if cs.writing_mode.is_vertical() {
                cs.writing_mode.is_block_rtl()
            } else {
                cs.direction == Some(crate::text_shaping::TextDirection::Rtl)
            };
            sx = content_x
                + flex_cross_align_offset(
                    eff_align.keyword,
                    container_start_high,
                    child_start_high,
                    free,
                );
        }
    } else {
        if cs.left == Length::Auto && cs.right == Length::Auto {
            let start_high = if is_vert {
                block_rtl ^ is_rev
            } else {
                dir_rtl ^ is_rev
            };
            let mut free = content_w - (child_w + ml + mr);
            if pstyle.justify_content.safe == Some(true) {
                free = free.max(0.0);
            }
            sx = content_x
                + flex_main_align_offset(pstyle.justify_content.keyword, start_high, true, free);
        }
        if cs.top == Length::Auto && cs.bottom == Length::Auto {
            let mut free = content_h - (child_h + mt + mb);
            if eff_align.safe == Some(true) {
                free = free.max(0.0);
            }
            let container_start_high = if is_vert {
                dir_rtl ^ wrap_rev
            } else {
                wrap_rev
            };
            let child_start_high = if cs.writing_mode.is_vertical() {
                cs.direction == Some(crate::text_shaping::TextDirection::Rtl)
            } else {
                cs.writing_mode.is_block_rtl()
            };
            sy = content_y
                + flex_cross_align_offset(
                    eff_align.keyword,
                    container_start_high,
                    child_start_high,
                    free,
                );
        }
    }
    (sx, sy)
}

/// Compute main-axis offset from the low physical edge for `justify-content` on a flex container.
fn flex_main_align_offset(
    kw: AlignKeyword,
    start_high: bool,
    is_horizontal_main: bool,
    free: f32,
) -> f32 {
    let start_offset = if start_high { free } else { 0.0 };
    let end_offset = if start_high { 0.0 } else { free };
    match kw {
        AlignKeyword::Center | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => free * 0.5,
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => end_offset,
        AlignKeyword::Left if is_horizontal_main => 0.0,
        AlignKeyword::Right if is_horizontal_main => free,
        _ => start_offset,
    }
}

/// Compute cross-axis offset from the low physical edge for `align-self`/`align-items` on a flex
/// container. In CSS Align 3, `left`/`right` do not apply to `align-self` and fall back to `start`.
fn flex_cross_align_offset(
    kw: AlignKeyword,
    container_start_high: bool,
    child_start_high: bool,
    free: f32,
) -> f32 {
    let start_offset = if container_start_high { free } else { 0.0 };
    let end_offset = if container_start_high { 0.0 } else { free };
    match kw {
        AlignKeyword::Center | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => free * 0.5,
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => end_offset,
        AlignKeyword::SelfStart => {
            if child_start_high {
                free
            } else {
                0.0
            }
        }
        AlignKeyword::SelfEnd => {
            if child_start_high {
                0.0
            } else {
                free
            }
        }
        _ => start_offset,
    }
}

pub(in crate::layout) fn map_grid_placement(
    placement: GridPlacement,
) -> taffy::Line<taffy::GridPlacement> {
    taffy::Line {
        start: map_grid_line(placement.start),
        end: map_grid_line(placement.end),
    }
}

fn map_grid_line(gl: GridLine) -> taffy::GridPlacement {
    match gl {
        GridLine::Auto => taffy::GridPlacement::Auto,
        GridLine::Line(n) => taffy_line(n),
        GridLine::Span(n) => taffy_span(n),
    }
}

pub(super) fn to_size_limit(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> LengthPercentageAuto {
    to_lpa(len, viewport, calc, true)
}

fn to_lpa(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
    non_negative: bool,
) -> LengthPercentageAuto {
    match len {
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            LengthPercentageAuto::auto()
        }
        Length::Px(px) => LengthPercentageAuto::length(px),
        Length::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
        Length::Calc { px, pct } => LengthPercentageAuto::calc(calc.insert(px, pct, non_negative)),
        Length::Math(id) => LengthPercentageAuto::calc(calc.insert_math(id, non_negative)),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_and_direct_edge_evaluators_match_box_model() {
        let vp = Viewport {
            width: 1000.0,
            height: 500.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let (m, p) = resolve_box_edges_px(
            [
                Length::Vh(10.0),
                Length::Auto,
                Length::Calc {
                    px: -25.0,
                    pct: 5.0,
                },
                Length::Vw(2.0),
            ],
            [
                Length::Percent(10.0),
                Length::Auto,
                Length::Calc {
                    px: -25.0,
                    pct: 5.0,
                },
                Length::Vw(2.0),
            ],
            400.0,
            vp,
        );
        assert_eq!((m.top, m.right, m.bottom, m.left), (50.0, 0.0, -5.0, 20.0));
        assert_eq!((p.top, p.right, p.bottom, p.left), (40.0, 0.0, 0.0, 20.0));
        assert_eq!(resolve_margin_edge_px(Length::Auto, 400.0, vp), None);
    }
    #[test]
    fn vertical_writing_mode_flex_img_matches_all_18_size_005v_cases_with_decoded_image() {
        const PNG_16X16: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 16, 0, 0, 0, 16,
            8, 6, 0, 0, 0, 31, 243, 255, 97, 0, 0, 0, 24, 73, 68, 65, 84, 120, 156, 99, 96, 96,
            248, 255, 159, 50, 60, 106, 192, 168, 1, 163, 6, 12, 19, 3, 0, 50, 166, 254, 16, 229,
            181, 228, 171, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let cases: &[(&str, f32, f32)] = &[
            ("", 40.0, 40.0),
            ("width: 30px", 40.0, 40.0),
            ("height: 30px", 40.0, 30.0),
            ("flex: 1 1 30px", 40.0, 40.0),
            ("min-width: 34px", 40.0, 40.0),
            ("min-height: 34px", 40.0, 40.0),
            ("min-width: 30px; min-height: 34px", 40.0, 40.0),
            ("min-width: 34px; min-height: 30px", 40.0, 40.0),
            ("max-width: 10px", 10.0, 10.0),
            ("max-height: 10px", 40.0, 10.0),
            ("max-width: 10px; max-height: 6px", 10.0, 6.0),
            ("max-width: 6px; max-height: 10px", 6.0, 6.0),
            ("min-width: 30px; max-height: 10px", 40.0, 10.0),
            ("max-width: 10px; min-height: 30px", 10.0, 30.0),
            ("min-width: 30px; height: 10px", 40.0, 10.0),
            ("width: 30px; max-height: 10px", 40.0, 10.0),
            ("max-width: 10px; height: 30px", 10.0, 30.0),
            ("width: 10px; min-height: 30px", 40.0, 40.0),
        ];
        let base_url = "http://127.0.0.1:8080/css/css-flexbox/image-as-flexitem-size-005v.html";
        let mut cache = crate::images::DecodedImageCache::default();
        cache
            .insert_or_decode(
                "http://127.0.0.1:8080/css/css-flexbox/support/solidblue.png",
                PNG_16X16,
            )
            .expect("decode 16x16 test png");

        let mut html = String::from(
            r#"<!doctype html><html><head><style>
                .flexbox { display: flex; flex-direction: row; width: 40px; height: 40px; align-items: flex-start; border: 1px solid black; }
                .flexbox > * { flex: 1; writing-mode: vertical-lr; min-width: 0; min-height: 0; }
            </style></head><body>"#,
        );
        for (i, (style, _, _)) in cases.iter().enumerate() {
            html.push_str(&format!(
                r#"<div class="flexbox"><img id="img{i}" src="support/solidblue.png" style="{style}"></div>"#
            ));
        }
        html.push_str("</body></html>");

        let dom = crate::dom::parse_html_chunked(&html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::entry::compute_layout_with_images(
            &dom,
            &styles,
            Viewport::default(),
            Some(&cache),
            Some(base_url),
        );
        for (i, (style, exp_w, exp_h)) in cases.iter().enumerate() {
            let id = format!("img{i}");
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id.as_str()))
                .map(|s| s.slot_index)
                .expect("img slot");
            let rect = tree.get(slot).expect("img box").bounds;
            assert!(
                (rect.width - exp_w).abs() < 0.01 && (rect.height - exp_h).abs() < 0.01,
                "case {i} ({style}): expected ({exp_w}, {exp_h}), got ({}, {})",
                rect.width,
                rect.height
            );
        }
    }

    #[test]
    fn svg_height_max_content_matches_intrinsic_sizing() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .block { display: block; width: 400px; height: 400px; border: 2px solid black; }
            svg { height: max-content; }
        </style>
        <div class="block"><svg id="s0"></svg></div>
        <div class="block"><svg id="s1" width="40" viewBox="0 0 4 1"></svg></div>
        <div class="block"><svg id="s2" height="40" viewBox="0 0 4 1"></svg></div>
        <div class="block"><svg id="s3" width="40" height="40" viewBox="0 0 4 1"></svg></div>
        <div class="block"><svg id="s4" viewBox="0 0 4 1"></svg></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::entry::compute_layout(&dom, &styles, Viewport::default());
        for (id, exp_w, exp_h) in [
            ("s0", 300.0, 150.0),
            ("s1", 40.0, 10.0),
            ("s2", 160.0, 40.0),
            ("s3", 40.0, 40.0),
            ("s4", 400.0, 100.0),
        ] {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("svg slot");
            let r = tree.get(slot).expect("svg box").bounds;
            assert!(
                (r.width - exp_w).abs() < 0.5 && (r.height - exp_h).abs() < 0.5,
                "{id}: expected ({exp_w}, {exp_h}), got ({}, {})",
                r.width,
                r.height
            );
        }
    }

    #[test]
    fn column_rtl_flex_aligns_inflow_and_abspos_children_to_right() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .flexbox { display: flex; flex-direction: column; direction: rtl; position: relative; width: 100px; height: 100px; }
            .flexbox > div { width: 20px; height: 20px; flex: none; }
            .abs { position: absolute; }
        </style>
        <div class="flexbox">
            <div id="f1"></div>
            <div id="a1" class="abs"></div>
            <div id="f2"></div>
            <div id="a2" class="abs" style="top: 5px; left: 5px"></div>
        </div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::entry::compute_layout(&dom, &styles, Viewport::default());
        for (id, exp_x, exp_y) in [
            ("f1", 80.0, 0.0),
            ("a1", 80.0, 0.0),
            ("f2", 80.0, 20.0),
            ("a2", 5.0, 5.0),
        ] {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            let m = tree.offset_metrics(slot).expect("metrics");
            assert!(
                (m.offset_left - exp_x).abs() < 0.5 && (m.offset_top - exp_y).abs() < 0.5,
                "{id}: expected ({exp_x}, {exp_y}), got ({}, {})",
                m.offset_left,
                m.offset_top
            );
        }
    }
}
