//! Stacking-context and child extraction-context helpers for `taffy_bridge`.

use taffy::LengthPercentageAuto;
use taffy::style_helpers::{line as taffy_line, span as taffy_span};

use crate::css::{
    ComputedStyle, Display, GridLine, GridPlacement, Length, Position, StyleMap, Visibility,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

use super::layout_arena::CalcTable;
use super::taffy_bridge::{ContainingBlock, ExtractCtx, finite_or};
use super::taffy_style::{BoxInsets, content_to_style_px, establishes_containing_block};
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, Rect, Viewport};

pub(super) fn root_extract_ctx(vp_w: f32, vp_h: f32) -> ExtractCtx {
    ExtractCtx {
        origin_x: 0.0,
        origin_y: 0.0,
        container_w: vp_w,
        container_h: vp_h,
        clip: None,
        layer: HitLayer::Normal,
        z_index: 0,
        inert: false,
        sensitive: false,
        in_flex_or_grid: false,
        parent_slot: None,
        parent_box_idx: None,
        offset_parent_slot: None,
        containing: ContainingBlock::default(),
        in_table_part: false,
        depth: 0,
    }
}

pub(super) fn make_layout_box(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    bounds: Rect,
    flags: (HitLayer, i32, u32, bool, bool),
) -> LayoutBox {
    let (layer, z_index, paint_order, inert_or_disabled, is_sensitive) = flags;
    LayoutBox {
        slot_index: slot.slot_index,
        slot_generation: slot.generation,
        parent_slot: ctx.parent_slot,
        offset_parent_slot: ctx.offset_parent_slot,
        bounds,
        clip_rect: ctx.clip,
        layer,
        z_index,
        paint_order,
        visible: style.visibility == Visibility::Visible,
        pointer_events_none: style.pointer_events_none,
        is_text: matches!(slot.kind, NodeKind::Text(_)),
        inert_or_disabled,
        is_sensitive,
        is_sticky: style.position == Position::Sticky,
        is_fixed: style.position == Position::Fixed,
        background: style.background,
        color: style.color,
        border_color: style.border_color,
        border_width: style.border_width,
        border_radius: style.border_radius,
        font_size: style.font_size,
        opacity: style.opacity,
        effects: BoxPaintEffects::from_style(style),
    }
}

pub(super) fn resolve_stacking(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    is_open_dialog: bool,
) -> (HitLayer, i32) {
    let creates_top_layer = is_open_dialog || slot.attr("popover").is_some();
    let respects_z_index = style.position != Position::Static || ctx.in_flex_or_grid;
    let effective_z_prop = if respects_z_index {
        style.z_index
    } else {
        None
    };
    let creates_stacking = creates_top_layer
        || effective_z_prop.is_some()
        || style.opacity < 1.0
        || style.isolation_isolate
        || style.has_transform
        || style.has_filter
        || style.has_clip_path
        || style.contain_paint;
    let layer = if creates_top_layer {
        HitLayer::TopLayer
    } else {
        ctx.layer
    };
    let z_index = if creates_stacking {
        effective_z_prop.unwrap_or(ctx.z_index)
    } else {
        ctx.z_index
    };
    (layer, z_index)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_child_ctx(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    slot_index: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
) -> ExtractCtx {
    let clip = if style.clips_overflow() {
        let clip_box = Rect {
            x,
            y,
            width,
            height,
        };
        Some(
            ctx.clip
                .map_or(clip_box, |p| p.intersect(&clip_box).unwrap_or_default()),
        )
    } else {
        ctx.clip
    };
    let containing = if establishes_containing_block(style) {
        ContainingBlock { x, y, clip }
    } else {
        ctx.containing
    };
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    ExtractCtx {
        origin_x: x,
        origin_y: y,
        container_w: (width - style.padding.left - style.padding.right - 2.0 * bw).max(0.0),
        container_h: height,
        clip,
        layer,
        z_index,
        inert,
        sensitive,
        in_flex_or_grid: matches!(style.display, Display::Flex | Display::Grid),
        parent_slot: Some(slot_index),
        parent_box_idx: None,
        offset_parent_slot: if style.position != Position::Static {
            Some(slot_index)
        } else {
            ctx.offset_parent_slot
        },
        containing,
        in_table_part: false,
        depth: ctx.depth.saturating_add(1),
    }
}

pub(super) fn map_grid_placement(placement: GridPlacement) -> taffy::Line<taffy::GridPlacement> {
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

pub(super) fn to_inset(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> LengthPercentageAuto {
    to_lpa(len, viewport, calc, false)
}

fn to_lpa(
    len: Length,
    viewport: Viewport,
    calc: &mut CalcTable,
    non_negative: bool,
) -> LengthPercentageAuto {
    match len {
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(px) => LengthPercentageAuto::length(px),
        Length::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
        Length::Calc { px, pct } => LengthPercentageAuto::calc(calc.insert(px, pct, non_negative)),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length),
    }
}

pub(super) fn should_skip_slot(slot: &NodeSlot, styles: &StyleMap) -> bool {
    if matches!(
        slot.kind,
        NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
            | NodeKind::ShadowRoot(ShadowMode::Closed)
    ) {
        return true;
    }
    if slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("script")
            || tag.eq_ignore_ascii_case("style")
            || tag.eq_ignore_ascii_case("meta")
    }) {
        return true;
    }
    styles
        .get(&slot.slot_index)
        .is_some_and(|s| s.display == Display::None)
}

