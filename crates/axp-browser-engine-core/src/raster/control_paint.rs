//! Inline `<svg>`, text box, and form control (`<input>` / `<textarea>`) paint helpers.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::{
    BezPath, Circle, Rect as KRect, RoundedRect, RoundedRectRadii, Shape, Stroke,
};

use crate::css::{
    BorderRadii, BorderSide, BorderSideStyle, BorderSides, Color, ComputedStyle, Length, ObjectFit,
    ObjectPosition, WhiteSpace,
};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::layout::{LayoutBox, is_collapsed_select, line_height_px, normalize_whitespace};
use crate::shaping_metrics::VariableAxisConfig;

use super::backend::{
    DEFAULT_TEXT_COLOR, MAX_CAPTURE_DIM, color_with_opacity, draw_raw_rgba_frame, paint_img_or_alt,
};
use super::border_paint::{ScaledRadii, paint_borders};
use super::image_paint::{draw_decoded_image_with_fit, draw_raw_rgba_with_fit, paint_border_image};
use super::scaled::SceneResources;
use super::text_paint::{TextPaintExtras, TextPaintStyle, paint_text_with_font_and_extras};

/// Paint the disclosure triangle (`▸` closed, `▾` open) for a `<summary>` element.
///
/// Returns the horizontal offset in device pixels needed to keep inline text clear of the marker.
pub(super) fn paint_summary_disclosure(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> f64 {
    if !slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("summary"))
    {
        return 0.0;
    }
    let Some(dom) = resources.dom else {
        return 0.0;
    };
    let is_open = dom
        .get(slot.parent)
        .filter(|p| p.tag().is_some_and(|t| t.eq_ignore_ascii_case("details")))
        .is_some_and(|p| p.attr("open").is_some());
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    let Some(paint) = color_with_opacity(fg, b.opacity) else {
        return 0.0;
    };
    let s = f64::from(scale_min.max(0.5));
    let sz = (7.0 * s).min(rect.height() * 0.6).max(4.0);
    let cx = rect.x0 + 4.0 * s;
    let cy = rect.y0 + rect.height().min(20.0 * s) * 0.5;
    let half = sz * 0.5;
    let mut tri = BezPath::new();
    if is_open {
        tri.move_to((cx - half, cy - half * 0.6));
        tri.line_to((cx + half, cy - half * 0.6));
        tri.line_to((cx, cy + half * 0.7));
    } else {
        tri.move_to((cx - half * 0.6, cy - half));
        tri.line_to((cx + half * 0.7, cy));
        tri.line_to((cx - half * 0.6, cy + half));
    }
    tri.close_path();
    ctx.set_paint(paint);
    ctx.fill_path(&tri);
    let pad_left = resources
        .styles
        .and_then(|st| st.get(&b.slot_index))
        .map_or(0.0, |st| st.padding.left.max(0.0));
    if pad_left < 12.0 { 14.0 * s } else { 0.0 }
}

