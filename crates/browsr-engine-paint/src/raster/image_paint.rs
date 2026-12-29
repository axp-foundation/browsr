//! Layered backgrounds, gradients, `object-fit`, `clip-path`, and 9-slice `border-image`.

use std::sync::Arc;

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{
    Affine, BezPath, Circle, Ellipse, Rect as KRect, RoundedRect, RoundedRectRadii, Shape,
};
use vello_cpu::peniko::{
    ColorStop, Extend, Fill, Gradient, ImageAlphaType, ImageQuality, ImageSampler,
};
use vello_cpu::{Image, ImageSource, PixelMetadata, Pixmap, RenderContext};

use crate::css::{
    BackgroundBox, BackgroundImage, BackgroundLayer, BackgroundPosition, BackgroundRepeatMode,
    BackgroundSize, ClipPath, ConicGradient, CornerRadius, Length, LinearGradient, ObjectFit,
    ObjectPosition, RadialGradient, RadialShape, RadialSize,
};
use crate::images::{DecodedImage, DecodedImageCache};

use super::backend::color_with_opacity;
pub use super::image_filters::{apply_filters_to_rgba, filter_outset_px, paint_border_image};
use super::mask_paint::{is_svg_data_url, paint_svg_data_url_background};

const MAX_REPEAT_TILES_PER_AXIS: usize = 512;

/// Computed destination rectangle and optional source crop for `object-fit`/`object-position`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectFitPlacement {
    /// Rectangle in target coordinates where the full uncropped image maps.
    pub dst_rect: KRect,
    /// Optional visible region in natural source pixel coordinates when cropped.
    pub src_crop: Option<KRect>,
}

/// Compute `object-fit` and `object-position` placement for a `(nat_w, nat_h)` image in `dst`.
#[must_use]
pub fn compute_object_fit_geometry(
    nat_w: u32,
    nat_h: u32,
    dst: KRect,
    fit: ObjectFit,
    pos: ObjectPosition,
) -> ObjectFitPlacement {
    if nat_w == 0 || nat_h == 0 || dst.width() <= 0.0 || dst.height() <= 0.0 {
        return ObjectFitPlacement {
            dst_rect: KRect::ZERO,
            src_crop: None,
        };
    }
    let (nw, nh, dw, dh) = (
        f64::from(nat_w),
        f64::from(nat_h),
        dst.width(),
        dst.height(),
    );
    let eff = match fit {
        ObjectFit::ScaleDown if nw <= dw && nh <= dh => ObjectFit::None,
        ObjectFit::ScaleDown => ObjectFit::Contain,
        other => other,
    };
    let (draw_w, draw_h) = match eff {
        ObjectFit::Fill => {
            return ObjectFitPlacement {
                dst_rect: dst,
                src_crop: None,
            };
        }
        ObjectFit::None | ObjectFit::ScaleDown => (nw, nh),
        ObjectFit::Contain => {
            let s = (dw / nw).min(dh / nh);
            (nw * s, nh * s)
        }
        ObjectFit::Cover => {
            let s = (dw / nw).max(dh / nh);
            (nw * s, nh * s)
        }
    };
    let ox = resolve_pos_offset(pos.x, dw, draw_w);
    let oy = resolve_pos_offset(pos.y, dh, draw_h);
    let dst_rect = KRect::new(
        dst.x0 + ox,
        dst.y0 + oy,
        dst.x0 + ox + draw_w,
        dst.y0 + oy + draw_h,
    );
    let vis = dst_rect.intersect(dst);
    let src_crop = (vis.width() > 0.0 && vis.height() > 0.0)
        .then_some(vis)
        .and_then(|vis| {
            let same = (vis.x0 - dst_rect.x0).abs() < 0.01
                && (vis.y0 - dst_rect.y0).abs() < 0.01
                && (vis.x1 - dst_rect.x1).abs() < 0.01
                && (vis.y1 - dst_rect.y1).abs() < 0.01;
            (!same).then(|| {
                KRect::new(
                    (vis.x0 - dst_rect.x0) / draw_w * nw,
                    (vis.y0 - dst_rect.y0) / draw_h * nh,
                    (vis.x1 - dst_rect.x0) / draw_w * nw,
                    (vis.y1 - dst_rect.y0) / draw_h * nh,
                )
            })
        });
    ObjectFitPlacement { dst_rect, src_crop }
}

