//! Positioned formatting context: `position: absolute`, `fixed`, `relative`, `sticky`, and `transform`.

use super::block_fc::{BoxEdgesResolved, FontContext, resolve_edges};
use super::fc::{
    AvailableSize, ConstraintSpace, FloatSide, FloatSpace, Fragment, PlacedChild, SizingMode,
};
use super::grid_abspos::{PhysicalAlign, resolve_axis_align};
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext};
use crate::css::compose_affine;
use crate::css::{
    AlignKeyword, Alignment, ComputedStyle, FlexDirection, Length, Position, StyleMap,
};
#[cfg(test)]
use crate::layout::tree::Rect;
use crate::layout::tree::Viewport;
use crate::text_shaping::TextDirection;
use std::sync::Arc;

/// Deferred out-of-flow box awaiting layout against its containing block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::layout) struct OutOfFlowEntry {
    /// Box id of the `absolute` or `fixed` element.
    pub(in crate::layout) box_id: BoxId,
    /// Kind of out-of-flow positioning (`Position::Absolute` or `Position::Fixed`).
    pub(in crate::layout) position: Position,
    /// Static horizontal position relative to the containing block where it was collected.
    pub(in crate::layout) static_x: f32,
    /// Static vertical position relative to the containing block where it was collected.
    pub(in crate::layout) static_y: f32,
}

/// Resolved visual offset for `position: relative` boxes.
#[must_use]
pub fn resolve_relative_offset(style: &ComputedStyle, space: ConstraintSpace) -> (f32, f32) {
    if style.position != Position::Relative {
        return (0.0, 0.0);
    }
    let is_rtl = style.direction == Some(TextDirection::Rtl);
    let cb_w = space.pct_base_width.unwrap_or(space.viewport.width);
    let cb_h = space.pct_base_height.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;

    let left = resolve_inset_opt(style.left, cb_w, vp_w, vp_h);
    let right = resolve_inset_opt(style.right, cb_w, vp_w, vp_h);
    let top = resolve_inset_opt(style.top, cb_h, vp_w, vp_h);
    let bottom = resolve_inset_opt(style.bottom, cb_h, vp_w, vp_h);

    let dx = if is_rtl {
        match (right, left) {
            (Some(r), _) => -r,
            (None, Some(l)) => l,
            (None, None) => 0.0,
        }
    } else {
        match (left, right) {
            (Some(l), _) => l,
            (None, Some(r)) => -r,
            (None, None) => 0.0,
        }
    };
    let dy = match (top, bottom) {
        (Some(t), _) => t,
        (None, Some(b)) => -b,
        (None, None) => 0.0,
    };
    (finite_or_zero(dx), finite_or_zero(dy))
}

/// Apply `position: relative` visual offset to a placed in-flow child without shifting siblings.
pub(super) fn apply_relative_offset(
    placed: &mut PlacedChild,
    style: &ComputedStyle,
    space: ConstraintSpace,
) {
    let (dx, dy) = resolve_relative_offset(style, space);
    placed.x += dx;
    placed.y += dy;
}

/// Compute the clamped vertical offset of a `position: sticky` box inside its scroll container.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn resolve_sticky_offset_y(
    style: &ComputedStyle,
    in_flow_y: f32,
    box_h: f32,
    cb_y: f32,
    cb_h: f32,
    scroll_y: f32,
    vp_w: f32,
    vp_h: f32,
) -> f32 {
    if style.position != Position::Sticky {
        return 0.0;
    }
    let mut dy = 0.0f32;
    if let Some(top_inset) = resolve_inset_opt(style.top, cb_h, vp_w, vp_h) {
        let min_y = scroll_y + top_inset;
        let max_y = (cb_y + cb_h - box_h).max(in_flow_y);
        if in_flow_y < min_y {
            dy = (min_y - in_flow_y).min(max_y - in_flow_y).max(0.0);
        }
    } else if let Some(bottom_inset) = resolve_inset_opt(style.bottom, cb_h, vp_w, vp_h) {
        let max_y = scroll_y + vp_h - bottom_inset - box_h;
        let min_y = cb_y.min(in_flow_y);
        if in_flow_y > max_y {
            dy = (max_y - in_flow_y).max(min_y - in_flow_y).min(0.0);
        }
    }
    finite_or_zero(dy)
}

/// Compute the clamped `(dx, dy)` offset of a `position: sticky` box within its containing block
/// and scrollport, honoring CSS Positioned Layout §3.5 RTL overconstrained resolution.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_sticky_offset_in_parent(
    node_style: &ComputedStyle,
    in_flow: (f32, f32),
    box_size: (f32, f32),
    cb_rect: (f32, f32, f32, f32),
    scrollport: (f32, f32, f32, f32),
    unbounded: (bool, bool),
    cb_rtl: bool,
    vp: Viewport,
) -> (f32, f32) {
    if node_style.position != Position::Sticky {
        return (0.0, 0.0);
    }
    let sx = scrollport.0 + finite_or_zero(vp.scroll_x);
    let sy = scrollport.1 + finite_or_zero(vp.scroll_y);
    let dx = super::sticky::resolve_sticky_axis(
        (node_style.left, node_style.right),
        (in_flow.0, box_size.0.max(0.0)),
        (cb_rect.0, cb_rect.2.max(0.0), unbounded.0),
        (sx, scrollport.2.max(0.0)),
        cb_rtl,
        vp,
    );
    let dy = super::sticky::resolve_sticky_axis(
        (node_style.top, node_style.bottom),
        (in_flow.1, box_size.1.max(0.0)),
        (cb_rect.1, cb_rect.3.max(0.0), unbounded.1),
        (sy, scrollport.3.max(0.0)),
        false,
        vp,
    );
    (finite_or_zero(dx), finite_or_zero(dy))
}

