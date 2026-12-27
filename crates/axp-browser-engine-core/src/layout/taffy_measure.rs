//! Taffy leaf text, pseudo-element, and inline-group measurement callbacks and pseudo style translation.

use std::cell::RefCell;
use std::collections::HashMap;

use taffy::{AvailableSpace, Dimension, NodeId, Size};

use crate::css::{
    AlignKeyword, ComputedStyle, ContentItem, ContentValue, Display, FlexDirection, FlexWrap,
    Length, Position, StyleMap, TextTransform, apply_text_transform,
};
use crate::dom::{NodeKind, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::float_layout::FloatChildRecord;
use super::inline_flow::measure_inline_group_node_with_resources;
use super::layout_arena::{CalcTable, LayoutArena, LayoutNodeCtx};
use super::taffy_bridge::{LayoutFontResolver, finite_or};
use super::taffy_extract::{map_grid_placement, to_inset, to_size_limit};
use super::taffy_style::{
    FontRefCache, apply_box_edges_with_borders, cached_bundled_font, used_ratio,
};
use super::text_measure::{
    TextLayoutProps, measure_line_width_with_props, measure_text_block_with_props,
};
use super::tree::{LayoutBox, Viewport};

/// Post-extraction reflow flags for a container's children.
#[derive(Debug, Clone, Copy)]
pub(super) struct PostExtractFlags {
    pub(super) is_mc: bool,
    pub(super) use_floats: bool,
    pub(super) align_c: bool,
    pub(super) has_js: bool,
}

impl PostExtractFlags {
    pub(super) fn needs_records(self) -> bool {
        self.is_mc || self.use_floats || self.align_c || self.has_js
    }
}

/// Compute which post-extraction reflow passes apply to `style`'s children.
pub(super) fn compute_post_extract_flags(
    style: &ComputedStyle,
    styles: &StyleMap,
    child_slots: &[Option<u32>],
) -> PostExtractFlags {
    let is_mc = super::multicol::is_multicol_container(style);
    let use_floats = !is_mc
        && super::float_layout::has_float_or_clear(
            style,
            styles,
            child_slots.iter().copied().flatten(),
        );
    let is_blk = super::taffy_block_align::is_block_container(style);
    let align_c = is_blk
        && !matches!(
            style.align_content.keyword,
            AlignKeyword::Normal | AlignKeyword::Auto | AlignKeyword::Stretch
        );
    let has_js = (is_blk || (style.display == Display::Flex && style.writing_mode.is_vertical()))
        && child_slots.iter().flatten().any(|s| {
            styles.get(s).is_some_and(|cs| {
                cs.justify_self.keyword != AlignKeyword::Auto
                    || (matches!(cs.position, Position::Absolute | Position::Fixed)
                        && (cs.align_self.keyword != AlignKeyword::Auto
                            || style.display == Display::Flex))
            })
        });
    PostExtractFlags {
        is_mc,
        use_floats,
        align_c,
        has_js,
    }
}

/// Apply multicol, float, and block-alignment reflow after extracting a container's children.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_post_extract_reflow(
    flags: PostExtractFlags,
    style: &ComputedStyle,
    box_idx: usize,
    x: f32,
    y: f32,
    cw: f32,
    ch: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    if flags.is_mc {
        super::multicol::reflow_multicol_children(
            style, box_idx, x, y, cw, ch, styles, recs, boxes,
        );
    } else if flags.use_floats {
        super::float_layout::reflow_float_children(style, box_idx, x, y, cw, styles, recs, boxes);
    }
    if !flags.is_mc && (flags.align_c || flags.has_js) {
        super::taffy_block_align::apply_block_alignment(
            style,
            box_idx,
            x,
            y,
            styles,
            recs,
            boxes,
            flags.align_c,
            flags.has_js,
        );
    }
}

/// Containing-block geometry used to resolve `stretch` sizing keywords.
#[derive(Debug, Clone, Copy)]
pub(super) struct StretchCb {
    pub(super) display: Display,
    pub(super) padding_left: f32,
    pub(super) padding_top: f32,
    pub(super) padding_bottom: f32,
    pub(super) border_top: f32,
    pub(super) border_bottom: f32,
}