/// Resolve CSS `background-size` against natural image dimensions and positioning area.
#[must_use]
pub fn resolve_background_size(
    size: BackgroundSize,
    nat_w: f64,
    nat_h: f64,
    area_w: f64,
    area_h: f64,
) -> (f64, f64) {
    if nat_w <= 0.0 || nat_h <= 0.0 || area_w <= 0.0 || area_h <= 0.0 {
        return (area_w.max(0.0), area_h.max(0.0));
    }
    match size {
        BackgroundSize::Auto => (nat_w, nat_h),
        BackgroundSize::Cover => {
            let s = (area_w / nat_w).max(area_h / nat_h);
            (nat_w * s, nat_h * s)
        }
        BackgroundSize::Contain => {
            let s = (area_w / nat_w).min(area_h / nat_h);
            (nat_w * s, nat_h * s)
        }
        BackgroundSize::Explicit { width, height } => match (width, height) {
            (Length::Auto, Length::Auto) => (nat_w, nat_h),
            (w, Length::Auto) => {
                let tw = resolve_length_px(w, area_w).max(0.0);
                (tw, tw * (nat_h / nat_w))
            }
            (Length::Auto, h) => {
                let th = resolve_length_px(h, area_h).max(0.0);
                (th * (nat_w / nat_h), th)
            }
            (w, h) => (
                resolve_length_px(w, area_w).max(0.0),
                resolve_length_px(h, area_h).max(0.0),
            ),
        },
    }
}

/// Resolve CSS `background-position` anchor offset within the positioning area.
#[must_use]
pub fn resolve_background_position(
    pos: BackgroundPosition,
    area_w: f64,
    area_h: f64,
    tile_w: f64,
    tile_h: f64,
) -> (f64, f64) {
    (
        resolve_pos_offset(pos.x, area_w, tile_w),
        resolve_pos_offset(pos.y, area_h, tile_h),
    )
}

/// Select the rect corresponding to `background-origin` or `background-clip`.
#[must_use]
pub fn resolve_background_box(
    box_kind: BackgroundBox,
    border_rect: KRect,
    padding_rect: KRect,
    content_rect: KRect,
) -> KRect {
    match box_kind {
        BackgroundBox::BorderBox => border_rect,
        BackgroundBox::PaddingBox => padding_rect,
        BackgroundBox::ContentBox => content_rect,
    }
}

/// Paint multiple CSS `background-image` layers bottom-to-top with full sizing, positioning,
/// repeating, origin, and clip semantics.
#[allow(clippy::too_many_arguments)]
pub fn paint_background_layers(
    ctx: &mut RenderContext,
    layers: &[BackgroundLayer],
    border_rect: KRect,
    padding_rect: KRect,
    content_rect: KRect,
    radii: RoundedRectRadii,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    opacity: f32,
) {
    for layer in layers.iter().rev() {
        if matches!(layer.image, BackgroundImage::None) {
            continue;
        }
        let clip_rect = resolve_background_box(layer.clip, border_rect, padding_rect, content_rect);
        let origin_rect =
            resolve_background_box(layer.origin, border_rect, padding_rect, content_rect);
        if clip_rect.width() <= 0.0
            || clip_rect.height() <= 0.0
            || origin_rect.width() <= 0.0
            || origin_rect.height() <= 0.0
        {
            continue;
        }
        let clip_radii = inset_radii_for_box(radii, border_rect, clip_rect);
        push_rounded_clip(ctx, clip_rect, clip_radii);
        match &layer.image {
            BackgroundImage::None => {}
            BackgroundImage::Url(_) | BackgroundImage::ImageSet(_) => {
                if let Some(url) = layer.image.resolved_url(1.0) {
                    if let Some(decoded) = images.and_then(|c| c.peek_resolved(base_url, url)) {
                        paint_tiled_image(ctx, &decoded, layer, origin_rect, opacity);
                    } else if is_svg_data_url(url) {
                        paint_svg_data_url_background(ctx, url, layer, origin_rect, opacity);
                    }
                }
            }
            BackgroundImage::LinearGradient(grad) => {
                let (tw, th) = resolve_background_size(
                    layer.size,
                    origin_rect.width(),
                    origin_rect.height(),
                    origin_rect.width(),
                    origin_rect.height(),
                );
                let (ox, oy) = resolve_background_position(
                    layer.position,
                    origin_rect.width(),
                    origin_rect.height(),
                    tw,
                    th,
                );
                let g_rect = KRect::new(
                    origin_rect.x0 + ox,
                    origin_rect.y0 + oy,
                    origin_rect.x0 + ox + tw,
                    origin_rect.y0 + oy + th,
                );
                paint_linear_gradient_ext(ctx, g_rect, clip_radii, grad, opacity);
            }
            BackgroundImage::RadialGradient(grad) => {
                paint_radial_gradient(ctx, origin_rect, clip_radii, grad, opacity);
            }
            BackgroundImage::ConicGradient(grad) => {
                paint_conic_gradient(ctx, origin_rect, clip_radii, grad, opacity);
            }
            BackgroundImage::LightDark(_, _) => {}
        }
        ctx.pop_clip();
    }
}

