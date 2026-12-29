//! Software RGBA8 pixel filters (`blur`, color matrices, `drop-shadow`) and 9-slice `border-image`.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::{
    BorderImageRepeat, BorderImageSpec, Color, CssFilter, DropShadowSpec, ObjectFit, ObjectPosition,
};
use crate::images::{DecodedImage, DecodedImageCache};

use super::image_paint::draw_raw_rgba_with_fit;

const MAX_BLUR_RADIUS_PX: usize = 64;

/// Compute the pixel outset needed around an offscreen box so blur and drop-shadow filters
/// are not clipped to the box border rect.
#[must_use]
pub fn filter_outset_px(filters: &[CssFilter], scale_min: f32) -> f64 {
    let scale = if scale_min.is_finite() && scale_min > 0.0 {
        scale_min
    } else {
        1.0
    };
    let mut pad = 0.0_f64;
    for filter in filters {
        match filter {
            CssFilter::Blur(px) if px.is_finite() && *px > 0.0 => {
                let radius = (*px * scale).round().clamp(0.0, MAX_BLUR_RADIUS_PX as f32);
                pad = pad.max(f64::from(radius) * 3.0);
            }
            CssFilter::DropShadow(spec) => {
                let blur = (spec.blur.max(0.0) * scale)
                    .round()
                    .clamp(0.0, MAX_BLUR_RADIUS_PX as f32);
                let reach = spec.offset_x.abs().max(spec.offset_y.abs()) * scale + blur * 3.0;
                pad = pad.max(f64::from(reach));
            }
            _ => {}
        }
    }
    pad.ceil().clamp(0.0, (MAX_BLUR_RADIUS_PX * 3) as f64)
}

/// Apply a sequence of CSS [`CssFilter`] effects in place to an unpremultiplied RGBA8 buffer.
pub fn apply_filters_to_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    filters: &[CssFilter],
    scale_min: f32,
) {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4));
    if expected != Some(rgba.len()) || width == 0 || height == 0 {
        return;
    }
    let scale = if scale_min.is_finite() && scale_min > 0.0 {
        scale_min
    } else {
        1.0
    };
    for filter in filters {
        match filter {
            CssFilter::Blur(px) => {
                let radius = ((px * scale).round().max(0.0) as usize).min(MAX_BLUR_RADIUS_PX);
                if radius > 0 {
                    box_blur_rgba(rgba, width as usize, height as usize, radius);
                }
            }
            CssFilter::DropShadow(spec) => {
                apply_drop_shadow(rgba, width as usize, height as usize, *spec, scale);
            }
            CssFilter::Url(_) | CssFilter::DropShadowCurrent { .. } => {}
            other => apply_color_filter(rgba, other),
        }
    }
}

fn apply_color_filter(rgba: &mut [u8], filter: &CssFilter) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let mut r = f32::from(px[0]) / 255.0;
        let mut g = f32::from(px[1]) / 255.0;
        let mut b = f32::from(px[2]) / 255.0;
        let mut a = f32::from(px[3]) / 255.0;
        match filter {
            CssFilter::Brightness(m) => (r, g, b) = (r * *m, g * *m, b * *m),
            CssFilter::Contrast(m) => {
                r = (r - 0.5) * *m + 0.5;
                g = (g - 0.5) * *m + 0.5;
                b = (b - 0.5) * *m + 0.5;
            }
            CssFilter::Grayscale(amt) => {
                let s = 1.0 - amt.clamp(0.0, 1.0);
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                (r, g, b) = (
                    lum + (r - lum) * s,
                    lum + (g - lum) * s,
                    lum + (b - lum) * s,
                );
            }
            CssFilter::Saturate(s) => {
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                (r, g, b) = (
                    lum + (r - lum) * *s,
                    lum + (g - lum) * *s,
                    lum + (b - lum) * *s,
                );
            }
            CssFilter::Sepia(amt) => {
                let t = amt.clamp(0.0, 1.0);
                let sr = r * 0.393 + g * 0.769 + b * 0.189;
                let sg = r * 0.349 + g * 0.686 + b * 0.168;
                let sb = r * 0.272 + g * 0.534 + b * 0.131;
                (r, g, b) = (r + (sr - r) * t, g + (sg - g) * t, b + (sb - b) * t);
            }
            CssFilter::Invert(amt) => {
                let t = amt.clamp(0.0, 1.0);
                (r, g, b) = (
                    r + (1.0 - 2.0 * r) * t,
                    g + (1.0 - 2.0 * g) * t,
                    b + (1.0 - 2.0 * b) * t,
                );
            }
            CssFilter::Opacity(amt) => a *= amt.clamp(0.0, 1.0),
            CssFilter::HueRotate(deg) => (r, g, b) = rotate_hue(r, g, b, *deg),
            CssFilter::Blur(_)
            | CssFilter::DropShadow(_)
            | CssFilter::DropShadowCurrent { .. }
            | CssFilter::Url(_) => {}
        }
        px[0] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[3] = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

