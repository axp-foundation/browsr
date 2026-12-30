//! CSS `mask-image` alpha masking, legacy `clip: rect(...)`, and canvas background helpers.

use std::sync::Arc;

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Rect as KRect, RoundedRectRadii};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::css::{
    BackgroundImage, BackgroundLayer, BorderSides, Color, ComputedStyle, ObjectFit, ObjectPosition,
    TextTransform, WhiteSpace,
};
use crate::layout::LayoutBox;

use super::backend::{
    MAX_CAPTURE_DIM, color_with_opacity, fill_rect_or_rounded, paint_box_background,
    paint_box_text_and_inline, paint_single_box_unfiltered,
};
use super::border_paint::{ScaledRadii, rounded_rect_path, scale_border_radii};
use super::control_paint::text_extras_from_style;
use super::image_paint::{
    apply_filters_to_rgba, draw_raw_rgba_with_fit, filter_outset_px, paint_background_layers,
    paint_tiled_pixmap, resolve_background_size,
};
use super::scaled::SceneResources;
use super::text_paint::{TextPaintStyle, paint_single_line_text_and_extras};

/// Resolve the effective solid canvas background color for `<html>` / `<body>` propagation.
pub(super) fn effective_canvas_color(style: &ComputedStyle) -> Option<Color> {
    if let Some(bg) = style.background
        && bg.a > 0
    {
        return Some(bg);
    }
    if let Some(color) = style
        .background_gradient
        .as_ref()
        .and_then(|g| g.stops.iter().find(|s| s.color.a > 0).map(|s| s.color))
    {
        return Some(color);
    }
    for layer in &style.background_layers {
        let stops = match &layer.image {
            BackgroundImage::LinearGradient(g) => g.stops.as_slice(),
            BackgroundImage::RadialGradient(g) => g.stops.as_slice(),
            BackgroundImage::ConicGradient(g) => g.stops.as_slice(),
            _ => continue,
        };
        if let Some(c) = stops.iter().find(|s| s.color.a > 0).map(|s| s.color) {
            return Some(c);
        }
    }
    None
}

/// Return `true` when `style` declares `background-clip: text` (including `-webkit-background-clip: text`).
pub(super) fn has_background_clip_text(style: Option<&ComputedStyle>) -> bool {
    style
        .and_then(|st| st.background_longhands.as_deref())
        .and_then(|lh| lh.clip.as_deref())
        .is_some_and(|clip| {
            clip.split(',')
                .any(|part| part.split_whitespace().any(|tok| tok == "text"))
        })
}

/// Decode and rasterize an inline `data:image/svg+xml,...` mask URL to `(width, height, rgba)`.
pub(super) fn decode_svg_data_url_mask(
    url: &str,
    target_w: u32,
    target_h: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let w = target_w.clamp(1, MAX_CAPTURE_DIM);
    let h = target_h.clamp(1, MAX_CAPTURE_DIM);
    let rest = url.trim().strip_prefix("data:").or_else(|| {
        let trimmed = url.trim();
        trimmed
            .get(..5)
            .filter(|p| p.eq_ignore_ascii_case("data:"))
            .and_then(|_| trimmed.get(5..))
    })?;
    let (meta, payload) = rest.split_once(',')?;
    let mut is_svg = false;
    let mut is_base64 = false;
    for part in meta.split(';') {
        let tok = part.trim();
        if tok.eq_ignore_ascii_case("image/svg+xml") {
            is_svg = true;
        } else if tok.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        }
    }
    if !is_svg {
        return None;
    }
    let bytes = if is_base64 {
        crate::svg::decode_base64(payload.as_bytes())?
    } else {
        percent_decode_bytes(payload)
    };
    let svg_text = String::from_utf8(bytes).ok()?;
    let dom = crate::dom::parse_html_chunked(&svg_text);
    let svg_slot = dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))?
        .slot_index;
    let list = crate::svg::build_svg_display_list(&dom, svg_slot, w as f32, h as f32);
    let rgba = crate::svg::rasterize_svg_display_list_cpu(&list, w, h);
    (rgba.len() == (w as usize) * (h as usize) * 4).then_some((w, h, rgba))
}

fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(raw[i + 1]), hex_nibble(raw[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Paint a box's background directly, or clipped to its text glyphs when `background-clip: text` is set.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box_bg_or_text_clip(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    box_origin: (f64, f64),
    rect: KRect,
    radii: ScaledRadii,
    border_sides: &BorderSides,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if has_background_clip_text(style) {
        paint_background_clip_text_box(
            ctx,
            b,
            style,
            box_origin,
            rect,
            radii,
            border_sides,
            sx,
            sy,
            scale_min,
            resources,
        );
        return;
    }
    if let Some(bg) = b.background
        && let Some(paint) = color_with_opacity(bg, b.opacity)
    {
        ctx.set_paint(paint);
        fill_rect_or_rounded(ctx, rect, radii);
    }
    paint_box_background(
        ctx,
        b,
        style,
        rect,
        radii,
        border_sides,
        scale_min,
        resources,
    );
}

/// Render a box's background clipped to its text glyph alpha mask (`background-clip: text`).
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_background_clip_text_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    style: Option<&ComputedStyle>,
    box_origin: (f64, f64),
    rect: KRect,
    radii: ScaledRadii,
    border_sides: &BorderSides,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let x0 = rect.x0.floor();
    let y0 = rect.y0.floor();
    let w = (rect.x1 - x0).ceil().clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let h = (rect.y1 - y0).ceil().clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let (Ok(wu), Ok(hu)) = (u16::try_from(w), u16::try_from(h)) else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let local_rect = KRect::new(rect.x0 - x0, rect.y0 - y0, rect.x1 - x0, rect.y1 - y0);
    let local_origin = (box_origin.0 - x0, box_origin.1 - y0);

    let mut bg_ctx = RenderContext::new(wu, hu);
    if let Some(bg) = b.background
        && let Some(paint) = color_with_opacity(bg, b.opacity)
    {
        bg_ctx.set_paint(paint);
        fill_rect_or_rounded(&mut bg_ctx, local_rect, radii);
    }
    paint_box_background(
        &mut bg_ctx,
        b,
        style,
        local_rect,
        radii,
        border_sides,
        scale_min,
        resources,
    );
    let mut bg_rgba = render_transparent_rgba(bg_ctx, wu, hu);

    let white = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    let mut mask_box = b.clone();
    mask_box.color = Some(white);
    mask_box.background = None;
    for run in mask_box.inline_runs_mut() {
        run.color = Some(white);
        run.background = None;
        run.opacity = 1.0;
    }
    let mut mask_ctx = RenderContext::new(wu, hu);
    paint_box_text_and_inline(
        &mut mask_ctx,
        &mask_box,
        local_origin,
        local_rect,
        sx,
        sy,
        scale_min,
        resources,
    );
    let mask_rgba = render_transparent_rgba(mask_ctx, wu, hu);

    apply_alpha_mask_rgba(&mut bg_rgba, w, h, w, h, &mask_rgba);
    draw_raw_rgba_with_fit(
        ctx,
        w,
        h,
        &bg_rgba,
        KRect::new(x0, y0, x0 + f64::from(w), y0 + f64::from(h)),
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    );
}

/// Resolve the owning element `(slot, style)` when `run_slot` (or its parent element if
/// `run_slot` is a text node) declares `background-clip: text`.
pub(super) fn resolve_bg_clip_text_owner<'a>(
    run_slot: u32,
    resources: &'a SceneResources<'_, '_, '_>,
) -> Option<(u32, &'a crate::css::ComputedStyle)> {
    let styles = resources.styles?;
    if let Some(st) = styles.get(&run_slot)
        && has_background_clip_text(Some(st))
    {
        return Some((run_slot, st));
    }
    let dom = resources.dom?;
    let slot = dom.get(run_slot)?;
    if matches!(slot.kind, crate::dom::NodeKind::Text(_))
        && let Some(parent_st) = styles.get(&slot.parent)
        && has_background_clip_text(Some(parent_st))
    {
        return Some((slot.parent, parent_st));
    }
    None
}