/// Resolve the 2D visual translation `(tx, ty)` induced by CSS `transform` / `transform_ops`.
///
/// Handles `translate(-50%, -50%)`, `translateX`, `translateY`, and composed affine matrices.
#[must_use]
pub fn resolve_transform_translation(style: &ComputedStyle, box_w: f32, box_h: f32) -> (f32, f32) {
    if !style.transform_ops.is_empty() {
        let m = compose_affine(
            &style.transform_ops,
            f64::from(box_w.max(0.0)),
            f64::from(box_h.max(0.0)),
            style.transform_origin,
        );
        return (finite_or_zero(m[4] as f32), finite_or_zero(m[5] as f32));
    }
    let (tx, ty) = style.transform.translation(box_w.max(0.0), box_h.max(0.0));
    (finite_or_zero(tx), finite_or_zero(ty))
}

/// Compute visual bounds for a box with CSS `transform` applied (used by `getBoundingClientRect`).
#[cfg(test)]
#[must_use]
pub fn transformed_visual_bounds(bounds: Rect, style: &ComputedStyle) -> Rect {
    if !style.transform_ops.is_empty() {
        let m = compose_affine(
            &style.transform_ops,
            f64::from(bounds.width.max(0.0)),
            f64::from(bounds.height.max(0.0)),
            style.transform_origin,
        );
        let w = f64::from(bounds.width.max(0.0));
        let h = f64::from(bounds.height.max(0.0));
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (cx, cy) in corners {
            let px = m[0] * cx + m[2] * cy + m[4];
            let py = m[1] * cx + m[3] * cy + m[5];
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        return Rect {
            x: finite_or_zero(bounds.x + min_x as f32),
            y: finite_or_zero(bounds.y + min_y as f32),
            width: finite_or_zero((max_x - min_x).max(0.0) as f32),
            height: finite_or_zero((max_y - min_y).max(0.0) as f32),
        };
    }
    let (tx, ty) = style
        .transform
        .translation(bounds.width.max(0.0), bounds.height.max(0.0));
    let sx = if style.transform.scale_x.is_finite() {
        style.transform.scale_x.abs()
    } else {
        1.0
    };
    let sy = if style.transform.scale_y.is_finite() {
        style.transform.scale_y.abs()
    } else {
        1.0
    };
    Rect {
        x: finite_or_zero(bounds.x + tx),
        y: finite_or_zero(bounds.y + ty),
        width: finite_or_zero(bounds.width * sx),
        height: finite_or_zero(bounds.height * sy),
    }
}

/// Lay out a deferred `position: absolute` or `position: fixed` box against its containing block
/// using CSS 2.1 §10.3.7 (horizontal) and §10.6.4 (vertical) constraint equations.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_out_of_flow_box(
    tree: &BoxTree,
    entry: OutOfFlowEntry,
    cb_origin_x: f32,
    cb_origin_y: f32,
    cb_w: f32,
    cb_h: f32,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> PlacedChild {
    let default_style = ComputedStyle::default();
    let Some(node) = tree.get(entry.box_id) else {
        return PlacedChild {
            box_id: entry.box_id,
            x: 0.0,
            y: 0.0,
            fragment: Arc::new(Fragment::default()),
        };
    };
    let style = tree.node_style(node, styles, &default_style);
    let cb_space = ConstraintSpace {
        available_width: AvailableSize::Definite(cb_w.max(0.0)),
        available_height: AvailableSize::Definite(cb_h.max(0.0)),
        pct_base_width: Some(cb_w.max(0.0)),
        pct_base_height: Some(cb_h.max(0.0)),
        sizing_mode: SizingMode::FitContent,
        viewport: space.viewport,
    };
    let edges = resolve_edges(style, cb_space);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;

    let left = resolve_inset_opt(style.left, cb_w, vp_w, vp_h);
    let right = resolve_inset_opt(style.right, cb_w, vp_w, vp_h);
    let top = resolve_inset_opt(style.top, cb_h, vp_w, vp_h);
    let bottom = resolve_inset_opt(style.bottom, cb_h, vp_w, vp_h);

    let cb_style =
        find_abs_containing_block_style(tree, entry.box_id, entry.position, styles, &default_style);
    let align_x = abspos_axis_alignment(style, cb_style, true);
    let align_y = abspos_axis_alignment(style, cb_style, false);
    let is_replaced =
        node.kind == BoxKind::Replaced || node.formatting_context == FormattingContext::Replaced;
    let stretch_x = should_stretch_axis(align_x, is_replaced);
    let stretch_y = should_stretch_axis(align_y, is_replaced);

    let known_size = abspos_stretch_known_size(
        style, edges, cb_w, cb_h, left, right, top, bottom, stretch_x, stretch_y,
    );

    let mut layout_space = build_abspos_layout_space(cb_space, style.stretch_size_flags, cb_w, cb_h, cb_origin_x, cb_origin_y, entry, left, right, top, bottom);
    super::grid_abspos::apply_replaced_imcb_space(&mut layout_space, style, is_replaced, (cb_w, cb_h), (left, right, top, bottom));

    let mut local_floats = FloatSpace::new();
    let frag = super::block_fc::layout_block_box_with_known_size(
        tree,
        entry.box_id,
        styles,
        layout_space,
        &mut local_floats,
        fonts,
        known_size,
        false,
        parent_oof,
        None,
        memo,
    );

    let is_flex_cb = cb_style.display == crate::css::Display::Flex
        || cb_style.display_computed.as_deref() == Some("inline-flex");
    let (ax, ay) = (
        resolve_axis_align(align_x, cb_style, style, true)
            .map(|(p, _)| (p, align_x.safe, abspos_axis_reversed(cb_style, true))),
        resolve_axis_align(align_y, cb_style, style, false)
            .map(|(p, _)| (p, align_y.safe, abspos_axis_reversed(cb_style, false))),
    );
    let x = solve_axis_position(
        cb_origin_x,
        cb_w,
        frag.width,
        left,
        right,
        edges.margin[3],
        edges.margin[1],
        style.margin_auto.left,
        style.margin_auto.right,
        entry.static_x,
        ax,
        !is_flex_cb,
    );
    let y = solve_axis_position(
        cb_origin_y,
        cb_h,
        frag.height,
        top,
        bottom,
        edges.margin[0],
        edges.margin[2],
        style.margin_auto.top,
        style.margin_auto.bottom,
        entry.static_y,
        ay,
        !is_flex_cb,
    );

    PlacedChild {
        box_id: entry.box_id,
        x,
        y,
        fragment: Arc::new(frag),
    }
}

fn find_abs_containing_block_style<'a>(
    tree: &'a BoxTree,
    box_id: BoxId,
    position: Position,
    styles: &'a StyleMap,
    default_style: &'a ComputedStyle,
) -> &'a ComputedStyle {
    let mut cur = tree.get(box_id).and_then(|n| n.parent);
    while let Some(pid) = cur {
        let Some(pnode) = tree.get(pid) else {
            break;
        };
        let pstyle = tree.node_style(pnode, styles, default_style);
        let is_cb = if position == Position::Fixed {
            is_fixed_containing_block(pstyle)
        } else {
            is_abs_containing_block(pstyle)
        };
        if is_cb {
            return pstyle;
        }
        cur = pnode.parent;
    }
    default_style
}

