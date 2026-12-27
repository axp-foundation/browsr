//! CSS Box Alignment Level 3 (`align-content` and `justify-self`) for block containers.

use crate::css::{
    AlignKeyword, Alignment, ComputedStyle, Display, FlexDirection, FlexWrap, Float, Length,
    LineHeight, Position, StyleMap,
};
use crate::dom::{NodeKind, SlabDom};
use crate::text_shaping::TextDirection;

use super::float_layout::{FloatChildRecord, translate_boxes};
use super::taffy_bridge::finite_or;
use super::taffy_extract::{resolve_length_px, vertical_block_width};
use super::taffy_style::{BoxInsets, content_to_style_px};
use super::tree::{LayoutBox, Viewport};

/// Return `true` when `style` is a block container (including `inline-block`).
pub(super) fn is_block_container(style: &ComputedStyle) -> bool {
    matches!(style.display, Display::Block | Display::FlowRoot)
        || style.display_computed.as_deref() == Some("inline-block")
}

/// Resolve the preferred `taffy::Dimension` on one physical axis for an abspos box with
/// both insets definite, respecting `justify-self`/`align-self` and replaced/aspect-ratio sizing.
pub(super) fn abspos_axis_dim(
    style: &ComputedStyle,
    parent_vertical: bool,
    horizontal: bool,
    has_natural: bool,
    fallback: taffy::Dimension,
) -> taffy::Dimension {
    let (start, end, size, intrinsic) = if horizontal {
        (
            style.left,
            style.right,
            style.width,
            style.intrinsic_size_for(0),
        )
    } else {
        (
            style.top,
            style.bottom,
            style.height,
            style.intrinsic_size_for(3),
        )
    };
    if start == Length::Auto
        || end == Length::Auto
        || size != Length::Auto
        || intrinsic != ComputedStyle::INTRINSIC_NONE
    {
        return fallback;
    }
    let kw = if horizontal == parent_vertical {
        style.align_self.keyword
    } else {
        style.justify_self.keyword
    };
    if matches!(
        kw,
        AlignKeyword::Auto | AlignKeyword::Normal | AlignKeyword::Stretch
    ) {
        return if has_natural && kw == AlignKeyword::Stretch {
            taffy::Dimension::auto()
        } else {
            fallback
        };
    }
    if has_natural {
        let (os, oe, osz) = if horizontal {
            (style.top, style.bottom, style.height)
        } else {
            (style.left, style.right, style.width)
        };
        let okw = if horizontal == parent_vertical {
            style.justify_self.keyword
        } else {
            style.align_self.keyword
        };
        return if okw == AlignKeyword::Stretch
            && os != Length::Auto
            && oe != Length::Auto
            && osz == Length::Auto
        {
            taffy::Dimension::auto()
        } else {
            fallback
        };
    }
    taffy::Dimension::fit_content()
}

/// Return `true` when `style` uses block-level `align-content` or `justify-self`
/// requiring full `taffy_bridge` layout.
pub(super) fn needs_block_alignment_taffy(style: &ComputedStyle) -> bool {
    let block_align_content = is_block_container(style)
        && !matches!(
            style.align_content.keyword,
            AlignKeyword::Normal | AlignKeyword::Auto
        );
    block_align_content || style.justify_self.keyword != AlignKeyword::Auto
}

/// Apply `justify-self` on direct in-flow block children, `justify-self`/`align-self`
/// on abspos children, and `align-content` on a block container's contents after
/// float/normal layout has placed children.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_block_alignment(
    pstyle: &ComputedStyle,
    pbox_idx: usize,
    px: f32,
    py: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    align_c: bool,
    has_js: bool,
) {
    let Some(pb) = boxes.get(pbox_idx).map(|b| b.bounds) else {
        return;
    };
    let [bt, br, bb, bl] = pstyle.border_sides.used_widths();
    let (pt, pl) = (pstyle.padding.top.max(0.0), pstyle.padding.left.max(0.0));
    let (pr, pb_pad) = (
        pstyle.padding.right.max(0.0),
        pstyle.padding.bottom.max(0.0),
    );
    let content_x = px + bl + pl;
    let content_y = py + bt + pt;
    let content_w = (pb.width - bl - br - pl - pr).max(0.0);
    let content_h = (pb.height - bt - bb - pt - pb_pad).max(0.0);
    let pad_x = px + bl;
    let pad_y = py + bt;
    let pad_w = (pb.width - bl - br).max(0.0);
    let pad_h = (pb.height - bt - bb).max(0.0);

    if pstyle.display == Display::Flex && pstyle.writing_mode.is_vertical() {
        apply_vert_flex_abspos_staticpos(
            pstyle, content_x, content_y, content_w, content_h, styles, recs, boxes,
        );
        return;
    }

    if has_js {
        apply_block_justify_self(
            pstyle, content_x, content_y, content_w, content_h, styles, recs, boxes,
        );
        apply_abspos_alignment(pstyle, pad_x, pad_y, pad_w, pad_h, styles, recs, boxes);
    }
    if align_c {
        apply_block_align_content(pstyle, content_y, content_h, styles, recs, boxes);
    }
}