fn rotate_hue(r: f32, g: f32, b: f32, deg: f32) -> (f32, f32, f32) {
    let (sin_a, cos_a) = deg.to_radians().sin_cos();
    let nr = r * (0.213 + cos_a * 0.787 - sin_a * 0.213)
        + g * (0.715 - cos_a * 0.715 - sin_a * 0.715)
        + b * (0.072 - cos_a * 0.072 + sin_a * 0.928);
    let ng = r * (0.213 - cos_a * 0.213 + sin_a * 0.143)
        + g * (0.715 + cos_a * 0.285 + sin_a * 0.140)
        + b * (0.072 - cos_a * 0.072 - sin_a * 0.283);
    let nb = r * (0.213 - cos_a * 0.213 - sin_a * 0.787)
        + g * (0.715 - cos_a * 0.715 + sin_a * 0.715)
        + b * (0.072 + cos_a * 0.928 + sin_a * 0.072);
    (nr, ng, nb)
}

fn box_blur_rgba(rgba: &mut [u8], w: usize, h: usize, radius: usize) {
    let mut tmp = vec![0u8; rgba.len()];
    for _ in 0..3 {
        box_blur_axis(rgba, &mut tmp, w, h, radius, true);
        box_blur_axis(&tmp, rgba, w, h, radius, false);
    }
}

/// Divides window totals by the window size `2 * r + 1`, rounded to the nearest value.
///
/// The window is odd, so there is no exact half: the result is `(sum + r) / window`, rounded
/// down. The multiplication gives exactly that while `sum * window` is below `2^23`, which holds
/// up to [`MAX_BLUR_RADIUS_PX`].
#[derive(Clone, Copy)]
struct WindowMean {
    half: u32,
    factor: u32,
}

impl WindowMean {
    const SHIFT: u32 = 23;

    fn new(r: usize) -> Self {
        let half = r.min(MAX_BLUR_RADIUS_PX) as u32;
        Self {
            half,
            factor: (1 << Self::SHIFT) / (2 * half + 1) + 1,
        }
    }

    #[inline(always)]
    fn of(self, sum: u32) -> u8 {
        (((sum + self.half) * self.factor) >> Self::SHIFT) as u8
    }
}

/// Replace each sample by the mean of the `2 * r + 1` samples around it on one axis.
///
/// The edge samples repeat outside the image. Running sums keep the cost independent of `r`.
fn box_blur_axis(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    if w == 0 || h == 0 {
        return;
    }
    if horizontal {
        for (src, dst) in src.chunks_exact(w * 4).zip(dst.chunks_exact_mut(w * 4)) {
            blur_row(src.as_chunks().0, dst.as_chunks_mut().0, r);
        }
    } else {
        blur_columns(src, dst, w * 4, h, r);
    }
}