/// Paint a CSS `linear-gradient(...)` into `rect` clipped by `radii`.
pub fn paint_linear_gradient_ext(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: RoundedRectRadii,
    grad: &LinearGradient,
    opacity: f32,
) {
    if grad.stops.len() < 2 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let rad = f64::from(grad.angle_deg).to_radians();
    let (dx, dy) = (rad.sin(), -rad.cos());
    let (cx, cy) = (0.5 * (rect.x0 + rect.x1), 0.5 * (rect.y0 + rect.y1));
    let half = 0.5 * (rect.width() * dx.abs() + rect.height() * dy.abs());
    let mut gradient = Gradient::new_linear(
        (cx - dx * half, cy - dy * half),
        (cx + dx * half, cy + dy * half),
    );
    gradient
        .stops
        .extend(build_color_stops(&grad.stops, opacity));
    ctx.set_paint(gradient);
    fill_rounded_or_rect(ctx, rect, radii);
}

/// Paint a CSS `radial-gradient(...)` into `rect` clipped by `radii`.
pub fn paint_radial_gradient(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: RoundedRectRadii,
    grad: &RadialGradient,
    opacity: f32,
) {
    if grad.stops.len() < 2 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let cx = rect.x0 + resolve_length_px(grad.center.x, rect.width());
    let cy = rect.y0 + resolve_length_px(grad.center.y, rect.height());
    let (rx, ry) = resolve_radial_radii(grad, rect, cx, cy);
    if rx <= 0.01 || ry <= 0.01 {
        return;
    }
    let mut gradient = Gradient::new_radial((0.0, 0.0), 1.0);
    gradient
        .stops
        .extend(build_color_stops(&grad.stops, opacity));
    ctx.set_paint_transform(Affine::scale_non_uniform(rx, ry).then_translate((cx, cy).into()));
    ctx.set_paint(gradient);
    fill_rounded_or_rect(ctx, rect, radii);
    ctx.reset_paint_transform();
}

/// Paint a CSS `conic-gradient(...)` into `rect` clipped by `radii`.
pub fn paint_conic_gradient(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: RoundedRectRadii,
    grad: &ConicGradient,
    opacity: f32,
) {
    if grad.stops.len() < 2 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let cx = rect.x0 + resolve_length_px(grad.center.x, rect.width());
    let cy = rect.y0 + resolve_length_px(grad.center.y, rect.height());
    let start_rad = (grad.angle_deg - 90.0).to_radians();
    let mut gradient = Gradient::new_sweep((cx, cy), start_rad, start_rad + std::f32::consts::TAU);
    gradient
        .stops
        .extend(build_color_stops(&grad.stops, opacity));
    ctx.set_paint(gradient);
    fill_rounded_or_rect(ctx, rect, radii);
}