/// Reposition `position: absolute` children with `auto` insets inside a vertical writing-mode
/// flex container using the container's true physical main and cross axes.
#[allow(clippy::too_many_arguments)]
fn apply_vert_flex_abspos_staticpos(
    pstyle: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    for rec in recs.iter().filter(|r| r.is_out_of_flow) {
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        if cs.position != Position::Absolute {
            continue;
        }
        let Some(fb) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        let (dx, dy) =
            vert_flex_abspos_delta(pstyle, cs, fb, content_x, content_y, content_w, content_h);
        if (dx.abs() > 1e-4 || dy.abs() > 1e-4)
            && let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx)
        {
            translate_boxes(slice, dx, dy);
        }
    }
}

fn vert_flex_abspos_delta(
    pstyle: &ComputedStyle,
    cs: &ComputedStyle,
    fb: super::tree::Rect,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
) -> (f32, f32) {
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
    let dir_rtl = pstyle.direction == Some(TextDirection::Rtl);
    let eff_align: Alignment = if cs.align_self.keyword == AlignKeyword::Auto {
        pstyle.align_items
    } else {
        cs.align_self
    };
    let (ml, mr) = (
        finite_or(cs.margin.left, 0.0),
        finite_or(cs.margin.right, 0.0),
    );
    let (mt, mb) = (
        finite_or(cs.margin.top, 0.0),
        finite_or(cs.margin.bottom, 0.0),
    );
    let (mut dx, mut dy) = (0.0_f32, 0.0_f32);
    if is_row {
        if cs.top == Length::Auto && cs.bottom == Length::Auto {
            let target_y = if dir_rtl ^ is_rev {
                content_y + content_h - fb.height - mb
            } else {
                content_y + mt
            };
            dy = target_y - fb.y;
        }
        if cs.left == Length::Auto && cs.right == Length::Auto {
            let mut free = content_w - (fb.width + ml + mr);
            if eff_align.safe == Some(true) {
                free = free.max(0.0);
            }
            let child_start_high = if cs.writing_mode.is_vertical() {
                cs.writing_mode.is_block_rtl()
            } else {
                cs.direction == Some(TextDirection::Rtl)
            };
            let offset = flex_cross_align_offset(
                eff_align.keyword,
                block_rtl ^ wrap_rev,
                child_start_high,
                free,
            );
            dx = (content_x + ml + offset) - fb.x;
        }
    } else {
        if cs.left == Length::Auto && cs.right == Length::Auto {
            let target_x = if block_rtl ^ is_rev {
                content_x + content_w - fb.width - mr
            } else {
                content_x + ml
            };
            dx = target_x - fb.x;
        }
        if cs.top == Length::Auto && cs.bottom == Length::Auto {
            let mut free = content_h - (fb.height + mt + mb);
            if eff_align.safe == Some(true) {
                free = free.max(0.0);
            }
            let child_start_high = if cs.writing_mode.is_vertical() {
                cs.direction == Some(TextDirection::Rtl)
            } else {
                cs.writing_mode.is_block_rtl()
            };
            let offset = flex_cross_align_offset(
                eff_align.keyword,
                dir_rtl ^ wrap_rev,
                child_start_high,
                free,
            );
            dy = (content_y + mt + offset) - fb.y;
        }
    }
    (dx, dy)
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

/// Apply vertical writing-mode or shrink-to-fit (`fit-content`) width overrides to `taffy_style`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_shrink_to_fit_width(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    vp: Viewport,
    taffy_style: &mut taffy::Style,
) {
    if taffy_style.size.width == taffy::Dimension::auto()
        && let Some(vw) = vertical_shrink_to_fit_width(dom, slot_idx, style, parent_display, vp)
    {
        taffy_style.size.width = taffy::Dimension::length(vw);
    }
    if super::taffy_tracks::is_shrink_to_fit_grid(style)
        || is_shrink_to_fit_orthogonal_container(dom, styles, slot_idx, style)
    {
        taffy_style.size.width = taffy::Dimension::fit_content();
    }
}