fn blur_row(src: &[[u8; 4]], dst: &mut [[u8; 4]], r: usize) {
    let mean = WindowMean::new(r);
    let last = src.len() - 1;
    let mut sums = [0u32; 4];
    let mut add = |pixel: [u8; 4], times: usize| {
        for (sum, sample) in sums.iter_mut().zip(pixel) {
            *sum += u32::from(sample) * times as u32;
        }
    };
    let inside = r.min(last);
    add(src[0], r + 1);
    for pixel in &src[1..=inside] {
        add(*pixel, 1);
    }
    add(src[last], r - inside);
    for (at, out) in dst.iter_mut().enumerate() {
        *out = sums.map(|sum| mean.of(sum));
        let enters = src[(at + r + 1).min(last)];
        let leaves = src[at.saturating_sub(r)];
        for c in 0..4 {
            sums[c] = sums[c] + u32::from(enters[c]) - u32::from(leaves[c]);
        }
    }
}

/// Blur all columns of an image with `h` rows of `line` samples, one row at a time.
fn blur_columns(src: &[u8], dst: &mut [u8], line: usize, h: usize, r: usize) {
    let mean = WindowMean::new(r);
    let row = |at: usize| &src[at * line..(at + 1) * line];
    let mut sums = vec![0u32; line];
    let mut add = |samples: &[u8], times: usize| {
        for (sum, &sample) in sums.iter_mut().zip(samples) {
            *sum += u32::from(sample) * times as u32;
        }
    };
    let inside = r.min(h - 1);
    add(row(0), r + 1);
    for at in 1..=inside {
        add(row(at), 1);
    }
    add(row(h - 1), r - inside);
    for (at, out) in dst.chunks_exact_mut(line).enumerate() {
        let enters = row((at + r + 1).min(h - 1));
        let leaves = row(at.saturating_sub(r));
        for (((out, sum), &enters), &leaves) in
            out.iter_mut().zip(&mut sums).zip(enters).zip(leaves)
        {
            *out = mean.of(*sum);
            *sum = *sum + u32::from(enters) - u32::from(leaves);
        }
    }
}

