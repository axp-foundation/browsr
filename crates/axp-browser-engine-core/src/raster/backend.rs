//! `vello_cpu` software paint backend with rounded boxes, images, glyphs, and redaction.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, Rect as KRect, RoundedRectRadii};
use vello_cpu::peniko::{Extend, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::css::{BorderSides, Color, ObjectFit, ObjectPosition, Position, StyleMap, Transform2D};
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::images::DecodedImageCache;
use crate::layout::{LayoutBox, LayoutTree, Viewport};

use super::border_paint::{ScaledRadii, paint_outline, rounded_rect_path, scale_border_radii};
use super::control_paint::{
    effective_border_sides, paint_box_borders, paint_box_media, paint_form_control_text,
    paint_summary_disclosure,
};
use super::image_paint::{
    apply_clip_path, apply_filters_to_rgba, draw_decoded_image_with_fit, draw_raw_rgba_with_fit,
    filter_outset_px, paint_background_layers, paint_linear_gradient_ext,
};
use super::inline_paint::paint_inline_runs;
use super::mask_paint::{
    effective_canvas_color, hides_text_only_by_style, legacy_clip_bounds, paint_backdrop_filter,
    paint_box_bg_or_text_clip, try_paint_masked_box,
};
use super::projection::project_box_rect;
use super::scaled::{SceneResources, checked_byte_len};
use super::transform_paint::{
    box_transform_affine, pop_blend_or_isolation, pop_box_transform, push_blend_or_isolation,
    push_box_transform,
};

/// Maximum pixel width or height permitted for a software capture buffer.
pub const MAX_CAPTURE_DIM: u32 = 4_096;

/// Maximum byte size permitted for a software capture RGBA8 buffer (`64 MiB`).
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

const REDACT_RGBA: [u8; 4] = [0x18, 0x18, 0x18, 0xFF];
pub(super) const DEFAULT_TEXT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Decoded RGBA8 video frames keyed by DOM slot index `(width, height, rgba_bytes)`.
pub type VideoFrameMap = HashMap<u32, (u32, u32, Vec<u8>)>;

/// Optional external resources supplied to the software paint backend.
#[derive(Default)]
pub struct PaintContext<'a> {
    /// Raw TrueType/OpenType font bytes (for example from a `SharedFontSlab`).
    pub font_bytes: Option<&'a [u8]>,
    /// Optional cache of decoded RGBA8 images keyed by `<img>` `src` attribute or resolved URL.
    pub images: Option<&'a DecodedImageCache>,
    /// Optional document base URL used to resolve relative `<img>` `src` attributes.
    pub base_url: Option<&'a str>,
    /// Optional decoded RGBA8 video frames keyed by DOM slot index.
    pub video_frames: Option<&'a VideoFrameMap>,
    /// Optional `<canvas>` 2D RGBA8 pixel buffers keyed by DOM slot index.
    pub canvas_frames: Option<&'a VideoFrameMap>,
    /// Currently focused DOM slot index for caret and selection painting.
    pub focused_slot: Option<u32>,
    /// Keys go somewhere else, so the focused field shows no caret.
    pub hides_caret: bool,
    /// Optional `::selection` background color override.
    pub selection_bg: Option<Color>,
}

/// Rendered RGBA8 frame produced by [`render_rgba_with_resources`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Packed unpremultiplied RGBA8 pixels (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Render `layout` over `dom` using `vello_cpu`, resolving per-element fonts via `resolve_font`.
///
/// Enforces [`MAX_CAPTURE_DIM`] and [`MAX_CAPTURE_BYTES`] before allocating any render buffer.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_font_resolver<'f, F>(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool) -> Option<&'f [u8]>,
{
    render_rgba_with_text_font_resolver(
        dom,
        layout,
        styles,
        paint_ctx,
        |fam, weight, italic, _text| resolve_font(fam, weight, italic),
        max_width,
        max_height,
    )
}

/// Render `layout` over `dom` using `vello_cpu`, passing the text being painted to `resolve_font`
/// so `@font-face` `unicode-range` subsets are selected accurately.
pub(crate) fn render_rgba_with_text_font_resolver<'f, F>(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    super::scaled::render_rgba_with_text_font_resolver_inner(
        dom,
        layout,
        styles,
        paint_ctx,
        resolve_font,
        max_width,
        max_height,
        true,
    )
}

/// Render `layout` over `dom` using `vello_cpu` and optional font/image resources.
///
/// Enforces [`MAX_CAPTURE_DIM`] and [`MAX_CAPTURE_BYTES`] before allocating any render buffer.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_resources(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    max_width: u32,
    max_height: u32,
) -> Result<RasterFrame, CoreEngineError> {
    render_rgba_with_font_resolver(
        dom,
        layout,
        styles,
        paint_ctx,
        |_, _, _| paint_ctx.font_bytes,
        max_width,
        max_height,
    )
}