/// Render an inline run's element background clipped to the run's glyph alpha mask.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_background_clip_text_run(
    ctx: &mut RenderContext,
    st: &ComputedStyle,
    run_text: &str,
    run_slot: u32,
    run_rect: KRect,
    gradient_rect: KRect,
    container_w: f32,
    font_px: f32,
    paint_style: TextPaintStyle,
    scale_min: f32,
    text_decoration: crate::css::TextDecoration,
    opacity: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let x0 = run_rect.x0.floor();
    let y0 = run_rect.y0.floor();
    let w = (run_rect.x1 - x0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let h = (run_rect.y1 - y0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let (Ok(wu), Ok(hu)) = (u16::try_from(w), u16::try_from(h)) else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let local_rect = KRect::new(
        run_rect.x0 - x0,
        run_rect.y0 - y0,
        run_rect.x1 - x0,
        run_rect.y1 - y0,
    );
    let local_grad_rect = KRect::new(
        gradient_rect.x0 - x0,
        gradient_rect.y0 - y0,
        gradient_rect.x1 - x0,
        gradient_rect.y1 - y0,
    );
    let mut bg_rgba = render_style_background_rgba(st, wu, hu, local_grad_rect, opacity, resources);

    let white = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    let white_paint = AlphaColor::<Srgb>::from_rgba8(255, 255, 255, 255);
    let mut mask_ctx = RenderContext::new(wu, hu);
    let mut extras = text_extras_from_style(Some(st), container_w);
    extras.text_transform = TextTransform::None;
    extras.text_decoration = text_decoration;
    let mask_style = TextPaintStyle {
        white_space: WhiteSpace::NoWrap,
        text_overflow_ellipsis: false,
        ..paint_style
    };
    let paint_max_x = local_rect.x1 + 1.0;
    if let Some(ref elem_font) = resources.resolve_element_font(run_slot, Some(run_text)) {
        paint_single_line_text_and_extras(
            &mut mask_ctx,
            elem_font,
            run_text,
            local_rect,
            paint_max_x,
            font_px,
            white_paint,
            white,
            1.0,
            scale_min,
            mask_style,
            &extras,
        );
    } else if let Some(default_font) = resources.font {
        paint_single_line_text_and_extras(
            &mut mask_ctx,
            default_font,
            run_text,
            local_rect,
            paint_max_x,
            font_px,
            white_paint,
            white,
            1.0,
            scale_min,
            mask_style,
            &extras,
        );
    }
    let mask_rgba = render_transparent_rgba(mask_ctx, wu, hu);
    apply_alpha_mask_rgba(&mut bg_rgba, w, h, w, h, &mask_rgba);
    draw_raw_rgba_with_fit(
        ctx,
        w,
        h,
        &bg_rgba,
        KRect::new(x0, y0, x0 + f64::from(w), y0 + f64::from(h)),
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    );
}

fn render_style_background_rgba(
    st: &ComputedStyle,
    wu: u16,
    hu: u16,
    local_rect: KRect,
    opacity: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> Vec<u8> {
    let mut bg_ctx = RenderContext::new(wu, hu);
    if let Some(bg) = st.background
        && let Some(paint) = color_with_opacity(bg, opacity)
    {
        bg_ctx.set_paint(paint);
        bg_ctx.fill_rect(&local_rect);
    }
    if !st.background_layers.is_empty() {
        paint_background_layers(
            &mut bg_ctx,
            &st.background_layers,
            local_rect,
            local_rect,
            local_rect,
            RoundedRectRadii::from_single_radius(0.0),
            resources.images,
            resources.base_url,
            opacity,
        );
    } else if let Some(ref grad) = st.background_gradient {
        super::image_paint::paint_linear_gradient_ext(
            &mut bg_ctx,
            local_rect,
            RoundedRectRadii::from_single_radius(0.0),
            grad,
            opacity,
        );
    }
    render_transparent_rgba(bg_ctx, wu, hu)
}

fn render_transparent_rgba(mut ctx: RenderContext, wu: u16, hu: u16) -> Vec<u8> {
    ctx.flush();
    crate::display_plan::record_raster_alloc();
    let mut pixmap = Pixmap::new(wu, hu);
    let mut res = Resources::new();
    ctx.render_with(
        &mut pixmap,
        &mut res,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    pixmap.take_rgba8(ImageAlphaType::Alpha)
}

/// Resolve a box's `mask-image` (from `resources.images` or inline `data:image/svg+xml`)
/// and paint it through that alpha mask.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_paint_masked_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: Option<&ComputedStyle>,
    mask: &crate::css::MaskSpec,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let decoded_mask = resources.images.and_then(|cache| {
        mask.images.iter().find_map(|img| {
            img.resolved_url(1.0)
                .and_then(|u| cache.peek_resolved(resources.base_url, u))
        })
    });
    if let Some(mask_img) = decoded_mask {
        paint_masked_box(
            ctx,
            b,
            st,
            mask_img.width,
            mask_img.height,
            &mask_img.rgba,
            box_origin,
            rect,
            sx,
            sy,
            scale_min,
            resources,
        );
        return;
    }
    let mw = rect.width().ceil().clamp(1.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let mh = rect.height().ceil().clamp(1.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    if let Some((sw, sh, srgba)) = mask.images.iter().find_map(|img| {
        img.resolved_url(1.0)
            .and_then(|u| decode_svg_data_url_mask(u, mw, mh))
    }) {
        paint_masked_box(
            ctx, b, st, sw, sh, &srgba, box_origin, rect, sx, sy, scale_min, resources,
        );
    }
}

/// Render a box into an offscreen buffer, multiply its alpha by `mask_rgba`, and composite.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_masked_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: Option<&ComputedStyle>,
    mask_w: u32,
    mask_h: u32,
    mask_rgba: &[u8],
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if mask_w == 0 || mask_h == 0 {
        return;
    }
    let pad = st.map_or(0.0, |style| filter_outset_px(&style.filters, scale_min));
    let x0 = (rect.x0 - pad).floor();
    let y0 = (rect.y0 - pad).floor();
    let w = (rect.x1 + pad - x0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let h = (rect.y1 + pad - y0)
        .ceil()
        .clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let (Ok(wu), Ok(hu)) = (u16::try_from(w), u16::try_from(h)) else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let mut sub = RenderContext::new(wu, hu);
    let local_rect = KRect::new(rect.x0 - x0, rect.y0 - y0, rect.x1 - x0, rect.y1 - y0);
    let local_origin = (box_origin.0 - x0, box_origin.1 - y0);
    paint_single_box_unfiltered(
        &mut sub,
        b,
        st,
        local_origin,
        local_rect,
        sx,
        sy,
        scale_min,
        resources,
    );
    let mut rgba = render_transparent_rgba(sub, wu, hu);
    apply_alpha_mask_rgba(&mut rgba, w, h, mask_w, mask_h, mask_rgba);
    if let Some(style) = st
        && !style.filters.is_empty()
    {
        apply_filters_to_rgba(&mut rgba, w, h, &style.filters, scale_min);
    }
    draw_raw_rgba_with_fit(
        ctx,
        w,
        h,
        &rgba,
        KRect::new(x0, y0, x0 + f64::from(w), y0 + f64::from(h)),
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    );
}

/// Snapshot the rendered backdrop behind `b`, apply `st.backdrop_filters`, and draw the filtered
/// patch clipped to `b`'s border-radius box before `b` paints its own surface.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_backdrop_filter(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: &ComputedStyle,
    rect: KRect,
    w_u16: u16,
    h_u16: u16,
    scale_min: f32,
    clear_color: AlphaColor<Srgb>,
) {
    let canvas_w = usize::from(w_u16);
    let canvas_h = usize::from(h_u16);
    let rx0 = rect.x0.floor().clamp(0.0, canvas_w as f64) as usize;
    let ry0 = rect.y0.floor().clamp(0.0, canvas_h as f64) as usize;
    let rx1 = rect.x1.ceil().clamp(0.0, canvas_w as f64) as usize;
    let ry1 = rect.y1.ceil().clamp(0.0, canvas_h as f64) as usize;
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }
    let pad = filter_outset_px(&st.backdrop_filters, scale_min).ceil() as usize;
    let px0 = rx0.saturating_sub(pad);
    let py0 = ry0.saturating_sub(pad);
    let px1 = (rx1 + pad).min(canvas_w);
    let py1 = (ry1 + pad).min(canvas_h);
    let pw = (px1 - px0) as u32;
    let ph = (py1 - py0) as u32;
    if pw == 0 || ph == 0 {
        return;
    }

    ctx.flush();
    crate::display_plan::record_raster_alloc();
    let mut snap = Pixmap::new(w_u16, h_u16);
    let mut res = Resources::new();
    ctx.render_with(
        &mut snap,
        &mut res,
        RasterizerSettings {
            target_init: TargetInit::Clear(clear_color),
            ..Default::default()
        },
    );
    let full = snap.take_rgba8(ImageAlphaType::Alpha);
    let mut patch = Vec::with_capacity((pw as usize) * (ph as usize) * 4);
    for y in py0..py1 {
        let start = (y * canvas_w + px0) * 4;
        let end = (y * canvas_w + px1) * 4;
        patch.extend_from_slice(&full[start..end]);
    }
    apply_filters_to_rgba(&mut patch, pw, ph, &st.backdrop_filters, scale_min);

    let cw = (rx1 - rx0) as u32;
    let ch = (ry1 - ry0) as u32;
    let mut cropped = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
    let ox = rx0 - px0;
    let oy = ry0 - py0;
    for y in 0..(ch as usize) {
        let start = ((oy + y) * (pw as usize) + ox) * 4;
        let end = start + (cw as usize) * 4;
        cropped.extend_from_slice(&patch[start..end]);
    }
    let dst = KRect::new(rx0 as f64, ry0 as f64, rx1 as f64, ry1 as f64);
    let radii = scale_border_radii(b.border_radii(), rect, scale_min);
    let clip_path = rounded_rect_path(rect, radii);
    let _ = st;
    ctx.push_clip_path(&clip_path);
    draw_raw_rgba_with_fit(
        ctx,
        cw,
        ch,
        &cropped,
        dst,
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    );
    ctx.pop_clip();
}

fn apply_alpha_mask_rgba(rgba: &mut [u8], w: u32, h: u32, mw: u32, mh: u32, mrgba: &[u8]) {
    if mw == 0 || mh == 0 || mrgba.len() < (mw as usize) * (mh as usize) * 4 {
        return;
    }
    for y in 0..h {
        let my = ((y as u64) * (mh as u64) / (h.max(1) as u64)).min((mh - 1) as u64) as usize;
        for x in 0..w {
            let mx = ((x as u64) * (mw as u64) / (w.max(1) as u64)).min((mw - 1) as u64) as usize;
            let mask_a = mrgba[(my * (mw as usize) + mx) * 4 + 3];
            let dst_idx = ((y as usize) * (w as usize) + (x as usize)) * 4 + 3;
            if let Some(a) = rgba.get_mut(dst_idx) {
                *a = ((u16::from(*a) * u16::from(mask_a) + 127) / 255) as u8;
            }
        }
    }
}

/// Whether the text of `b` is secret only through `-webkit-text-security`.
///
/// Text painting has no dots for it, so such a box stays covered in every image. Password fields
/// never paint their value and need no cover.
pub(super) fn hides_text_only_by_style(
    b: &LayoutBox,
    resources: &SceneResources<'_, '_, '_>,
) -> bool {
    let (Some(dom), Some(styles)) = (resources.dom, resources.styles) else {
        return true;
    };
    let mut slot_index = b.slot_index;
    while let Some(slot) = dom.get(slot_index) {
        if let Some(style) = styles.get(&slot_index) {
            let is_password = slot
                .attr("type")
                .is_some_and(|ty| ty.eq_ignore_ascii_case("password"));
            return style.webkit_text_security && !is_password;
        }
        slot_index = slot.parent;
    }
    true
}

/// Intersect legacy CSS `clip: rect(top, right, bottom, left)` with `rect` in device pixels.
pub(super) fn legacy_clip_bounds(
    clip: [Option<f32>; 4],
    rect: KRect,
    sx: f32,
    sy: f32,
) -> Option<KRect> {
    let [top, right, bottom, left] = clip;
    let x0 = left.map_or(rect.x0, |v| rect.x0 + f64::from(v * sx));
    let y0 = top.map_or(rect.y0, |v| rect.y0 + f64::from(v * sy));
    let x1 = right.map_or(rect.x1, |v| rect.x0 + f64::from(v * sx));
    let y1 = bottom.map_or(rect.y1, |v| rect.y0 + f64::from(v * sy));
    let clipped = KRect::new(
        x0.max(rect.x0),
        y0.max(rect.y0),
        x1.min(rect.x1),
        y1.min(rect.y1),
    );
    (clipped.x1 > clipped.x0 && clipped.y1 > clipped.y0).then_some(clipped)
}

pub(super) fn is_svg_data_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed
        .get(..18)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml"))
}

fn svg_data_url_intrinsic_size(url: &str) -> Option<(f64, f64)> {
    let rest = url.trim().get(5..)?;
    let (meta, payload) = rest.split_once(',')?;
    let is_base64 = meta
        .split(';')
        .any(|t| t.trim().eq_ignore_ascii_case("base64"));
    let bytes = if is_base64 {
        crate::svg::decode_base64(payload.as_bytes())?
    } else {
        percent_decode_bytes(payload)
    };
    let text = String::from_utf8(bytes).ok()?;
    let dom = crate::dom::parse_html_chunked(&text);
    let slot = dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))?;
    let parse_dim = |name: &str| {
        slot.attr(name).and_then(|v| {
            let trimmed = v.trim();
            let num = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
            num.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.0)
        })
    };
    if let (Some(w), Some(h)) = (parse_dim("width"), parse_dim("height")) {
        return Some((w, h));
    }
    let vb = slot.attr("viewBox")?;
    let mut parts = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok());
    let (_, _, vw, vh) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0).then_some((vw, vh))
}

pub(super) fn paint_svg_data_url_background(
    ctx: &mut RenderContext,
    url: &str,
    layer: &BackgroundLayer,
    origin_rect: KRect,
    opacity: f32,
) {
    let (nat_w, nat_h) = svg_data_url_intrinsic_size(url)
        .unwrap_or((origin_rect.width().max(1.0), origin_rect.height().max(1.0)));
    let (tw, th) = resolve_background_size(
        layer.size,
        nat_w,
        nat_h,
        origin_rect.width(),
        origin_rect.height(),
    );
    let w_px = tw.round().clamp(1.0, 2048.0) as u32;
    let h_px = th.round().clamp(1.0, 2048.0) as u32;
    let Some((rw, rh, rgba)) = decode_svg_data_url_mask(url, w_px, h_px) else {
        return;
    };
    let (Ok(w_u16), Ok(h_u16)) = (u16::try_from(rw), u16::try_from(rh)) else {
        return;
    };
    let pixmap = Arc::new(Pixmap::from_parts(
        rgba,
        w_u16,
        h_u16,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    ));
    paint_tiled_pixmap(ctx, pixmap, rw, rh, layer, origin_rect, opacity);
}