fn apply_drop_shadow(rgba: &mut [u8], w: usize, h: usize, spec: DropShadowSpec, scale: f32) {
    let dx = (spec.offset_x * scale).round() as isize;
    let dy = (spec.offset_y * scale).round() as isize;
    let mut shadow = vec![0u8; rgba.len()];
    let Color { r, g, b, a } = spec.color;
    let sa_mul = f32::from(a) / 255.0;
    for y in 0..h {
        for x in 0..w {
            let sx = x as isize - dx;
            let sy = y as isize - dy;
            if sx < 0 || sy < 0 || sx >= w as isize || sy >= h as isize {
                continue;
            }
            let src_a = f32::from(rgba[(sy as usize * w + sx as usize) * 4 + 3]) / 255.0;
            let dst_idx = (y * w + x) * 4;
            shadow[dst_idx] = r;
            shadow[dst_idx + 1] = g;
            shadow[dst_idx + 2] = b;
            shadow[dst_idx + 3] = (src_a * sa_mul * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    let radius = ((spec.blur * scale).round().max(0.0) as usize).min(MAX_BLUR_RADIUS_PX);
    if radius > 0 {
        box_blur_rgba(&mut shadow, w, h, radius);
    }
    for (dst, sh) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(shadow.as_chunks::<4>().0)
    {
        let fg_a = f32::from(dst[3]) / 255.0;
        let bg_a = f32::from(sh[3]) / 255.0;
        let out_a = fg_a + bg_a * (1.0 - fg_a);
        if out_a <= 1e-6 {
            continue;
        }
        for c in 0..3 {
            let fc = f32::from(dst[c]) / 255.0;
            let bc = f32::from(sh[c]) / 255.0;
            let out_c = (fc * fg_a + bc * bg_a * (1.0 - fg_a)) / out_a;
            dst[c] = (out_c * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

/// Paint a 9-slice CSS `border-image` around `border_rect`.
#[allow(clippy::too_many_arguments)]
pub fn paint_border_image(
    ctx: &mut RenderContext,
    spec: &BorderImageSpec,
    border_rect: KRect,
    border_widths: [f64; 4],
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    opacity: f32,
) {
    let (Some(cache), Some(url)) = (images, spec.source.resolved_url(1.0)) else {
        return;
    };
    let Some(decoded) = cache.peek_resolved(base_url, url) else {
        return;
    };
    if decoded.width == 0 || decoded.height == 0 {
        return;
    }
    let slice_val = |idx: usize, dim: u32| -> u32 {
        let raw = if spec.slice_pct[idx] {
            f64::from(spec.slice[idx]) / 100.0 * f64::from(dim)
        } else {
            f64::from(spec.slice[idx])
        };
        (raw.round().max(0.0) as u32).min(dim)
    };
    let [st, sr, sb, sl] = [
        slice_val(0, decoded.height),
        slice_val(1, decoded.width),
        slice_val(2, decoded.height),
        slice_val(3, decoded.width),
    ];
    let [wt, wr, wb, wl] = border_widths;
    let (mid_w, mid_h) = (
        decoded.width.saturating_sub(sl + sr),
        decoded.height.saturating_sub(st + sb),
    );
    let (x0, y0, x1, y1) = (
        border_rect.x0,
        border_rect.y0,
        border_rect.x1,
        border_rect.y1,
    );
    let tiles = [
        (
            (0, 0, sl, st),
            KRect::new(x0, y0, x0 + wl, y0 + wt),
            BorderImageRepeat::Stretch,
        ),
        (
            (decoded.width - sr, 0, sr, st),
            KRect::new(x1 - wr, y0, x1, y0 + wt),
            BorderImageRepeat::Stretch,
        ),
        (
            (0, decoded.height - sb, sl, sb),
            KRect::new(x0, y1 - wb, x0 + wl, y1),
            BorderImageRepeat::Stretch,
        ),
        (
            (decoded.width - sr, decoded.height - sb, sr, sb),
            KRect::new(x1 - wr, y1 - wb, x1, y1),
            BorderImageRepeat::Stretch,
        ),
        (
            (sl, 0, mid_w, st),
            KRect::new(x0 + wl, y0, x1 - wr, y0 + wt),
            spec.repeat_x,
        ),
        (
            (sl, decoded.height - sb, mid_w, sb),
            KRect::new(x0 + wl, y1 - wb, x1 - wr, y1),
            spec.repeat_x,
        ),
        (
            (0, st, sl, mid_h),
            KRect::new(x0, y0 + wt, x0 + wl, y1 - wb),
            spec.repeat_y,
        ),
        (
            (decoded.width - sr, st, sr, mid_h),
            KRect::new(x1 - wr, y0 + wt, x1, y1 - wb),
            spec.repeat_y,
        ),
    ];
    for (src, dst, rep) in tiles {
        draw_border_slice(ctx, &decoded, src, dst, rep, opacity);
    }
    if spec.slice_fill {
        draw_border_slice(
            ctx,
            &decoded,
            (sl, st, mid_w, mid_h),
            KRect::new(x0 + wl, y0 + wt, x1 - wr, y1 - wb),
            BorderImageRepeat::Stretch,
            opacity,
        );
    }
}

fn draw_border_slice(
    ctx: &mut RenderContext,
    decoded: &DecodedImage,
    src: (u32, u32, u32, u32),
    dst: KRect,
    rep: BorderImageRepeat,
    opacity: f32,
) {
    if src.2 == 0 || src.3 == 0 || dst.width() <= 0.0 || dst.height() <= 0.0 {
        return;
    }
    let tile = crop_rgba(&decoded.rgba, decoded.width, src.0, src.1, src.2, src.3);
    let fit = if rep == BorderImageRepeat::Stretch {
        ObjectFit::Fill
    } else {
        ObjectFit::Contain
    };
    let _ = draw_raw_rgba_with_fit(
        ctx,
        src.2,
        src.3,
        &tile,
        dst,
        fit,
        ObjectPosition::center(),
        opacity,
    );
}

fn crop_rgba(src: &[u8], src_w: u32, x0: u32, y0: u32, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for row in 0..h {
        let s_off = (((y0 + row) * src_w + x0) as usize) * 4;
        let d_off = ((row * w) as usize) * 4;
        let len = (w as usize) * 4;
        if let (Some(ss), Some(ds)) = (src.get(s_off..s_off + len), out.get_mut(d_off..d_off + len))
        {
            ds.copy_from_slice(ss);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blur that adds up the whole window of every sample.
    fn slow_blur_axis(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
        let win = (r * 2 + 1) as f32;
        let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
        let idx = |o: usize, i: usize| {
            if horizontal {
                (o * w + i) * 4
            } else {
                (i * w + o) * 4
            }
        };
        for o in 0..outer {
            for i in 0..inner {
                let mut sum = [0u32; 4];
                let lo = i.saturating_sub(r);
                let hi = (i + r).min(inner - 1);
                let pad_lo = r.saturating_sub(i) as u32;
                let pad_hi = (i + r).saturating_sub(inner - 1) as u32;
                let first = idx(o, 0);
                let last = idx(o, inner - 1);
                for c in 0..4 {
                    sum[c] += u32::from(src[first + c]) * pad_lo;
                    sum[c] += u32::from(src[last + c]) * pad_hi;
                }
                for s in lo..=hi {
                    let p = idx(o, s);
                    for c in 0..4 {
                        sum[c] += u32::from(src[p + c]);
                    }
                }
                let out = idx(o, i);
                for c in 0..4 {
                    dst[out + c] = (sum[c] as f32 / win).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    #[test]
    fn window_mean_is_exact_for_every_total() {
        for r in 0..=MAX_BLUR_RADIUS_PX {
            let mean = WindowMean::new(r);
            let window = (2 * r + 1) as u32;
            for sum in 0..=255 * window {
                assert_eq!(
                    u32::from(mean.of(sum)),
                    (sum + r as u32) / window,
                    "{sum}/{window}"
                );
            }
        }
    }

    #[test]
    fn blur_matches_the_direct_sum_of_each_window() {
        for (w, h) in [(1, 1), (1, 9), (9, 1), (17, 11), (40, 23)] {
            let src: Vec<u8> = (0..w * h * 4)
                .map(|at| match at % 11 {
                    0 => 255,
                    1 => 0,
                    _ => (at * 37 % 256) as u8,
                })
                .collect();
            for r in [0, 1, 2, 7, 16, 60, MAX_BLUR_RADIUS_PX] {
                for horizontal in [true, false] {
                    let (mut fast, mut slow) = (vec![0; src.len()], vec![0; src.len()]);
                    box_blur_axis(&src, &mut fast, w, h, r, horizontal);
                    slow_blur_axis(&src, &mut slow, w, h, r, horizontal);
                    assert!(fast == slow, "{w}x{h} r={r} horizontal={horizontal}");
                }
            }
        }
    }

    #[test]
    fn applies_grayscale_invert_blur_and_drop_shadow_filters() {
        let mut px = [255u8, 0, 0, 255];
        apply_filters_to_rgba(&mut px, 1, 1, &[CssFilter::Grayscale(1.0)], 1.0);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);

        let mut inv = [0u8, 128, 255, 255];
        apply_filters_to_rgba(&mut inv, 1, 1, &[CssFilter::Invert(1.0)], 1.0);
        assert_eq!(inv, [255, 127, 0, 255]);

        let mut buf = [0u8; 4 * 4 * 4];
        buf[0] = 255;
        buf[3] = 255;
        let shadow = DropShadowSpec {
            offset_x: 1.0,
            offset_y: 0.0,
            blur: 0.0,
            color: Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            },
        };
        apply_filters_to_rgba(&mut buf, 4, 4, &[CssFilter::DropShadow(shadow)], 1.0);
        assert_eq!(&buf[4..8], &[0, 0, 255, 255]);

        let mut blur_buf = [0u8; 5 * 5 * 4];
        let center = (2 * 5 + 2) * 4;
        blur_buf[center] = 255;
        blur_buf[center + 3] = 255;
        apply_filters_to_rgba(&mut blur_buf, 5, 5, &[CssFilter::Blur(1.0)], 1.0);
        assert!(blur_buf[center] < 255 && blur_buf[center + 4] > 0);
    }
}