impl StretchCb {
    pub(super) fn from_style(style: &ComputedStyle) -> Self {
        let [bt, _, bb, _] = style.border_sides.used_widths();
        Self {
            display: style.display,
            padding_left: finite_or(style.padding.left, 0.0).max(0.0),
            padding_top: finite_or(style.padding.top, 0.0).max(0.0),
            padding_bottom: finite_or(style.padding.bottom, 0.0).max(0.0),
            border_top: finite_or(bt, 0.0).max(0.0),
            border_bottom: finite_or(bb, 0.0).max(0.0),
        }
    }
}

/// Bitmask key for cross-axis flex-line `stretch` overrides: `(horizontal, is_max)`.
pub(super) type FlexStretchOverrides = HashMap<(u32, bool, bool), f32>;

/// Resolved pixel sizes for `width` (`true`) and `height` (`false`) `calc-size()` values.
pub(super) type CalcSizeOverrides = HashMap<(u32, bool), f32>;

/// Return the raw `calc-size(...)` expression stored for `width` or `height`, if any.
pub(super) fn style_calc_size_raw(style: &ComputedStyle, horizontal: bool) -> Option<&str> {
    let key = if horizontal { "width" } else { "height" };
    let v = style.computed_colors.as_deref()?.get(key)?.as_str();
    v.get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("calc-size("))
        .then_some(v)
}

/// Resolve a `width: stretch` or `height: stretch` keyword into a `taffy::Dimension`.
pub(super) fn resolve_stretch_dimension_with_cb(
    style: &ComputedStyle,
    horizontal: bool,
    viewport: Viewport,
    cb: Option<StretchCb>,
    calc: &mut CalcTable,
) -> Dimension {
    if matches!(style.position, Position::Absolute | Position::Fixed) {
        let (extra, pct) = stretch_limit_terms(style, horizontal, viewport, cb);
        return Dimension::calc(calc.insert(-extra, pct, true));
    }
    let extra = if !horizontal
        && let Some(info) = cb
        && matches!(info.display, Display::Block | Display::TableCell)
    {
        let sep = |b: f32, p: f32, m: f32| if b > 0.0 || p > 0.0 { m.max(0.0) } else { 0.0 };
        let mt = sep(info.border_top, info.padding_top, style.margin.top);
        let mb = sep(info.border_bottom, info.padding_bottom, style.margin.bottom);
        let [bt, _, bb, _] = style.border_sides.used_widths();
        let pb = if style.border_box_sizing {
            0.0
        } else {
            style.padding.top.max(0.0) + style.padding.bottom.max(0.0) + bt + bb
        };
        mt + mb + pb
    } else {
        stretch_box_extra(style, horizontal)
    };
    Dimension::calc(calc.insert(-extra, 100.0, true))
}

/// Resolve a `min-*` or `max-*` `stretch` sizing keyword into a `taffy` `calc()` limit.
///
/// For in-flow boxes, `stretch` fills the containing block content box minus margins
/// (and minus padding/border for `content-box`).
/// For out-of-flow boxes, `100%` resolves against the containing block padding box, so
/// definite insets on that axis are subtracted; when both insets are `auto` inside a
/// non-grid/non-flex containing block, the containing block start padding is subtracted.
pub(super) fn resolve_stretch_limit_with_cb(
    style: &ComputedStyle,
    horizontal: bool,
    viewport: Viewport,
    cb: Option<StretchCb>,
    calc: &mut CalcTable,
) -> taffy::LengthPercentageAuto {
    let (extra, pct) = stretch_limit_terms(style, horizontal, viewport, cb);
    taffy::LengthPercentageAuto::calc(calc.insert(-extra, pct, true))
}

fn stretch_limit_terms(
    style: &ComputedStyle,
    horizontal: bool,
    viewport: Viewport,
    cb: Option<StretchCb>,
) -> (f32, f32) {
    let mut extra = stretch_box_extra(style, horizontal);
    let mut pct = 100.0_f32;
    if matches!(style.position, Position::Absolute | Position::Fixed) {
        let (start, end) = if horizontal {
            (style.left, style.right)
        } else {
            (style.top, style.bottom)
        };
        if start == Length::Auto && end == Length::Auto {
            if style.position == Position::Absolute
                && let Some(info) = cb
                && !matches!(info.display, Display::Grid | Display::Flex)
            {
                let pad = if horizontal {
                    info.padding_left
                } else {
                    info.padding_top
                };
                extra += finite_or(pad, 0.0).max(0.0);
            }
        } else {
            for inset in [start, end] {
                match inset {
                    Length::Auto => {}
                    Length::Px(px) => extra += finite_or(px, 0.0),
                    Length::Percent(p) => pct -= finite_or(p, 0.0),
                    Length::Calc { px, pct: p } => {
                        extra += finite_or(px, 0.0);
                        pct -= finite_or(p, 0.0);
                    }
                    other => {
                        if let Some(vp) = other.resolve_viewport_px(viewport.width, viewport.height)
                        {
                            extra += finite_or(vp, 0.0);
                        }
                    }
                }
            }
        }
    }
    (extra, pct)
}

