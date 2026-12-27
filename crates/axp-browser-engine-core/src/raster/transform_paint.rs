//! Software paint helpers for 2D affine transforms, `mix-blend-mode`, `isolation`, and `sticky`.

#![allow(dead_code)]

use vello_cpu::RenderContext;
use vello_cpu::kurbo::{Affine, Point, Rect as KRect};
use vello_cpu::peniko::{BlendMode, Compose, Mix};

use crate::css::{Isolation, MixBlendMode, TransformOp, TransformOrigin, compose_affine};

/// Compute the device-space [`Affine`] for `ops` around `origin` over `rect`.
///
/// `scale_x` and `scale_y` convert CSS pixels to device pixels.
#[must_use]
pub fn box_transform_affine(
    ops: &[TransformOp],
    origin: TransformOrigin,
    rect: KRect,
    scale_x: f32,
    scale_y: f32,
) -> Affine {
    if ops.is_empty()
        || !scale_x.is_finite()
        || !scale_y.is_finite()
        || scale_x <= 0.0
        || scale_y <= 0.0
    {
        return Affine::IDENTITY;
    }
    let sx = f64::from(scale_x);
    let sy = f64::from(scale_y);
    let css_w = rect.width() / sx;
    let css_h = rect.height() / sy;
    if !css_w.is_finite() || !css_h.is_finite() || !rect.x0.is_finite() || !rect.y0.is_finite() {
        return Affine::IDENTITY;
    }
    let coeffs = compose_affine(ops, css_w, css_h, origin);
    if coeffs.iter().any(|c| !c.is_finite()) {
        return Affine::IDENTITY;
    }
    let m_css = Affine::new(coeffs);
    Affine::translate((rect.x0, rect.y0))
        * Affine::scale_non_uniform(sx, sy)
        * m_css
        * Affine::scale_non_uniform(1.0 / sx, 1.0 / sy)
        * Affine::translate((-rect.x0, -rect.y0))
}

/// Push `affine` onto `ctx`'s active transform stack, returning the previous transform.
pub fn push_box_transform(ctx: &mut RenderContext, affine: Affine) -> Option<Affine> {
    if affine == Affine::IDENTITY {
        return None;
    }
    let prev = *ctx.transform();
    ctx.set_transform(prev * affine);
    Some(prev)
}

/// Restore the previous transform returned by [`push_box_transform`].
pub fn pop_box_transform(ctx: &mut RenderContext, prev: Option<Affine>) {
    if let Some(saved) = prev {
        ctx.set_transform(saved);
    }
}

/// Compute the axis-aligned bounding box of `rect` transformed by `affine`.
#[must_use]
pub fn transform_rect_bounds(affine: Affine, rect: KRect) -> KRect {
    let corners = [
        affine * Point::new(rect.x0, rect.y0),
        affine * Point::new(rect.x1, rect.y0),
        affine * Point::new(rect.x1, rect.y1),
        affine * Point::new(rect.x0, rect.y1),
    ];
    let mut x0 = corners[0].x;
    let mut y0 = corners[0].y;
    let mut x1 = corners[0].x;
    let mut y1 = corners[0].y;
    for p in &corners[1..] {
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    }
    KRect::new(x0, y0, x1, y1)
}

/// Convert a CSS [`MixBlendMode`] into `vello_cpu::peniko::Mix`.
#[must_use]
pub const fn to_peniko_mix(mode: MixBlendMode) -> Mix {
    match mode {
        MixBlendMode::Normal => Mix::Normal,
        MixBlendMode::Multiply => Mix::Multiply,
        MixBlendMode::Screen => Mix::Screen,
        MixBlendMode::Overlay => Mix::Overlay,
        MixBlendMode::Darken => Mix::Darken,
        MixBlendMode::Lighten => Mix::Lighten,
        MixBlendMode::ColorDodge => Mix::ColorDodge,
        MixBlendMode::ColorBurn => Mix::ColorBurn,
        MixBlendMode::HardLight => Mix::HardLight,
        MixBlendMode::SoftLight => Mix::SoftLight,
        MixBlendMode::Difference => Mix::Difference,
        MixBlendMode::Exclusion => Mix::Exclusion,
        MixBlendMode::Hue => Mix::Hue,
        MixBlendMode::Saturation => Mix::Saturation,
        MixBlendMode::Color => Mix::Color,
        MixBlendMode::Luminosity => Mix::Luminosity,
    }
}

