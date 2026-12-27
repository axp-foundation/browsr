//! Translation from `ComputedStyle` and `NodeSlot` into `taffy::Style`.

use std::sync::OnceLock;

use skrifa::FontRef;
use taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Size};

use crate::css::{
    AlignKeyword, Alignment, BoxEdges, ComputedStyle, Display, FlexDirection, FlexWrap, Length,
    Overflow, Position,
};
use crate::dom::{NodeKind, NodeSlot};
use crate::fonts::{BUNDLED_ORLO_FONTS, resolve_bundled_orlo_font};
use crate::images::DecodedImageCache;

use super::intrinsic::{NaturalSize, natural_size};
use super::layout_arena::CalcTable;
use super::taffy_bridge::{DEFAULT_CONTROL_HEIGHT, DEFAULT_CONTROL_WIDTH, finite_or};
pub(super) use super::taffy_extract::{map_grid_placement, to_inset, to_size_limit};
use super::tree::Viewport;

/// Line height of single-line control text relative to its font size.
const CONTROL_LINE_HEIGHT_RATIO: f32 = 1.15;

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

pub(super) fn cached_bundled_font(style: &ComputedStyle) -> Option<&'static FontRef<'static>> {
    static BUNDLED_REFS: OnceLock<Vec<(&'static [u8], Option<FontRef<'static>>)>> = OnceLock::new();
    let table = BUNDLED_REFS.get_or_init(|| {
        BUNDLED_ORLO_FONTS
            .iter()
            .map(|face| (face.bytes, FontRef::new(face.bytes).ok()))
            .collect()
    });
    let target = resolve_bundled_orlo_font(
        style.font_family.as_deref(),
        style.font_weight,
        style.font_italic,
    );
    table
        .iter()
        .find(|(bytes, _)| std::ptr::eq(bytes.as_ptr(), target.as_ptr()))
        .and_then(|(_, font)| font.as_ref())
}

pub(super) fn is_open_dialog_slot(slot: &NodeSlot) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("dialog") && slot.attr("open").is_some())
}

/// Return `true` when `style` positions `position: absolute` descendants.
pub(super) fn establishes_containing_block(style: &ComputedStyle) -> bool {
    style.position != Position::Static
        || style.has_transform
        || style.has_filter
        || style.contain_paint
}

/// Horizontal and vertical space taken by the padding and border of a box.
#[derive(Debug, Clone, Copy)]
pub(super) struct BoxInsets {
    pub(super) x: f32,
    pub(super) y: f32,
}

impl BoxInsets {
    pub(super) fn of(style: &ComputedStyle) -> Self {
        let edge = |px: f32| finite_or(px, 0.0).max(0.0);
        let [bt, br, bb, bl] = style.border_sides.used_widths();
        Self {
            x: edge(style.padding.left) + edge(style.padding.right) + bl + br,
            y: edge(style.padding.top) + edge(style.padding.bottom) + bt + bb,
        }
    }

    // Wave 2 wiring hook: use once ComputedStyle carries padding Lengths.
    #[allow(dead_code)]
    pub(super) fn of_resolved(
        padding: [Length; 4],
        border_width: f32,
        containing_width: f32,
        viewport: Viewport,
    ) -> Self {
        let border = 2.0 * finite_or(border_width, 0.0).max(0.0);
        let top = resolve_padding_edge_px(padding[0], containing_width, viewport);
        let right = resolve_padding_edge_px(padding[1], containing_width, viewport);
        let bottom = resolve_padding_edge_px(padding[2], containing_width, viewport);
        let left = resolve_padding_edge_px(padding[3], containing_width, viewport);
        Self {
            x: left + right + border,
            y: top + bottom + border,
        }
    }
}

/// Convert a content size into the value that `width` or `height` holds for the same box.
pub(super) fn content_to_style_px(content: f32, insets: f32, style: &ComputedStyle) -> f32 {
    if style.border_box_sizing {
        content + insets
    } else {
        content
    }
}