fn stretch_box_extra(style: &ComputedStyle, horizontal: bool) -> f32 {
    let [bt, br, bb, bl] = style.border_sides.used_widths();
    let margin = if horizontal {
        style.margin.left.max(0.0) + style.margin.right.max(0.0)
    } else {
        style.margin.top.max(0.0) + style.margin.bottom.max(0.0)
    };
    if style.border_box_sizing {
        margin
    } else if horizontal {
        margin + style.padding.left.max(0.0) + style.padding.right.max(0.0) + bl + br
    } else {
        margin + style.padding.top.max(0.0) + style.padding.bottom.max(0.0) + bt + bb
    }
}

/// Apply precomputed cross-axis flex-line `stretch` overrides to a translated `taffy::Style`.
pub(super) fn apply_flex_stretch_overrides(
    out: &mut taffy::Style,
    slot_idx: u32,
    overrides: &FlexStretchOverrides,
) {
    if let Some(&v) = overrides.get(&(slot_idx, true, false)) {
        out.min_size.width = taffy::LengthPercentageAuto::length(v);
    }
    if let Some(&v) = overrides.get(&(slot_idx, true, true)) {
        out.max_size.width = taffy::LengthPercentageAuto::length(v);
    }
    if let Some(&v) = overrides.get(&(slot_idx, false, false)) {
        out.min_size.height = taffy::LengthPercentageAuto::length(v);
    }
    if let Some(&v) = overrides.get(&(slot_idx, false, true)) {
        out.max_size.height = taffy::LengthPercentageAuto::length(v);
    }
}

/// Collect cross-axis `stretch` limit overrides where a multi-line flex line's cross size
/// differs from the flex container's content-box cross size.
pub(super) fn collect_flex_line_stretch_overrides(
    arena: &LayoutArena,
    styles: &StyleMap,
    root_id: NodeId,
) -> FlexStretchOverrides {
    let mut out = FlexStretchOverrides::new();
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        for &child in arena.children(node_id) {
            stack.push(child);
        }
        let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(node_id) else {
            continue;
        };
        let Some(style) = styles.get(&slot_idx) else {
            continue;
        };
        if style.display != Display::Flex || style.flex_wrap == FlexWrap::NoWrap {
            continue;
        }
        record_flex_container_stretch_overrides(arena, styles, node_id, style, &mut out);
    }
    out
}

fn record_flex_container_stretch_overrides(
    arena: &LayoutArena,
    styles: &StyleMap,
    flex_id: NodeId,
    style: &ComputedStyle,
    out: &mut FlexStretchOverrides,
) {
    let horizontal_cross = matches!(
        style.flex_direction,
        FlexDirection::Column | FlexDirection::ColumnReverse
    );
    let reverse_main = matches!(
        style.flex_direction,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    );
    let [bt, br, bb, bl] = style.border_sides.used_widths();
    let cb = arena.layout(flex_id);
    let container_cross = if horizontal_cross {
        cb.size.width - (bl + br + style.padding.left.max(0.0) + style.padding.right.max(0.0))
    } else {
        cb.size.height - (bt + bb + style.padding.top.max(0.0) + style.padding.bottom.max(0.0))
    };
    let lines = partition_flex_lines(arena, styles, flex_id, horizontal_cross, reverse_main);
    let (min_bit, max_bit) = if horizontal_cross { (0, 1) } else { (2, 3) };
    for line in lines {
        let line_cross = line.iter().map(|&(_, oc)| oc).fold(0.0_f32, f32::max);
        if (line_cross - container_cross).abs() <= 0.5 {
            continue;
        }
        for (cslot, _) in line {
            let Some(cs) = styles.get(&cslot) else {
                continue;
            };
            let target = (line_cross - stretch_box_extra(cs, horizontal_cross)).max(0.0);
            if cs.stretch_size_flags & (1 << min_bit) != 0 {
                out.insert((cslot, horizontal_cross, false), target);
            }
            if cs.stretch_size_flags & (1 << max_bit) != 0 {
                out.insert((cslot, horizontal_cross, true), target);
            }
        }
    }
}