pub(super) fn resolve_viewport_origin(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    loc_x: f32,
    loc_y: f32,
    viewport: Viewport,
    is_open_dialog: bool,
) -> (f32, f32) {
    let scroll_x = finite_or(viewport.scroll_x, 0.0);
    let scroll_y = finite_or(viewport.scroll_y, 0.0);
    let top_px = resolve_length_px(style.top, ctx.container_h)
        .or_else(|| resolve_length_px(style.bottom, ctx.container_h).map(|px| -px))
        .unwrap_or(0.0);
    let left_px = resolve_length_px(style.left, ctx.container_w)
        .or_else(|| resolve_length_px(style.right, ctx.container_w).map(|px| -px))
        .unwrap_or(0.0);
    let natural_x = finite_or(ctx.origin_x + finite_or(loc_x, 0.0), 0.0);
    let natural_y = finite_or(ctx.origin_y + finite_or(loc_y, 0.0), 0.0);
    let (x, y) = match style.position {
        Position::Static if is_open_dialog => (
            scroll_x + finite_or(style.margin.left, 0.0),
            scroll_y + finite_or(style.margin.top, 0.0),
        ),
        Position::Static | Position::Absolute | Position::Fixed => (natural_x, natural_y),
        Position::Relative => (natural_x + left_px, natural_y + top_px),
        Position::Sticky if style.top == Length::Auto => (natural_x, natural_y),
        Position::Sticky => (natural_x, natural_y.max(scroll_y + top_px)),
    };
    (finite_or(x, 0.0), finite_or(y, 0.0))
}

pub(super) fn resolve_length_px(len: Length, basis: f32) -> Option<f32> {
    let px = match len {
        Length::Auto => return None,
        Length::Px(px) => px,
        Length::Percent(pct) => finite_or(basis, 0.0) * pct / 100.0,
        Length::Calc { px, pct } => finite_or(basis, 0.0) * pct / 100.0 + px,
        other => other.resolve_viewport_px(finite_or(basis, 0.0), finite_or(basis, 0.0))?,
    };
    px.is_finite().then_some(px)
}

/// Shrink-to-fit physical width of an out-of-flow vertical writing-mode box (`width: auto`).
pub(super) fn vertical_block_width(
    dom: &SlabDom,
    slot_idx: u32,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    vp: Viewport,
) -> Option<f32> {
    if !style.writing_mode.is_vertical()
        || style.width != Length::Auto
        || matches!(
            style.display,
            Display::Grid | Display::Flex | Display::Table | Display::TableRow | Display::TableCell
        )
        || matches!(parent_display, Some(Display::Grid | Display::Flex))
        || !matches!(style.position, Position::Absolute | Position::Fixed)
        || (style.left != Length::Auto && style.right != Length::Auto)
    {
        return None;
    }
    let fp = finite_or(style.font_size, 16.0).max(1.0);
    let lh = match style.line_height {
        crate::css::LineHeight::Normal => fp * 1.2,
        crate::css::LineHeight::Number(n) => fp * finite_or(n, 1.2).max(0.0),
        crate::css::LineHeight::Px(px) => finite_or(px, fp * 1.2).max(0.0),
        crate::css::LineHeight::Percent(p) => fp * finite_or(p, 120.0).max(0.0) / 100.0,
    };
    let ah = match style.height {
        Length::Px(px) => finite_or(px, vp.height).max(0.0),
        Length::Percent(p) => finite_or(vp.height * p / 100.0, vp.height).max(0.0),
        o => o
            .resolve_viewport_px(vp.width, vp.height)
            .unwrap_or(vp.height),
    };
    let (mut st, mut chars) = (vec![slot_idx], 0usize);
    while let Some(id) = st.pop() {
        let Some(n) = dom.get(id) else { continue };
        match &n.kind {
            NodeKind::Text(t) => chars += t.trim().chars().count(),
            _ => st.extend(n.children.iter().rev().copied()),
        }
    }
    let cols = if chars == 0 {
        0
    } else {
        chars.div_ceil((ah / fp).floor().max(1.0) as usize)
    };
    Some(content_to_style_px(
        cols as f32 * lh,
        BoxInsets::of(style).x,
        style,
    ))
}