/// Return the shrink-to-fit physical width of a vertical writing-mode box (`width: auto`),
/// covering both out-of-flow boxes (delegated to `vertical_block_width`) and in-flow boxes.
pub(super) fn vertical_shrink_to_fit_width(
    dom: &SlabDom,
    slot_idx: u32,
    style: &ComputedStyle,
    parent_display: Option<Display>,
    vp: Viewport,
) -> Option<f32> {
    if style.is_size_contained() || style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE {
        return None;
    }
    if let Some(w) = vertical_block_width(dom, slot_idx, style, parent_display, vp) {
        return Some(w);
    }
    if !style.writing_mode.is_vertical()
        || style.width != Length::Auto
        || matches!(
            style.display,
            Display::Grid | Display::Flex | Display::Table | Display::TableRow | Display::TableCell
        )
        || matches!(parent_display, Some(Display::Grid | Display::Flex))
        || matches!(style.position, Position::Absolute | Position::Fixed)
    {
        return None;
    }
    let fp = finite_or(style.font_size, 16.0).max(1.0);
    let lh = match style.line_height {
        LineHeight::Normal => fp * 1.2,
        LineHeight::Number(n) => fp * finite_or(n, 1.2).max(0.0),
        LineHeight::Px(px) => finite_or(px, fp * 1.2).max(0.0),
        LineHeight::Percent(p) => fp * finite_or(p, 120.0).max(0.0) / 100.0,
    };
    let ah = match style.height {
        Length::Px(px) => finite_or(px, vp.height).max(0.0),
        Length::Percent(p) => finite_or(vp.height * p / 100.0, vp.height).max(0.0),
        other => other
            .resolve_viewport_px(vp.width, vp.height)
            .unwrap_or(vp.height),
    };
    let (mut st, mut chars) = (vec![slot_idx], 0usize);
    while let Some(id) = st.pop() {
        let Some(node) = dom.get(id) else { continue };
        match &node.kind {
            NodeKind::Text(t) => chars += t.trim().chars().count(),
            _ => st.extend(node.children.iter().rev().copied()),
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

/// Return `true` when `style` is a shrink-to-fit `inline-block` or `float` container with
/// `width: auto` that wraps a vertical writing-mode descendant.
pub(super) fn is_shrink_to_fit_orthogonal_container(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    style: &ComputedStyle,
) -> bool {
    let is_stf =
        style.float != Float::None || style.display_computed.as_deref() == Some("inline-block");
    if !is_stf
        || style.width != Length::Auto
        || style.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
    {
        return false;
    }
    let mut stack = vec![slot_idx];
    while let Some(id) = stack.pop() {
        let Some(slot) = dom.get(id) else { continue };
        for &child in &slot.children {
            let Some(cs) = styles.get(&child) else {
                continue;
            };
            if cs.writing_mode.is_vertical() {
                return true;
            }
            if cs.display_computed.as_deref() == Some("inline-block") {
                stack.push(child);
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn apply_abspos_alignment(
    pstyle: &ComputedStyle,
    pad_x: f32,
    pad_y: f32,
    pad_w: f32,
    pad_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    let cb_vert = pstyle.writing_mode.is_vertical();
    for rec in recs.iter().filter(|r| r.is_out_of_flow) {
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        if !matches!(cs.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        // Align along CB inline axis (`justify-self`).
        align_abspos_axis(
            pstyle, cs, styles, true, cb_vert, pad_x, pad_y, pad_w, pad_h, rec, boxes,
        );
        // Align along CB block axis (`align-self`).
        align_abspos_axis(
            pstyle, cs, styles, false, cb_vert, pad_x, pad_y, pad_w, pad_h, rec, boxes,
        );
    }
}

/// Move `target` so that a box of size `outer` stays in the bounds. The strong edge wins when the
/// box does not fit.
fn clamp_abspos_overflow(
    mut target: f32,
    outer: f32,
    bound_start: f32,
    bound_end: f32,
    end_is_strong: bool,
) -> f32 {
    if end_is_strong {
        if target < bound_start {
            target = bound_start;
        }
        if target + outer > bound_end {
            target = bound_end - outer;
        }
    } else {
        if target + outer > bound_end {
            target = bound_end - outer;
        }
        if target < bound_start {
            target = bound_start;
        }
    }
    target
}

#[allow(clippy::too_many_arguments)]
fn align_abspos_axis(
    pstyle: &ComputedStyle,
    cs: &ComputedStyle,
    styles: &StyleMap,
    is_inline_axis: bool,
    cb_vert: bool,
    pad_x: f32,
    pad_y: f32,
    pad_w: f32,
    pad_h: f32,
    rec: &FloatChildRecord,
    boxes: &mut [LayoutBox],
) {
    let align = if is_inline_axis {
        cs.justify_self
    } else {
        cs.align_self
    };
    let kw = align.keyword;
    if matches!(kw, AlignKeyword::Auto | AlignKeyword::Normal) {
        return;
    }
    let physical_vert = is_inline_axis == cb_vert;
    let (pad_origin, pad_size, start_len, end_len, size_len, m0, m1) = if physical_vert {
        (
            pad_y,
            pad_h,
            cs.top,
            cs.bottom,
            cs.height,
            finite_or(cs.margin.top, 0.0),
            finite_or(cs.margin.bottom, 0.0),
        )
    } else {
        (
            pad_x,
            pad_w,
            cs.left,
            cs.right,
            cs.width,
            finite_or(cs.margin.left, 0.0),
            finite_or(cs.margin.right, 0.0),
        )
    };
    let (Some(in_start), Some(in_end)) = (
        resolve_length_px(start_len, pad_size),
        resolve_length_px(end_len, pad_size),
    ) else {
        return;
    };
    let Some(fb) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
        return;
    };
    let imcb_start = pad_origin + in_start;
    let imcb_end = pad_origin + pad_size - in_end;
    let imcb_size = (imcb_end - imcb_start).max(0.0);
    if kw == AlignKeyword::Stretch && size_len == Length::Auto {
        super::float_layout::apply_abspos_stretch(
            cs,
            styles,
            rec,
            fb,
            is_inline_axis,
            physical_vert,
            imcb_start,
            imcb_size,
            m0,
            m1,
            boxes,
        );
        return;
    }
    let size = if physical_vert { fb.height } else { fb.width };
    let outer = size + m0 + m1;
    let mut free = imcb_size - outer;
    if align.safe == Some(true) {
        free = free.max(0.0);
    }
    let offset = if is_inline_axis {
        inline_justify_offset(kw, pstyle.direction, cs.direction, free)
    } else {
        block_align_offset(
            kw,
            pstyle.writing_mode.is_block_rtl(),
            cs.writing_mode.is_block_rtl(),
            free,
        )
    };
    let mut target = imcb_start + offset;
    // Default overflow alignment for abspos (CSS Align 3 §5.4): keep within union of IMCB and CB.
    if align.safe.is_none() {
        let bound_start = pad_origin.min(imcb_start);
        let bound_end = (pad_origin + pad_size).max(imcb_end);
        let end_is_strong = if is_inline_axis {
            pstyle.direction == Some(TextDirection::Rtl)
        } else {
            pstyle.writing_mode.is_block_rtl()
        };
        target = clamp_abspos_overflow(target, outer, bound_start, bound_end, end_is_strong);
    }
    let (dx, dy) = if physical_vert {
        (0.0, (target + m0) - fb.y)
    } else {
        ((target + m0) - fb.x, 0.0)
    };
    if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
        translate_boxes(slice, dx, dy);
    }
}

fn block_align_offset(
    kw: AlignKeyword,
    container_block_rtl: bool,
    child_block_rtl: bool,
    free: f32,
) -> f32 {
    let start_is_low = match kw {
        AlignKeyword::SelfStart => !child_block_rtl,
        AlignKeyword::SelfEnd => child_block_rtl,
        _ => !container_block_rtl,
    };
    match kw {
        AlignKeyword::Center => free * 0.5,
        AlignKeyword::End
        | AlignKeyword::FlexEnd
        | AlignKeyword::SelfEnd
        | AlignKeyword::LastBaseline
            if start_is_low =>
        {
            free
        }
        AlignKeyword::Start
        | AlignKeyword::FlexStart
        | AlignKeyword::SelfStart
        | AlignKeyword::Baseline
            if !start_is_low =>
        {
            free
        }
        _ => 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_block_justify_self(
    pstyle: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    let vert = pstyle.writing_mode.is_vertical();
    for rec in recs.iter().filter(|r| !r.is_out_of_flow) {
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        let kw = cs.justify_self.keyword;
        if matches!(kw, AlignKeyword::Auto | AlignKeyword::Normal) {
            continue;
        }
        let Some(fb) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        let (m0, m1, avail, size, origin, is_auto) = if vert {
            (
                finite_or(cs.margin.top, 0.0),
                finite_or(cs.margin.bottom, 0.0),
                content_h,
                fb.height,
                content_y,
                cs.height == Length::Auto,
            )
        } else {
            (
                finite_or(cs.margin.left, 0.0),
                finite_or(cs.margin.right, 0.0),
                content_w,
                fb.width,
                content_x,
                cs.width == Length::Auto,
            )
        };
        if kw == AlignKeyword::Stretch && is_auto {
            let stretched = (avail - m0 - m1).max(0.0);
            if let Some(b) = boxes.get_mut(rec.start_idx) {
                if vert {
                    b.bounds.height = stretched;
                } else {
                    b.bounds.width = stretched;
                }
            }
            continue;
        }
        let mut free = avail - (size + m0 + m1);
        if cs.justify_self.safe == Some(true) {
            free = free.max(0.0);
        }
        let offset = inline_justify_offset(kw, pstyle.direction, cs.direction, free);
        let target = origin + m0 + offset;
        let (dx, dy) = if vert {
            (0.0, target - fb.y)
        } else {
            (target - fb.x, 0.0)
        };
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            translate_boxes(slice, dx, dy);
        }
    }
}

fn inline_justify_offset(
    kw: AlignKeyword,
    container_dir: Option<TextDirection>,
    child_dir: Option<TextDirection>,
    free: f32,
) -> f32 {
    let start_is_low = match kw {
        AlignKeyword::Left => true,
        AlignKeyword::Right => false,
        AlignKeyword::SelfStart => child_dir != Some(TextDirection::Rtl),
        AlignKeyword::SelfEnd => child_dir == Some(TextDirection::Rtl),
        _ => container_dir != Some(TextDirection::Rtl),
    };
    match kw {
        AlignKeyword::Center => free * 0.5,
        AlignKeyword::Left => 0.0,
        AlignKeyword::Right => free,
        AlignKeyword::End
        | AlignKeyword::FlexEnd
        | AlignKeyword::SelfEnd
        | AlignKeyword::LastBaseline
            if start_is_low =>
        {
            free
        }
        AlignKeyword::Start
        | AlignKeyword::FlexStart
        | AlignKeyword::SelfStart
        | AlignKeyword::Baseline
            if !start_is_low =>
        {
            free
        }
        _ => 0.0,
    }
}

fn apply_block_align_content(
    pstyle: &ComputedStyle,
    content_y: f32,
    content_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for rec in recs.iter().filter(|r| !r.is_out_of_flow) {
        let Some(slice) = boxes.get(rec.start_idx..rec.end_idx) else {
            continue;
        };
        let Some(fb_box) = slice.first() else {
            continue;
        };
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        let y0 = fb_box.bounds.y - super::float_layout::rel_offset_y(cs, content_h);
        min_y = min_y.min(y0 - finite_or(cs.margin.top, 0.0).max(0.0));
        max_y = max_y.max(y0 + fb_box.bounds.height + finite_or(cs.margin.bottom, 0.0).max(0.0));
        for desc in slice.iter().skip(1) {
            if let Some(ds) = styles.get(&desc.slot_index)
                && ds.float != Float::None
                && let Some(rdy) = super::float_layout::descendant_float_rel_dy(
                    slice,
                    desc,
                    rec.slot_idx,
                    styles,
                    content_h,
                )
            {
                let dy0 = desc.bounds.y - rdy;
                min_y = min_y.min(dy0 - finite_or(ds.margin.top, 0.0).max(0.0));
                max_y =
                    max_y.max(dy0 + desc.bounds.height + finite_or(ds.margin.bottom, 0.0).max(0.0));
            }
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() {
        return;
    }
    let mut free = content_h - (max_y - min_y).max(0.0);
    if pstyle.align_content.safe == Some(true) {
        free = free.max(0.0);
    }
    let desired_offset = match pstyle.align_content.keyword {
        AlignKeyword::Center | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => free * 0.5,
        AlignKeyword::End
        | AlignKeyword::FlexEnd
        | AlignKeyword::SelfEnd
        | AlignKeyword::Right
        | AlignKeyword::LastBaseline => free,
        _ => 0.0,
    };
    let dy = (content_y + desired_offset) - min_y;
    if dy.abs() <= 1e-4 {
        return;
    }
    for rec in recs {
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            translate_boxes(slice, 0.0, dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn block_align_content_shifts_children_along_block_axis() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="p-center" style="height:100px; align-content:center;">
                <div id="c-center" style="height:40px;"></div>
            </div>
            <div id="p-end" style="height:100px; align-content:end;">
                <div id="c-end" style="height:40px;"></div>
            </div>
            <div id="p-start" style="height:100px; align-content:start;">
                <div id="c-start" style="height:40px;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let pc = tree
            .get(slot_by_id(&dom, "p-center"))
            .expect("p-center")
            .bounds;
        let cc = tree
            .get(slot_by_id(&dom, "c-center"))
            .expect("c-center")
            .bounds;
        assert!(
            (cc.y - (pc.y + 30.0)).abs() < 0.5,
            "center: {} vs {}",
            cc.y,
            pc.y + 30.0
        );

        let pe = tree.get(slot_by_id(&dom, "p-end")).expect("p-end").bounds;
        let ce = tree.get(slot_by_id(&dom, "c-end")).expect("c-end").bounds;
        assert!(
            (ce.y - (pe.y + 60.0)).abs() < 0.5,
            "end: {} vs {}",
            ce.y,
            pe.y + 60.0
        );

        let ps = tree
            .get(slot_by_id(&dom, "p-start"))
            .expect("p-start")
            .bounds;
        let cs = tree
            .get(slot_by_id(&dom, "c-start"))
            .expect("c-start")
            .bounds;
        assert!((cs.y - ps.y).abs() < 0.5, "start: {} vs {}", cs.y, ps.y);
    }

    #[test]
    fn block_justify_self_aligns_horizontal_and_vertical_children() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="h" style="width:100px;">
                <div id="h-center" style="width:40px; height:10px; justify-self:center;"></div>
                <div id="h-end" style="width:40px; height:10px; justify-self:end;"></div>
            </div>
            <div id="v" style="writing-mode:vertical-rl; direction:rtl; width:40px; height:40px;">
                <div id="v-start" style="width:20px; height:20px; justify-self:start;"></div>
                <div id="v-center" style="width:20px; height:20px; justify-self:center;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let h = tree.get(slot_by_id(&dom, "h")).expect("h").bounds;
        let hc = tree
            .get(slot_by_id(&dom, "h-center"))
            .expect("h-center")
            .bounds;
        let he = tree.get(slot_by_id(&dom, "h-end")).expect("h-end").bounds;
        assert!(
            (hc.x - (h.x + 30.0)).abs() < 0.5,
            "hc.x={} h.x={}",
            hc.x,
            h.x
        );
        assert!(
            (he.x - (h.x + 60.0)).abs() < 0.5,
            "he.x={} h.x={}",
            he.x,
            h.x
        );

        let v = tree.get(slot_by_id(&dom, "v")).expect("v").bounds;
        let vs = tree
            .get(slot_by_id(&dom, "v-start"))
            .expect("v-start")
            .bounds;
        let vc = tree
            .get(slot_by_id(&dom, "v-center"))
            .expect("v-center")
            .bounds;
        assert!(
            (vs.y - (v.y + 20.0)).abs() < 0.5,
            "vs.y={} v.y={}",
            vs.y,
            v.y
        );
        assert!(
            (vc.y - (v.y + 10.0)).abs() < 0.5,
            "vc.y={} v.y={}",
            vc.y,
            v.y
        );
    }

    #[test]
    fn pseudo_before_drives_vertical_justify_self_and_max_content() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .vrl { writing-mode: vertical-rl; direction: rtl; width: 40px; height: 40px; }
            .item { writing-mode: vertical-rl; direction: ltr; }
            .item::before { width: 20px; height: 20px; content: ''; display: block; }
            .target { width: max-content; height: max-content; }
            .target::before { display: block; content: ""; width: 125px; height: 75px; }
        </style></head><body>
            <div id="vrl" class="vrl">
                <div id="j-start" class="item" style="justify-self: start;"></div>
                <div id="j-right" class="item" style="justify-self: right;"></div>
                <div id="j-left" class="item" style="justify-self: left;"></div>
                <div id="j-stretch" class="item" style="justify-self: stretch;"></div>
            </div>
            <div id="target" class="target"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let vrl = tree.get(slot_by_id(&dom, "vrl")).expect("vrl").bounds;
        let js = tree.get(slot_by_id(&dom, "j-start")).expect("start").bounds;
        let jr = tree.get(slot_by_id(&dom, "j-right")).expect("right").bounds;
        let jl = tree.get(slot_by_id(&dom, "j-left")).expect("left").bounds;
        let jst = tree
            .get(slot_by_id(&dom, "j-stretch"))
            .expect("stretch")
            .bounds;
        assert!((js.height - 20.0).abs() < 0.5, "js.height={}", js.height);
        assert!((js.y - (vrl.y + 20.0)).abs() < 0.5, "js.y={}", js.y);
        assert!((jr.y - (vrl.y + 20.0)).abs() < 0.5, "jr.y={}", jr.y);
        assert!((jl.y - vrl.y).abs() < 0.5, "jl.y={}", jl.y);
        assert!((jst.height - 40.0).abs() < 0.5, "jst.height={}", jst.height);

        let target = tree.get(slot_by_id(&dom, "target")).expect("target").bounds;
        assert!((target.width - 125.0).abs() < 0.5, "w={}", target.width);
        assert!((target.height - 75.0).abs() < 0.5, "h={}", target.height);
    }

    #[test]
    fn inline_block_and_abspos_vertical_alignment_and_default_overflow() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .cb { writing-mode: vertical-rl; direction: ltr; display: inline-block; position: relative; width: 40px; height: 40px; }
            .abs { writing-mode: vertical-rl; direction: ltr; position: absolute; inset: 0; }
            .abs::before { width: 20px; height: 20px; content: ''; display: block; }
            .vlr { writing-mode: vertical-lr; }
            .ov-cb { writing-mode: vertical-rl; direction: ltr; position: relative; width: 100px; height: 100px; }
            .ov { writing-mode: horizontal-tb; position: absolute; justify-self: center; }
        </style></head><body>
            <div id="cb1" class="cb">
                <div id="j-end" class="abs" style="justify-self: end;"></div>
                <div id="a-start" class="abs vlr" style="align-self: start;"></div>
                <div id="a-self-start" class="abs vlr" style="align-self: self-start;"></div>
            </div>
            <div id="ovcb" class="ov-cb">
                <div id="ov-fit" class="ov" style="top: 20px; bottom: 10px;"><div style="width:20px;height:20px;"></div></div>
                <div id="ov-shift" class="ov" style="top: 20px; bottom: 10px;"><div style="width:20px;height:95px;"></div></div>
                <div id="ov-strong" class="ov" style="top: 20px; bottom: 10px;"><div style="width:20px;height:120px;"></div></div>
                <div id="ov-neg" class="ov" style="top: -20px; bottom: -10px;"><div style="width:20px;height:160px;"></div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let cb1 = tree.get(slot_by_id(&dom, "cb1")).expect("cb1").bounds;
        let je = tree.get(slot_by_id(&dom, "j-end")).expect("j-end").bounds;
        let ast = tree
            .get(slot_by_id(&dom, "a-start"))
            .expect("a-start")
            .bounds;
        let asst = tree
            .get(slot_by_id(&dom, "a-self-start"))
            .expect("a-self-start")
            .bounds;
        assert!((je.height - 20.0).abs() < 0.5, "je.h={}", je.height);
        assert!((je.y - (cb1.y + 20.0)).abs() < 0.5, "je.y={}", je.y);
        assert!((ast.width - 20.0).abs() < 0.5, "ast.w={}", ast.width);
        assert!((ast.x - (cb1.x + 20.0)).abs() < 0.5, "ast.x={}", ast.x);
        assert!((asst.x - cb1.x).abs() < 0.5, "asst.x={}", asst.x);

        let ovcb = tree.get(slot_by_id(&dom, "ovcb")).expect("ovcb").bounds;
        assert!(
            (tree.get(slot_by_id(&dom, "ov-fit")).expect("fit").bounds.y - (ovcb.y + 45.0)).abs()
                < 0.5
        );
        assert!(
            (tree
                .get(slot_by_id(&dom, "ov-shift"))
                .expect("shift")
                .bounds
                .y
                - (ovcb.y + 5.0))
                .abs()
                < 0.5
        );
        assert!(
            (tree
                .get(slot_by_id(&dom, "ov-strong"))
                .expect("strong")
                .bounds
                .y
                - ovcb.y)
                .abs()
                < 0.5
        );
        assert!(
            (tree.get(slot_by_id(&dom, "ov-neg")).expect("neg").bounds.y - (ovcb.y - 20.0)).abs()
                < 0.5
        );
    }

    #[test]
    fn vert_rl_flex_abspos_staticpos_align_self_matches_spec() {
        let cases = [
            ("auto", 10.0, -2.0),
            ("normal", 10.0, -2.0),
            ("stretch", 10.0, -2.0),
            ("baseline", 10.0, -2.0),
            ("last baseline", 2.0, 2.0),
            ("center", 6.0, 0.0),
            ("start", 10.0, -2.0),
            ("end", 2.0, 2.0),
            ("self-start", 2.0, 2.0),
            ("self-end", 10.0, -2.0),
            ("flex-start", 10.0, -2.0),
            ("flex-end", 2.0, 2.0),
            ("left", 10.0, -2.0),
            ("right", 10.0, -2.0),
        ];
        let mut body = String::new();
        for (i, (kw, _, _)) in cases.iter().enumerate() {
            body.push_str(&format!(
                r#"<div id="bp{i}" class="c big"><div id="bc{i}" class="a" style="align-self:{kw}"></div></div>
                   <div id="sp{i}" class="c small"><div id="sc{i}" class="a" style="align-self:{kw}"></div></div>"#
            ));
        }
        let html = format!(
            r#"<!doctype html><html><head><style>
                body {{ margin: 0; }}
                .c {{ display: flex; position: relative; flex-flow: row; writing-mode: vertical-rl; padding: 1px 2px; border: 1px solid black; }}
                .big {{ height: 10px; width: 16px; }}
                .small {{ height: 2px; width: 4px; }}
                .a {{ position: absolute; writing-mode: horizontal-tb; height: 6px; width: 8px; }}
            </style></head><body>{body}</body></html>"#
        );
        let dom = parse_html_chunked(&html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        for (i, (kw, exp_big_x, exp_small_x)) in cases.iter().enumerate() {
            let bp = tree
                .get(slot_by_id(&dom, &format!("bp{i}")))
                .expect("bp")
                .bounds;
            let bc = tree
                .get(slot_by_id(&dom, &format!("bc{i}")))
                .expect("bc")
                .bounds;
            let off_x = bc.x - (bp.x + 1.0);
            let off_y = bc.y - (bp.y + 1.0);
            assert!(
                (off_x - exp_big_x).abs() < 0.5,
                "big {kw}: x={off_x} exp={exp_big_x}"
            );
            assert!((off_y - 1.0).abs() < 0.5, "big {kw}: y={off_y} exp=1.0");

            let sp = tree
                .get(slot_by_id(&dom, &format!("sp{i}")))
                .expect("sp")
                .bounds;
            let sc = tree
                .get(slot_by_id(&dom, &format!("sc{i}")))
                .expect("sc")
                .bounds;
            let s_off_x = sc.x - (sp.x + 1.0);
            let s_off_y = sc.y - (sp.y + 1.0);
            assert!(
                (s_off_x - exp_small_x).abs() < 0.5,
                "small {kw}: x={s_off_x} exp={exp_small_x}"
            );
            assert!(
                (s_off_y - 1.0).abs() < 0.5,
                "small {kw}: y={s_off_y} exp=1.0"
            );
        }
    }

    #[test]
    fn orthogonal_inflow_vertical_block_shrink_to_fit_width() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; font: 20px/1 sans-serif; }
            .ib { display: inline-block; }
            .fl { float: left; }
            .target { writing-mode: vertical-rl; height: 3em; }
            .b { border-right: 10px solid blue; }
        </style></head><body>
            <div id="ib1" class="ib"><div id="t1" class="target">HH</div></div>
            <div id="ib2" class="ib"><div id="t2" class="target b">HHH</div></div>
            <div id="fl1" class="fl"><div id="t3" class="target">HH</div></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let t1 = tree.get(slot_by_id(&dom, "t1")).expect("t1").bounds;
        let t2 = tree.get(slot_by_id(&dom, "t2")).expect("t2").bounds;
        let t3 = tree.get(slot_by_id(&dom, "t3")).expect("t3").bounds;
        assert!((t1.width - 20.0).abs() < 0.5, "t1.width={}", t1.width);
        assert!((t2.width - 30.0).abs() < 0.5, "t2.width={}", t2.width);
        assert!((t3.width - 20.0).abs() < 0.5, "t3.width={}", t3.width);
    }

    #[test]
    fn block_align_content_includes_descendant_float_height() {
        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; font-size: 10px; }
            .test { height: 50px; margin: 5px 10px; }
            .float { float: right; height: 20px; width: 30px; }
            .in-flow { margin-top: 10px; }
        </style></head><body>
            <div class="test" style="align-content: center;">
                <div id="fc" class="float"></div>
                <div class="in-flow"></div>
                <div class="in-flow"><div id="fc2" class="float"></div></div>
            </div>
            <div class="test" style="align-content: end;">
                <div id="fe" class="float"></div>
                <div class="in-flow"></div>
                <div class="in-flow"><div id="fe2" class="float"></div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let fc = tree.get(slot_by_id(&dom, "fc")).expect("fc").bounds;
        let fc2 = tree.get(slot_by_id(&dom, "fc2")).expect("fc2").bounds;
        let fe = tree.get(slot_by_id(&dom, "fe")).expect("fe").bounds;
        let fe2 = tree.get(slot_by_id(&dom, "fe2")).expect("fe2").bounds;
        assert!((fc.y - 15.0).abs() < 0.5, "fc.y={}", fc.y);
        assert!((fc2.y - 25.0).abs() < 0.5, "fc2.y={}", fc2.y);
        assert!(
            (fe.y - (fc.y + 65.0)).abs() < 0.5,
            "fe.y={} fc.y={}",
            fe.y,
            fc.y
        );
        assert!(
            (fe2.y - (fe.y + 10.0)).abs() < 0.5,
            "fe2.y={} fe.y={}",
            fe2.y,
            fe.y
        );
    }

    #[test]
    fn abspos_stretch_propagates_aspect_ratio_and_preserves_replaced_size() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .c { display: inline-block; position: relative; width: 60px; height: 60px; border: 4px solid; }
            .i { position: absolute; inset: 5px 10px 5px 10px; }
            .ch::before { aspect-ratio: 1/1; min-width: 20px; min-height: 20px; width: 100%; height: 100%; content: ''; display: block; }
            .ar { aspect-ratio: 1/1; min-width: 20px; min-height: 20px; }
        </style></head><body>
            <div class="c"><div id="ch_s" class="i ch" style="justify-self:stretch;align-self:start;"></div></div>
            <div class="c"><div id="ch_e" class="i ch" style="justify-self:start;align-self:stretch;"></div></div>
            <div class="c"><div id="ar_s" class="i ar" style="justify-self:stretch;align-self:start;"></div></div>
            <div class="c"><div id="ar_e" class="i ar" style="justify-self:start;align-self:stretch;"></div></div>
            <div class="c"><canvas id="cv_0" width="10" height="10" class="i" style="justify-self:start;align-self:start;"></canvas></div>
            <div class="c"><canvas id="cv_s" width="10" height="10" class="i" style="justify-self:stretch;align-self:start;"></canvas></div>
            <div class="c"><canvas id="cv_e" width="10" height="10" class="i" style="justify-self:start;align-self:stretch;"></canvas></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        for (id, ew, eh) in [
            ("ch_s", 40.0, 40.0),
            ("ch_e", 50.0, 50.0),
            ("ar_s", 40.0, 40.0),
            ("ar_e", 50.0, 50.0),
            ("cv_0", 10.0, 10.0),
            ("cv_s", 40.0, 40.0),
            ("cv_e", 50.0, 50.0),
        ] {
            let b = tree.get(slot_by_id(&dom, id)).expect(id).bounds;
            assert!(
                (b.width - ew).abs() < 0.5 && (b.height - eh).abs() < 0.5,
                "{id}: got {}x{}, expected {ew}x{eh}",
                b.width,
                b.height
            );
        }
    }
}