/// Convert a used `width` or `height` value into the border-box size it produces.
pub(super) fn style_to_border_box_px(value: f32, insets: f32, style: &ComputedStyle) -> f32 {
    if style.border_box_sizing {
        value.max(insets)
    } else {
        value.max(0.0) + insets
    }
}

/// Default content height of a form control. Author padding and border add to it.
pub(super) fn default_control_content_height(style: &ComputedStyle) -> f32 {
    let has_insets = BoxInsets::of(style).y > 0.0;
    if has_insets {
        finite_or(style.font_size, 16.0).max(0.0) * CONTROL_LINE_HEIGHT_RATIO
    } else {
        DEFAULT_CONTROL_HEIGHT
    }
}

pub(super) fn is_form_control(slot: &NodeSlot) -> bool {
    matches!(slot.tag(), Some("button" | "input" | "textarea" | "select"))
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

/// Resolve the preferred `width` and `height`, before the minimum and maximum limits.
#[allow(clippy::too_many_arguments)]
fn preferred_size(
    slot: &NodeSlot,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    parent_vertical: bool,
    out_of_flow: bool,
    viewport: Viewport,
    natural: Option<NaturalSize>,
    cb: Option<super::taffy_measure::StretchCb>,
    calc: &mut CalcTable,
) -> Size<Dimension> {
    let has_nat = natural.is_some();
    let (auto_w, auto_h) = natural
        .filter(|_| !matches!(parent_display, Some(Display::Flex)))
        .and_then(|nat| nat.resolve_minmax_content_size(style, BoxInsets::of(style)))
        .map_or_else(
            || {
                (
                    resolve_taffy_width(slot, style, viewport, natural, cb, calc),
                    resolve_taffy_height(slot, style, viewport, natural, cb, calc),
                )
            },
            |(w, h)| (Dimension::length(w), Dimension::length(h)),
        );
    let resolve_axis = |horiz: bool, fallback: Dimension| {
        if out_of_flow {
            super::taffy_block_align::abspos_axis_dim(
                style,
                parent_vertical,
                horiz,
                has_nat,
                fallback,
            )
        } else {
            fallback
        }
    };
    Size {
        width: resolve_axis(true, auto_w),
        height: resolve_axis(false, auto_h),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn translate_style(
    slot: &NodeSlot,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    parent_vertical: bool,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    cb: Option<super::taffy_measure::StretchCb>,
    calc: &mut CalcTable,
) -> taffy::Style {
    let display = match style.display {
        Display::None | Display::Contents => taffy::Display::None,
        Display::Flex | Display::TableRow => taffy::Display::Flex,
        Display::Grid => taffy::Display::Grid,
        Display::FlowRoot => taffy::Display::FlowRoot,
        Display::Block | Display::Inline | Display::Table | Display::TableCell => {
            taffy::Display::Block
        }
    };
    let position = match style.position {
        Position::Absolute => taffy::Position::Absolute,
        Position::Fixed => taffy::Position::Fixed,
        _ if establishes_containing_block(style) || is_open_dialog_slot(slot) => {
            taffy::Position::Relative
        }
        _ => taffy::Position::Static,
    };
    let inset = if position.is_out_of_flow() {
        taffy::Rect {
            left: to_inset(style.left, viewport, calc),
            right: to_inset(style.right, viewport, calc),
            top: to_inset(style.top, viewport, calc),
            bottom: to_inset(style.bottom, viewport, calc),
        }
    } else {
        taffy::Rect::auto()
    };

    let natural = natural_size(slot, images, base_url);
    let size_limit = |len: Length, bit: u8, horiz: bool, calc: &mut CalcTable| {
        if style.stretch_size_flags & (1 << bit) != 0 {
            super::taffy_measure::resolve_stretch_limit_with_cb(style, horiz, viewport, cb, calc)
        } else {
            to_size_limit(len, viewport, calc)
        }
    };
    let min_height = if is_open_dialog_slot(slot) && style.position == Position::Static {
        LengthPercentageAuto::length(finite_or(viewport.height, 0.0).max(0.0))
    } else {
        size_limit(style.min_height, 2, false, calc)
    };
    let min_width = size_limit(style.min_width, 0, true, calc);
    let max_width = size_limit(style.max_width, 1, true, calc);
    let max_height = size_limit(style.max_height, 3, false, calc);

    let out_of_flow = position.is_out_of_flow();
    let size = preferred_size(
        slot,
        style,
        parent_display,
        parent_vertical,
        out_of_flow,
        viewport,
        natural,
        cb,
        calc,
    );
    let (column, row) = if parent_display == Some(Display::Grid) && parent_vertical {
        (style.grid_row, style.grid_column)
    } else {
        (style.grid_column, style.grid_row)
    };
    let mut out = taffy::Style {
        display,
        position,
        inset,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size,
        min_size: Size {
            width: min_width,
            height: min_height,
        },
        max_size: Size {
            width: max_width,
            height: max_height,
        },
        overflow: taffy::Point {
            x: map_overflow(style.overflow_x),
            y: map_overflow(style.overflow_y),
        },
        aspect_ratio: used_ratio(style, natural),
        item_is_replaced: natural.is_some(),
        grid_column: map_grid_placement(column),
        grid_row: map_grid_placement(row),
        ..Default::default()
    };
    apply_box_edges_with_borders(
        &mut out,
        style.border_sides.used_widths(),
        style.margin_lengths,
        style.padding_lengths,
        viewport,
        calc,
    );
    apply_flex_grid_style(&mut out, style, parent_display, viewport, calc);
    out
}

fn map_overflow(value: Overflow) -> taffy::Overflow {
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
        Length::Auto => LengthPercentage::length(0.0),
        Length::Px(px) => LengthPercentage::length(finite_or(px, 0.0).max(0.0)),
        Length::Percent(pct) => LengthPercentage::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
        Length::Calc { px, pct } => LengthPercentage::calc(calc.insert(px, pct, true)),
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
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(px) => LengthPercentageAuto::length(finite_or(px, 0.0)),
        Length::Percent(pct) => LengthPercentageAuto::percent(finite_or(pct, 0.0) / 100.0),
        Length::Calc { px, pct } => LengthPercentageAuto::calc(calc.insert(px, pct, false)),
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

fn apply_flex_grid_style(
    out: &mut taffy::Style,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    viewport: Viewport,
    calc: &mut CalcTable,
) {
    out.flex_direction = if style.display == Display::TableRow {
        taffy::FlexDirection::Row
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
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        other => Dimension::length(
            other
                .resolve_viewport_px(viewport.width, viewport.height)
                .unwrap_or(0.0)
                .max(0.0),
        ),
    };

    super::taffy_tracks::apply_grid_tracks_and_flow(out, style, vertical_grid);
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

/// Width-to-height ratio that CSS and the replaced content give a box.
pub(super) fn used_ratio(style: &ComputedStyle, natural: Option<NaturalSize>) -> Option<f32> {
    let natural_ratio = natural.and_then(|natural| natural.ratio);
    match style.aspect_ratio {
        Some(css) if css.auto => natural_ratio.or(Some(css.ratio)),
        Some(css) => Some(css.ratio),
        None => natural_ratio,
    }
}

use super::taffy_extract::intrinsic_dimension;

fn resolve_taffy_width(
    slot: &NodeSlot,
    style: &ComputedStyle,
    viewport: Viewport,
    natural: Option<NaturalSize>,
    cb: Option<super::taffy_measure::StretchCb>,
    calc: &mut CalcTable,
) -> Dimension {
    if let Some(dim) = super::taffy_extract::resolve_contained_axis(slot, style, true) {
        return dim;
    }
    if super::taffy_extract::is_floated_block_stf(style) {
        return Dimension::fit_content();
    }
    let intrinsic = style.intrinsic_size_for(0);
    if intrinsic == ComputedStyle::INTRINSIC_STRETCH {
        return super::taffy_measure::resolve_stretch_dimension_with_cb(
            style, true, viewport, cb, calc,
        );
    }
    if natural.is_none()
        && let Some(dim) = intrinsic_dimension(intrinsic)
    {
        return dim;
    }
    match style.width {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Auto => {
            if matches!(slot.kind, NodeKind::Document) {
                Dimension::length(viewport.width.max(1.0))
            } else if let Some(natural) = natural {
                natural.auto_taffy_width(style, calc)
            } else if style.display == Display::Inline && is_form_control(slot) {
                Dimension::length(content_to_style_px(
                    DEFAULT_CONTROL_WIDTH,
                    BoxInsets::of(style).x,
                    style,
                ))
            } else {
                Dimension::auto()
            }
        }
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn resolve_taffy_height(
    slot: &NodeSlot,
    style: &ComputedStyle,
    viewport: Viewport,
    natural: Option<NaturalSize>,
    cb: Option<super::taffy_measure::StretchCb>,
    calc: &mut CalcTable,
) -> Dimension {
    if let Some(dim) = super::taffy_extract::resolve_contained_axis(slot, style, false) {
        return dim;
    }
    let intrinsic = style.intrinsic_size_for(3);
    if intrinsic == ComputedStyle::INTRINSIC_STRETCH {
        return super::taffy_measure::resolve_stretch_dimension_with_cb(
            style, false, viewport, cb, calc,
        );
    }
    if natural.is_none()
        && let Some(dim) = intrinsic_dimension(intrinsic)
    {
        return dim;
    }
    match style.height {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Auto => match &slot.kind {
            NodeKind::Document => Dimension::length(viewport.height.max(1.0)),
            NodeKind::Text(_) | NodeKind::CDataSection(_) => Dimension::auto(),
            _ => {
                // A box with a ratio takes its height from its width.
                let content = match natural {
                    Some(_) if used_ratio(style, natural).is_some() => None,
                    Some(natural) => Some(natural.default_content_size(0.0).1),
                    None => is_form_control(slot).then(|| default_control_content_height(style)),
                };
                content.map_or_else(Dimension::auto, |h| {
                    Dimension::length(content_to_style_px(h, BoxInsets::of(style).y, style))
                })
            }
        },
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout_arena::{LayoutArena, LayoutNodeCtx};
    use taffy::AvailableSpace;

    fn run_child_layout(
        parent_w: f32,
        parent_h: f32,
        viewport: Viewport,
        child_width: Dimension,
        margin: [Length; 4],
        padding: [Length; 4],
    ) -> taffy::Layout {
        let mut arena = LayoutArena::default();
        let mut child_style = taffy::Style {
            size: Size {
                width: child_width,
                height: Dimension::length(20.0),
            },
            ..Default::default()
        };
        apply_box_edges_lengths(
            &mut child_style,
            0.0,
            margin,
            padding,
            viewport,
            &mut arena.calc,
        );
        let child = arena.push(child_style, LayoutNodeCtx::Slot(1), Vec::new());
        let parent_style = taffy::Style {
            display: taffy::Display::FlowRoot,
            size: Size {
                width: Dimension::length(parent_w),
                height: Dimension::length(parent_h),
            },
            ..Default::default()
        };
        let parent = arena.push(parent_style, LayoutNodeCtx::Slot(0), vec![child]);
        arena.compute(
            parent,
            Size {
                width: AvailableSpace::Definite(parent_w),
                height: AvailableSpace::Definite(parent_h),
            },
            |_, _| None,
        );
        arena.layout(child)
    }

    #[test]
    fn percent_and_calc_padding_resolve_against_containing_width() {
        let vp = Viewport::default();
        let layout = run_child_layout(
            400.0,
            200.0,
            vp,
            Dimension::length(100.0),
            [Length::Px(0.0); 4],
            [
                Length::Percent(10.0),
                Length::Percent(5.0),
                Length::Calc { px: 8.0, pct: 2.5 },
                Length::Calc {
                    px: -30.0,
                    pct: 5.0,
                },
            ],
        );
        assert_eq!(layout.padding.top, 40.0);
        assert_eq!(layout.padding.right, 20.0);
        assert_eq!(layout.padding.bottom, 18.0);
        assert_eq!(layout.padding.left, 0.0);
    }

    #[test]
    fn percent_calc_and_auto_margins_resolve_against_containing_width() {
        let vp = Viewport::default();
        let layout = run_child_layout(
            400.0,
            200.0,
            vp,
            Dimension::length(100.0),
            [
                Length::Percent(5.0),
                Length::Calc {
                    px: -10.0,
                    pct: 10.0,
                },
                Length::Calc {
                    px: -30.0,
                    pct: 5.0,
                },
                Length::Px(12.0),
            ],
            [Length::Px(0.0); 4],
        );
        assert_eq!(layout.margin.top, 20.0);
        assert_eq!(layout.margin.right, 30.0);
        assert_eq!(layout.margin.bottom, -10.0);
        assert_eq!(layout.margin.left, 12.0);
        assert_eq!((layout.location.x, layout.location.y), (12.0, 20.0));

        let centered = run_child_layout(
            400.0,
            200.0,
            vp,
            Dimension::length(200.0),
            [Length::Px(0.0), Length::Auto, Length::Px(0.0), Length::Auto],
            [Length::Px(0.0); 4],
        );
        assert_eq!(centered.location.x, 100.0);
    }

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
    fn abspos_viewbox_only_svg_subtracts_margins_and_insets() {
        let mut arena = LayoutArena::default();
        let mut style = ComputedStyle {
            position: Position::Absolute,
            bottom: Length::Px(0.0),
            right: Length::Px(0.0),
            margin: BoxEdges {
                top: 1.0,
                right: 3.0,
                bottom: 7.0,
                left: 9.0,
            },
            margin_lengths: [
                Length::Px(1.0),
                Length::Px(3.0),
                Length::Px(7.0),
                Length::Px(9.0),
            ],
            padding: BoxEdges {
                top: 10.0,
                right: 10.0,
                bottom: 10.0,
                left: 10.0,
            },
            padding_lengths: [Length::Px(10.0); 4],
            ..Default::default()
        };
        let solid = crate::css::BorderSideStyle::Solid;
        style.border_sides.top.style = solid;
        style.border_sides.top.width = 3.0;
        style.border_sides.right.style = solid;
        style.border_sides.right.width = 7.0;
        style.border_sides.bottom.style = solid;
        style.border_sides.bottom.width = 9.0;
        style.border_sides.left.style = solid;
        style.border_sides.left.width = 11.0;
        let nat = NaturalSize {
            width: None,
            height: None,
            ratio: Some(10.0),
        };
        let mut child_style = taffy::Style {
            position: taffy::Position::Absolute,
            box_sizing: taffy::BoxSizing::ContentBox,
            inset: taffy::Rect {
                left: LengthPercentageAuto::auto(),
                right: LengthPercentageAuto::length(0.0),
                top: LengthPercentageAuto::auto(),
                bottom: LengthPercentageAuto::length(0.0),
            },
            size: Size {
                width: nat.auto_taffy_width(&style, &mut arena.calc),
                height: Dimension::auto(),
            },
            aspect_ratio: Some(10.0),
            item_is_replaced: true,
            ..Default::default()
        };
        apply_box_edges_with_borders(
            &mut child_style,
            style.border_sides.used_widths(),
            style.margin_lengths,
            style.padding_lengths,
            Viewport::default(),
            &mut arena.calc,
        );
        let child = arena.push(child_style, LayoutNodeCtx::Slot(1), Vec::new());
        let parent_style = taffy::Style {
            display: taffy::Display::Block,
            position: taffy::Position::Relative,
            size: Size {
                width: Dimension::length(400.0),
                height: Dimension::length(200.0),
            },
            ..Default::default()
        };
        let parent = arena.push(parent_style, LayoutNodeCtx::Slot(0), vec![child]);
        arena.compute(
            parent,
            Size {
                width: AvailableSpace::Definite(400.0),
                height: AvailableSpace::Definite(200.0),
            },
            |_, _| None,
        );
        let layout = arena.layout(child);
        assert_eq!(layout.size.width, 388.0);
        assert_eq!(layout.size.height, 67.0);
        assert_eq!(layout.location.x, 9.0);
        assert_eq!(layout.location.y, 126.0);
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
        let mut cache = DecodedImageCache::default();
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
        let tree = super::super::taffy_bridge::compute_layout_with_images(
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
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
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
}
