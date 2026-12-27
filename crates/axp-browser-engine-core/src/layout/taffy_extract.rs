//! Stacking-context and child extraction-context helpers for `taffy_bridge`.

use taffy::LengthPercentageAuto;
use taffy::style_helpers::{line as taffy_line, span as taffy_span};

use crate::css::{ComputedStyle, Display, GridLine, GridPlacement, Length, Position};
use crate::dom::NodeSlot;

use super::layout_arena::CalcTable;
use super::taffy_bridge::{ContainingBlock, ExtractCtx, finite_or};
use super::taffy_style::establishes_containing_block;
use super::tree::{HitLayer, Rect, Viewport};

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
