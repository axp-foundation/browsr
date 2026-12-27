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

/// Resolve a size-contained `auto` axis to `taffy::Dimension`.
///
/// Leaves single-select `<select>` controls on their default intrinsic size when the axis is
/// `contain-intrinsic-*: none`, and converts explicit content-box overrides into the element's
/// `box-sizing` space per CSS Sizing 4 §5.2.
pub(super) fn resolve_contained_axis(
    slot: &NodeSlot,
    style: &ComputedStyle,
    horizontal: bool,
) -> Option<taffy::Dimension> {
    let (len, axis, inset) = if horizontal {
        (
            style.width,
            style.contain_intrinsic_width,
            BoxInsets::of(style).x,
        )
    } else {
        (
            style.height,
            style.contain_intrinsic_height,
            BoxInsets::of(style).y,
        )
    };
    if !style.is_size_contained() || len != Length::Auto {
        return None;
    }
    if axis == crate::css::ContainIntrinsicAxis::None
        && super::taffy_style::is_collapsed_select(slot)
    {
        return None;
    }
    Some(taffy::Dimension::length(content_to_style_px(
        axis.fallback_px(),
        inset,
        style,
    )))
}

/// Return `true` when `style` is a floated non-replaced block with `width: auto` that uses
/// CSS 2.1 §10.3.5 shrink-to-fit (`fit-content`) sizing.
pub(super) fn is_floated_block_stf(style: &ComputedStyle) -> bool {
    style.float != crate::css::Float::None
        && style.display == Display::Block
        && style.width == Length::Auto
        && !style.is_size_contained()
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_NONE
}

/// Return `true` when `style` establishes a containing block for `position: fixed` descendants.
pub(super) fn establishes_fixed_cb(style: &ComputedStyle) -> bool {
    style.has_transform || style.has_filter || style.contain_paint
}

/// Return `true` when `slot` establishes a containing block for at least one out-of-flow
/// descendant (`position: absolute` or `position: fixed`).
pub(super) fn has_contained_oof_descendant(
    dom: &SlabDom,
    styles: &StyleMap,
    slot: &NodeSlot,
    style: &ComputedStyle,
    depth: usize,
) -> bool {
    let blocks_abs = establishes_containing_block(style);
    let blocks_fixed = establishes_fixed_cb(style);
    if !blocks_abs && !blocks_fixed {
        return false;
    }
    let mut stack: Vec<(u32, usize)> = slot
        .children
        .iter()
        .rev()
        .map(|&c| (c, depth.saturating_add(1)))
        .collect();
    while let Some((id, d)) = stack.pop() {
        if d > super::taffy_bridge::MAX_LAYOUT_DEPTH {
            return true;
        }
        let Some(child) = dom.get(id) else {
            continue;
        };
        if should_skip_slot(child, styles) {
            continue;
        }
        if let Some(cs) = styles.get(&id)
            && ((cs.position == Position::Absolute && blocks_abs)
                || (cs.position == Position::Fixed && blocks_fixed))
        {
            return true;
        }
        if matches!(child.kind, NodeKind::Element { .. }) {
            stack.extend(
                child
                    .children
                    .iter()
                    .rev()
                    .map(|&c| (c, d.saturating_add(1))),
            );
        }
    }
    false
}

/// Recursively collect out-of-flow (`position: absolute | fixed`) slot indices inside `roots`
/// that are not captured by an ancestor containing block within `roots`.
pub(super) fn collect_oof_slots(dom: &SlabDom, styles: &StyleMap, roots: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack: Vec<(u32, bool, bool)> =
        roots.iter().rev().map(|&id| (id, false, false)).collect();
    while let Some((id, in_abs_cb, in_fixed_cb)) = stack.pop() {
        let Some(slot) = dom.get(id) else {
            continue;
        };
        if should_skip_slot(slot, styles) {
            continue;
        }
        let s = styles.get(&id);
        let pos = s.map_or(Position::Static, |st| st.position);
        if matches!(pos, Position::Absolute | Position::Fixed) {
            let captured = if pos == Position::Absolute {
                in_abs_cb
            } else {
                in_fixed_cb
            };
            if !captured {
                out.push(id);
            }
            continue;
        }
        let next_abs = in_abs_cb || s.is_some_and(establishes_containing_block);
        let next_fixed = in_fixed_cb || s.is_some_and(establishes_fixed_cb);
        if (!next_abs || !next_fixed) && matches!(slot.kind, NodeKind::Element { .. }) {
            stack.extend(
                slot.children
                    .iter()
                    .rev()
                    .map(|&c| (c, next_abs, next_fixed)),
            );
        }
    }
    out
}