fn partition_flex_lines(
    arena: &LayoutArena,
    styles: &StyleMap,
    flex_id: NodeId,
    horizontal_cross: bool,
    reverse_main: bool,
) -> Vec<Vec<(u32, f32)>> {
    let mut lines: Vec<Vec<(u32, f32)>> = Vec::new();
    let mut current: Vec<(u32, f32)> = Vec::new();
    let (mut prev_start, mut prev_end) = (0.0_f32, 0.0_f32);
    for &child_id in arena.children(flex_id) {
        if arena.is_out_of_flow(child_id) {
            continue;
        }
        let LayoutNodeCtx::Slot(cslot) = arena.ctx(child_id) else {
            continue;
        };
        let Some(cs) = styles.get(&cslot).filter(|s| s.display != Display::None) else {
            continue;
        };
        let (ms, me, oc) = flex_item_metrics(arena.layout(child_id), cs, horizontal_cross);
        let wrapped = !current.is_empty()
            && if reverse_main {
                ms > prev_start + 0.5
            } else {
                ms < prev_end - 0.5
            };
        if wrapped {
            lines.push(std::mem::take(&mut current));
        }
        prev_start = ms;
        prev_end = me;
        current.push((cslot, oc));
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn flex_item_metrics(
    cl: taffy::Layout,
    cs: &ComputedStyle,
    horizontal_cross: bool,
) -> (f32, f32, f32) {
    if horizontal_cross {
        let ms = cl.location.y - cs.margin.top.max(0.0);
        let me = cl.location.y + cl.size.height + cs.margin.bottom.max(0.0);
        let oc = cl.size.width + cs.margin.left.max(0.0) + cs.margin.right.max(0.0);
        (ms, me, oc)
    } else {
        let ms = cl.location.x - cs.margin.left.max(0.0);
        let me = cl.location.x + cl.size.width + cs.margin.right.max(0.0);
        let oc = cl.size.height + cs.margin.top.max(0.0) + cs.margin.bottom.max(0.0);
        (ms, me, oc)
    }
}

/// Apply a `calc-size()` probe dimension on pass 1, or the resolved pixel length on pass 2.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_calc_size_overrides(
    out: &mut taffy::Style,
    slot_idx: u32,
    style: &ComputedStyle,
    viewport: Viewport,
    cb: Option<StretchCb>,
    overrides: &CalcSizeOverrides,
    calc: &mut CalcTable,
) {
    for horizontal in [true, false] {
        let Some(raw) = style_calc_size_raw(style, horizontal) else {
            continue;
        };
        if let Some(&px) = overrides.get(&(slot_idx, horizontal)) {
            let dim = Dimension::length(px.max(0.0));
            if horizontal {
                out.size.width = dim;
            } else {
                out.size.height = dim;
            }
            continue;
        }
        let basis = crate::css::calc_size_basis(raw).unwrap_or("auto");
        let probe = match basis.trim().to_ascii_lowercase().as_str() {
            "min-content" => Dimension::min_content(),
            "max-content" => Dimension::max_content(),
            "fit-content" => Dimension::fit_content(),
            "stretch" | "-webkit-fill-available" | "-moz-available" => {
                resolve_stretch_dimension_with_cb(style, horizontal, viewport, cb, calc)
            }
            _ => Dimension::auto(),
        };
        if horizontal {
            out.size.width = probe;
            out.min_size.width = taffy::LengthPercentageAuto::auto();
            out.max_size.width = taffy::LengthPercentageAuto::auto();
        } else {
            out.size.height = probe;
            out.min_size.height = taffy::LengthPercentageAuto::auto();
            out.max_size.height = taffy::LengthPercentageAuto::auto();
        }
    }
}

/// Evaluate `width` / `height` `calc-size()` expressions from the pass-1 intrinsic layout.
pub(super) fn collect_calc_size_overrides(
    arena: &LayoutArena,
    styles: &StyleMap,
    root_id: NodeId,
) -> CalcSizeOverrides {
    let mut out = CalcSizeOverrides::new();
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        for &child in arena.children(node_id) {
            stack.push(child);
        }
        let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(node_id) else {
            continue;
        };
        let Some(style) = styles.get(&slot_idx) else {
            continue;
        };
        let layout = arena.layout(node_id);
        let insets = super::taffy_style::BoxInsets::of(style);
        let font_px = f64::from(finite_or(style.font_size, 16.0).max(1.0));
        let root_px = f64::from(finite_or(style.root_font_size, 16.0).max(1.0));
        for horizontal in [true, false] {
            let Some(raw) = style_calc_size_raw(style, horizontal) else {
                continue;
            };
            let outer = if horizontal {
                layout.size.width
            } else {
                layout.size.height
            };
            let basis_px = if style.border_box_sizing {
                f64::from(finite_or(outer, 0.0).max(0.0))
            } else {
                let inset = if horizontal { insets.x } else { insets.y };
                f64::from((finite_or(outer, 0.0) - inset).max(0.0))
            };
            if let Some(val) = crate::css::eval_calc_size(raw, basis_px, font_px, root_px) {
                out.insert((slot_idx, horizontal), (val as f32).max(0.0));
            }
        }
    }
    out
}

