//! CSS `mask-image` alpha masking, legacy `clip: rect(...)`, and canvas background helpers.

use vello_cpu::color::AlphaColor;
use vello_cpu::kurbo::Rect as KRect;
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::css::{BackgroundImage, Color, ComputedStyle, ObjectFit, ObjectPosition};
use crate::images::DecodedImage;
use crate::layout::LayoutBox;

use super::backend::{MAX_CAPTURE_DIM, paint_single_box_unfiltered};
use super::image_paint::{apply_filters_to_rgba, draw_raw_rgba_with_fit};
use super::scaled::SceneResources;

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

/// Render a box into an offscreen buffer, multiply its alpha by `mask_img`, and composite.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_masked_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: &ComputedStyle,
    mask_img: &DecodedImage,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    if mask_img.width == 0 || mask_img.height == 0 {
        return;
    }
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
    apply_alpha_mask(&mut rgba, w, h, mask_img);
    if !st.filters.is_empty() {
        apply_filters_to_rgba(&mut rgba, w, h, &st.filters, scale_min);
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

fn apply_alpha_mask(rgba: &mut [u8], w: u32, h: u32, mask_img: &DecodedImage) {
    let mw = mask_img.width;
    let mh = mask_img.height;
    let mrgba: &[u8] = &mask_img.rgba;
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