/// Compute the 1-based ordinal of a `<li>` element within its parent list container.
fn li_ordinal(dom: &SlabDom, slot: &NodeSlot) -> usize {
    let Some(parent) = dom.get(slot.parent) else {
        return 1;
    };
    let mut count = 0usize;
    for &child in &parent.children {
        if let Some(c) = dom.get(child)
            && c.tag().is_some_and(|t| t.eq_ignore_ascii_case("li"))
        {
            count += 1;
            if child == slot.slot_index {
                return count;
            }
        }
    }
    count.max(1)
}

/// Return the intrinsic text width of an `inside` `::marker` for a `<li>` element, or `None`.
pub(super) fn inside_marker_min_width(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
) -> Option<f32> {
    use crate::css::{ListStylePosition, ListStyleType};
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("li"))
        || style.list_style_position != ListStylePosition::Inside
    {
        return None;
    }
    let text = match &style.list_style_type {
        ListStyleType::None => return None,
        ListStyleType::Disc | ListStyleType::Circle | ListStyleType::Square => "•".to_owned(),
        ListStyleType::Decimal => format!("{}. ", li_ordinal(dom, slot)),
        ListStyleType::DecimalLeadingZero => format!("{:02}. ", li_ordinal(dom, slot)),
        ListStyleType::String(s) => s.clone(),
        _ => "•".to_owned(),
    };
    if text.is_empty() {
        return None;
    }
    let px = finite_or(style.font_size, 16.0).max(0.0);
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
            .with_italic(style.font_italic)
            .with_optical_size(px);
    let font = super::taffy_style::cached_bundled_font(style);
    let props = super::text_measure::TextLayoutProps::default();
    let w = super::text_measure::measure_line_width_with_props(font, &text, px, axes, props);
    (w > 0.0).then_some(w)
}