/// Convert a CSS [`MixBlendMode`] into a source-over `vello_cpu::peniko::BlendMode`.
#[must_use]
pub const fn to_peniko_blend_mode(mode: MixBlendMode) -> BlendMode {
    BlendMode::new(to_peniko_mix(mode), Compose::SrcOver)
}

/// Push a blend or isolation compositing layer onto `ctx` when needed.
pub fn push_blend_or_isolation(
    ctx: &mut RenderContext,
    blend_mode: MixBlendMode,
    isolation: Isolation,
) -> bool {
    if !blend_mode.is_normal() {
        ctx.push_blend_layer(to_peniko_blend_mode(blend_mode));
        true
    } else if isolation == Isolation::Isolate {
        ctx.push_layer(None, None, None, None, None);
        true
    } else {
        false
    }
}

/// Pop a compositing layer pushed by [`push_blend_or_isolation`].
pub fn pop_blend_or_isolation(ctx: &mut RenderContext, pushed: bool) {
    if pushed {
        ctx.pop_layer();
    }
}

/// Evaluate a separable W3C CSS Compositing L1 blend function for normalized channels in `0.0..=1.0`.
#[must_use]
pub fn blend_channel(mode: MixBlendMode, backdrop: f32, source: f32) -> f32 {
    let b = backdrop.clamp(0.0, 1.0);
    let s = source.clamp(0.0, 1.0);
    match mode {
        MixBlendMode::Normal => s,
        MixBlendMode::Multiply => b * s,
        MixBlendMode::Screen => b + s - b * s,
        MixBlendMode::Overlay => hard_light_channel(s, b),
        MixBlendMode::Darken => b.min(s),
        MixBlendMode::Lighten => b.max(s),
        MixBlendMode::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                1.0_f32.min(b / (1.0 - s))
            }
        }
        MixBlendMode::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - 1.0_f32.min((1.0 - b) / s)
            }
        }
        MixBlendMode::HardLight => hard_light_channel(b, s),
        MixBlendMode::SoftLight => soft_light_channel(b, s),
        MixBlendMode::Difference => (b - s).abs(),
        MixBlendMode::Exclusion => b + s - 2.0 * b * s,
        MixBlendMode::Hue
        | MixBlendMode::Saturation
        | MixBlendMode::Color
        | MixBlendMode::Luminosity => s,
    }
}

fn hard_light_channel(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b * (2.0 * s)
    } else {
        let s2 = 2.0 * s - 1.0;
        b + s2 - b * s2
    }
}