/// Draw a [`DecodedImage`] inside `dst` using `object-fit` and `object-position`.
pub fn draw_decoded_image_with_fit(
    ctx: &mut RenderContext,
    img: &DecodedImage,
    dst: KRect,
    fit: ObjectFit,
    pos: ObjectPosition,
    opacity: f32,
) {
    if !opacity.is_finite() || img.width == 0 || img.height == 0 {
        return;
    }
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return;
    }
    if let Some(pixmap) = img.cached_pixmap() {
        draw_pixmap_with_fit(ctx, pixmap, img.width, img.height, dst, fit, pos, alpha);
    }
}

/// Draw raw unpremultiplied RGBA8 pixels inside `dst` using `object-fit` and `object-position`.
#[allow(clippy::too_many_arguments)]
pub fn draw_raw_rgba_with_fit(
    ctx: &mut RenderContext,
    width: u32,
    height: u32,
    rgba: &[u8],
    dst: KRect,
    fit: ObjectFit,
    pos: ObjectPosition,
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
    draw_pixmap_with_fit(ctx, pixmap, width, height, dst, fit, pos, alpha);
    true
}

/// Build a [`BezPath`] matching `clip` relative to `rect`.
#[must_use]
pub fn build_clip_path_bezpath(clip: &ClipPath, rect: KRect, scale_min: f32) -> Option<BezPath> {
    let (w, h) = (rect.width(), rect.height());
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    match clip {
        ClipPath::None | ClipPath::Url(_) => None,
        ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            radii,
        } => {
            let x0 = rect.x0 + resolve_length_px(*left, w);
            let y0 = rect.y0 + resolve_length_px(*top, h);
            let inner = KRect::new(
                x0,
                y0,
                (rect.x1 - resolve_length_px(*right, w)).max(x0),
                (rect.y1 - resolve_length_px(*bottom, h)).max(y0),
            );
            let s = f64::from(scale_min.max(0.0));
            let max_r = 0.5 * inner.width().min(inner.height());
            let rad_x = |c: CornerRadius| {
                (f64::from(c.rx.max(0.0)) * s
                    + inner.width() * f64::from(c.rx_pct.max(0.0)) / 100.0)
                    .min(max_r)
            };
            let rr = RoundedRectRadii::new(
                rad_x(radii.top_left),
                rad_x(radii.top_right),
                rad_x(radii.bottom_right),
                rad_x(radii.bottom_left),
            );
            Some(RoundedRect::from_rect(inner, rr).to_path(0.1))
        }
        ClipPath::Circle { radius, center } => {
            let cx = rect.x0 + resolve_length_px(center.x, w);
            let cy = rect.y0 + resolve_length_px(center.y, h);
            let ref_len = ((w * w + h * h) * 0.5).sqrt();
            let r = match *radius {
                Length::Auto => (cx - rect.x0)
                    .abs()
                    .min((rect.x1 - cx).abs())
                    .min((cy - rect.y0).abs())
                    .min((rect.y1 - cy).abs()),
                other => resolve_length_px(other, ref_len).max(0.0),
            };
            Some(Circle::new((cx, cy), r).to_path(0.1))
        }
        ClipPath::Ellipse { rx, ry, center } => {
            let cx = rect.x0 + resolve_length_px(center.x, w);
            let cy = rect.y0 + resolve_length_px(center.y, h);
            let erx = match *rx {
                Length::Auto => (cx - rect.x0).abs().min((rect.x1 - cx).abs()),
                other => resolve_length_px(other, w).max(0.0),
            };
            let ery = match *ry {
                Length::Auto => (cy - rect.y0).abs().min((rect.y1 - cy).abs()),
                other => resolve_length_px(other, h).max(0.0),
            };
            Some(Ellipse::new((cx, cy), (erx, ery), 0.0).to_path(0.1))
        }
        ClipPath::Polygon { points, .. } if points.len() >= 3 => {
            let mut path = BezPath::new();
            for (i, &(px, py)) in points.iter().enumerate() {
                let pt = (
                    rect.x0 + resolve_length_px(px, w),
                    rect.y0 + resolve_length_px(py, h),
                );
                if i == 0 {
                    path.move_to(pt);
                } else {
                    path.line_to(pt);
                }
            }
            path.close_path();
            Some(path)
        }
        ClipPath::Polygon { .. } => None,
    }
}