/// Compute the resolved content-box height for one non-stretched replaced flex item in a row
/// flex container, or `None` when it should keep Taffy's pass-1 height.
fn flex_replaced_item_style_h(
    arena: &super::layout_arena::LayoutArena,
    cid: taffy::NodeId,
    slot: &NodeSlot,
    pstyle: &ComputedStyle,
    cs: &ComputedStyle,
    images: Option<&crate::images::DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<f32> {
    use crate::css::AlignKeyword;
    let stretched = match cs.align_self.keyword {
        AlignKeyword::Auto => matches!(
            pstyle.align_items.keyword,
            AlignKeyword::Stretch | AlignKeyword::Normal | AlignKeyword::Auto
        ),
        k => k == AlignKeyword::Stretch,
    };
    if stretched || matches!(cs.position, Position::Absolute | Position::Fixed) {
        return None;
    }
    let nat = super::intrinsic::natural_size(slot, images, base_url)?;
    let ratio = super::taffy_style::used_ratio(cs, Some(nat))?;
    let insets = BoxInsets::of(cs);
    let content_limit = |len: Length| match len {
        Length::Px(px) if px.is_finite() => Some(if cs.border_box_sizing {
            (px - insets.y).max(0.0)
        } else {
            px.max(0.0)
        }),
        _ => None,
    };
    let mut h = match cs.height {
        Length::Auto => (arena.layout(cid).size.width - insets.x).max(0.0) / ratio,
        Length::Px(px) if px.is_finite() => {
            if cs.border_box_sizing {
                (px - insets.y).max(0.0)
            } else {
                px.max(0.0)
            }
        }
        _ => return None,
    };
    if let Some(min_h) = content_limit(cs.min_height) {
        h = h.max(min_h);
    }
    if let Some(max_h) = content_limit(cs.max_height) {
        h = h.min(max_h);
    }
    let style_h = content_to_style_px(h.max(0.0), insets.y, cs);
    let expected_bb = if cs.border_box_sizing {
        style_h.max(insets.y)
    } else {
        style_h + insets.y
    };
    ((arena.layout(cid).size.height - expected_bb).abs() > 0.01).then_some(style_h)
}

/// Collect resolved cross-axis `height` overrides for non-stretched replaced flex items in row
/// flex containers so Taffy uses the flexed main size (and preserves definite `height`) per
/// CSS Flexbox 1 §9.4.
pub(super) fn collect_flex_replaced_cross_overrides(
    arena: &super::layout_arena::LayoutArena,
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&crate::images::DecodedImageCache>,
    base_url: Option<&str>,
    root_id: taffy::NodeId,
) -> std::collections::HashMap<u32, f32> {
    use crate::css::FlexDirection;
    let mut out = std::collections::HashMap::new();
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        let children = arena.children(node_id);
        for &cid in children {
            stack.push(cid);
        }
        let super::layout_arena::LayoutNodeCtx::Slot(pslot) = arena.ctx(node_id) else {
            continue;
        };
        let Some(pstyle) = styles.get(&pslot) else {
            continue;
        };
        if pstyle.display != Display::Flex
            || !matches!(
                pstyle.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
        {
            continue;
        }
        for &cid in children {
            let super::layout_arena::LayoutNodeCtx::Slot(cslot) = arena.ctx(cid) else {
                continue;
            };
            let (Some(slot), Some(cs)) = (dom.get(cslot), styles.get(&cslot)) else {
                continue;
            };
            if let Some(style_h) =
                flex_replaced_item_style_h(arena, cid, slot, pstyle, cs, images, base_url)
            {
                out.insert(cslot, style_h);
            }
        }
    }
    out
}

/// Apply resolved cross-axis height overrides to replaced flex items for pass 2.
pub(super) fn apply_flex_replaced_override(
    out: &mut taffy::Style,
    slot_idx: u32,
    overrides: &std::collections::HashMap<u32, f32>,
) {
    if let Some(&h) = overrides.get(&slot_idx) {
        out.size.height = taffy::Dimension::length(h);
        out.aspect_ratio = None;
    }
}

/// Apply pass-2 flex replaced-item overrides and `inside` `::marker` minimum width to `out`.
pub(super) fn apply_node_layout_overrides(
    out: &mut taffy::Style,
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    flex_replaced: &std::collections::HashMap<u32, f32>,
) {
    apply_flex_replaced_override(out, slot.slot_index, flex_replaced);
    if style.width == Length::Auto
        && let Some(mw) = inside_marker_min_width(dom, slot, style)
    {
        let target = content_to_style_px(mw, BoxInsets::of(style).x, style);
        let cur = match style.min_width {
            Length::Px(px) if px.is_finite() => px.max(0.0),
            _ => 0.0,
        };
        if target > cur {
            out.min_size.width = LengthPercentageAuto::length(target);
        }
    }
}

/// Map a CSS intrinsic sizing keyword code to its `taffy::Dimension`.
pub(super) fn intrinsic_dimension(code: u32) -> Option<taffy::Dimension> {
    match code {
        ComputedStyle::INTRINSIC_MIN_CONTENT => Some(taffy::Dimension::min_content()),
        ComputedStyle::INTRINSIC_MAX_CONTENT => Some(taffy::Dimension::max_content()),
        ComputedStyle::INTRINSIC_FIT_CONTENT => Some(taffy::Dimension::fit_content()),
        _ => None,
    }
}

/// Lay out an inline group and commit its shifted runs and boxes.
#[allow(clippy::too_many_arguments)]
pub(super) fn extract_inline_group_to_boxes<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&crate::images::DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<super::taffy_bridge::LayoutFontResolver<'_, 'f>>,
    font_cache: &std::cell::RefCell<super::taffy_style::FontRefCache<'f>>,
    children: &[u32],
    layout: taffy::Layout,
    ctx: ExtractCtx,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
) {
    let loc_x = finite_or(layout.location.x, 0.0);
    let loc_y = finite_or(layout.location.y, 0.0);
    let avail_w = finite_or(
        super::table_bridge::table_part_inline_width(ctx, layout.size.width),
        0.0,
    );
    let max_w = (avail_w > 0.0).then_some(avail_w);
    let group = {
        let mut cache = font_cache.borrow_mut();
        super::inline_flow::layout_inline_group_with_floats(
            dom,
            styles,
            images,
            base_url,
            resolve_font,
            &mut cache,
            children,
            max_w,
            None,
        )
    };
    let _ = super::inline_flow::commit_inline_group_boxes(
        dom,
        styles,
        group,
        ctx,
        loc_x,
        loc_y,
        boxes,
        next_paint_order,
    );
}