/// Return `true` when any styled element requires `taffy_bridge` sizing, writing mode,
/// block alignment, `calc-size()`, or pseudo-element box generation.
pub(super) fn requires_taffy_for_sizing(styles: &StyleMap) -> bool {
    styles.has_pseudo_boxes()
        || styles.values().any(|s| {
            s.display != Display::None
                && (s.is_size_contained()
                    || s.contain_intrinsic_width != crate::css::ContainIntrinsicAxis::None
                    || s.contain_intrinsic_height != crate::css::ContainIntrinsicAxis::None
                    || s.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
                    || s.intrinsic_size_for(3) != ComputedStyle::INTRINSIC_NONE
                    || style_calc_size_raw(s, true).is_some()
                    || style_calc_size_raw(s, false).is_some()
                    || s.writing_mode.is_vertical()
                    || super::taffy_block_align::needs_block_alignment_taffy(s))
        })
}

/// Translate a `::before` or `::after` pseudo-element [`ComputedStyle`] into a `taffy::Style`.
pub(super) fn translate_pseudo_style(
    style: &ComputedStyle,
    parent_display: Display,
    parent_vertical: bool,
    viewport: Viewport,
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
        Position::Relative => taffy::Position::Relative,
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
    let mut out = taffy::Style {
        display,
        position,
        inset,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size: Size {
            width: resolve_pseudo_dim(style.width, style.intrinsic_size_for(0), viewport, calc),
            height: resolve_pseudo_dim(style.height, style.intrinsic_size_for(3), viewport, calc),
        },
        min_size: Size {
            width: to_size_limit(style.min_width, viewport, calc),
            height: to_size_limit(style.min_height, viewport, calc),
        },
        max_size: Size {
            width: to_size_limit(style.max_width, viewport, calc),
            height: to_size_limit(style.max_height, viewport, calc),
        },
        aspect_ratio: used_ratio(style, None),
        flex_grow: finite_or(style.flex_grow, 0.0).max(0.0),
        flex_shrink: finite_or(style.flex_shrink, 1.0).max(0.0),
        flex_basis: match style.flex_basis {
            Length::Auto => Dimension::auto(),
            Length::Px(px) => Dimension::length(finite_or(px, 0.0).max(0.0)),
            Length::Percent(pct) => Dimension::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
            Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
            other => other
                .resolve_viewport_px(viewport.width, viewport.height)
                .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
        },
        grid_column: map_grid_placement(if parent_display == Display::Grid && parent_vertical {
            style.grid_row
        } else {
            style.grid_column
        }),
        grid_row: map_grid_placement(if parent_display == Display::Grid && parent_vertical {
            style.grid_column
        } else {
            style.grid_row
        }),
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
    out
}

fn resolve_pseudo_dim(
    len: Length,
    intrinsic: u32,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> Dimension {
    match intrinsic {
        ComputedStyle::INTRINSIC_MIN_CONTENT => return Dimension::min_content(),
        ComputedStyle::INTRINSIC_MAX_CONTENT => return Dimension::max_content(),
        ComputedStyle::INTRINSIC_FIT_CONTENT => return Dimension::fit_content(),
        _ => {}
    }
    match len {
        Length::Px(px) => Dimension::length(finite_or(px, 0.0).max(0.0)),
        Length::Percent(pct) => Dimension::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Auto => Dimension::auto(),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn pseudo_text_content(content: &ContentValue) -> String {
    let ContentValue::Items(items) = content else {
        return String::new();
    };
    let mut out = String::new();
    for item in items {
        if let ContentItem::String(s) = item {
            out.push_str(s);
        }
    }
    out
}

/// Measure text content, pseudo-element text, or an inline group.
/// Return `None` for nodes sized by their own style.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_node<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inline_groups: &[Vec<u32>],
    inputs: taffy::LayoutInput,
    node_ctx: LayoutNodeCtx,
) -> Option<taffy::LayoutOutput> {
    match node_ctx {
        LayoutNodeCtx::InlineGroup(group_idx) => {
            let children = inline_groups.get(group_idx)?;
            let (w, h) = measure_inline_group_node_with_resources(
                dom,
                styles,
                images,
                base_url,
                resolve_font,
                font_cache,
                children,
                inputs,
            );
            Some(taffy::LayoutOutput::from_outer_size(Size {
                width: inputs.known_dimensions.width.unwrap_or(w),
                height: inputs.known_dimensions.height.unwrap_or(h),
            }))
        }
        LayoutNodeCtx::Slot(slot_idx) => {
            measure_text_slot(dom, styles, resolve_font, font_cache, inputs, slot_idx)
        }
        LayoutNodeCtx::Pseudo { owner, is_before } => {
            let style = if is_before {
                styles.pseudo_before(owner)?
            } else {
                styles.pseudo_after(owner)?
            };
            let text = pseudo_text_content(&style.content);
            if text.is_empty() {
                return None;
            }
            measure_styled_text(style, &text, resolve_font, font_cache, inputs)
        }
    }
}

fn measure_text_slot<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
    slot_idx: u32,
) -> Option<taffy::LayoutOutput> {
    let slot = dom.get(slot_idx)?;
    let NodeKind::Text(ref text) = slot.kind else {
        return None;
    };
    if text.trim().is_empty() {
        return None;
    }
    let default_style = ComputedStyle::default();
    let node_style = styles.get(&slot_idx).unwrap_or(&default_style);
    measure_styled_text(node_style, text, resolve_font, font_cache, inputs)
}

fn measure_styled_text<'f>(
    node_style: &ComputedStyle,
    text: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
) -> Option<taffy::LayoutOutput> {
    let font_px = finite_or(node_style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(node_style.font_weight, node_style.font_stretch)
        .with_italic(node_style.font_italic)
        .with_optical_size(font_px);
    let custom_font = resolve_font
        .and_then(|resolver| resolver(node_style, text))
        .and_then(|bytes| font_cache.borrow_mut().get_or_parse(bytes));
    let font_ref = custom_font
        .as_ref()
        .or_else(|| cached_bundled_font(node_style));
    let features: Vec<([u8; 4], u32)> = node_style
        .font_feature_settings
        .iter()
        .map(|f| (f.tag, f.value))
        .collect();
    let props = TextLayoutProps {
        line_height: node_style.line_height,
        text_transform: node_style.text_transform,
        letter_spacing: node_style.letter_spacing,
        word_spacing: node_style.word_spacing,
        text_indent: 0.0,
        features: &features,
    };
    let (measured_w, measured_h) = if inputs.known_dimensions.width.is_none()
        && matches!(inputs.available_space.width, AvailableSpace::MinContent)
    {
        let transformed = apply_text_transform(text, node_style.text_transform);
        let min_props = TextLayoutProps {
            text_transform: TextTransform::None,
            ..props
        };
        let min_w = transformed
            .split_whitespace()
            .map(|w| measure_line_width_with_props(font_ref, w, font_px, axes, min_props))
            .fold(0.0_f32, f32::max);
        let (_, h) = measure_text_block_with_props(
            font_ref,
            text,
            font_px,
            Some(min_w.max(1.0)),
            axes,
            node_style.white_space,
            props,
        );
        (min_w.max(0.0).ceil(), h)
    } else {
        let max_w = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
        measure_text_block_with_props(
            font_ref,
            text,
            font_px,
            max_w,
            axes,
            node_style.white_space,
            props,
        )
    };
    Some(taffy::LayoutOutput::from_outer_size(Size {
        width: inputs.known_dimensions.width.unwrap_or(measured_w),
        height: inputs.known_dimensions.height.unwrap_or(measured_h),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pseudo_text_content_extracts_strings_only() {
        assert_eq!(pseudo_text_content(&ContentValue::Normal), "");
        assert_eq!(pseudo_text_content(&ContentValue::None), "");
        let content = ContentValue::Items(vec![
            ContentItem::String("a".to_owned()),
            ContentItem::String("b".to_owned()),
        ]);
        assert_eq!(pseudo_text_content(&content), "ab");
    }

    #[test]
    fn translate_pseudo_style_maps_dimensions_and_intrinsic_keywords() {
        let style = ComputedStyle {
            display: Display::Block,
            width: Length::Px(125.0),
            height: Length::Px(75.0),
            ..ComputedStyle::default()
        };
        let mut calc = CalcTable::default();
        let translated = translate_pseudo_style(
            &style,
            Display::Block,
            false,
            Viewport::default(),
            &mut calc,
        );
        assert_eq!(translated.display, taffy::Display::Block);
        assert_eq!(translated.size.width, Dimension::length(125.0));
        assert_eq!(translated.size.height, Dimension::length(75.0));
    }

    fn box_for_id(
        dom: &SlabDom,
        tree: &super::super::tree::LayoutTree,
        id: &str,
    ) -> super::super::tree::Rect {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| s.slot_index)
            .expect("element with id");
        tree.boxes()
            .iter()
            .find(|b| b.slot_index == slot)
            .map(|b| b.bounds)
            .expect("layout box")
    }

    #[test]
    fn abspos_stretch_subtracts_insets_and_block_static_padding() {
        let html = r#"<!DOCTYPE html>
<style>
  .cb { width: 50px; height: 40px; padding: 3px 5px; border: 2px solid black; position: relative; }
  .grid { display: grid; }
  .t { position: absolute; margin: 0 3px 0 2px; border: 3px solid blue; padding: 2px; width: 55px; height: 20px; max-width: stretch; }
</style>
<div class="cb"><div id="auto-blk" class="t"></div></div>
<div class="cb"><div id="start-10" class="t" style="left: 10px"></div></div>
<div class="cb"><div id="end-10" class="t" style="right: 10px"></div></div>
<div class="cb"><div id="end-55" class="t" style="right: 55px"></div></div>
<div class="cb"><div id="both-0" class="t" style="left: 0; right: 0"></div></div>
<div class="cb grid"><div id="auto-grid" class="t"></div></div>
<div class="cb grid"><div id="grid-10" class="t" style="left: 10px"></div></div>
"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
        assert!((box_for_id(&dom, &tree, "auto-blk").width - 50.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "start-10").width - 45.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "end-10").width - 45.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "end-55").width - 10.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "both-0").width - 55.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "auto-grid").width - 55.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "grid-10").width - 45.0).abs() < 0.5);
    }

    #[test]
    fn abspos_min_block_stretch_handles_border_box_and_insets() {
        let html = r#"<!DOCTYPE html>
<style>
  .cb { height: 50px; width: 40px; padding: 5px 3px; border: 2px solid black; position: relative; }
  .t { position: absolute; box-sizing: border-box; margin: 2px 0 3px 0; border: 3px solid blue; padding: 2px; height: 0; width: 20px; min-height: -webkit-fill-available; }
</style>
<div class="cb"><div id="auto-blk" class="t"></div></div>
<div class="cb"><div id="top-10" class="t" style="top: 10px"></div></div>
<div class="cb"><div id="bot-55" class="t" style="bottom: 55px"></div></div>
"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
        assert!((box_for_id(&dom, &tree, "auto-blk").height - 50.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "top-10").height - 45.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "bot-55").height - 10.0).abs() < 0.5);
    }

    #[test]
    fn flex_wrap_stretch_uses_flex_line_cross_size() {
        let html = r#"<!DOCTYPE html>
<style>
  .col { display: inline-flex; flex-flow: column wrap; width: 50px; height: 40px; padding: 3px 5px; border: 2px solid black; }
  .tc { margin: 0 3px 0 2px; border: 3px solid blue; padding: 2px; max-width: stretch; width: 55px; height: 20px; }
  .row { display: inline-flex; flex-flow: row wrap; height: 50px; width: 40px; padding: 5px 3px; border: 2px solid black; }
  .tr { margin: 2px 0 3px 0; border: 3px solid blue; padding: 2px; min-height: -webkit-fill-available; height: 0; width: 20px; }
</style>
<div class="col"><div id="col-item" class="tc"></div><div style="width: 60px"></div></div>
<div class="row"><div id="row-item" class="tr"></div><div style="height: 60px"></div></div>
"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
        assert!((box_for_id(&dom, &tree, "col-item").width - 55.0).abs() < 0.5);
        assert!((box_for_id(&dom, &tree, "row-item").height - 55.0).abs() < 0.5);
    }

    #[test]
    fn block_height_stretch_respects_container_borders_and_writing_modes() {
        let mut html = String::from(
            r#"<!DOCTYPE html>
<style>
  .container { width: 50px; height: 50px; margin: 3px; position: relative; }
  .child { margin: 1px 3px 5px 7px; font-size: 10px; }
</style>"#,
        );
        let modes = [
            "horizontal-tb",
            "vertical-rl",
            "vertical-lr",
            "sideways-rl",
            "sideways-lr",
        ];
        for (i, wm) in modes.iter().enumerate() {
            html.push_str(&format!(
                r#"<div class="container" style="border-top: 5px solid;"><div id="ht-{i}" class="child" style="writing-mode: {wm}; width: 20px; height: stretch;">x</div></div>
<div class="container" style="border-top: 5px solid;"><div id="wt-{i}" class="child" style="writing-mode: {wm}; width: stretch; height: 20px;">x</div></div>
<div class="container" style="border-right: 5px solid;"><div id="hr-{i}" class="child" style="writing-mode: {wm}; width: 20px; height: stretch;">x</div></div>
<div class="container" style="border-right: 5px solid;"><div id="wr-{i}" class="child" style="writing-mode: {wm}; width: stretch; height: 20px;">x</div></div>"#,
            ));
        }
        let dom = crate::dom::parse_html_chunked(&html);
        let styles = crate::css::compute_styles(&dom);
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
        for (i, wm) in modes.iter().enumerate() {
            let ht = box_for_id(&dom, &tree, &format!("ht-{i}"));
            let wt = box_for_id(&dom, &tree, &format!("wt-{i}"));
            let hr = box_for_id(&dom, &tree, &format!("hr-{i}"));
            let wr = box_for_id(&dom, &tree, &format!("wr-{i}"));
            assert!(
                (ht.width - 20.0).abs() < 0.5 && (ht.height - 49.0).abs() < 0.5,
                "{wm} ht: {ht:?}"
            );
            assert!(
                (wt.width - 40.0).abs() < 0.5 && (wt.height - 20.0).abs() < 0.5,
                "{wm} wt: {wt:?}"
            );
            assert!(
                (hr.width - 20.0).abs() < 0.5 && (hr.height - 50.0).abs() < 0.5,
                "{wm} hr: {hr:?}"
            );
            assert!(
                (wr.width - 40.0).abs() < 0.5 && (wr.height - 20.0).abs() < 0.5,
                "{wm} wr: {wr:?}"
            );
        }
    }

    #[test]
    fn calc_size_resolves_against_before_pseudo_intrinsic_size() {
        let html = r#"<!DOCTYPE html>
<style>
  .target { width: 100px; height: 50px; max-height: 100px; }
  .target::before { display: block; content: ""; width: 125px; height: 75px; }
</style>
<div id="h" class="target"></div>
<div id="w" class="target"></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let mut styles = crate::css::compute_styles(&dom);
        let h_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("h"))
            .map(|s| s.slot_index)
            .expect("h");
        let w_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("w"))
            .map(|s| s.slot_index)
            .expect("w");
        if let Some(mut s) = styles.get(&h_slot).cloned() {
            s.computed_colors.get_or_insert_with(Box::default).insert(
                "height".to_owned(),
                "calc-size(max-content, 7.5px + size * 0.7)".to_owned(),
            );
            styles.insert(h_slot, s);
        }
        if let Some(mut s) = styles.get(&w_slot).cloned() {
            s.computed_colors.get_or_insert_with(Box::default).insert(
                "width".to_owned(),
                "calc-size(max-content, 30px + size * 0.7)".to_owned(),
            );
            styles.insert(w_slot, s);
        }
        let tree = super::super::taffy_bridge::compute_layout(&dom, &styles, Viewport::default());
        let h_box = box_for_id(&dom, &tree, "h");
        let w_box = box_for_id(&dom, &tree, "w");
        assert!((h_box.height - 60.0).abs() <= 0.5, "h_box={h_box:?}");
        assert!((w_box.width - 117.5).abs() <= 0.5, "w_box={w_box:?}");
    }
}