/// Push a CSS `clip-path` onto `ctx`. Returns `true` when `pop_clip` must be called later.
pub fn apply_clip_path(
    ctx: &mut RenderContext,
    clip: &ClipPath,
    rect: KRect,
    scale_min: f32,
) -> bool {
    let Some(path) = build_clip_path_bezpath(clip, rect, scale_min) else {
        return false;
    };
    let even_odd = matches!(clip, ClipPath::Polygon { even_odd: true, .. });
    if even_odd {
        ctx.set_fill_rule(Fill::EvenOdd);
    }
    ctx.push_clip_path(&path);
    if even_odd {
        ctx.set_fill_rule(Fill::NonZero);
    }
    true
}

// --- Internal helpers ---

fn paint_tiled_image(
    ctx: &mut RenderContext,
    img: &DecodedImage,
    layer: &BackgroundLayer,
    origin_rect: KRect,
    opacity: f32,
) {
    let Some(pixmap) = img.cached_pixmap() else {
        return;
    };
    paint_tiled_pixmap(
        ctx,
        pixmap,
        img.width,
        img.height,
        layer,
        origin_rect,
        opacity,
    );
}

pub(super) fn paint_tiled_pixmap(
    ctx: &mut RenderContext,
    pixmap: Arc<Pixmap>,
    img_w: u32,
    img_h: u32,
    layer: &BackgroundLayer,
    origin_rect: KRect,
    opacity: f32,
) {
    if img_w == 0 || img_h == 0 || !opacity.is_finite() {
        return;
    }
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return;
    }
    let (tw, th) = resolve_background_size(
        layer.size,
        f64::from(img_w),
        f64::from(img_h),
        origin_rect.width(),
        origin_rect.height(),
    );
    if tw <= 0.01 || th <= 0.01 {
        return;
    }
    let (ax, ay) = resolve_background_position(
        layer.position,
        origin_rect.width(),
        origin_rect.height(),
        tw,
        th,
    );
    let (step_w, xs) =
        compute_axis_tiles(origin_rect.x0, origin_rect.width(), tw, ax, layer.repeat.x);
    let (step_h, ys) =
        compute_axis_tiles(origin_rect.y0, origin_rect.height(), th, ay, layer.repeat.y);
    let brush = Image {
        image: ImageSource::Pixmap(pixmap),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha,
        },
    };
    let (sx, sy) = (step_w / f64::from(img_w), step_h / f64::from(img_h));
    ctx.set_paint(brush);
    for &y in &ys {
        for &x in &xs {
            ctx.set_paint_transform(
                Affine::scale_non_uniform(sx, sy).then_translate((x, y).into()),
            );
            ctx.fill_rect(&KRect::new(x, y, x + step_w, y + step_h));
        }
    }
    ctx.reset_paint_transform();
}