pub(super) fn effective_border_sides(b: &LayoutBox, style: Option<&ComputedStyle>) -> BorderSides {
    style
        .map(|st| st.border_sides)
        .or_else(|| b.border_sides())
        .unwrap_or_else(|| {
            if b.border_width.is_finite() && b.border_width > 0.0 {
                BorderSides::uniform(BorderSide {
                    width: b.border_width,
                    style: BorderSideStyle::Solid,
                    color: b.border_color,
                })
            } else {
                BorderSides::default()
            }
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box_borders(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    rect: KRect,
    border_sides: &BorderSides,
    raw_radii: BorderRadii,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if let Some(st) = style
        && let Some(ref bi) = st.border_image
    {
        let bw = border_sides.used_widths().map(|w| f64::from(w * scale_min));
        paint_border_image(
            ctx,
            bi,
            rect,
            bw,
            resources.images,
            resources.base_url,
            b.opacity,
        );
    } else if border_sides.used_widths().iter().any(|&w| w > 0.0) {
        paint_borders(
            ctx,
            rect,
            border_sides,
            raw_radii,
            b.color,
            b.opacity,
            scale_min,
        );
    } else if b.border_width.is_finite() && b.border_width > 0.0 && b.border_color.is_some() {
        let fallback = BorderSides::uniform(BorderSide {
            width: b.border_width,
            style: BorderSideStyle::Solid,
            color: b.border_color,
        });
        paint_borders(
            ctx, rect, &fallback, raw_radii, b.color, b.opacity, scale_min,
        );
    }
}

pub(super) fn text_extras_from_style(
    style: Option<&ComputedStyle>,
    container_w: f32,
) -> TextPaintExtras {
    let Some(st) = style else {
        return TextPaintExtras::default();
    };
    let text_indent = match st.text_indent {
        Length::Px(px) => px,
        Length::Percent(pct) => container_w * pct / 100.0,
        Length::Calc { px, pct } => px + container_w * pct / 100.0,
        _ => 0.0,
    };
    let font_features = st
        .font_feature_settings
        .iter()
        .map(|f| (f.tag, f.value))
        .collect();
    TextPaintExtras {
        line_height: st.line_height,
        text_align: st.text_align,
        text_transform: st.text_transform,
        letter_spacing: st.letter_spacing,
        word_spacing: st.word_spacing,
        text_indent,
        text_decoration: st.text_decoration,
        text_shadows: st.text_shadows.clone(),
        font_features,
    }
}

const PLACEHOLDER_TEXT_COLOR: Color = Color {
    r: 0x75,
    g: 0x75,
    b: 0x75,
    a: 0xFF,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box_media(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    rect: KRect,
    border_sides: &BorderSides,
    scale_min: f32,
    radii: ScaledRadii,
    resources: &SceneResources<'_, '_, '_>,
) {
    if b.is_pseudo {
        return;
    }
    let obj_fit = style.map_or(ObjectFit::Fill, |st| st.object_fit);
    let obj_pos = style.map_or_else(ObjectPosition::center, |st| st.object_position);
    let (Some(dom), Some(slot)) = (
        resources.dom,
        resources.dom.and_then(|d| d.get(b.slot_index)),
    ) else {
        return;
    };
    let Some(tag) = slot.tag() else {
        return;
    };
    let [bt, br, bb, bl] = border_sides.used_widths().map(|w| f64::from(w * scale_min));
    let (pt, pr, pb, pl) = style.map_or((0.0, 0.0, 0.0, 0.0), |st| {
        (
            f64::from(st.padding.top.max(0.0) * scale_min),
            f64::from(st.padding.right.max(0.0) * scale_min),
            f64::from(st.padding.bottom.max(0.0) * scale_min),
            f64::from(st.padding.left.max(0.0) * scale_min),
        )
    });
    let content_rect = KRect::new(
        rect.x0 + bl + pl,
        rect.y0 + bt + pt,
        (rect.x1 - br - pr).max(rect.x0 + bl + pl),
        (rect.y1 - bb - pb).max(rect.y0 + bt + pt),
    );
    if tag.eq_ignore_ascii_case("img") {
        paint_img_or_alt(
            ctx,
            slot,
            b,
            style,
            content_rect,
            obj_fit,
            obj_pos,
            scale_min,
            resources,
        );
    } else if tag.eq_ignore_ascii_case("svg") {
        let svg_color = style.and_then(|st| st.color).or(b.color);
        paint_svg_box(ctx, dom, b.slot_index, content_rect, svg_color, b.opacity);
    } else if tag.eq_ignore_ascii_case("video") {
        paint_video_box(
            ctx,
            slot,
            b.slot_index,
            content_rect,
            radii,
            obj_fit,
            obj_pos,
            b.opacity,
            resources,
        );
    } else if tag.eq_ignore_ascii_case("canvas")
        && let Some(canvas_frames) = resources.canvas_frames
        && let Some((cw, ch, rgba)) = canvas_frames.get(&b.slot_index)
    {
        let _ = draw_raw_rgba_frame(ctx, *cw, *ch, rgba, content_rect, b.opacity);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_video_box(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    slot_index: u32,
    rect: KRect,
    radii: ScaledRadii,
    obj_fit: ObjectFit,
    obj_pos: ObjectPosition,
    opacity: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let video_fit = if obj_fit == ObjectFit::Fill {
        ObjectFit::Contain
    } else {
        obj_fit
    };
    if let Some(frames) = resources.video_frames
        && let Some((fw, fh, rgba)) = frames.get(&slot_index)
        && draw_raw_rgba_with_fit(ctx, *fw, *fh, rgba, rect, video_fit, obj_pos, opacity)
    {
        return;
    }
    if let Some(images) = resources.images
        && let Some(poster_url) = slot.attr("poster").map(str::trim).filter(|s| !s.is_empty())
        && let Some(decoded) = images.peek_resolved(resources.base_url, poster_url)
    {
        draw_decoded_image_with_fit(ctx, &decoded, rect, video_fit, obj_pos, opacity);
    }
    let _ = radii;
}

pub(super) fn paint_svg_box(
    ctx: &mut RenderContext,
    dom: &SlabDom,
    slot_index: u32,
    rect: KRect,
    color: Option<Color>,
    opacity: f32,
) {
    let target_w = (rect.width().round() as u32).clamp(0, MAX_CAPTURE_DIM);
    let target_h = (rect.height().round() as u32).clamp(0, MAX_CAPTURE_DIM);
    if target_w == 0 || target_h == 0 {
        return;
    }
    let fg = color.unwrap_or(DEFAULT_TEXT_COLOR);
    let list = crate::svg::build_svg_display_list_with_color(
        dom,
        slot_index,
        rect.width() as f32,
        rect.height() as f32,
        [fg.r, fg.g, fg.b, fg.a],
    );
    let mut rgba = crate::svg::rasterize_svg_display_list_cpu(&list, target_w, target_h);
    let drew_image =
        crate::svg::composite_svg_images_cpu(dom, slot_index, &list, target_w, target_h, &mut rgba);
    if list.commands.is_empty() && !drew_image {
        return;
    }
    let _ = draw_raw_rgba_frame(ctx, target_w, target_h, &rgba, rect, opacity);
}

pub(super) fn paint_text_box(
    ctx: &mut RenderContext,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
    let paint_style = TextPaintStyle {
        explicit_dir: text_style.and_then(|st| st.direction),
        weight: text_style.map_or(400, |st| st.font_weight),
        italic: text_style.is_some_and(|st| st.font_italic),
        stretch: text_style.map_or(100.0, |st| st.font_stretch),
        white_space: text_style.map_or(WhiteSpace::Normal, |st| st.white_space),
        text_overflow_ellipsis: text_style.is_some_and(|st| st.text_overflow_ellipsis),
    };
    let extras = text_extras_from_style(text_style, b.bounds.width);
    if let Some(ref elem_font) = resources.resolve_element_font(b.slot_index, Some(text)) {
        paint_text_with_font_and_extras(
            ctx,
            elem_font,
            text,
            b,
            rect,
            scale_min,
            paint_style,
            &extras,
        );
    } else if let Some(default_font) = resources.font {
        paint_text_with_font_and_extras(
            ctx,
            default_font,
            text,
            b,
            rect,
            scale_min,
            paint_style,
            &extras,
        );
    }
}

pub(super) fn paint_form_control_text(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if is_collapsed_select(slot) {
        paint_collapsed_select(ctx, slot, b, rect, scale_min, resources);
        return;
    }
    if paint_checkable_input(ctx, slot, b, rect, scale_min, resources) {
        return;
    }
    let is_input_button = slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        && slot.attr("type").is_some_and(|ty| {
            ty.eq_ignore_ascii_case("submit")
                || ty.eq_ignore_ascii_case("button")
                || ty.eq_ignore_ascii_case("reset")
        });
    if !super::field_layout::is_text_field_slot(slot) && !is_input_button {
        return;
    }
    let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
    let elem_font = resources.resolve_element_font(b.slot_index, None);
    let active_font = elem_font.as_ref().or(resources.font);
    let geom = super::field_layout::compute_field_geometry(
        slot,
        b,
        text_style,
        rect,
        scale_min,
        active_font,
    );
    let is_focused = !is_input_button && resources.focused_slot == Some(b.slot_index);

    ctx.push_clip_rect(&geom.text_rect);
    if is_focused && !geom.selection_rects.is_empty() {
        let sel_color = resources.selection_bg.unwrap_or(Color {
            r: 51,
            g: 144,
            b: 255,
            a: 90,
        });
        if let Some(paint) = color_with_opacity(sel_color, b.opacity) {
            ctx.set_paint(paint);
            for sr in &geom.selection_rects {
                let shifted = KRect::new(
                    sr.x0 - geom.scroll_x,
                    sr.y0 - geom.scroll_y,
                    sr.x1 - geom.scroll_x,
                    sr.y1 - geom.scroll_y,
                );
                ctx.fill_rect(&shifted);
            }
        }
    }
    let base_box = if geom.is_placeholder {
        let mut ph_box = b.clone();
        ph_box.color = Some(PLACEHOLDER_TEXT_COLOR);
        Some(ph_box)
    } else {
        None
    };
    let text_box = base_box.as_ref().unwrap_or(b);
    for line in &geom.lines {
        if line.text.is_empty() {
            continue;
        }
        let line_rect = KRect::new(
            line.x - geom.scroll_x,
            line.y - geom.scroll_y,
            line.x + line.width.max(geom.text_rect.width()) - geom.scroll_x,
            line.y + line.height - geom.scroll_y,
        );
        paint_text_box(ctx, &line.text, text_box, line_rect, scale_min, resources);
    }
    if is_focused {
        let caret_color = text_style
            .and_then(|st| st.computed_colors.as_deref())
            .and_then(|m| m.get("caret-color"))
            .and_then(|raw| {
                crate::css::parse_color_ext_with_context(
                    raw,
                    crate::css::ColorParseContext::default(),
                )
            })
            .or(b.color)
            .unwrap_or(DEFAULT_TEXT_COLOR);
        if let Some(paint) = color_with_opacity(caret_color, b.opacity) {
            ctx.set_paint(paint);
            let cr = KRect::new(
                geom.caret_rect.x0 - geom.scroll_x,
                geom.caret_rect.y0 - geom.scroll_y,
                geom.caret_rect.x1 - geom.scroll_x,
                geom.caret_rect.y1 - geom.scroll_y,
            );
            ctx.fill_rect(&cr);
        }
    }
    ctx.pop_clip();
}

const CONTROL_ACCENT_BLUE: Color = Color {
    r: 0x00,
    g: 0x75,
    b: 0xFF,
    a: 0xFF,
};
const CONTROL_BORDER_GRAY: Color = Color {
    r: 0x76,
    g: 0x76,
    b: 0x76,
    a: 0xFF,
};
const CONTROL_WHITE: Color = Color {
    r: 0xFF,
    g: 0xFF,
    b: 0xFF,
    a: 0xFF,
};

fn paint_checkable_input(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> bool {
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("input")) {
        return false;
    }
    let Some(ty) = slot.attr("type") else {
        return false;
    };
    let is_radio = ty.eq_ignore_ascii_case("radio");
    let is_checkbox = ty.eq_ignore_ascii_case("checkbox");
    if !is_radio && !is_checkbox {
        return false;
    }
    let appearance_none = resources
        .styles
        .and_then(|s| s.get(&b.slot_index))
        .and_then(|st| st.computed_colors.as_deref())
        .and_then(|m| m.get("appearance"))
        .is_some_and(|v| v.eq_ignore_ascii_case("none"));
    if appearance_none {
        return true;
    }
    let checked = slot.is_checked();
    let size = rect.width().min(rect.height()).max(6.0);
    let cx = 0.5 * (rect.x0 + rect.x1);
    let cy = 0.5 * (rect.y0 + rect.y1);
    let stroke_w = (1.5 * f64::from(scale_min)).max(1.0);
    if is_radio {
        let r = (size * 0.5 - 0.5 * stroke_w).max(2.0);
        let outer = Circle::new((cx, cy), r);
        if let Some(bg) = color_with_opacity(CONTROL_WHITE, b.opacity) {
            ctx.set_paint(bg);
            ctx.fill_path(&outer.to_path(0.1));
        }
        let ring_color = if checked {
            CONTROL_ACCENT_BLUE
        } else {
            CONTROL_BORDER_GRAY
        };
        if let Some(ring) = color_with_opacity(ring_color, b.opacity) {
            ctx.set_paint(ring);
            ctx.set_stroke(Stroke::new(stroke_w));
            ctx.stroke_path(&outer.to_path(0.1));
        }
        if checked && let Some(dot) = color_with_opacity(CONTROL_ACCENT_BLUE, b.opacity) {
            ctx.set_paint(dot);
            ctx.fill_path(&Circle::new((cx, cy), (r * 0.52).max(1.5)).to_path(0.1));
        }
    } else {
        let s = (size - stroke_w).max(4.0);
        let box_rect = KRect::new(cx - 0.5 * s, cy - 0.5 * s, cx + 0.5 * s, cy + 0.5 * s);
        let cr = (s * 0.18).clamp(1.5, 3.5);
        let shape = RoundedRect::from_rect(box_rect, RoundedRectRadii::from_single_radius(cr));
        let path = shape.to_path(0.1);
        if checked {
            if let Some(fill) = color_with_opacity(CONTROL_ACCENT_BLUE, b.opacity) {
                ctx.set_paint(fill);
                ctx.fill_path(&path);
            }
            let mut check = BezPath::new();
            check.move_to((box_rect.x0 + 0.22 * s, box_rect.y0 + 0.52 * s));
            check.line_to((box_rect.x0 + 0.42 * s, box_rect.y0 + 0.72 * s));
            check.line_to((box_rect.x0 + 0.78 * s, box_rect.y0 + 0.28 * s));
            if let Some(fg) = color_with_opacity(CONTROL_WHITE, b.opacity) {
                ctx.set_paint(fg);
                ctx.set_stroke(Stroke::new((s * 0.15).max(1.5)));
                ctx.stroke_path(&check);
            }
        } else {
            if let Some(bg) = color_with_opacity(CONTROL_WHITE, b.opacity) {
                ctx.set_paint(bg);
                ctx.fill_path(&path);
            }
            if let Some(border) = color_with_opacity(CONTROL_BORDER_GRAY, b.opacity) {
                ctx.set_paint(border);
                ctx.set_stroke(Stroke::new(stroke_w));
                ctx.stroke_path(&path);
            }
        }
    }
    true
}

fn paint_collapsed_select(
    ctx: &mut RenderContext,
    slot: &NodeSlot,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let bw = if b.border_width.is_finite() {
        b.border_width.max(0.0)
    } else {
        0.0
    };
    let pad_x = f64::from((bw + 5.0) * scale_min).min(rect.width() * 0.25);
    let pad_y = f64::from((bw + 2.0) * scale_min).min(rect.height() * 0.25);
    let indicator_w = f64::from(14.0 * scale_min).min(rect.width() * 0.25);
    let mut text_rect = KRect::new(
        rect.x0 + pad_x,
        rect.y0 + pad_y,
        (rect.x1 - pad_x - indicator_w).max(rect.x0 + pad_x),
        rect.y1 - pad_y,
    );
    if let Some(dom) = resources.dom
        && let Some(label) = selected_option_label(dom, slot)
        && !label.is_empty()
        && text_rect.width() > 1.0
        && text_rect.height() > 1.0
    {
        let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
        let text_style = resources.styles.and_then(|s| s.get(&b.slot_index));
        let axes = VariableAxisConfig::from_css(
            text_style.map_or(400, |st| st.font_weight),
            text_style.map_or(100.0, |st| st.font_stretch),
        )
        .with_italic(text_style.is_some_and(|st| st.font_italic))
        .with_optical_size(font_px);
        let lh = f64::from(line_height_px(resources.font, font_px, axes));
        if text_rect.height() > lh {
            text_rect.y0 += 0.5 * (text_rect.height() - lh);
        }
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: text_style.map_or(400, |st| st.font_weight),
            italic: text_style.is_some_and(|st| st.font_italic),
            stretch: text_style.map_or(100.0, |st| st.font_stretch),
            white_space: WhiteSpace::NoWrap,
            text_overflow_ellipsis: true,
        };
        let extras = text_extras_from_style(text_style, b.bounds.width);
        ctx.push_clip_rect(&text_rect);
        if let Some(ref elem_font) = resources.resolve_element_font(b.slot_index, Some(&label)) {
            paint_text_with_font_and_extras(
                ctx,
                elem_font,
                &label,
                b,
                text_rect,
                scale_min,
                paint_style,
                &extras,
            );
        } else if let Some(default_font) = resources.font {
            paint_text_with_font_and_extras(
                ctx,
                default_font,
                &label,
                b,
                text_rect,
                scale_min,
                paint_style,
                &extras,
            );
        }
        ctx.pop_clip();
    }

    paint_select_chevron(ctx, b, rect, pad_x, indicator_w, scale_min);
}

fn paint_select_chevron(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    rect: KRect,
    pad_x: f64,
    indicator_w: f64,
    scale_min: f32,
) {
    if indicator_w < 4.0 || rect.height() < 6.0 {
        return;
    }
    let cx = rect.x1 - pad_x - indicator_w * 0.45;
    let cy = 0.5 * (rect.y0 + rect.y1);
    let half_w = f64::from(3.5 * scale_min).min(indicator_w * 0.35);
    let half_h = f64::from(2.2 * scale_min).min(rect.height() * 0.18);
    let mut tri = BezPath::new();
    tri.move_to((cx - half_w, cy - half_h));
    tri.line_to((cx + half_w, cy - half_h));
    tri.line_to((cx, cy + half_h));
    tri.close_path();
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    if let Some(paint) = color_with_opacity(fg, b.opacity * 0.65) {
        ctx.set_paint(paint);
        ctx.fill_path(&tri);
    }
}

fn selected_option_label(dom: &SlabDom, select_slot: &NodeSlot) -> Option<String> {
    let mut options = Vec::new();
    collect_select_options(dom, &select_slot.children, 0, &mut options);
    if options.is_empty() {
        return None;
    }
    let chosen = if let Some(val) = select_slot.value.as_deref()
        && !val.is_empty()
    {
        options
            .iter()
            .copied()
            .find(|&opt_idx| {
                dom.get(opt_idx).is_some_and(|opt| {
                    opt.attr("value")
                        .map_or_else(|| option_label(dom, opt) == val, |v| v == val)
                })
            })
            .or_else(|| options.first().copied())
    } else {
        options
            .iter()
            .copied()
            .find(|&opt_idx| {
                dom.get(opt_idx)
                    .is_some_and(|opt| opt.attr("selected").is_some())
            })
            .or_else(|| options.first().copied())
    };
    let opt = dom.get(chosen?)?;
    Some(option_label(dom, opt))
}

fn collect_select_options(dom: &SlabDom, children: &[u32], depth: usize, out: &mut Vec<u32>) {
    if depth > 8 {
        return;
    }
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            out.push(child_idx);
        } else if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("optgroup"))
        {
            collect_select_options(dom, &slot.children, depth + 1, out);
        }
    }
}

fn option_label(dom: &SlabDom, opt: &NodeSlot) -> String {
    if let Some(label) = opt.attr("label")
        && !label.trim().is_empty()
    {
        return normalize_whitespace(label, WhiteSpace::Normal, true);
    }
    let mut raw = String::new();
    collect_option_text(dom, &opt.children, 0, &mut raw);
    normalize_whitespace(&raw, WhiteSpace::Normal, true)
}

fn collect_option_text(dom: &SlabDom, children: &[u32], depth: usize, out: &mut String) {
    if depth > 8 {
        return;
    }
    for &child_idx in children {
        let Some(slot) = dom.get(child_idx) else {
            continue;
        };
        match &slot.kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { .. } => collect_option_text(dom, &slot.children, depth + 1, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::layout::{Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    #[test]
    fn inline_svg_receives_intrinsic_size_and_paints_fill_pixels() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <svg id="logo" width="80" height="40" viewBox="0 0 80 40">
                <rect x="0" y="0" width="80" height="40" fill="#2266cc" />
            </svg>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let svg_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("logo"))
            .expect("svg slot");
        let svg_box = layout
            .boxes()
            .iter()
            .find(|b| b.slot_index == svg_slot)
            .expect("svg layout box");
        assert_eq!(svg_box.bounds.width, 80.0);
        assert_eq!(svg_box.bounds.height, 40.0);

        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 120, 80)
                .expect("render inline svg");
        let idx = ((20 * frame.width + 40) * 4) as usize;
        assert_eq!(
            [
                frame.rgba[idx],
                frame.rgba[idx + 1],
                frame.rgba[idx + 2],
                frame.rgba[idx + 3],
            ],
            [0x22, 0x66, 0xCC, 0xFF],
            "inline <svg> interior pixel must match SVG fill"
        );
    }

    #[test]
    fn input_submit_paints_value_text_inside_control_box() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <input id="btn" type="submit" value="Google Search"
                style="position:absolute;left:10px;top:10px;width:160px;height:36px;background:#f8f9fa;color:#202124;font-size:14px;">
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font_bytes = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font_bytes),
            ..PaintContext::default()
        };
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 60).expect("render");
        let mut ink_pixels = 0usize;
        for y in 12..44u32 {
            for x in 12..168u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                let (r, g, b) = (frame.rgba[idx], frame.rgba[idx + 1], frame.rgba[idx + 2]);
                if r < 0xA0 && g < 0xA0 && b < 0xA0 {
                    ink_pixels += 1;
                }
            }
        }
        assert!(
            ink_pixels > 40,
            "expected dark text ink pixels for <input value=\"Google Search\">, got {ink_pixels}"
        );
    }

    #[test]
    fn collapsed_select_paints_selected_option_and_chevron_only() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <select id="region" style="position:absolute;left:10px;top:10px;width:160px;height:28px;background:#f8f9fa;color:#202124;font-size:14px;border:1px solid #cccccc;">
                <option value="all">All Regions</option>
                <option value="ar" selected>Argentina</option>
                <option value="us">United States</option>
            </select>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        for slot in dom.iter_slots() {
            if slot.tag() == Some("option") {
                assert!(
                    layout.get(slot.slot_index).is_none(),
                    "collapsed <select> must not lay out <option> descendants"
                );
            }
        }
        let font_bytes = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font_bytes),
            ..PaintContext::default()
        };
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 80).expect("render");
        let mut label_ink = 0usize;
        for y in 12..36u32 {
            for x in 14..145u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xA0
                    && frame.rgba[idx + 1] < 0xA0
                    && frame.rgba[idx + 2] < 0xA0
                {
                    label_ink += 1;
                }
            }
        }
        let mut chevron_ink = 0usize;
        for y in 16..32u32 {
            for x in 150..168u32 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xC0
                    && frame.rgba[idx + 1] < 0xC0
                    && frame.rgba[idx + 2] < 0xC0
                {
                    chevron_ink += 1;
                }
            }
        }
        assert!(
            label_ink > 25,
            "expected selected option label ink, got {label_ink}"
        );
        assert!(
            chevron_ink > 5,
            "expected dropdown chevron ink, got {chevron_ink}"
        );
    }
}