fn abspos_axis_alignment(style: &ComputedStyle, cb_style: &ComputedStyle, is_x: bool) -> Alignment {
    let is_block_axis = cb_style.writing_mode.is_vertical() == is_x;
    if is_block_axis {
        style.align_self
    } else {
        style.justify_self
    }
}

fn abspos_axis_reversed(style: &ComputedStyle, is_x: bool) -> bool {
    let wm = style.writing_mode;
    let is_rtl = style.direction == Some(TextDirection::Rtl);
    if is_x {
        if wm.is_vertical() {
            wm.is_block_rtl()
        } else {
            is_rtl
        }
    } else if wm.is_vertical() {
        wm.is_inline_reversed() != is_rtl
    } else {
        false
    }
}

fn should_stretch_axis(alignment: Alignment, is_replaced: bool) -> bool {
    if is_replaced {
        return alignment.keyword == AlignKeyword::Stretch;
    }
    matches!(
        alignment.keyword,
        AlignKeyword::Auto | AlignKeyword::Normal | AlignKeyword::Stretch
    )
}

#[allow(clippy::too_many_arguments)]
fn abspos_stretch_known_size(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    cb_w: f32,
    cb_h: f32,
    left: Option<f32>,
    right: Option<f32>,
    top: Option<f32>,
    bottom: Option<f32>,
    stretch_x: bool,
    stretch_y: bool,
) -> Option<(Option<f32>, Option<f32>)> {
    let known_w = match (left, right) {
        (Some(l), Some(r)) if style.width == Length::Auto && stretch_x => {
            Some((cb_w - l - r - edges.margin[3] - edges.margin[1]).max(0.0))
        }
        _ => None,
    };
    let known_h = match (top, bottom) {
        (Some(t), Some(b)) if style.height == Length::Auto && stretch_y => {
            Some((cb_h - t - b - edges.margin[0] - edges.margin[2]).max(0.0))
        }
        _ => None,
    };
    (known_w.is_some() || known_h.is_some()).then_some((known_w, known_h))
}

#[allow(clippy::too_many_arguments)]
fn build_abspos_layout_space(
    cb_space: ConstraintSpace,
    flags: u8,
    cb_w: f32,
    cb_h: f32,
    cb_origin_x: f32,
    cb_origin_y: f32,
    entry: OutOfFlowEntry,
    left: Option<f32>,
    right: Option<f32>,
    top: Option<f32>,
    bottom: Option<f32>,
) -> ConstraintSpace {
    if flags == 0 {
        return cb_space;
    }
    let stretch_w = abspos_stretch_axis_base(
        cb_w,
        cb_origin_x,
        entry.static_x,
        left,
        right,
        flags,
        (1 << 0) | (1 << 1),
    );
    let stretch_h = abspos_stretch_axis_base(
        cb_h,
        cb_origin_y,
        entry.static_y,
        top,
        bottom,
        flags,
        (1 << 2) | (1 << 3),
    );
    ConstraintSpace {
        available_width: AvailableSize::Definite(stretch_w),
        available_height: AvailableSize::Definite(stretch_h),
        pct_base_width: Some(stretch_w),
        pct_base_height: Some(stretch_h),
        ..cb_space
    }
}