fn compute_axis_tiles(
    origin: f64,
    area: f64,
    tile: f64,
    anchor: f64,
    mode: BackgroundRepeatMode,
) -> (f64, Vec<f64>) {
    match mode {
        BackgroundRepeatMode::NoRepeat => (tile, vec![origin + anchor]),
        BackgroundRepeatMode::Round => {
            let count = (area / tile)
                .round()
                .max(1.0)
                .min(MAX_REPEAT_TILES_PER_AXIS as f64);
            let scaled = area / count;
            (
                scaled,
                (0..count as usize)
                    .map(|i| origin + (i as f64) * scaled)
                    .collect(),
            )
        }
        BackgroundRepeatMode::Space if tile <= area => {
            let count = ((area / tile).floor() as usize).clamp(1, MAX_REPEAT_TILES_PER_AXIS);
            if count == 1 {
                return (tile, vec![origin + anchor]);
            }
            let gap = (area - (count as f64) * tile) / ((count - 1) as f64);
            (
                tile,
                (0..count)
                    .map(|i| origin + (i as f64) * (tile + gap))
                    .collect(),
            )
        }
        BackgroundRepeatMode::Space => (tile, vec![origin + anchor]),
        BackgroundRepeatMode::Repeat => {
            let mut cur = origin + anchor;
            while cur > origin {
                cur -= tile;
            }
            let mut out = Vec::new();
            while cur < origin + area && out.len() < MAX_REPEAT_TILES_PER_AXIS {
                out.push(cur);
                cur += tile;
            }
            (tile, out)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pixmap_with_fit(
    ctx: &mut RenderContext,
    pixmap: Arc<Pixmap>,
    nat_w: u32,
    nat_h: u32,
    dst: KRect,
    fit: ObjectFit,
    pos: ObjectPosition,
    alpha: f32,
) {
    let placement = compute_object_fit_geometry(nat_w, nat_h, dst, fit, pos);
    let draw = placement.dst_rect;
    if draw.width() <= 0.0 || draw.height() <= 0.0 {
        return;
    }
    let needs_clip = placement.src_crop.is_some();
    if needs_clip {
        ctx.push_clip_rect(&dst);
    }
    let brush = Image {
        image: ImageSource::Pixmap(pixmap),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha,
        },
    };
    let (sx, sy) = (
        draw.width() / f64::from(nat_w),
        draw.height() / f64::from(nat_h),
    );
    ctx.set_paint_transform(
        Affine::scale_non_uniform(sx, sy).then_translate((draw.x0, draw.y0).into()),
    );
    ctx.set_paint(brush);
    ctx.fill_rect(&draw);
    ctx.reset_paint_transform();
    if needs_clip {
        ctx.pop_clip();
    }
}

fn resolve_radial_radii(grad: &RadialGradient, rect: KRect, cx: f64, cy: f64) -> (f64, f64) {
    let (dl, dr, dt, db) = (
        (cx - rect.x0).abs(),
        (rect.x1 - cx).abs(),
        (cy - rect.y0).abs(),
        (rect.y1 - cy).abs(),
    );
    let (nx, fx, ny, fy) = (dl.min(dr), dl.max(dr), dt.min(db), dt.max(db));
    let is_circle = grad.shape == RadialShape::Circle;
    match grad.size {
        RadialSize::Explicit(rx, ry) => {
            let rx_px = resolve_length_px(rx, rect.width()).max(0.0);
            (
                rx_px,
                ry.map_or(rx_px, |y| resolve_length_px(y, rect.height()).max(0.0)),
            )
        }
        RadialSize::ClosestSide if is_circle => (nx.min(ny), nx.min(ny)),
        RadialSize::FarthestSide if is_circle => (fx.max(fy), fx.max(fy)),
        RadialSize::ClosestCorner if is_circle => {
            let r = (nx * nx + ny * ny).sqrt();
            (r, r)
        }
        RadialSize::FarthestCorner if is_circle => {
            let r = (fx * fx + fy * fy).sqrt();
            (r, r)
        }
        RadialSize::ClosestSide => (nx, ny),
        RadialSize::FarthestSide => (fx, fy),
        RadialSize::ClosestCorner => (nx * std::f64::consts::SQRT_2, ny * std::f64::consts::SQRT_2),
        RadialSize::FarthestCorner => {
            (fx * std::f64::consts::SQRT_2, fy * std::f64::consts::SQRT_2)
        }
    }
}

fn build_color_stops(stops: &[crate::css::GradientStop], opacity: f32) -> Vec<ColorStop> {
    stops
        .iter()
        .map(|s| {
            let color = color_with_opacity(s.color, opacity).unwrap_or_else(|| {
                AlphaColor::<Srgb>::from_rgba8(s.color.r, s.color.g, s.color.b, 0)
            });
            ColorStop::from((s.position, color))
        })
        .collect()
}

fn resolve_length_px(len: Length, basis: f64) -> f64 {
    match len {
        Length::Auto => 0.0,
        Length::Px(px) => f64::from(px),
        Length::Percent(pct)
        | Length::Vw(pct)
        | Length::Vh(pct)
        | Length::Vmin(pct)
        | Length::Vmax(pct) => basis * f64::from(pct) / 100.0,
        Length::Calc { px, pct } => basis * f64::from(pct) / 100.0 + f64::from(px),
        Length::Math(id) => f64::from(crate::css::eval_calc(id, basis as f32)),
        Length::MinContent | Length::MaxContent | Length::FitContent(_) => 0.0,
    }
}

fn resolve_pos_offset(len: Length, area: f64, item: f64) -> f64 {
    match len {
        Length::Auto => 0.0,
        Length::Px(px) => f64::from(px),
        Length::Percent(pct) => (area - item) * f64::from(pct) / 100.0,
        Length::Calc { px, pct } => (area - item) * f64::from(pct) / 100.0 + f64::from(px),
        Length::Math(id) => f64::from(crate::css::eval_calc(id, (area - item) as f32)),
        Length::MinContent | Length::MaxContent | Length::FitContent(_) => 0.0,
        Length::Vw(v) | Length::Vh(v) | Length::Vmin(v) | Length::Vmax(v) => {
            area * f64::from(v) / 100.0
        }
    }
}

fn inset_radii_for_box(radii: RoundedRectRadii, border: KRect, inner: KRect) -> RoundedRectRadii {
    let dl = (inner.x0 - border.x0).max(0.0);
    let dt = (inner.y0 - border.y0).max(0.0);
    let dr = (border.x1 - inner.x1).max(0.0);
    let db = (border.y1 - inner.y1).max(0.0);
    RoundedRectRadii::new(
        (radii.top_left - dl.max(dt)).max(0.0),
        (radii.top_right - dr.max(dt)).max(0.0),
        (radii.bottom_right - dr.max(db)).max(0.0),
        (radii.bottom_left - dl.max(db)).max(0.0),
    )
}

fn is_rounded(r: RoundedRectRadii) -> bool {
    r.top_left > 0.01 || r.top_right > 0.01 || r.bottom_right > 0.01 || r.bottom_left > 0.01
}

fn push_rounded_clip(ctx: &mut RenderContext, rect: KRect, radii: RoundedRectRadii) {
    if is_rounded(radii) {
        ctx.push_clip_path(&RoundedRect::from_rect(rect, radii).to_path(0.1));
    } else {
        ctx.push_clip_rect(&rect);
    }
}

fn fill_rounded_or_rect(ctx: &mut RenderContext, rect: KRect, radii: RoundedRectRadii) {
    if is_rounded(radii) {
        ctx.fill_path(&RoundedRect::from_rect(rect, radii).to_path(0.1));
    } else {
        ctx.fill_rect(&rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_fit_geometry_covers_contain_cover_none_and_scale_down() {
        let dst = KRect::new(0.0, 0.0, 100.0, 100.0);
        let contain = compute_object_fit_geometry(
            200,
            100,
            dst,
            ObjectFit::Contain,
            ObjectPosition::center(),
        );
        assert_eq!(contain.dst_rect, KRect::new(0.0, 25.0, 100.0, 75.0));
        assert!(contain.src_crop.is_none());

        let cover =
            compute_object_fit_geometry(200, 100, dst, ObjectFit::Cover, ObjectPosition::center());
        assert_eq!(cover.dst_rect, KRect::new(-50.0, 0.0, 150.0, 100.0));
        assert_eq!(cover.src_crop, Some(KRect::new(50.0, 0.0, 150.0, 100.0)));

        let none =
            compute_object_fit_geometry(40, 20, dst, ObjectFit::None, ObjectPosition::center());
        assert_eq!(none.dst_rect, KRect::new(30.0, 40.0, 70.0, 60.0));

        let sd_small = compute_object_fit_geometry(
            40,
            20,
            dst,
            ObjectFit::ScaleDown,
            ObjectPosition::center(),
        );
        assert_eq!(sd_small.dst_rect, none.dst_rect);
        let sd_big = compute_object_fit_geometry(
            200,
            100,
            dst,
            ObjectFit::ScaleDown,
            ObjectPosition::center(),
        );
        assert_eq!(sd_big.dst_rect, contain.dst_rect);
    }

    #[test]
    fn background_size_cover_contain_and_explicit_auto_ratio() {
        assert_eq!(
            resolve_background_size(BackgroundSize::Cover, 200.0, 100.0, 100.0, 100.0),
            (200.0, 100.0)
        );
        assert_eq!(
            resolve_background_size(BackgroundSize::Contain, 200.0, 100.0, 100.0, 100.0),
            (100.0, 50.0)
        );
        assert_eq!(
            resolve_background_size(
                BackgroundSize::Explicit {
                    width: Length::Px(50.0),
                    height: Length::Auto
                },
                200.0,
                100.0,
                300.0,
                300.0
            ),
            (50.0, 25.0)
        );
    }
}