/// Render `boxes` within `viewport` into a bounded RGBA8 buffer.
///
/// Caps dimensions at [`MAX_CAPTURE_DIM`] and total allocation at [`MAX_CAPTURE_BYTES`].
/// Returns `(0, 0, Vec::new())` when dimensions are zero or exceed the byte cap.
pub(crate) fn render_boxes_rgba(
    boxes: &[LayoutBox],
    viewport: Viewport,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, Vec<u8>) {
    let width = max_width.min(MAX_CAPTURE_DIM);
    let height = max_height.min(MAX_CAPTURE_DIM);
    if checked_byte_len(width, height).is_err() {
        return (0, 0, Vec::new());
    }
    let empty = SceneResources {
        dom: None,
        styles: None,
        font: None,
        resolve_font: None,
        font_cache: RefCell::new(Vec::new()),
        images: None,
        base_url: None,
        video_frames: None,
        canvas_frames: None,
        focused_slot: None,
        hides_caret: false,
        selection_bg: None,
        selected: None,
        caret: None,
        text_cursors: RefCell::default(),
    };
    match render_scene(boxes, viewport, &empty, width, height, None, true) {
        Ok(rgba) => (width, height, rgba),
        Err(_) => (0, 0, Vec::new()),
    }
}

pub(super) fn render_scene(
    boxes: &[LayoutBox],
    viewport: Viewport,
    scene_resources: &SceneResources<'_, '_, '_>,
    width: u32,
    height: u32,
    dpr: Option<f32>,
    redact_sensitive: bool,
) -> Result<Vec<u8>, CoreEngineError> {
    let w_u16 = u16::try_from(width)
        .map_err(|_| CoreEngineError::Paint(format!("width {width} exceeds u16::MAX")))?;
    let h_u16 = u16::try_from(height)
        .map_err(|_| CoreEngineError::Paint(format!("height {height} exceeds u16::MAX")))?;

    let mut ctx = RenderContext::new(w_u16, h_u16);
    let (sx, sy) = dpr.map_or(
        (
            width as f32 / viewport.width.max(1.0),
            height as f32 / viewport.height.max(1.0),
        ),
        |d| (d, d),
    );
    let scale_min = sx.min(sy).max(0.01);
    let clear_color = scene_resources
        .dom
        .zip(scene_resources.styles)
        .and_then(|(dom, styles)| document_canvas_background(dom, styles))
        .map_or(AlphaColor::WHITE, |c| {
            AlphaColor::<Srgb>::from_rgba8(c.r, c.g, c.b, c.a)
        });
    let mut redact_rects: Vec<KRect> = Vec::new();
    let mut inline_owned_slots: std::collections::HashSet<u32> = std::collections::HashSet::new();

    for b in boxes {
        if !b.visible || (b.is_text && b.inline_runs().is_empty()) {
            continue;
        }
        let Some(rect) = project_box_rect(b, viewport, sx, sy, width, height) else {
            continue;
        };
        if b.is_sensitive && (redact_sensitive || hides_text_only_by_style(b, scene_resources)) {
            redact_rects.push(rect);
            continue;
        }
        if !b.is_text && !b.is_pseudo && inline_owned_slots.contains(&b.slot_index) {
            continue;
        }
        for frag in b.inline_fragments() {
            if frag.dom_slot != b.slot_index {
                inline_owned_slots.insert(frag.dom_slot);
            }
        }
        let pushed_clip = if let Some(cr) = b.clip_rect {
            let clipped = KRect::new(
                f64::from((cr.x - viewport.scroll_x) * sx),
                f64::from((cr.y - viewport.scroll_y) * sy),
                f64::from((cr.x + cr.width - viewport.scroll_x) * sx),
                f64::from((cr.y + cr.height - viewport.scroll_y) * sy),
            );
            ctx.push_clip_rect(&clipped);
            true
        } else {
            false
        };
        let box_origin = (
            f64::from((b.bounds.x - viewport.scroll_x) * sx),
            f64::from((b.bounds.y - viewport.scroll_y) * sy),
        );
        if let Some(st) = scene_resources.styles.and_then(|s| s.get(&b.slot_index))
            && !st.backdrop_filters.is_empty()
        {
            paint_backdrop_filter(&mut ctx, b, st, rect, w_u16, h_u16, scale_min, clear_color);
        }
        paint_single_box(
            &mut ctx,
            b,
            box_origin,
            rect,
            sx,
            sy,
            scale_min,
            scene_resources,
        );
        if pushed_clip {
            ctx.pop_clip();
        }
    }

    if !redact_rects.is_empty() {
        let redact_color =
            AlphaColor::<Srgb>::from_rgba8(REDACT_RGBA[0], REDACT_RGBA[1], REDACT_RGBA[2], 255);
        ctx.set_paint(redact_color);
        for rect in redact_rects {
            ctx.fill_rect(&rect);
        }
    }

    ctx.flush();
    let mut target = Pixmap::new(w_u16, h_u16);
    let mut resources = Resources::new();
    ctx.render_with(
        &mut target,
        &mut resources,
        RasterizerSettings {
            target_init: TargetInit::Clear(clear_color),
            ..Default::default()
        },
    );
    Ok(target.take_rgba8(ImageAlphaType::Alpha))
}

fn document_canvas_background(dom: &SlabDom, styles: &StyleMap) -> Option<Color> {
    let mut body_bg = None;
    for slot in dom.iter_slots() {
        let Some(tag) = slot.tag() else {
            continue;
        };
        if tag.eq_ignore_ascii_case("html")
            && let Some(style) = styles.get(&slot.slot_index)
            && let Some(bg) = effective_canvas_color(style)
        {
            return Some(bg);
        }
        if tag.eq_ignore_ascii_case("body")
            && body_bg.is_none()
            && let Some(style) = styles.get(&slot.slot_index)
            && let Some(bg) = effective_canvas_color(style)
        {
            body_bg = Some(bg);
        }
    }
    body_bg
}