fn soft_light_channel(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 {
            ((16.0 * b - 12.0) * b + 4.0) * b
        } else {
            b.sqrt()
        };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

/// Evaluate any W3C CSS Compositing L1 blend mode on normalized RGB triplets.
#[must_use]
pub fn blend_rgb(mode: MixBlendMode, backdrop: [f32; 3], source: [f32; 3]) -> [f32; 3] {
    match mode {
        MixBlendMode::Hue => set_lum(set_sat(source, sat(backdrop)), lum(backdrop)),
        MixBlendMode::Saturation => set_lum(set_sat(backdrop, sat(source)), lum(backdrop)),
        MixBlendMode::Color => set_lum(source, lum(backdrop)),
        MixBlendMode::Luminosity => set_lum(backdrop, lum(source)),
        _ => [
            blend_channel(mode, backdrop[0], source[0]),
            blend_channel(mode, backdrop[1], source[1]),
            blend_channel(mode, backdrop[2], source[2]),
        ],
    }
}

/// Blend a single unpremultiplied RGBA8 `source` pixel over `backdrop` using `mode`.
#[must_use]
pub fn blend_pixel_rgba(mode: MixBlendMode, backdrop: [u8; 4], source: [u8; 4]) -> [u8; 4] {
    let ab = f32::from(backdrop[3]) / 255.0;
    let as_ = f32::from(source[3]) / 255.0;
    let ao = as_ + ab * (1.0 - as_);
    if ao <= 1e-6 {
        return [0, 0, 0, 0];
    }
    let cb = [
        f32::from(backdrop[0]) / 255.0,
        f32::from(backdrop[1]) / 255.0,
        f32::from(backdrop[2]) / 255.0,
    ];
    let cs = [
        f32::from(source[0]) / 255.0,
        f32::from(source[1]) / 255.0,
        f32::from(source[2]) / 255.0,
    ];
    let blended = blend_rgb(mode, cb, cs);
    let mut out = [0u8; 4];
    for i in 0..3 {
        let co = ((1.0 - ab) * as_ * cs[i] + (1.0 - as_) * ab * cb[i] + ab * as_ * blended[i]) / ao;
        out[i] = (co.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out[3] = (ao.clamp(0.0, 1.0) * 255.0).round() as u8;
    out
}

/// Composite an unpremultiplied RGBA8 `source` buffer over `backdrop` using `mode`.
pub fn composite_blend_rgba(
    mode: MixBlendMode,
    backdrop: &mut [u8],
    source: &[u8],
    width: u32,
    height: u32,
) {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4));
    if expected != Some(backdrop.len()) || expected != Some(source.len()) {
        return;
    }
    for (dst, src) in backdrop
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(source.as_chunks::<4>().0.iter())
    {
        *dst = blend_pixel_rgba(mode, *dst, *src);
    }
}

/// Composite `group_layers` in an isolated transparent buffer, then place over `backdrop`.
pub fn composite_isolated_rgba(
    backdrop: &mut [u8],
    group_layers: &[(MixBlendMode, &[u8])],
    width: u32,
    height: u32,
) {
    let Some(expected) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
    else {
        return;
    };
    if backdrop.len() != expected {
        return;
    }
    let mut group = vec![0u8; expected];
    for &(mode, layer) in group_layers {
        if layer.len() == expected {
            composite_blend_rgba(mode, &mut group, layer, width, height);
        }
    }
    composite_blend_rgba(MixBlendMode::Normal, backdrop, &group, width, height);
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn clip_color(mut c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    if n < 0.0 && (l - n).abs() > 1e-6 {
        for ch in &mut c {
            *ch = l + ((*ch - l) * l) / (l - n);
        }
    }
    if x > 1.0 && (x - l).abs() > 1e-6 {
        for ch in &mut c {
            *ch = l + ((*ch - l) * (1.0 - l)) / (x - l);
        }
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mut idx = [0usize, 1usize, 2usize];
    idx.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let (lo, mid, hi) = (idx[0], idx[1], idx[2]);
    let mut out = [0.0f32; 3];
    if c[hi] > c[lo] {
        out[mid] = ((c[mid] - c[lo]) * s) / (c[hi] - c[lo]);
        out[hi] = s;
    }
    out
}

/// Optional sticky offset insets in CSS pixels (`None` represents `auto`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StickyInsets {
    /// `top` sticky threshold.
    pub top: Option<f32>,
    /// `right` sticky threshold.
    pub right: Option<f32>,
    /// `bottom` sticky threshold.
    pub bottom: Option<f32>,
    /// `left` sticky threshold.
    pub left: Option<f32>,
}

/// Scrollport and containing-block bounds for `position: sticky` clamping.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StickyContainer {
    /// Scrollport left edge in containing coordinate space.
    pub scroll_origin_x: f32,
    /// Scrollport top edge in containing coordinate space.
    pub scroll_origin_y: f32,
    /// Scrollport width.
    pub viewport_w: f32,
    /// Scrollport height.
    pub viewport_h: f32,
    /// Containing block left edge.
    pub container_x: f32,
    /// Containing block top edge.
    pub container_y: f32,
    /// Containing block width.
    pub container_w: f32,
    /// Containing block height.
    pub container_h: f32,
}

/// Compute the `(dx, dy)` offset applied to a `position: sticky` box.
///
/// Clamps the box inside its containing block bounds per W3C CSS Positioned Layout L3 §3.5.
#[must_use]
pub fn compute_sticky_offset(
    item_x: f32,
    item_y: f32,
    item_w: f32,
    item_h: f32,
    insets: StickyInsets,
    container: StickyContainer,
) -> (f32, f32) {
    let dx = sticky_axis_delta(
        item_x,
        item_w,
        insets.left,
        insets.right,
        container.scroll_origin_x,
        container.viewport_w,
        container.container_x,
        container.container_w,
    );
    let dy = sticky_axis_delta(
        item_y,
        item_h,
        insets.top,
        insets.bottom,
        container.scroll_origin_y,
        container.viewport_h,
        container.container_y,
        container.container_h,
    );
    (dx, dy)
}

#[allow(clippy::too_many_arguments)]
fn sticky_axis_delta(
    item_pos: f32,
    item_size: f32,
    start_inset: Option<f32>,
    end_inset: Option<f32>,
    scroll_origin: f32,
    viewport_size: f32,
    container_pos: f32,
    container_size: f32,
) -> f32 {
    if !item_size.is_finite() || !container_size.is_finite() || item_size >= container_size {
        return 0.0;
    }
    let container_end = container_pos + container_size;
    if let Some(start) = start_inset.filter(|v| v.is_finite()) {
        let min_pos = scroll_origin + start;
        let max_pos = container_end - item_size;
        let target = min_pos.min(max_pos);
        return (target - item_pos).max(0.0);
    }
    if let Some(end) = end_inset.filter(|v| v.is_finite()) {
        let max_end = scroll_origin + viewport_size - end;
        let min_end = container_pos + item_size;
        let target = max_end.max(min_end) - item_size;
        return (target - item_pos).min(0.0);
    }
    0.0
}

/// Translate `rect` by the clamped `position: sticky` offset.
#[must_use]
pub fn clamp_sticky_rect(rect: KRect, insets: StickyInsets, container: StickyContainer) -> KRect {
    let (dx, dy) = compute_sticky_offset(
        rect.x0 as f32,
        rect.y0 as f32,
        rect.width() as f32,
        rect.height() as f32,
        insets,
        container,
    );
    KRect::new(
        rect.x0 + f64::from(dx),
        rect.y0 + f64::from(dy),
        rect.x1 + f64::from(dx),
        rect.y1 + f64::from(dy),
    )
}

/// Clamp `(scroll_x, scroll_y)` to valid scroll-container bounds `[0, content - view]`.
#[must_use]
pub fn clamp_scroll_offset(
    scroll_x: f32,
    scroll_y: f32,
    content_w: f32,
    content_h: f32,
    view_w: f32,
    view_h: f32,
) -> (f32, f32) {
    let max_x = (content_w - view_w).max(0.0);
    let max_y = (content_h - view_h).max(0.0);
    let sx = if scroll_x.is_finite() {
        scroll_x.clamp(0.0, max_x)
    } else {
        0.0
    };
    let sy = if scroll_y.is_finite() {
        scroll_y.clamp(0.0, max_y)
    } else {
        0.0
    };
    (sx, sy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{Length, TransformOp};

    #[test]
    fn box_transform_affine_pivots_around_origin_in_device_space() {
        let rect = KRect::new(100.0, 50.0, 200.0, 150.0);
        let ops = [TransformOp::Scale(2.0, 2.0)];
        let aff = box_transform_affine(&ops, TransformOrigin::default(), rect, 1.0, 1.0);
        let center = aff * Point::new(150.0, 100.0);
        assert!((center.x - 150.0).abs() < 1e-4 && (center.y - 100.0).abs() < 1e-4);
        let bounds = transform_rect_bounds(aff, rect);
        assert!((bounds.x0 - 50.0).abs() < 1e-4);
        assert!((bounds.y0 - 0.0).abs() < 1e-4);
        assert!((bounds.x1 - 250.0).abs() < 1e-4);
        assert!((bounds.y1 - 200.0).abs() < 1e-4);

        let top_left = TransformOrigin {
            x: Length::Percent(0.0),
            y: Length::Percent(0.0),
            z: 0.0,
        };
        let rot = box_transform_affine(&[TransformOp::Rotate(90.0)], top_left, rect, 1.0, 1.0);
        let corner = rot * Point::new(200.0, 50.0);
        assert!((corner.x - 100.0).abs() < 1e-4 && (corner.y - 150.0).abs() < 1e-4);

        let mut ctx = RenderContext::new(64, 64);
        let pushed = push_blend_or_isolation(&mut ctx, MixBlendMode::Multiply, Isolation::Auto);
        assert!(pushed);
        pop_blend_or_isolation(&mut ctx, pushed);
        let iso = push_blend_or_isolation(&mut ctx, MixBlendMode::Normal, Isolation::Isolate);
        assert!(iso);
        pop_blend_or_isolation(&mut ctx, iso);
    }

    #[test]
    fn blend_modes_produce_expected_pixels_and_isolation() {
        let gray = [128u8, 128, 128, 255];
        let white = [255u8, 255, 255, 255];
        let red = [200u8, 50, 50, 255];
        assert_eq!(blend_pixel_rgba(MixBlendMode::Normal, gray, red), red);
        assert_eq!(blend_pixel_rgba(MixBlendMode::Multiply, white, red), red);
        assert_eq!(blend_pixel_rgba(MixBlendMode::Multiply, gray, gray)[0], 64);
        assert_eq!(
            blend_pixel_rgba(MixBlendMode::Screen, [0, 0, 0, 255], red),
            red
        );
        assert_eq!(
            blend_pixel_rgba(MixBlendMode::Darken, gray, red),
            [128, 50, 50, 255]
        );
        assert_eq!(
            blend_pixel_rgba(MixBlendMode::Lighten, gray, red),
            [200, 128, 128, 255]
        );
        assert_eq!(
            blend_pixel_rgba(MixBlendMode::Difference, red, red),
            [0, 0, 0, 255]
        );
        assert_eq!(
            blend_pixel_rgba(MixBlendMode::Exclusion, white, white),
            [0, 0, 0, 255]
        );
        assert!(blend_channel(MixBlendMode::Overlay, 0.2, 0.5) < 0.25);
        assert!(blend_channel(MixBlendMode::HardLight, 0.5, 0.8) > 0.7);
        assert!(blend_channel(MixBlendMode::SoftLight, 0.5, 0.8) > 0.5);
        assert!((blend_channel(MixBlendMode::ColorDodge, 0.4, 0.5) - 0.8).abs() < 1e-4);
        assert!((blend_channel(MixBlendMode::ColorBurn, 0.6, 0.5) - 0.2).abs() < 1e-4);

        let mut backdrop = [255u8, 0, 0, 255];
        let layer = [0u8, 255, 0, 255];
        composite_isolated_rgba(&mut backdrop, &[(MixBlendMode::Difference, &layer)], 1, 1);
        assert_eq!(backdrop, layer);
    }

    #[test]
    fn sticky_offset_clamps_within_scroll_container() {
        let mut c = StickyContainer {
            scroll_origin_x: 0.0,
            scroll_origin_y: 0.0,
            viewport_w: 400.0,
            viewport_h: 200.0,
            container_x: 0.0,
            container_y: 100.0,
            container_w: 400.0,
            container_h: 500.0,
        };
        let top_insets = StickyInsets {
            top: Some(10.0),
            ..Default::default()
        };
        assert_eq!(
            compute_sticky_offset(0.0, 120.0, 100.0, 40.0, top_insets, c),
            (0.0, 0.0)
        );
        c.scroll_origin_y = 200.0;
        assert_eq!(
            compute_sticky_offset(0.0, 120.0, 100.0, 40.0, top_insets, c),
            (0.0, 90.0)
        );
        c.scroll_origin_y = 580.0;
        assert_eq!(
            compute_sticky_offset(0.0, 120.0, 100.0, 40.0, top_insets, c),
            (0.0, 440.0)
        );

        let bottom_insets = StickyInsets {
            bottom: Some(10.0),
            ..Default::default()
        };
        c.scroll_origin_y = 450.0;
        assert_eq!(
            compute_sticky_offset(0.0, 540.0, 100.0, 40.0, bottom_insets, c),
            (0.0, 0.0)
        );
        c.scroll_origin_y = 200.0;
        assert_eq!(
            compute_sticky_offset(0.0, 540.0, 100.0, 40.0, bottom_insets, c),
            (0.0, -190.0)
        );
        c.scroll_origin_y = -100.0;
        assert_eq!(
            compute_sticky_offset(0.0, 540.0, 100.0, 40.0, bottom_insets, c),
            (0.0, -440.0)
        );

        assert_eq!(
            clamp_scroll_offset(500.0, -20.0, 600.0, 300.0, 400.0, 200.0),
            (200.0, 0.0)
        );
    }
}