fn abspos_stretch_axis_base(
    cb_size: f32,
    cb_origin: f32,
    static_pos: f32,
    start: Option<f32>,
    end: Option<f32>,
    flags: u8,
    mask: u8,
) -> f32 {
    if start.is_none() && end.is_none() && (flags & mask) != 0 {
        (cb_size - (static_pos - cb_origin).max(0.0)).max(0.0)
    } else {
        cb_size.max(0.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn align_in_span(
    cb_origin: f32,
    cb_size: f32,
    origin: f32,
    span: f32,
    size: f32,
    m0: f32,
    m1: f32,
    phys: PhysicalAlign,
    overflow_safe: Option<bool>,
    cb_rev: bool,
) -> f32 {
    let free = span - m0 - m1 - size;
    if overflow_safe == Some(true) && free < 0.0 {
        return origin + m0;
    }
    let off = match phys {
        PhysicalAlign::Start => 0.0,
        PhysicalAlign::Center => free * 0.5,
        PhysicalAlign::End => free,
    };
    let mut m_pos = origin + off;
    if overflow_safe.is_none() {
        let total = m0 + size + m1;
        let limit_start = cb_origin.min(origin);
        let limit_end = (cb_origin + cb_size).max(origin + span);
        if !cb_rev {
            if m_pos + total > limit_end {
                m_pos = limit_end - total;
            }
            if m_pos < limit_start {
                m_pos = limit_start;
            }
        } else {
            if m_pos < limit_start {
                m_pos = limit_start;
            }
            if m_pos + total > limit_end {
                m_pos = limit_end - total;
            }
        }
    }
    m_pos + m0
}

/// Solve one axis of the CSS 2.1 §10.3.7 / §10.6.4 and CSS Box Alignment §4.2/§5.2 equation.
#[allow(clippy::too_many_arguments)]
fn solve_axis_position(
    cb_origin: f32,
    cb_size: f32,
    border_box_size: f32,
    start: Option<f32>,
    end: Option<f32>,
    margin_start: f32,
    margin_end: f32,
    auto_start: bool,
    auto_end: bool,
    static_pos: f32,
    align: Option<(PhysicalAlign, Option<bool>, bool)>,
    align_static: bool,
) -> f32 {
    match (start, end) {
        (Some(s), Some(e)) => {
            if auto_start && auto_end {
                let remaining = (cb_size - s - e - border_box_size).max(0.0);
                cb_origin + s + remaining * 0.5
            } else if auto_start {
                cb_origin + cb_size - e - margin_end - border_box_size
            } else if auto_end {
                cb_origin + s + margin_start
            } else if let Some((phys, overflow_safe, cb_rev)) = align {
                align_in_span(
                    cb_origin,
                    cb_size,
                    cb_origin + s,
                    cb_size - s - e,
                    border_box_size,
                    margin_start,
                    margin_end,
                    phys,
                    overflow_safe,
                    cb_rev,
                )
            } else {
                cb_origin + s + margin_start
            }
        }
        (Some(s), None) => cb_origin + s + margin_start,
        (None, Some(e)) => cb_origin + cb_size - e - margin_end - border_box_size,
        (None, None) if align_static && !auto_start && !auto_end => match align {
            Some((phys, overflow_safe, cb_rev)) => align_in_span(
                cb_origin,
                cb_size,
                cb_origin,
                cb_size,
                border_box_size,
                margin_start,
                margin_end,
                phys,
                overflow_safe,
                cb_rev,
            ),
            None => static_pos + margin_start,
        },
        (None, None) => static_pos + margin_start,
    }
}

/// Resolve an inset (`top`/`right`/`bottom`/`left`) against `cb_base`, returning `None` for `auto`.
fn resolve_inset_opt(len: Length, cb_base: f32, vp_w: f32, vp_h: f32) -> Option<f32> {
    match len {
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => None,
        other => other
            .resolve_with_viewport(cb_base, vp_w, vp_h)
            .filter(|v| v.is_finite()),
    }
}

/// Return `true` when `style` establishes a fixed-positioning containing block.
#[must_use]
pub(super) fn is_fixed_containing_block(style: &ComputedStyle) -> bool {
    style.has_transform
        || !style.transform_ops.is_empty()
        || !style.transform.is_identity()
        || style.perspective.is_some()
        || style.has_filter
        || !style.filters.is_empty()
        || !style.backdrop_filters.is_empty()
        || style.contain_paint
}

/// Return `true` when any DOM ancestor of `dom_slot` establishes a fixed-positioning containing block.
#[must_use]
pub(super) fn has_fixed_cb_dom_ancestor(dom: &crate::dom::SlabDom, dom_slot: Option<u32>, styles: &StyleMap) -> bool {
    let mut cur = dom_slot.and_then(|s| dom.get(s)).map_or(crate::dom::NO_NODE, |n| n.parent);
    for _ in 0..256 {
        if cur == crate::dom::NO_NODE { break; }
        if styles.get(&cur).is_some_and(is_fixed_containing_block) { return true; }
        let Some(node) = dom.get(cur) else { break; };
        cur = node.parent;
    }
    false
}

/// Return `true` when `style` establishes an absolute-positioning containing block.
#[must_use]
pub(super) fn is_abs_containing_block(style: &ComputedStyle) -> bool {
    style.position != Position::Static || is_fixed_containing_block(style)
}

/// Compute the static position `(static_x, static_y)` in border-box coordinates for a direct
/// out-of-flow child of a flex or grid container (CSS Flexbox §4.1 / CSS Grid §9.1).
pub(super) fn resolve_flex_grid_oof_static_pos(
    container_style: &ComputedStyle,
    child_style: &ComputedStyle,
    is_grid: bool,
    border_box_w: f32,
    border_box_h: f32,
    edges: BoxEdgesResolved,
) -> (f32, f32) {
    let content_x0 = edges.border[3] + edges.padding[3];
    let content_y0 = edges.border[0] + edges.padding[0];
    let content_w = (border_box_w - edges.h_bp()).max(0.0);
    let content_h = (border_box_h - edges.v_bp()).max(0.0);

    let justify = container_style.justify_content.keyword;
    let cross = if child_style.align_self.keyword != AlignKeyword::Auto {
        child_style.align_self.keyword
    } else {
        container_style.align_items.keyword
    };

    if is_grid {
        let (pad_x0, pad_y0, pad_w, pad_h) = padding_box_rect(border_box_w, border_box_h, edges);
        let j = if child_style.justify_self.keyword != AlignKeyword::Auto {
            child_style.justify_self.keyword
        } else {
            container_style.justify_items.keyword
        };
        return (
            pad_x0 + align_static_offset(j, pad_w, false),
            pad_y0 + align_static_offset(cross, pad_h, false),
        );
    }

    match container_style.flex_direction {
        FlexDirection::Row => (
            content_x0 + align_static_offset(justify, content_w, false),
            content_y0 + align_static_offset(cross, content_h, false),
        ),
        FlexDirection::RowReverse => (
            content_x0 + align_static_offset(justify, content_w, true),
            content_y0 + align_static_offset(cross, content_h, false),
        ),
        FlexDirection::Column => (
            content_x0 + align_static_offset(cross, content_w, false),
            content_y0 + align_static_offset(justify, content_h, false),
        ),
        FlexDirection::ColumnReverse => (
            content_x0 + align_static_offset(cross, content_w, false),
            content_y0 + align_static_offset(justify, content_h, true),
        ),
    }
}

fn align_static_offset(kw: AlignKeyword, content_size: f32, reverse_flex: bool) -> f32 {
    match kw {
        AlignKeyword::Normal | AlignKeyword::FlexStart => {
            if reverse_flex {
                content_size
            } else {
                0.0
            }
        }
        AlignKeyword::FlexEnd => {
            if reverse_flex {
                0.0
            } else {
                content_size
            }
        }
        AlignKeyword::End | AlignKeyword::Right | AlignKeyword::SelfEnd => content_size,
        AlignKeyword::Center => content_size * 0.5,
        _ => 0.0,
    }
}

/// Shift `entry`'s recorded static position by `(dx, dy)` when propagating up to an ancestor.
pub(super) fn shift_oof_entries(entries: &mut [OutOfFlowEntry], dx: f32, dy: f32) {
    for entry in entries {
        if entry.position == Position::Absolute {
            entry.static_x += dx;
            entry.static_y += dy;
        }
    }
}

/// Helper converting resolved `BoxEdgesResolved` into padding-box `(x, y, w, h)` relative to border box.
pub(super) fn padding_box_rect(
    border_box_w: f32,
    border_box_h: f32,
    edges: BoxEdgesResolved,
) -> (f32, f32, f32, f32) {
    let x = edges.border[3];
    let y = edges.border[0];
    let w = (border_box_w - edges.border[3] - edges.border[1]).max(0.0);
    let h = (border_box_h - edges.border[0] - edges.border[2]).max(0.0);
    (x, y, w, h)
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Lay out a floated child box, apply relative offset, shift its OOF entries, and record it.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_and_record_float(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    side: FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    content_x0: f32,
    content_y0: f32,
    flow_y: f32,
    is_rtl: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    child_space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
    placed: &mut Vec<PlacedChild>,
) {
    let mut float_oof = Vec::new();
    let mut float_child = super::float_place::place_float_child(
        tree,
        cid,
        cstyle,
        cedges,
        side,
        content_w,
        explicit_h,
        content_x0,
        content_y0,
        flow_y,
        is_rtl,
        styles,
        space,
        floats,
        fonts,
        &mut float_oof,
        memo,
    );
    apply_relative_offset(&mut float_child, cstyle, child_space);
    shift_oof_entries(&mut float_oof, float_child.x, float_child.y);
    deferred_oof.extend(float_oof);
    placed.push(float_child);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::Viewport;
    use crate::layout::box_tree::{
        ConstraintSpace, FormattingContext, build_box_tree, fragment_to_layout_tree,
        layout_box_tree,
    };

    fn layout_html(html: &str) -> (crate::dom::SlabDom, crate::layout::LayoutTree) {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let box_tree = build_box_tree(&dom, &styles);
        let viewport = Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let placed =
            layout_box_tree(&box_tree, &styles, ConstraintSpace::from_viewport(viewport)).unwrap();
        let layout = fragment_to_layout_tree(&box_tree, &placed, &dom, &styles, viewport);
        (dom, layout)
    }

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| s.slot_index)
            .unwrap()
    }

    #[test]
    fn flex_direct_oof_static_position_respects_direction_alignment_and_padding() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="row" style="position:relative;display:flex;justify-content:center;align-items:center;padding:10px;border:2px solid black;width:100px;height:60px;box-sizing:content-box">
                <span id="row_abs" style="position:absolute;width:1px;height:1px"></span>
            </div>
            <div id="rowrev" style="position:relative;display:flex;flex-direction:row-reverse;justify-content:flex-start;align-items:flex-end;width:100px;height:40px">
                <span id="rowrev_abs" style="position:absolute;width:1px;height:1px"></span>
            </div>
            <div id="col" style="position:relative;display:flex;flex-direction:column;justify-content:flex-end;align-items:center;width:80px;height:50px">
                <span id="col_abs" style="position:absolute;width:1px;height:1px;align-self:flex-start"></span>
            </div>
            <div id="colrev" style="position:relative;display:flex;flex-direction:column-reverse;justify-content:flex-start;align-items:flex-end;width:80px;height:50px">
                <span id="colrev_abs" style="position:absolute;width:1px;height:1px"></span>
            </div>
        </body></html>"#;
        let (dom, layout) = layout_html(html);

        let row = layout.get(slot_by_id(&dom, "row")).unwrap();
        let row_abs = layout.get(slot_by_id(&dom, "row_abs")).unwrap();
        assert!((row_abs.bounds.x - (row.bounds.x + 12.0 + (100.0 - 1.0) * 0.5)).abs() < 0.25);
        assert!((row_abs.bounds.y - (row.bounds.y + 12.0 + (60.0 - 1.0) * 0.5)).abs() < 0.25);

        let rowrev = layout.get(slot_by_id(&dom, "rowrev")).unwrap();
        let rowrev_abs = layout.get(slot_by_id(&dom, "rowrev_abs")).unwrap();
        assert!((rowrev_abs.bounds.x - (rowrev.bounds.x + (100.0 - 1.0))).abs() < 0.25);
        assert!((rowrev_abs.bounds.y - (rowrev.bounds.y + (40.0 - 1.0))).abs() < 0.25);

        let col = layout.get(slot_by_id(&dom, "col")).unwrap();
        let col_abs = layout.get(slot_by_id(&dom, "col_abs")).unwrap();
        assert!((col_abs.bounds.x - col.bounds.x).abs() < 0.25);
        assert!((col_abs.bounds.y - (col.bounds.y + (50.0 - 1.0))).abs() < 0.25);

        let colrev = layout.get(slot_by_id(&dom, "colrev")).unwrap();
        let colrev_abs = layout.get(slot_by_id(&dom, "colrev_abs")).unwrap();
        assert!((colrev_abs.bounds.x - (colrev.bounds.x + (80.0 - 1.0))).abs() < 0.25);
        assert!((colrev_abs.bounds.y - (colrev.bounds.y + (50.0 - 1.0))).abs() < 0.25);
    }

    #[test]
    fn grid_direct_oof_static_position_respects_alignment() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="grid" style="position:relative;display:grid;justify-content:end;align-items:center;padding:5px;width:120px;height:80px;box-sizing:content-box">
                <span id="abs" style="position:absolute;width:1px;height:1px"></span>
            </div>
        </body></html>"#;
        let (dom, layout) = layout_html(html);
        let grid = layout.get(slot_by_id(&dom, "grid")).unwrap();
        let abs = layout.get(slot_by_id(&dom, "abs")).unwrap();
        // CSS Grid §9.1: auto-placed abspos uses the padding box (130x90) and aligns with
        // justify-self/justify-items (default start, ignoring justify-content) and align-items.
        assert!((abs.bounds.x - grid.bounds.x).abs() < 0.25);
        assert!((abs.bounds.y - (grid.bounds.y + (90.0 - 1.0) * 0.5)).abs() < 0.25);
    }

    #[test]
    fn button_with_children_preserves_oof_and_flex_display_uses_flex_fc() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <button id="rel_btn" style="position:relative;padding:6px;border:0;width:80px;height:40px">
                <span id="btn_abs" style="position:absolute;width:1px;height:1px">sr</span>
            </button>
            <div id="outer" style="position:relative;padding:10px">
                <button id="stat_btn" style="padding:4px;border:0">
                    <span id="stat_abs" style="position:absolute;width:1px;height:1px">sr</span>
                </button>
            </div>
            <button id="flex_btn" style="display:flex;justify-content:center;align-items:center;width:100px;height:50px;padding:0;border:0">
                <span id="flex_abs" style="position:absolute;width:1px;height:1px">sr</span>
            </button>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let box_tree = build_box_tree(&dom, &styles);

        let flex_btn_slot = slot_by_id(&dom, "flex_btn");
        let flex_node = (0..box_tree.len() as u32)
            .filter_map(|i| box_tree.get(crate::layout::box_tree::BoxId(i)))
            .find(|n| n.dom_slot == Some(flex_btn_slot))
            .unwrap();
        assert_eq!(flex_node.formatting_context, FormattingContext::Flex);

        let viewport = Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let placed =
            layout_box_tree(&box_tree, &styles, ConstraintSpace::from_viewport(viewport)).unwrap();
        let layout = fragment_to_layout_tree(&box_tree, &placed, &dom, &styles, viewport);

        assert!(layout.get(slot_by_id(&dom, "btn_abs")).is_some());
        assert!(layout.get(slot_by_id(&dom, "stat_abs")).is_some());
        let flex_btn = layout.get(flex_btn_slot).unwrap();
        let flex_abs = layout.get(slot_by_id(&dom, "flex_abs")).unwrap();
        assert!((flex_abs.bounds.x - (flex_btn.bounds.x + (100.0 - 1.0) * 0.5)).abs() < 0.25);
        assert!((flex_abs.bounds.y - (flex_btn.bounds.y + (50.0 - 1.0) * 0.5)).abs() < 0.25);
    }

    #[test]
    fn inline_oof_static_position_tracks_cursor_and_line() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="c" style="position:relative;padding:8px;width:400px;font-size:16px">
                <span id="lead" style="display:inline-block;width:60px;height:16px"></span><span id="abs1" style="position:absolute;width:1px;height:1px"></span>
            </div>
        </body></html>"#;
        let (dom, layout) = layout_html(html);
        let c = layout.get(slot_by_id(&dom, "c")).unwrap();
        let lead = layout.get(slot_by_id(&dom, "lead")).unwrap();
        let abs1 = layout.get(slot_by_id(&dom, "abs1")).unwrap();
        assert!((abs1.bounds.x - (lead.bounds.x + lead.bounds.width)).abs() < 0.5);
        assert!((abs1.bounds.y - (c.bounds.y + 8.0)).abs() < 0.5);
    }

    fn style_with_wm(wm: &str, dir: &str) -> ComputedStyle {
        let html = format!(r#"<div id="t" style="writing-mode:{wm};direction:{dir}"></div>"#);
        let dom = crate::dom::parse_html_chunked(&html);
        let styles = crate::css::compute_styles(&dom);
        let slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("t"))
            .expect("target slot");
        styles.get(&slot).cloned().expect("target style")
    }

    #[test]
    fn abspos_align_self_htb_ltr_cb_with_vrl_child() {
        let cb = style_with_wm("horizontal-tb", "ltr");
        let child_ltr = style_with_wm("vertical-rl", "ltr");
        let child_rtl = style_with_wm("vertical-rl", "rtl");

        let solve = |self_style: &ComputedStyle, kw: AlignKeyword| {
            let align = Alignment::new(kw);
            assert!(!should_stretch_axis(align, false));
            let resolved = resolve_axis_align(align, &cb, self_style, false)
                .map(|(p, _)| (p, align.safe, abspos_axis_reversed(&cb, false)));
            solve_axis_position(
                0.0,
                40.0,
                20.0,
                Some(0.0),
                Some(0.0),
                0.0,
                0.0,
                false,
                false,
                0.0,
                resolved,
                true,
            )
        };

        assert_eq!(solve(&child_ltr, AlignKeyword::Start), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Center), 10.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::End), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Baseline), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::LastBaseline), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfStart), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfEnd), 20.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfStart), 20.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfEnd), 0.0);
        assert!(should_stretch_axis(
            Alignment::new(AlignKeyword::Stretch),
            false
        ));
    }

    #[test]
    fn abspos_align_self_vrl_ltr_cb_with_vlr_child() {
        let cb = style_with_wm("vertical-rl", "ltr");
        let child_ltr = style_with_wm("vertical-lr", "ltr");
        let child_rtl = style_with_wm("vertical-lr", "rtl");

        let solve = |self_style: &ComputedStyle, kw: AlignKeyword| {
            let mut s = self_style.clone();
            s.align_self = Alignment::new(kw);
            let align = abspos_axis_alignment(&s, &cb, true);
            let resolved = resolve_axis_align(align, &cb, &s, true)
                .map(|(p, _)| (p, align.safe, abspos_axis_reversed(&cb, true)));
            solve_axis_position(
                0.0,
                40.0,
                20.0,
                Some(0.0),
                Some(0.0),
                0.0,
                0.0,
                false,
                false,
                0.0,
                resolved,
                true,
            )
        };

        assert_eq!(solve(&child_ltr, AlignKeyword::Start), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Center), 10.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::End), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Baseline), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::LastBaseline), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfStart), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfEnd), 20.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfStart), 0.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfEnd), 20.0);
    }

    #[test]
    fn abspos_justify_self_vrl_ltr_cb_with_vrl_child() {
        let cb = style_with_wm("vertical-rl", "ltr");
        let child_ltr = style_with_wm("vertical-rl", "ltr");
        let child_rtl = style_with_wm("vertical-rl", "rtl");

        let solve = |self_style: &ComputedStyle, kw: AlignKeyword| {
            let mut s = self_style.clone();
            s.justify_self = Alignment::new(kw);
            let align = abspos_axis_alignment(&s, &cb, false);
            let resolved = resolve_axis_align(align, &cb, &s, false)
                .map(|(p, _)| (p, align.safe, abspos_axis_reversed(&cb, false)));
            solve_axis_position(
                0.0,
                40.0,
                20.0,
                Some(0.0),
                Some(0.0),
                0.0,
                0.0,
                false,
                false,
                0.0,
                resolved,
                true,
            )
        };

        assert_eq!(solve(&child_ltr, AlignKeyword::Start), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Center), 10.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::End), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Baseline), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::LastBaseline), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfStart), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::SelfEnd), 20.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Left), 0.0);
        assert_eq!(solve(&child_ltr, AlignKeyword::Right), 20.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfStart), 20.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::SelfEnd), 0.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::Left), 0.0);
        assert_eq!(solve(&child_rtl, AlignKeyword::Right), 20.0);
    }

    #[test]
    fn abspos_default_overflow_clamps_to_imcb_union_cb() {
        let solve = |s: f32, e: f32, size: f32, cb_rev: bool| {
            solve_axis_position(
                0.0,
                100.0,
                size,
                Some(s),
                Some(e),
                0.0,
                0.0,
                false,
                false,
                0.0,
                Some((PhysicalAlign::Center, None, cb_rev)),
                true,
            )
        };
        // Normal axis (e.g. htb-ltr block axis, vrl-ltr inline axis).
        assert_eq!(solve(20.0, 10.0, 20.0, false), 45.0);
        assert_eq!(solve(20.0, 10.0, 80.0, false), 15.0);
        assert_eq!(solve(20.0, 10.0, 95.0, false), 5.0);
        assert_eq!(solve(20.0, 10.0, 120.0, false), 0.0);
        assert_eq!(solve(-20.0, -10.0, 20.0, false), 35.0);
        assert_eq!(solve(-20.0, -10.0, 120.0, false), -15.0);
        assert_eq!(solve(-20.0, -10.0, 160.0, false), -20.0);
        // Reversed axis (e.g. htb-rtl inline axis, vrl-ltr block axis).
        assert_eq!(solve(10.0, 20.0, 95.0, true), 0.0);
        assert_eq!(solve(10.0, 20.0, 120.0, true), -20.0);
        assert_eq!(solve(-10.0, -20.0, 160.0, true), -40.0);
    }

    #[test]
    fn abspos_replaced_canvas_respects_stretch_vs_start() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="position:relative;width:60px;height:60px;border:4px solid black">
                <canvas id="c_ss" width="10" height="10" style="position:absolute;inset:5px 10px 5px 10px;justify-self:start;align-self:start"></canvas>
                <canvas id="c_xs" width="10" height="10" style="position:absolute;inset:5px 10px 5px 10px;justify-self:stretch;align-self:start"></canvas>
                <canvas id="c_sx" width="10" height="10" style="position:absolute;inset:5px 10px 5px 10px;justify-self:start;align-self:stretch"></canvas>
                <canvas id="c_xx" width="10" height="10" style="position:absolute;inset:5px 10px 5px 10px;justify-self:stretch;align-self:stretch"></canvas>
            </div>
        </body></html>"#;
        let (dom, layout) = layout_html(html);
        for (id, ew, eh) in [
            ("c_ss", 10.0, 10.0),
            ("c_xs", 40.0, 40.0),
            ("c_sx", 50.0, 50.0),
            ("c_xx", 40.0, 50.0),
        ] {
            let b = layout.get(slot_by_id(&dom, id)).unwrap().bounds;
            assert!(
                (b.width - ew).abs() < 0.25 && (b.height - eh).abs() < 0.25,
                "{id}: got ({}, {}), expected ({ew}, {eh})",
                b.width,
                b.height
            );
        }
    }

    #[test]
    fn abspos_replaced_svg_viewbox_uses_imcb_when_insets_definite() {
        let svg = "data:image/svg+xml,%3Csvg viewBox='0 0 100 10' xmlns='http://www.w3.org/2000/svg'%3E%3Crect width='100%25' height='100%25'/%3E%3C/svg%3E";
        let html = format!(
            r#"<!doctype html><html><body style="margin:0">
            <div style="position:relative;width:400px;height:200px;border:1px solid black">
                <img id="s_plain" src="{svg}" style="position:absolute;padding:10px;bottom:0;right:0;left:100px;right:100px;border-width:3px 7px 9px 11px;border-style:solid;margin:1px 3px 7px 9px">
                <img id="s_fit" src="{svg}" style="position:absolute;padding:10px;bottom:0;right:0;left:100px;right:100px;max-width:fit-content;border-width:3px 7px 9px 11px;border-style:solid;margin:1px 3px 7px 9px">
                <img id="s_pct" src="{svg}" style="position:absolute;padding:10px;bottom:0;right:0;left:100px;right:100px;max-width:25%;border-width:3px 7px 9px 11px;border-style:solid;margin:1px 3px 7px 9px">
            </div>
        </body></html>"#
        );
        let (dom, layout) = layout_html(&html);
        for (id, ew, eh) in [
            ("s_plain", 188.0, 47.0),
            ("s_fit", 188.0, 47.0),
            ("s_pct", 138.0, 42.0),
        ] {
            let b = layout.get(slot_by_id(&dom, id)).unwrap().bounds;
            assert!(
                (b.width - ew).abs() < 0.25 && (b.height - eh).abs() < 0.25,
                "{id}: got ({}, {}), expected ({ew}, {eh})",
                b.width,
                b.height
            );
        }
    }
}