/// Collected pass-2 layout overrides from the initial Taffy layout pass.
pub(super) struct Pass2Overrides {
    pub(super) flex: super::taffy_measure::FlexStretchOverrides,
    pub(super) flex_replaced: std::collections::HashMap<u32, f32>,
    pub(super) calc_size: super::taffy_measure::CalcSizeOverrides,
}

impl Pass2Overrides {
    pub(super) fn is_empty(&self) -> bool {
        self.flex.is_empty() && self.flex_replaced.is_empty() && self.calc_size.is_empty()
    }
}

/// Collect all pass-2 overrides after pass 1 finishes.
pub(super) fn collect_pass2_overrides(
    arena: &super::layout_arena::LayoutArena,
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&crate::images::DecodedImageCache>,
    base_url: Option<&str>,
    root_id: taffy::NodeId,
) -> Pass2Overrides {
    Pass2Overrides {
        flex: super::taffy_measure::collect_flex_line_stretch_overrides(arena, styles, root_id),
        flex_replaced: collect_flex_replaced_cross_overrides(
            arena, dom, styles, images, base_url, root_id,
        ),
        calc_size: super::taffy_measure::collect_calc_size_overrides(arena, styles, root_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::taffy_bridge::compute_layout;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.slot_capacity() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .expect("element with id")
    }

    fn rect_of(html: &str, id: &str) -> Rect {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 800.0,
                height: 600.0,
                ..Viewport::default()
            },
        );
        let slot = slot_by_id(&dom, id);
        tree.boxes()
            .iter()
            .find(|b| b.slot_index == slot)
            .expect("layout box")
            .bounds
    }

    #[test]
    fn contain_intrinsic_size_none_keeps_collapsed_select_default() {
        let html = r#"<html><head><style>
            select { padding: 0; border: 3px solid black; margin: 5px; }
            .test { contain: size; }
        </style></head><body>
            <select id="r"></select>
            <select id="a" class="test" style="contain-intrinsic-width:none;contain-intrinsic-height:none"></select>
            <select id="b" class="test" style="contain-intrinsic-width:none;contain-intrinsic-height:100px"></select>
            <select id="c" class="test" style="contain-intrinsic-width:100px;contain-intrinsic-height:0px"></select>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 800.0,
                height: 600.0,
                ..Viewport::default()
            },
        );
        let size = |id: &str| {
            let slot = slot_by_id(&dom, id);
            let b = tree
                .boxes()
                .iter()
                .find(|x| x.slot_index == slot)
                .expect("box")
                .bounds;
            (b.width - 6.0, b.height - 6.0)
        };
        let (rw, rh) = size("r");
        assert_eq!(size("a"), (rw, rh));
        assert_eq!(size("b"), (rw, 100.0));
        assert_eq!(size("c"), (100.0, 0.0));
    }

    #[test]
    fn oof_in_inline_content_preserves_word_and_padding_intrinsic_size() {
        let html = r#"<html><head><style>
            .abs { position: absolute; }
            .fix { position: fixed; }
        </style></head><body>
            <div id="w1" style="width:max-content;font:10px/1 sans-serif">xxx <span class="abs">xxxxxxxxxxxx</span> xxxx</div>
            <div id="w2" style="width:min-content;font:10px/1 sans-serif">xxx<span class="abs">xxxxxxxxxxxx</span>xxxx</div>
            <div id="w3" style="width:max-content;font:10px/1 sans-serif">x<span style="padding:0 5px"><span class="fix">xxxxxxxxxxxx</span></span>x</div>
            <div id="w4" style="width:min-content;word-break:break-all;font:10px/1 sans-serif"><span class="abs">xxxxxxxxxxxx</span>xx</div>
            <div id="w5" style="width:max-content;font:10px/1 sans-serif"><span class="abs">xxxxxxxxxxxx</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 800.0,
                height: 600.0,
                ..Viewport::default()
            },
        );
        let width = |id: &str| {
            let slot = slot_by_id(&dom, id);
            tree.boxes()
                .iter()
                .find(|x| x.slot_index == slot)
                .expect("box")
                .bounds
                .width
        };
        assert!(width("w1") > width("w2") * 0.5);
        assert!(width("w2") > 0.0);
        assert!(width("w3") >= 10.0);
        assert!(width("w4") > 0.0 && width("w4") < width("w2"));
        assert_eq!(width("w5"), 0.0);
    }

    #[test]
    fn floated_li_shrinks_for_outside_and_expands_for_inside_marker() {
        let html = r#"<html><head><style>
            li { font: 10px/1 sans-serif; border: 5px solid orange; float: left; clear: left; }
            .in { list-style-position: inside; }
            .str { list-style-type: "string"; }
        </style></head><body>
            <ol><li id="out"></li></ol>
            <ol class="in"><li id="in_sym"></li><li id="in_str" class="str"></li></ol>
        </body></html>"#;
        let out_b = rect_of(html, "out");
        let sym_b = rect_of(html, "in_sym");
        let str_b = rect_of(html, "in_str");
        assert!((out_b.width - 10.0).abs() < 0.01);
        assert!(sym_b.width > 10.0);
        assert!(str_b.width > sym_b.width);
    }

    #[test]
    fn flex_replaced_item_vertical_wm_transfers_cross_size_from_flexed_main() {
        let html = r#"<html><head><style>
            .fb { display: flex; flex-direction: row; width: 40px; height: 40px; align-items: flex-start; }
            .fb > img { flex: 1; writing-mode: vertical-lr; min-width: 0; min-height: 0; }
        </style></head><body>
            <div class="fb"><img id="a" width="16" height="16"></div>
            <div class="fb"><img id="b" width="16" height="16" style="max-width:6px;max-height:10px"></div>
            <div class="fb"><img id="c" width="16" height="16" style="max-width:10px;height:30px"></div>
        </body></html>"#;
        let a = rect_of(html, "a");
        let b = rect_of(html, "b");
        let c = rect_of(html, "c");
        assert!((a.width - 40.0).abs() < 0.01 && (a.height - 40.0).abs() < 0.01);
        assert!((b.width - 6.0).abs() < 0.01 && (b.height - 6.0).abs() < 0.01);
        assert!((c.width - 10.0).abs() < 0.01 && (c.height - 30.0).abs() < 0.01);
    }

    #[test]
    fn relpos_inline_containing_block_keeps_abspos_descendant_attached() {
        let html = r#"<html><head><style>
            .v { writing-mode: vertical-lr; width: 200px; height: 200px; }
            .cb { position: relative; }
            .abs { position: absolute; left: 10px; top: 5px; width: 20px; height: 20px; }
            .fix { position: fixed; }
        </style></head><body>
            <div id="outer" class="v">text <span id="cb" class="cb">in<span id="abs" class="abs"></span></span> more</div>
            <div id="host">a<span id="rel_fix" class="cb"><span id="fix" class="fix">f</span></span>b</div>
            <div id="hidden_host" style="display:none"><span id="hidden_abs" class="abs">h</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 800.0,
                height: 600.0,
                ..Viewport::default()
            },
        );
        let cb_slot = slot_by_id(&dom, "cb");
        let abs_slot = slot_by_id(&dom, "abs");
        let rel_fix_slot = slot_by_id(&dom, "rel_fix");
        let fix_slot = slot_by_id(&dom, "fix");
        let hidden_host_slot = slot_by_id(&dom, "hidden_host");

        let abs_box = tree
            .boxes()
            .iter()
            .find(|b| b.slot_index == abs_slot)
            .expect("abs box");
        assert_eq!(abs_box.offset_parent_slot, Some(cb_slot));

        let oof_from_rel = collect_oof_slots(&dom, &styles, &[cb_slot]);
        assert!(oof_from_rel.is_empty());

        let oof_from_rel_fix = collect_oof_slots(&dom, &styles, &[rel_fix_slot]);
        assert_eq!(oof_from_rel_fix, vec![fix_slot]);

        let oof_from_hidden = collect_oof_slots(&dom, &styles, &[hidden_host_slot]);
        assert!(oof_from_hidden.is_empty());
    }
}