#[allow(clippy::too_many_arguments)]
fn paint_single_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let style = if b.is_pseudo {
        None
    } else {
        resources.styles.and_then(|s| s.get(&b.slot_index))
    };
    let pushed_legacy_clip = if let Some(st) = style
        && let Some(clip) = st.clip_rect
        && matches!(st.position, Position::Absolute | Position::Fixed)
    {
        let Some(clipped) = legacy_clip_bounds(clip, rect, sx, sy) else {
            return;
        };
        ctx.push_clip_rect(&clipped);
        true
    } else {
        false
    };
    if let Some(mask) = style
        .and_then(|st| st.mask_image.as_deref())
        .or_else(|| b.mask_image())
        .filter(|m| m.has_image())
    {
        try_paint_masked_box(
            ctx, b, style, mask, box_origin, rect, sx, sy, scale_min, resources,
        );
        if pushed_legacy_clip {
            ctx.pop_clip();
        }
        // When mask-image is set but cannot be loaded/decoded, paint nothing (never an unmasked solid box).
        return;
    }
    if let Some(st) = style
        && !st.filters.is_empty()
        && paint_filtered_box(ctx, b, st, box_origin, rect, sx, sy, scale_min, resources)
    {
        if pushed_legacy_clip {
            ctx.pop_clip();
        }
        return;
    }
    paint_single_box_unfiltered(
        ctx, b, style, box_origin, rect, sx, sy, scale_min, resources,
    );
    if pushed_legacy_clip {
        ctx.pop_clip();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_filtered_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: &crate::css::ComputedStyle,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> bool {
    let pad = filter_outset_px(&st.filters, scale_min);
    let x0 = (rect.x0 - pad).floor();
    let y0 = (rect.y0 - pad).floor();
    let w = (rect.x1 + pad - x0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let h = (rect.y1 + pad - y0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let (Ok(wu), Ok(hu)) = (u16::try_from(w), u16::try_from(h)) else {
        return false;
    };
    if w == 0 || h == 0 {
        return false;
    }
    let mut sub = RenderContext::new(wu, hu);
    let local_rect = KRect::new(rect.x0 - x0, rect.y0 - y0, rect.x1 - x0, rect.y1 - y0);
    let local_origin = (box_origin.0 - x0, box_origin.1 - y0);
    paint_single_box_unfiltered(
        &mut sub,
        b,
        Some(st),
        local_origin,
        local_rect,
        sx,
        sy,
        scale_min,
        resources,
    );
    sub.flush();
    let mut pixmap = Pixmap::new(wu, hu);
    let mut res = Resources::new();
    sub.render_with(
        &mut pixmap,
        &mut res,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    let mut rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
    apply_filters_to_rgba(&mut rgba, w, h, &st.filters, scale_min);
    draw_raw_rgba_with_fit(
        ctx,
        w,
        h,
        &rgba,
        KRect::new(x0, y0, x0 + f64::from(w), y0 + f64::from(h)),
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_single_box_unfiltered(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&crate::css::ComputedStyle>,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let tf = b.transform();
    let has_tf_ops = style.is_some_and(|st| !st.transform_ops.is_empty());
    let has_tf = has_tf_ops || !tf.is_identity();
    let prev_tf = if has_tf_ops && let Some(st) = style {
        // Layout already shifted `b.bounds` by `tf.translation(w, h)`; cancel that pre-shift
        // so `transform_ops` applies its translation exactly once.
        let (dx, dy) = tf.translation((rect.width() as f32) / sx, (rect.height() as f32) / sy);
        let (pdx, pdy) = (f64::from(dx * sx), f64::from(dy * sy));
        let unshifted = KRect::new(rect.x0 - pdx, rect.y0 - pdy, rect.x1 - pdx, rect.y1 - pdy);
        let affine =
            box_transform_affine(&st.transform_ops, st.transform_origin, unshifted, sx, sy)
                * Affine::translate((-pdx, -pdy));
        push_box_transform(ctx, affine)
    } else if has_tf {
        ctx.set_transform(compute_box_transform(tf, rect));
        None
    } else {
        None
    };
    let pushed_blend =
        style.is_some_and(|st| push_blend_or_isolation(ctx, st.mix_blend_mode, st.isolation));
    let raw_radii = b.border_radii();
    let radii = scale_border_radii(raw_radii, rect, scale_min);
    let pushed_clip_path = style
        .filter(|st| st.clip_path.is_active())
        .is_some_and(|st| apply_clip_path(ctx, &st.clip_path, rect, scale_min));
    let shadows = b.box_shadows();
    if !shadows.is_empty() {
        super::border_paint::paint_outer_box_shadows(
            ctx, rect, raw_radii, shadows, b.opacity, scale_min,
        );
    }
    let border_sides = effective_border_sides(b, style);
    paint_box_bg_or_text_clip(
        ctx,
        b,
        style,
        box_origin,
        rect,
        radii,
        &border_sides,
        sx,
        sy,
        scale_min,
        resources,
    );
    if !shadows.is_empty() {
        super::border_paint::paint_inset_box_shadows(
            ctx,
            rect,
            &border_sides,
            raw_radii,
            shadows,
            b.opacity,
            scale_min,
        );
    }
    paint_box_media(
        ctx,
        b,
        style,
        rect,
        &border_sides,
        scale_min,
        radii,
        resources,
    );
    paint_box_borders(
        ctx,
        b,
        style,
        rect,
        &border_sides,
        raw_radii,
        scale_min,
        resources,
    );
    paint_box_text_and_inline(ctx, b, box_origin, rect, sx, sy, scale_min, resources);
    let outline = style.map(|st| st.outline).unwrap_or_else(|| b.outline());
    if outline.is_visible() {
        paint_outline(
            ctx, rect, raw_radii, &outline, b.color, b.opacity, scale_min,
        );
    }
    if pushed_clip_path {
        ctx.pop_clip();
    }
    if pushed_blend {
        pop_blend_or_isolation(ctx, pushed_blend);
    }
    if has_tf_ops {
        pop_box_transform(ctx, prev_tf);
    } else if has_tf {
        ctx.reset_transform();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box_background(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&crate::css::ComputedStyle>,
    rect: KRect,
    radii: ScaledRadii,
    border_sides: &BorderSides,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let avg_radii = RoundedRectRadii::new(
        radii.top_left.0,
        radii.top_right.0,
        radii.bottom_right.0,
        radii.bottom_left.0,
    );
    if let Some(st) = style
        && !st.background_layers.is_empty()
    {
        let [bt, br, bb, bl] = border_sides.used_widths().map(|w| f64::from(w * scale_min));
        let pad_rect = KRect::new(
            rect.x0 + bl,
            rect.y0 + bt,
            (rect.x1 - br).max(rect.x0 + bl),
            (rect.y1 - bb).max(rect.y0 + bt),
        );
        let (pt, pr, pb, pl) = (
            f64::from(st.padding.top.max(0.0) * scale_min),
            f64::from(st.padding.right.max(0.0) * scale_min),
            f64::from(st.padding.bottom.max(0.0) * scale_min),
            f64::from(st.padding.left.max(0.0) * scale_min),
        );
        let content_rect = KRect::new(
            pad_rect.x0 + pl,
            pad_rect.y0 + pt,
            (pad_rect.x1 - pr).max(pad_rect.x0 + pl),
            (pad_rect.y1 - pb).max(pad_rect.y0 + pt),
        );
        paint_background_layers(
            ctx,
            &st.background_layers,
            rect,
            pad_rect,
            content_rect,
            avg_radii,
            resources.images,
            resources.base_url,
            b.opacity,
        );
    } else if let Some(grad) = b.background_gradient() {
        paint_linear_gradient_ext(ctx, rect, avg_radii, grad, b.opacity);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_img_or_alt(
    ctx: &mut RenderContext,
    slot: &crate::dom::NodeSlot,
    b: &LayoutBox,
    style: Option<&crate::css::ComputedStyle>,
    content_rect: KRect,
    obj_fit: ObjectFit,
    obj_pos: ObjectPosition,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if let Some(images) = resources.images
        && let Some(src) = slot.attr("src")
        && let Some(decoded) = images.peek_resolved(resources.base_url, src)
    {
        draw_decoded_image_with_fit(ctx, &decoded, content_rect, obj_fit, obj_pos, b.opacity);
    } else if let Some(alt) = slot.attr("alt").map(str::trim).filter(|s| !s.is_empty()) {
        let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
        let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
        if let Some(paint) = color_with_opacity(fg, b.opacity)
            && let Some(font) = resources
                .resolve_element_font(b.slot_index, Some(alt))
                .or_else(|| resources.font.cloned())
        {
            let paint_style = super::text_paint::TextPaintStyle {
                explicit_dir: style.and_then(|st| st.direction),
                weight: style.map_or(400, |st| st.font_weight),
                italic: style.is_some_and(|st| st.font_italic),
                stretch: style.map_or(100.0, |st| st.font_stretch),
                white_space: crate::css::WhiteSpace::Normal,
                text_overflow_ellipsis: false,
            };
            let extras = super::control_paint::text_extras_from_style(style, b.bounds.width);
            super::text_paint::paint_single_line_text_and_extras(
                ctx,
                &font,
                alt,
                content_rect,
                content_rect.x1,
                font_px,
                paint,
                fg,
                b.opacity,
                scale_min,
                paint_style,
                &extras,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box_text_and_inline(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let mut inline_origin = box_origin;
    let mut is_field = false;
    if !b.is_text
        && !b.is_pseudo
        && let Some(dom) = resources.dom
        && let Some(slot) = dom.get(b.slot_index)
    {
        paint_form_control_text(ctx, slot, b, rect, scale_min, resources);
        is_field = super::is_text_field_slot(slot);
        inline_origin.0 += paint_summary_disclosure(ctx, slot, b, rect, scale_min, resources);
    }

    if is_field {
        // The text is painted already.
    } else if !b.inline_runs().is_empty() || !b.inline_fragments().is_empty() {
        paint_inline_runs(ctx, b, inline_origin, rect, sx, sy, scale_min, resources);
    } else {
        super::selection_paint::paint_caret(ctx, b, box_origin, (sx, sy), resources);
    }
}

/// Scale a box around its center. Layout already applied the translation.
fn compute_box_transform(tf: Transform2D, rect: KRect) -> Affine {
    let cx = 0.5 * (rect.x0 + rect.x1);
    let cy = 0.5 * (rect.y0 + rect.y1);
    let sx = f64::from(tf.scale_x);
    let sy = f64::from(tf.scale_y);
    if !cx.is_finite() || !cy.is_finite() || !sx.is_finite() || !sy.is_finite() {
        return Affine::IDENTITY;
    }
    Affine::translate((-cx, -cy))
        .then_scale_non_uniform(sx, sy)
        .then_translate((cx, cy).into())
}

pub(super) fn fill_rect_or_rounded(ctx: &mut RenderContext, rect: KRect, radii: ScaledRadii) {
    if radii.is_zero() {
        ctx.fill_rect(&rect);
    } else {
        ctx.fill_path(&rounded_rect_path(rect, radii));
    }
}

pub(super) fn draw_raw_rgba_frame(
    ctx: &mut RenderContext,
    width: u32,
    height: u32,
    rgba: &[u8],
    dst: KRect,
    opacity: f32,
) -> bool {
    if !opacity.is_finite() || width == 0 || height == 0 {
        return false;
    }
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return true;
    }
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(width), u16::try_from(height)) else {
        return false;
    };
    let expected = usize::from(w_u16)
        .checked_mul(usize::from(h_u16))
        .and_then(|n| n.checked_mul(4));
    if expected != Some(rgba.len()) {
        return false;
    }
    let pixmap = Arc::new(Pixmap::from_parts(
        rgba.to_vec(),
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    ));
    let brush = Image {
        image: ImageSource::Pixmap(pixmap),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha,
        },
    };
    let sx = dst.width() / f64::from(w_u16);
    let sy = dst.height() / f64::from(h_u16);
    let transform = Affine::scale_non_uniform(sx, sy).then_translate((dst.x0, dst.y0).into());
    ctx.set_paint_transform(transform);
    ctx.set_paint(brush);
    ctx.fill_rect(&dst);
    ctx.reset_paint_transform();
    true
}

pub(super) fn color_with_opacity(color: Color, opacity: f32) -> Option<AlphaColor<Srgb>> {
    if !opacity.is_finite() {
        return None;
    }
    let a = ((f32::from(color.a) / 255.0) * opacity.clamp(0.0, 1.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
    if a == 0 {
        return None;
    }
    Some(AlphaColor::from_rgba8(color.r, color.g, color.b, a))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::compute_layout;

    use super::*;

    #[test]
    fn render_rgba_with_font_resolver_queries_inline_font_styles() {
        let html = r#"<!doctype html><html><head><style>
            div { position: absolute; left: 10px; width: 120px; height: 30px; font-size: 16px; }
            #a { top: 10px; }
            #b { top: 50px; }
            #c { top: 90px; }
        </style></head><body style="font-family: 'DejaVu Sans';">
            <div id="a">Regular</div>
            <div id="b" style="font-weight: bold;">Bold</div>
            <div id="c" style="font-family: 'Liberation Sans', sans-serif; font-weight: 600; font-style: oblique 12deg;"><span>Nested</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());
        let calls: RefCell<Vec<(Option<String>, u16, bool)>> = RefCell::new(Vec::new());

        let frame = render_rgba_with_font_resolver(
            &dom,
            &layout,
            &styles,
            &PaintContext::default(),
            |family, weight, italic| {
                calls
                    .borrow_mut()
                    .push((family.map(ToOwned::to_owned), weight, italic));
                None
            },
            320,
            240,
        )
        .expect("render with resolver");

        assert_eq!((frame.width, frame.height), (320, 240));
        let recorded = calls.into_inner();
        assert_eq!(
            recorded,
            vec![
                (Some("DejaVu Sans".to_owned()), 400, false),
                (Some("DejaVu Sans".to_owned()), 700, false),
                (Some("Liberation Sans, sans-serif".to_owned()), 600, true),
            ]
        );
    }

    #[test]
    fn render_rgba_with_font_resolver_uses_computed_stylesheet_ua_and_inherited_fonts() {
        let html = r#"<!doctype html><html><head><style>
            div { position: absolute; left: 10px; width: 160px; height: 24px; font-size: 16px; }
            .promo { font-weight: 700; font-style: italic; }
            #p1 { top: 10px; }
            #p2 { top: 40px; }
            #p3 { top: 70px; }
            #p4 { top: 100px; }
        </style></head><body>
            <div id="p1" class="promo"><span>Promo</span></div>
            <div id="p2"><strong>Strong</strong></div>
            <div id="p3"><em>Emphasis</em></div>
            <div id="p4" style="font-family: 'DejaVu Sans'; font-weight: 700;"><span>Inherited</span></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());
        let calls: RefCell<Vec<(Option<String>, u16, bool)>> = RefCell::new(Vec::new());

        let frame = render_rgba_with_font_resolver(
            &dom,
            &layout,
            &styles,
            &PaintContext::default(),
            |family, weight, italic| {
                calls
                    .borrow_mut()
                    .push((family.map(ToOwned::to_owned), weight, italic));
                None
            },
            320,
            240,
        )
        .expect("render with computed styles");

        assert_eq!((frame.width, frame.height), (320, 240));
        let recorded = calls.into_inner();
        assert_eq!(
            recorded,
            vec![
                (None, 700, true),
                (None, 700, false),
                (None, 400, true),
                (Some("DejaVu Sans".to_owned()), 700, false),
            ]
        );
    }

    #[test]
    fn video_box_composites_frame_and_stays_transparent_without_poster() {
        let html = r#"<!doctype html><html><body>
            <video id="v-frame" width="100" height="80" style="position: absolute; left: 0px; top: 0px;"></video>
            <video id="v-poster" width="100" height="80" style="position: absolute; left: 100px; top: 0px;"></video>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let frame_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("v-frame"))
            .expect("v-frame slot");

        let mut video_frames = HashMap::new();
        let px_rgba = [0x10u8, 0xCC, 0x33, 0xFF].repeat(4);
        video_frames.insert(frame_slot, (2u32, 2u32, px_rgba));

        let ctx = PaintContext {
            font_bytes: None,
            images: None,
            base_url: None,
            video_frames: Some(&video_frames),
            canvas_frames: None,
            ..PaintContext::default()
        };
        let rendered = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 200, 80)
            .expect("render video boxes");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * rendered.width + x) * 4) as usize;
            [
                rendered.rgba[idx],
                rendered.rgba[idx + 1],
                rendered.rgba[idx + 2],
                rendered.rgba[idx + 3],
            ]
        };

        assert_eq!(pixel(20, 20), [0x10, 0xCC, 0x33, 0xFF]);
        assert_eq!(pixel(110, 10), [255, 255, 255, 255]);
        // No fake play triangle or placeholder color may be drawn on an empty <video> box.
        assert_eq!(pixel(150, 40), [255, 255, 255, 255]);
    }

    #[test]
    fn inline_svg_resolves_current_color_and_blur_filter_has_outset() {
        let html = r##"<!doctype html><html><body style="margin:0;background:#000000">
            <div style="color:#ff8800">
                <svg id="dot" width="40" height="40" viewBox="0 0 40 40" style="position:absolute;left:0;top:0">
                    <rect x="0" y="0" width="40" height="40" fill="currentColor"/>
                </svg>
            </div>
            <div id="blur" style="position:absolute;left:80px;top:20px;width:40px;height:40px;background:#00ff00;filter:blur(6px)"></div>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 160.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let rendered =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 160, 80)
                .expect("render svg currentColor and blur");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * rendered.width + x) * 4) as usize;
            [
                rendered.rgba[idx],
                rendered.rgba[idx + 1],
                rendered.rgba[idx + 2],
                rendered.rgba[idx + 3],
            ]
        };
        assert_eq!(
            pixel(20, 20),
            [0xFF, 0x88, 0x00, 0xFF],
            "SVG currentColor must inherit CSS color"
        );
        assert!(
            pixel(76, 40)[1] > 0,
            "blur(6px) must spill green light outside left box edge x=80, got {:?}",
            pixel(76, 40)
        );
        assert!(
            pixel(123, 40)[1] > 0,
            "blur(6px) must spill green light outside right box edge x=120, got {:?}",
            pixel(123, 40)
        );
    }

    #[test]
    fn backdrop_filter_blur_samples_and_filters_content_behind_box() {
        let html = r##"<!doctype html><html><body style="margin:0;background:#ffffff">
            <div style="position:absolute;left:0;top:0;width:60px;height:60px;background:#ff0000"></div>
            <div style="position:absolute;left:60px;top:0;width:60px;height:60px;background:#0000ff"></div>
            <div id="glass" style="position:absolute;left:40px;top:10px;width:40px;height:40px;background:rgba(255,255,255,0.0);backdrop-filter:blur(8px)"></div>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let rendered =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 120, 60)
                .expect("render backdrop blur");
        let idx = ((30 * rendered.width + 59) * 4) as usize;
        let px = [
            rendered.rgba[idx],
            rendered.rgba[idx + 1],
            rendered.rgba[idx + 2],
            rendered.rgba[idx + 3],
        ];
        assert!(
            px[0] > 20 && px[2] > 20,
            "expected red+blue blend at seam under backdrop-filter: blur(8px), got {px:?}"
        );
    }

    #[test]
    fn invalid_var_color_light_dark_scheme_and_replaced_content_box() {
        let html = r##"<!doctype html><html><head><style>
            html { color-scheme: dark; background: #000000; color: #ffffff; --on-surf: light-dark(#1f1f1f, #e3e3e3); }
            a.badvar { color: var(--does-not-exist); }
            .icon { color: var(--on-surf); }
        </style></head><body style="margin:0">
            <a id="lnk" class="badvar" href="#x">Link</a>
            <div id="ico" class="icon">Icon</div>
            <img id="pic" width="80" height="40" src="solid.svg" style="position:absolute;left:10px;top:10px;padding:10px 0 10px 0;background:#ff0000">
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let lnk = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("lnk"))
            .expect("lnk");
        let ico = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("ico"))
            .expect("ico");
        assert_eq!(
            styles.get(&lnk).and_then(|s| s.color),
            Some(Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            }),
            "invalid var() on color must act as unset and inherit #ffffff instead of UA link blue"
        );
        assert_eq!(
            styles.get(&ico).and_then(|s| s.color),
            Some(Color {
                r: 0xE3,
                g: 0xE3,
                b: 0xE3,
                a: 255
            }),
            "light-dark() must pick dark value #e3e3e3 when ancestor sets color-scheme: dark"
        );

        let mut cache = crate::images::DecodedImageCache::new(1024 * 1024);
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"><rect width="80" height="20" fill="#00ff00"/></svg>"##;
        cache
            .insert_or_decode("solid.svg", svg)
            .expect("decode solid svg");
        let vp = Viewport {
            width: 120.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let ctx = PaintContext {
            images: Some(&cache),
            ..PaintContext::default()
        };
        let rendered = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 120, 80)
            .expect("render replaced content box");
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * rendered.width + x) * 4) as usize;
            [
                rendered.rgba[idx],
                rendered.rgba[idx + 1],
                rendered.rgba[idx + 2],
                rendered.rgba[idx + 3],
            ]
        };
        // Padding area (top 10px: y=15, bottom 10px: y=55) must show red background, not stretched green image.
        assert_eq!(
            pixel(40, 15),
            [0xFF, 0x00, 0x00, 0xFF],
            "top padding must not contain image"
        );
        assert_eq!(
            pixel(40, 35),
            [0x00, 0xFF, 0x00, 0xFF],
            "content box must contain image"
        );
        assert_eq!(
            pixel(40, 65),
            [0xFF, 0x00, 0x00, 0xFF],
            "bottom padding must not contain image"
        );
    }

    #[test]
    fn overflow_visible_descendant_is_not_clipped_to_own_box_inside_overflow_hidden_parent() {
        let html = r##"<!doctype html><html><body style="margin:0;background:#000000">
            <div style="overflow:hidden;width:200px;height:120px;position:relative">
                <span id="lbl" style="position:absolute;left:10px;top:10px;font-size:24px;line-height:1;height:14px;color:#ffffff">g</span>
            </div>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 200.0,
            height: 120.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let lbl_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("lbl"))
            .expect("lbl");
        let lbl_box = layout.get(lbl_slot).expect("lbl box");
        let cr = lbl_box.clip_rect.expect("inherited ancestor clip_rect");
        assert!(
            cr.height > 100.0,
            "inherited clip_rect must be ancestor 120px box, not child 14px box: {cr:?}"
        );
    }

    #[test]
    fn video_box_paints_poster_attribute_image() {
        let html = r#"<!doctype html><html><body>
            <video id="v" poster="poster.svg" width="80" height="80" style="position: absolute; left: 0px; top: 0px;"></video>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 80.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let mut cache = DecodedImageCache::default();
        let svg =
            br##"<svg width="4" height="4"><rect width="4" height="4" fill="#22aa44"/></svg>"##;
        cache
            .insert_or_decode("poster.svg", svg)
            .expect("decode poster svg");
        let ctx = PaintContext {
            images: Some(&cache),
            ..PaintContext::default()
        };
        let rendered = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 80, 80)
            .expect("render video poster");
        let idx = ((40 * rendered.width + 40) * 4) as usize;
        assert_eq!(&rendered.rgba[idx..idx + 4], &[0x22, 0xAA, 0x44, 0xFF]);
    }

    #[test]
    fn dark_body_shorthand_and_css_color4_background_propagates_to_canvas() {
        for css in [
            "body { background: #141526 url('/bg.svg') no-repeat center top; }",
            ":root { --page-bg: rgb(20 21 38); } body { background-color: var(--page-bg); }",
            "html { background: transparent; } body { background: hsl(237 31% 11%); }",
        ] {
            let html = format!(
                "<!doctype html><html><head><style>{css}</style></head><body><p>Go</p></body></html>"
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let vp = Viewport {
                width: 120.0,
                height: 80.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
            };
            let layout = compute_layout(&dom, &styles, vp);
            let frame = render_rgba_with_resources(
                &dom,
                &layout,
                &styles,
                &PaintContext::default(),
                120,
                80,
            )
            .expect("render dark canvas");
            let idx = ((70 * frame.width + 100) * 4) as usize;
            assert!(
                frame.rgba[idx] < 40 && frame.rgba[idx + 1] < 40 && frame.rgba[idx + 2] < 60,
                "expected dark canvas pixel for `{css}`, got {:?}",
                &frame.rgba[idx..idx + 4]
            );
        }
    }

    #[test]
    fn unknown_color_and_unloaded_mask_image_paint_transparent_not_black() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <div id="bad-bg" style="position:absolute;left:10px;top:10px;width:40px;height:40px;background-color:not-a-color;"></div>
            <span id="icon" style="position:absolute;left:60px;top:10px;width:32px;height:32px;background-color:#202124;mask-image:url('/missing-icon.svg');"></span>
            <svg width="40" height="40" style="position:absolute;left:100px;top:10px;">
                <defs>
                    <linearGradient id="g"><stop offset="0%" stop-color="var(--missing)"/><stop offset="100%" stop-color="var(--missing)"/></linearGradient>
                </defs>
                <rect x="0" y="0" width="40" height="40" fill="url(#g)"/>
            </svg>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 160.0,
            height: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 160, 60)
                .expect("render transparent fallbacks");
        let px = |x: u32, y: u32| {
            let i = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            ]
        };
        assert_eq!(
            px(30, 30),
            [255, 255, 255, 255],
            "invalid background must be transparent"
        );
        assert_eq!(
            px(76, 26),
            [255, 255, 255, 255],
            "unloaded mask-image must not paint solid box"
        );
        assert_eq!(
            px(120, 30),
            [255, 255, 255, 255],
            "invalid SVG stop-color must be transparent"
        );
    }

    #[test]
    fn loaded_mask_image_applies_alpha_mask() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <div style="position:absolute;left:0;top:0;width:40px;height:40px;background-color:#ff0000;mask-image:url('mask.svg');"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 40.0,
            height: 40.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let mut cache = DecodedImageCache::default();
        let mask_svg = br##"<svg width="4" height="4"><rect x="0" y="0" width="2" height="4" fill="#000000"/></svg>"##;
        cache
            .insert_or_decode("mask.svg", mask_svg)
            .expect("decode mask");
        let ctx = PaintContext {
            images: Some(&cache),
            ..PaintContext::default()
        };
        let frame = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 40, 40)
            .expect("render masked box");
        let px = |x: u32, y: u32| {
            let i = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            ]
        };
        assert_eq!(px(10, 20), [255, 0, 0, 255], "masked opaque half stays red");
        assert_eq!(
            px(30, 20),
            [255, 255, 255, 255],
            "masked transparent half shows white"
        );
    }

    #[test]
    fn overflow_hidden_and_legacy_clip_rect_clip_paint() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <div style="position:relative;width:40px;height:40px;overflow:hidden;">
                <div style="position:absolute;left:0;top:0;width:100px;height:40px;background-color:#0000ff;"></div>
            </div>
            <div style="position:absolute;left:0;top:60px;width:40px;height:40px;background-color:#ff0000;clip:rect(0, 0, 0, 0);"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 120.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 120, 120)
                .expect("render clipped boxes");
        let px = |x: u32, y: u32| {
            let i = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            ]
        };
        assert_eq!(
            px(20, 20),
            [0, 0, 255, 255],
            "child inside overflow:hidden paints"
        );
        assert_eq!(
            px(70, 20),
            [255, 255, 255, 255],
            "child outside overflow:hidden clipped"
        );
        assert_eq!(
            px(20, 80),
            [255, 255, 255, 255],
            "clip:rect(0,0,0,0) hides sr-only box"
        );
    }

    #[test]
    fn body_background_fills_full_viewport_when_html_transparent() {
        let html = r#"<!doctype html><html><head><style>
            html { background: transparent; }
            body { margin: 0; width: 40px; height: 20px; background-color: #22aa55; }
        </style></head><body></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let frame =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 120, 80)
                .expect("render body propagation");
        let idx = ((75 * frame.width + 115) * 4) as usize;
        assert_eq!(
            &frame.rgba[idx..idx + 4],
            &[0x22, 0xAA, 0x55, 0xFF],
            "body background must fill entire viewport canvas"
        );
    }

    #[test]
    fn text_decoration_underline_and_object_fit_render() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;">
            <a style="position:absolute;left:4px;top:4px;color:#0000ee;text-decoration:underline;font-size:16px;">Link</a>
            <img src="wide.svg" style="position:absolute;left:0;top:40px;width:40px;height:40px;object-fit:contain;">
            <img src="wide.svg" style="position:absolute;left:50px;top:40px;width:40px;height:40px;object-fit:cover;">
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 100.0,
            height: 90.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let mut cache = DecodedImageCache::default();
        let wide_svg =
            br##"<svg width="40" height="10"><rect width="40" height="10" fill="#22aa44"/></svg>"##;
        cache
            .insert_or_decode("wide.svg", wide_svg)
            .expect("decode wide");
        let font = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font),
            images: Some(&cache),
            ..PaintContext::default()
        };
        let frame = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 100, 90)
            .expect("render underline and object-fit");
        let px = |x: u32, y: u32| {
            let i = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            ]
        };
        // Contain leaves top edge white and paints green in the centered band.
        assert_eq!(
            px(20, 42),
            [255, 255, 255, 255],
            "object-fit:contain letterboxes top"
        );
        assert_eq!(
            px(20, 60),
            [0x22, 0xAA, 0x44, 0xFF],
            "object-fit:contain paints center"
        );
        // Cover fills the entire 40x40 box including top edge.
        assert_eq!(
            px(70, 42),
            [0x22, 0xAA, 0x44, 0xFF],
            "object-fit:cover fills top edge"
        );
        // Blue underline ink must appear below the link text baseline.
        let has_blue_ink = (18..28u32)
            .flat_map(|y| (4..40u32).map(move |x| (x, y)))
            .any(|(x, y)| {
                let c = px(x, y);
                c[2] > 180 && c[0] < 80
            });
        assert!(
            has_blue_ink,
            "expected blue text-decoration:underline pixels"
        );
    }

    fn count_dark_pixels(frame: &RasterFrame, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        let mut count = 0usize;
        for y in y0..y1.min(frame.height) {
            for x in x0..x1.min(frame.width) {
                let i = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[i] < 100 && frame.rgba[i + 1] < 100 && frame.rgba[i + 2] < 100 {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn text_before_block_oof_and_in_open_details_paints_dark_pixels() {
        let html = r#"<!doctype html><head><style>
            body{margin:0;font:16px/20px Arial}
            ol{list-style:none;margin:0;padding:0}
            .sr{position:absolute!important;width:1px;height:1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap}
            .row{position:relative;height:44px;width:300px}
        </style></head><body>
            <div class="row"><ol><li><a>1 item title</a><ol><li>1.1 inner</li></ol></li></ol></div>
            <div class="row">5 visible<h2 class="sr">Hidden heading</h2></div>
            <div class="row"><details open><summary>17 summary</summary>in</details></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 320.0,
                height: 160.0,
                ..Viewport::default()
            },
        );
        let font = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font),
            ..PaintContext::default()
        };
        let frame = render_rgba_with_resources(&dom, &layout, &styles, &ctx, 320, 160)
            .expect("render regression cases");
        assert!(
            count_dark_pixels(&frame, 0, 0, 160, 20) > 10,
            "expected '1 item title' dark text pixels before nested <ol>"
        );
        assert!(
            count_dark_pixels(&frame, 0, 44, 160, 64) > 10,
            "expected '5 visible' dark text pixels before absolute <h2>"
        );
        assert!(
            count_dark_pixels(&frame, 0, 88, 160, 108) > 10,
            "expected '17 summary' dark text pixels in open <details>"
        );
        assert!(
            count_dark_pixels(&frame, 0, 108, 160, 128) > 5,
            "expected 'in' dark text pixels inside open <details>"
        );
    }
}
