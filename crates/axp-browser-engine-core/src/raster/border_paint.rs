//! Software painting for per-side borders, border styles, elliptical corners,
//! `outline` with `outline-offset`, and multi-layer / `inset` `box-shadow`.

use vello_cpu::RenderContext;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{BezPath, Cap, Point, Rect as KRect, Stroke};
use vello_cpu::peniko::Fill;

use crate::css::Color;
use crate::css::{
    BorderRadii, BorderSide, BorderSideKey, BorderSideStyle, BorderSides, BoxShadow, CornerRadius,
    Outline, OutlineStyle,
};

use super::backend::color_with_opacity;

const KAPPA: f64 = 0.552_284_749_830_793_6;
const DEFAULT_BORDER_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};
/// Least width and corner radius of an `outline-style: auto` ring in CSS pixels.
const RING_WIDTH: f32 = 2.0;
const SHADOW_BLUR_LAYERS: u32 = 8;

/// Scaled elliptical corner semi-axes `(rx, ry)` in device pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScaledRadii {
    /// Top-left `(rx, ry)`.
    pub top_left: (f64, f64),
    /// Top-right `(rx, ry)`.
    pub top_right: (f64, f64),
    /// Bottom-right `(rx, ry)`.
    pub bottom_right: (f64, f64),
    /// Bottom-left `(rx, ry)`.
    pub bottom_left: (f64, f64),
}

impl ScaledRadii {
    /// Return `true` when all four corners are effectively sharp.
    #[must_use]
    pub fn is_zero(self) -> bool {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
        .into_iter()
        .all(|c| c.0 <= 0.01 || c.1 <= 0.01)
    }
    /// Inset all four corners by border widths `[top, right, bottom, left]`.
    #[must_use]
    pub fn inset(self, w: [f64; 4]) -> Self {
        let sub = |c: (f64, f64), dx: f64, dy: f64| ((c.0 - dx).max(0.0), (c.1 - dy).max(0.0));
        Self {
            top_left: sub(self.top_left, w[3], w[0]),
            top_right: sub(self.top_right, w[1], w[0]),
            bottom_right: sub(self.bottom_right, w[1], w[2]),
            bottom_left: sub(self.bottom_left, w[3], w[2]),
        }
    }
    /// Adjust corner radii for shadow spread per CSS Backgrounds L3 §7.1.1.
    #[must_use]
    pub fn adjust_spread(self, spread: f64) -> Self {
        let adj = |r: f64| -> f64 {
            if r <= 0.01 {
                0.0
            } else if spread >= 0.0 || r >= -spread {
                r + spread
            } else {
                let ratio = (r / -spread) - 1.0;
                (r + spread * (1.0 + ratio * ratio * ratio)).max(0.0)
            }
        };
        let pair = |c: (f64, f64)| (adj(c.0), adj(c.1));
        Self {
            top_left: pair(self.top_left),
            top_right: pair(self.top_right),
            bottom_right: pair(self.bottom_right),
            bottom_left: pair(self.bottom_left),
        }
    }
}

/// Scale [`BorderRadii`] into device pixels with W3C corner overlap reduction.
#[must_use]
pub fn scale_border_radii(radii: BorderRadii, rect: KRect, scale: f32) -> ScaledRadii {
    let s = if scale.is_finite() {
        scale.max(0.0)
    } else {
        1.0
    };
    let w_css = if s > 0.0 {
        rect.width() as f32 / s
    } else {
        rect.width() as f32
    };
    let h_css = if s > 0.0 {
        rect.height() as f32 / s
    } else {
        rect.height() as f32
    };
    let [tl, tr, br, bl] = radii.corners().map(|c| {
        let (rx, ry) = c.resolve(w_css, h_css);
        CornerRadius::elliptical(rx * s, ry * s)
    });
    let f = BorderRadii {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    }
    .scale_to_fit(rect.width() as f32, rect.height() as f32)
    .corners()
    .map(|c| (f64::from(c.rx), f64::from(c.ry)));
    ScaledRadii {
        top_left: f[0],
        top_right: f[1],
        bottom_right: f[2],
        bottom_left: f[3],
    }
}

/// Build a clockwise closed [`BezPath`] for a rectangle with elliptical corners.
#[must_use]
pub fn rounded_rect_path(rect: KRect, radii: ScaledRadii) -> BezPath {
    let mut p = BezPath::new();
    let (w, h) = (rect.width(), rect.height());
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return p;
    }
    let cl = |c: (f64, f64)| {
        if c.0 <= 0.01 || c.1 <= 0.01 {
            (0.0, 0.0)
        } else {
            (c.0.min(w), c.1.min(h))
        }
    };
    let (tl, tr) = (cl(radii.top_left), cl(radii.top_right));
    let (br, bl) = (cl(radii.bottom_right), cl(radii.bottom_left));
    let (x0, y0, x1, y1, k) = (rect.x0, rect.y0, rect.x1, rect.y1, 1.0 - KAPPA);
    p.move_to((x0 + tl.0, y0));
    p.line_to((x1 - tr.0, y0));
    if tr.0 > 0.0 {
        p.curve_to((x1 - tr.0 * k, y0), (x1, y0 + tr.1 * k), (x1, y0 + tr.1));
    }
    p.line_to((x1, y1 - br.1));
    if br.0 > 0.0 {
        p.curve_to((x1, y1 - br.1 * k), (x1 - br.0 * k, y1), (x1 - br.0, y1));
    }
    p.line_to((x0 + bl.0, y1));
    if bl.0 > 0.0 {
        p.curve_to((x0 + bl.0 * k, y1), (x0, y1 - bl.1 * k), (x0, y1 - bl.1));
    }
    p.line_to((x0, y0 + tl.1));
    if tl.0 > 0.0 {
        p.curve_to((x0, y0 + tl.1 * k), (x0 + tl.0 * k, y0), (x0 + tl.0, y0));
    }
    p.close_path();
    p
}

/// Paint outer (non-`inset`) `box-shadow` layers back-to-front before the background.
pub fn paint_outer_box_shadows(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: BorderRadii,
    shadows: &[BoxShadow],
    opacity: f32,
    scale: f32,
) {
    if shadows.is_empty() || !opacity.is_finite() || opacity <= 0.001 {
        return;
    }
    let outer_radii = scale_border_radii(radii, rect, scale);
    let border_path = rounded_rect_path(rect, outer_radii);
    if border_path.elements().is_empty() {
        return;
    }
    let s = f64::from(scale.max(0.0));
    for sh in shadows.iter().rev().filter(|sh| !sh.inset) {
        let Some((ox, oy, spread, blur)) = shadow_metrics(*sh, s) else {
            continue;
        };
        let base = KRect::new(
            rect.x0 + ox - spread,
            rect.y0 + oy - spread,
            rect.x1 + ox + spread,
            rect.y1 + oy + spread,
        );
        let base_radii = outer_radii.adjust_spread(spread);
        let bounds = rect.inset(blur + ox.abs() + oy.abs() + spread.abs() + 8.0);
        let mut clip = rect_to_path(bounds);
        clip.extend(border_path.elements().iter().copied());
        ctx.set_fill_rule(Fill::EvenOdd);
        ctx.push_clip_path(&clip);
        ctx.set_fill_rule(Fill::NonZero);
        if blur <= 0.5 {
            if base.width() > 0.0
                && base.height() > 0.0
                && let Some(paint) = color_with_opacity(sh.color, opacity)
            {
                ctx.set_paint(paint);
                fill_rounded_or_rect(ctx, base, base_radii);
            }
        } else {
            for (off, alpha) in blur_steps(blur, f64::from(opacity.clamp(0.0, 1.0))) {
                let lr = base.inset(off);
                if lr.width() > 0.0
                    && lr.height() > 0.0
                    && let Some(paint) = color_with_opacity(sh.color, alpha as f32)
                {
                    ctx.set_paint(paint);
                    fill_rounded_or_rect(ctx, lr, base_radii.adjust_spread(off));
                }
            }
        }
        ctx.pop_clip();
    }
}

/// Paint `inset` `box-shadow` layers inside the padding box back-to-front after the background.
pub fn paint_inset_box_shadows(
    ctx: &mut RenderContext,
    rect: KRect,
    sides: &BorderSides,
    radii: BorderRadii,
    shadows: &[BoxShadow],
    opacity: f32,
    scale: f32,
) {
    if !shadows.iter().any(|s| s.inset) || !opacity.is_finite() || opacity <= 0.001 {
        return;
    }
    let widths = scaled_border_widths(sides, rect, scale);
    let pad_rect = inset_rect(rect, widths);
    if pad_rect.width() <= 0.0 || pad_rect.height() <= 0.0 {
        return;
    }
    let pad_radii = scale_border_radii(radii, rect, scale).inset(widths);
    ctx.set_fill_rule(Fill::NonZero);
    ctx.push_clip_path(&rounded_rect_path(pad_rect, pad_radii));
    let s = f64::from(scale.max(0.0));
    for sh in shadows.iter().rev().filter(|sh| sh.inset) {
        let Some((ox, oy, spread, blur)) = shadow_metrics(*sh, s) else {
            continue;
        };
        let hole = KRect::new(
            pad_rect.x0 + ox + spread,
            pad_rect.y0 + oy + spread,
            pad_rect.x1 + ox - spread,
            pad_rect.y1 + oy - spread,
        );
        let hole_radii = pad_radii.adjust_spread(-spread);
        let bounds = pad_rect.inset(blur + ox.abs() + oy.abs() + spread.abs() + 8.0);
        if blur <= 0.5 {
            if let Some(paint) = color_with_opacity(sh.color, opacity) {
                fill_outside_hole(ctx, bounds, hole, hole_radii, paint);
            }
        } else {
            for (shrink, alpha) in blur_steps(blur, f64::from(opacity.clamp(0.0, 1.0))) {
                if let Some(paint) = color_with_opacity(sh.color, alpha as f32) {
                    fill_outside_hole(
                        ctx,
                        bounds,
                        hole.inset(-shrink),
                        hole_radii.adjust_spread(-shrink),
                        paint,
                    );
                }
            }
        }
    }
    ctx.pop_clip();
}

fn shadow_metrics(sh: BoxShadow, scale: f64) -> Option<(f64, f64, f64, f64)> {
    let vals = (
        f64::from(sh.offset_x) * scale,
        f64::from(sh.offset_y) * scale,
        f64::from(sh.spread) * scale,
        f64::from(sh.blur.max(0.0)) * scale,
    );
    (vals.0.is_finite() && vals.1.is_finite() && vals.2.is_finite() && vals.3.is_finite())
        .then_some(vals)
}

fn fill_outside_hole(
    ctx: &mut RenderContext,
    bounds: KRect,
    hole: KRect,
    radii: ScaledRadii,
    paint: AlphaColor<Srgb>,
) {
    ctx.set_paint(paint);
    if hole.width() <= 0.0 || hole.height() <= 0.0 {
        ctx.set_fill_rule(Fill::NonZero);
        ctx.fill_rect(&bounds);
        return;
    }
    let mut ring = rect_to_path(bounds);
    ring.extend(rounded_rect_path(hole, radii).elements().iter().copied());
    ctx.set_fill_rule(Fill::EvenOdd);
    ctx.fill_path(&ring);
    ctx.set_fill_rule(Fill::NonZero);
}

/// Paint per-side borders with independent width, color, style, and elliptical corners.
pub fn paint_borders(
    ctx: &mut RenderContext,
    rect: KRect,
    sides: &BorderSides,
    radii: BorderRadii,
    current_color: Option<Color>,
    opacity: f32,
    scale: f32,
) {
    if !opacity.is_finite() || opacity <= 0.001 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let widths = scaled_border_widths(sides, rect, scale);
    let outer_radii = scale_border_radii(radii, rect, scale);
    paint_borders_scaled(
        ctx,
        rect,
        widths,
        outer_radii,
        sides,
        current_color,
        opacity,
    );
}

fn paint_borders_scaled(
    ctx: &mut RenderContext,
    rect: KRect,
    widths: [f64; 4],
    outer_radii: ScaledRadii,
    sides: &BorderSides,
    current_color: Option<Color>,
    opacity: f32,
) {
    if widths.iter().all(|&w| w <= 0.0) {
        return;
    }
    let (inner_rect, inner_radii) = (inset_rect(rect, widths), outer_radii.inset(widths));
    let fallback = current_color.unwrap_or(DEFAULT_BORDER_COLOR);
    if sides.is_uniform() && sides.top.style == BorderSideStyle::Solid {
        paint_band(
            ctx,
            rect,
            outer_radii,
            inner_rect,
            inner_radii,
            sides.top.color.unwrap_or(fallback),
            opacity,
        );
        return;
    }
    let outer_path = rounded_rect_path(rect, outer_radii);
    let inner_path = rounded_rect_path(inner_rect, inner_radii);
    let mut clip = outer_path.clone();
    clip.extend(inner_path.elements().iter().copied());
    ctx.set_fill_rule(Fill::EvenOdd);
    ctx.push_clip_path(&clip);
    ctx.set_fill_rule(Fill::NonZero);

    let half = widths.map(|w| 0.5 * w);
    let (mid_rect, mid_radii) = (inset_rect(rect, half), outer_radii.inset(half));
    for (key, width) in [
        (BorderSideKey::Top, widths[0]),
        (BorderSideKey::Right, widths[1]),
        (BorderSideKey::Bottom, widths[2]),
        (BorderSideKey::Left, widths[3]),
    ] {
        let side = sides.side(key);
        if width <= 0.0 || !side.style.is_visible() {
            continue;
        }
        ctx.push_clip_path(&side_miter_polygon(rect, widths, outer_radii, key));
        paint_side_style(
            ctx,
            rect,
            widths,
            outer_radii,
            &outer_path,
            &inner_path,
            mid_rect,
            mid_radii,
            key,
            width,
            side.style,
            side.color.unwrap_or(fallback),
            opacity,
        );
        ctx.pop_clip();
    }
    ctx.pop_clip();
}

#[allow(clippy::too_many_arguments)]
fn paint_side_style(
    ctx: &mut RenderContext,
    rect: KRect,
    w: [f64; 4],
    outer_r: ScaledRadii,
    outer_p: &BezPath,
    inner_p: &BezPath,
    mid_rect: KRect,
    mid_r: ScaledRadii,
    key: BorderSideKey,
    width: f64,
    style: BorderSideStyle,
    color: Color,
    opacity: f32,
) {
    match style {
        BorderSideStyle::None | BorderSideStyle::Hidden => {}
        BorderSideStyle::Solid => fill_color(ctx, rect, color, opacity),
        BorderSideStyle::Double if width < 3.0 => fill_color(ctx, rect, color, opacity),
        BorderSideStyle::Double => {
            let Some(paint) = color_with_opacity(color, opacity) else {
                return;
            };
            let (w1, w2) = (w.map(|v| v / 3.0), w.map(|v| v * (2.0 / 3.0)));
            let mut b1 = outer_p.clone();
            b1.extend(
                rounded_rect_path(inset_rect(rect, w1), outer_r.inset(w1))
                    .elements()
                    .iter()
                    .copied(),
            );
            let mut b2 = rounded_rect_path(inset_rect(rect, w2), outer_r.inset(w2));
            b2.extend(inner_p.elements().iter().copied());
            ctx.set_fill_rule(Fill::EvenOdd);
            ctx.set_paint(paint);
            ctx.fill_path(&b1);
            ctx.fill_path(&b2);
            ctx.set_fill_rule(Fill::NonZero);
        }
        BorderSideStyle::Dashed => {
            paint_dashed_side(ctx, mid_rect, mid_r, outer_r, key, width, color, opacity)
        }
        BorderSideStyle::Dotted => {
            paint_dotted_side(ctx, mid_rect, mid_r, outer_r, key, width, color, opacity)
        }
        BorderSideStyle::Inset | BorderSideStyle::Outset => {
            let light = is_light_side(key) == (style == BorderSideStyle::Outset);
            fill_color(
                ctx,
                rect,
                shade_border_color(color, if light { 0.45 } else { -0.45 }),
                opacity,
            );
        }
        BorderSideStyle::Groove | BorderSideStyle::Ridge => {
            let dark = (style == BorderSideStyle::Groove) == is_light_side(key);
            let (oc, ic) = (
                if dark { -0.45 } else { 0.45 },
                if dark { 0.45 } else { -0.45 },
            );
            fill_color(ctx, rect, shade_border_color(color, oc), opacity);
            paint_band(
                ctx,
                mid_rect,
                mid_r,
                inset_rect(rect, w),
                outer_r.inset(w),
                shade_border_color(color, ic),
                opacity,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_dashed_side(
    ctx: &mut RenderContext,
    mid_rect: KRect,
    mid_r: ScaledRadii,
    outer_r: ScaledRadii,
    key: BorderSideKey,
    width: f64,
    color: Color,
    opacity: f32,
) {
    let Some(paint) = color_with_opacity(color, opacity) else {
        return;
    };
    ctx.set_stroke(
        Stroke::new(width)
            .with_caps(Cap::Butt)
            .with_dashes(0.0, [(width * 3.0).max(3.0), (width * 2.0).max(2.0)]),
    );
    ctx.set_paint(paint);
    if outer_r.is_zero() {
        let (a, b) = side_centerline(mid_rect, key);
        let mut line = BezPath::new();
        line.move_to(a);
        line.line_to(b);
        ctx.stroke_path(&line);
    } else {
        ctx.stroke_path(&rounded_rect_path(mid_rect, mid_r));
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_dotted_side(
    ctx: &mut RenderContext,
    mid_rect: KRect,
    mid_r: ScaledRadii,
    outer_r: ScaledRadii,
    key: BorderSideKey,
    width: f64,
    color: Color,
    opacity: f32,
) {
    let Some(paint) = color_with_opacity(color, opacity) else {
        return;
    };
    ctx.set_paint(paint);
    let step = (width * 2.0).max(2.0);
    if outer_r.is_zero() {
        let (a, b) = side_centerline(mid_rect, key);
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let count = (((dx * dx + dy * dy).sqrt() / step).floor() as usize).max(1);
        for i in 0..=count {
            let t = i as f64 / count as f64;
            ctx.fill_path(&circle_path(
                a.x + dx * t,
                a.y + dy * t,
                (0.5 * width).max(0.5),
            ));
        }
        return;
    }
    ctx.set_stroke(
        Stroke::new(width)
            .with_caps(Cap::Round)
            .with_dashes(0.0, [0.05, step]),
    );
    ctx.stroke_path(&rounded_rect_path(mid_rect, mid_r));
}

/// Paint a CSS `outline` with `outline-offset` on top of the border box.
pub fn paint_outline(
    ctx: &mut RenderContext,
    rect: KRect,
    radii: BorderRadii,
    outline: &Outline,
    current_color: Option<Color>,
    opacity: f32,
    scale: f32,
) {
    if !outline.is_visible() || !opacity.is_finite() || opacity <= 0.001 {
        return;
    }
    let s = if scale.is_finite() {
        f64::from(scale.max(0.0))
    } else {
        1.0
    };
    let is_ring = outline.style == OutlineStyle::Auto;
    let width = if is_ring {
        outline.used_width().max(RING_WIDTH)
    } else {
        outline.used_width()
    };
    let (ow, off) = (f64::from(width) * s, f64::from(outline.offset) * s);
    let outer_rect = rect.inset(off + ow);
    if ow <= 0.0 || outer_rect.width() <= 0.0 || outer_rect.height() <= 0.0 {
        return;
    }
    let radii = if is_ring {
        let [top_left, top_right, bottom_right, bottom_left] = radii
            .corners()
            .map(|c| CornerRadius::elliptical(c.rx.max(RING_WIDTH), c.ry.max(RING_WIDTH)));
        BorderRadii {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    } else {
        radii
    };
    let outline_r = scale_border_radii(radii, rect, scale).adjust_spread(off + ow);
    let color = outline.color.unwrap_or(if is_ring {
        crate::css::FOCUS_RING_COLOR
    } else {
        current_color.unwrap_or(DEFAULT_BORDER_COLOR)
    });
    let style = if is_ring {
        BorderSideStyle::Solid
    } else {
        BorderSideStyle::parse(outline.style.as_str()).unwrap_or(BorderSideStyle::None)
    };
    let sides = BorderSides::uniform(BorderSide {
        width,
        style,
        color: Some(color),
    });
    paint_borders_scaled(
        ctx,
        outer_rect,
        [ow; 4],
        outline_r,
        &sides,
        Some(color),
        opacity,
    );
}

fn scaled_border_widths(sides: &BorderSides, rect: KRect, scale: f32) -> [f64; 4] {
    let s = if scale.is_finite() {
        f64::from(scale.max(0.0))
    } else {
        1.0
    };
    let raw = sides.used_widths().map(|w| f64::from(w) * s);
    let r = |lim: f64, sum: f64| {
        if sum > lim && sum > 0.0 {
            lim / sum
        } else {
            1.0
        }
    };
    let f = r(rect.width(), raw[3] + raw[1]).min(r(rect.height(), raw[0] + raw[2]));
    raw.map(|w| w * f)
}

fn inset_rect(r: KRect, w: [f64; 4]) -> KRect {
    KRect::new(r.x0 + w[3], r.y0 + w[0], r.x1 - w[1], r.y1 - w[2])
}

fn side_miter_polygon(r: KRect, w: [f64; 4], rad: ScaledRadii, key: BorderSideKey) -> BezPath {
    let (x0, y0, x1, y1) = (r.x0, r.y0, r.x1, r.y1);
    let tl = corner_split(x0, y0, w[3], w[0], rad.top_left, 1.0, 1.0);
    let tr = corner_split(x1, y0, w[1], w[0], rad.top_right, -1.0, 1.0);
    let br = corner_split(x1, y1, w[1], w[2], rad.bottom_right, -1.0, -1.0);
    let bl = corner_split(x0, y1, w[3], w[2], rad.bottom_left, 1.0, -1.0);
    let pts = match key {
        BorderSideKey::Top => [(x0, y0), (x1, y0), tr, tl],
        BorderSideKey::Right => [(x1, y0), (x1, y1), br, tr],
        BorderSideKey::Bottom => [(x1, y1), (x0, y1), bl, br],
        BorderSideKey::Left => [(x0, y1), (x0, y0), tl, bl],
    };
    let mut p = BezPath::new();
    p.move_to(pts[0]);
    pts[1..].iter().for_each(|&pt| p.line_to(pt));
    p.close_path();
    p
}

fn corner_split(ox: f64, oy: f64, wx: f64, wy: f64, r: (f64, f64), sx: f64, sy: f64) -> (f64, f64) {
    if wx <= 0.0 {
        return (ox, oy + sy * wy.max(r.1));
    }
    if wy <= 0.0 {
        return (ox + sx * wx.max(r.0), oy);
    }
    (ox + sx * wx.max(r.0), oy + sy * wy.max(r.1))
}

fn side_centerline(r: KRect, key: BorderSideKey) -> (Point, Point) {
    match key {
        BorderSideKey::Top => (Point::new(r.x0, r.y0), Point::new(r.x1, r.y0)),
        BorderSideKey::Right => (Point::new(r.x1, r.y0), Point::new(r.x1, r.y1)),
        BorderSideKey::Bottom => (Point::new(r.x0, r.y1), Point::new(r.x1, r.y1)),
        BorderSideKey::Left => (Point::new(r.x0, r.y0), Point::new(r.x0, r.y1)),
    }
}

fn is_light_side(key: BorderSideKey) -> bool {
    matches!(key, BorderSideKey::Top | BorderSideKey::Left)
}

fn shade_border_color(color: Color, delta: f32) -> Color {
    let adj = |ch: u8| {
        let v = f32::from(ch);
        let out = if delta >= 0.0 {
            v + (255.0 - v) * delta
        } else {
            v * (1.0 + delta)
        };
        out.round().clamp(0.0, 255.0) as u8
    };
    Color {
        r: adj(color.r),
        g: adj(color.g),
        b: adj(color.b),
        a: color.a,
    }
}

fn paint_band(
    ctx: &mut RenderContext,
    out_r: KRect,
    out_rad: ScaledRadii,
    in_r: KRect,
    in_rad: ScaledRadii,
    color: Color,
    opacity: f32,
) {
    let Some(paint) = color_with_opacity(color, opacity) else {
        return;
    };
    let mut ring = rounded_rect_path(out_r, out_rad);
    ring.extend(rounded_rect_path(in_r, in_rad).elements().iter().copied());
    ctx.set_fill_rule(Fill::EvenOdd);
    ctx.set_paint(paint);
    ctx.fill_path(&ring);
    ctx.set_fill_rule(Fill::NonZero);
}

fn fill_color(ctx: &mut RenderContext, rect: KRect, color: Color, opacity: f32) {
    if let Some(paint) = color_with_opacity(color, opacity) {
        ctx.set_paint(paint);
        ctx.fill_rect(&rect);
    }
}

fn fill_rounded_or_rect(ctx: &mut RenderContext, rect: KRect, radii: ScaledRadii) {
    if radii.is_zero() {
        ctx.fill_rect(&rect);
    } else {
        ctx.fill_path(&rounded_rect_path(rect, radii));
    }
}

fn rect_to_path(r: KRect) -> BezPath {
    let mut p = BezPath::new();
    p.move_to((r.x0, r.y0));
    [(r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)]
        .into_iter()
        .for_each(|pt| p.line_to(pt));
    p.close_path();
    p
}

fn circle_path(cx: f64, cy: f64, r: f64) -> BezPath {
    let k = r * KAPPA;
    let mut p = BezPath::new();
    p.move_to((cx, cy - r));
    p.curve_to((cx + k, cy - r), (cx + r, cy - k), (cx + r, cy));
    p.curve_to((cx + r, cy + k), (cx + k, cy + r), (cx, cy + r));
    p.curve_to((cx - k, cy + r), (cx - r, cy + k), (cx - r, cy));
    p.curve_to((cx - r, cy - k), (cx - k, cy - r), (cx, cy - r));
    p.close_path();
    p
}

fn blur_steps(blur: f64, target: f64) -> [(f64, f64); SHADOW_BLUR_LAYERS as usize] {
    let mut prev = 0.0_f64;
    let mut out = [(0.0, 0.0); SHADOW_BLUR_LAYERS as usize];
    for (idx, dst) in out.iter_mut().enumerate() {
        let i = (SHADOW_BLUR_LAYERS - 1) - idx as u32;
        let x = (f64::from(idx as u32 + 1) / f64::from(SHADOW_BLUR_LAYERS)).clamp(0.0, 1.0);
        let desired = target * x * x * (3.0 - 2.0 * x);
        let alpha = if prev >= 0.9999 {
            0.0
        } else {
            ((desired - prev) / (1.0 - prev)).clamp(0.0, 1.0)
        };
        prev = desired;
        *dst = (
            (f64::from(i) / f64::from(SHADOW_BLUR_LAYERS) - 0.5) * blur,
            alpha,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use vello_cpu::peniko::ImageAlphaType;
    use vello_cpu::{Pixmap, RasterizerSettings, Resources, TargetInit};

    use super::*;
    use crate::css::BorderSide;

    const RED: Color = Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const GREEN: Color = Color {
        r: 0,
        g: 255,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };
    const YELLOW: Color = Color {
        r: 255,
        g: 255,
        b: 0,
        a: 255,
    };

    fn render(w: u16, h: u16, paint: impl FnOnce(&mut RenderContext)) -> Vec<u8> {
        let mut ctx = RenderContext::new(w, h);
        paint(&mut ctx);
        ctx.flush();
        let mut target = Pixmap::new(w, h);
        let mut resources = Resources::new();
        ctx.render_with(
            &mut target,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::WHITE),
                ..Default::default()
            },
        );
        target.take_rgba8(ImageAlphaType::Alpha)
    }

    fn px(buf: &[u8], w: u16, x: u16, y: u16) -> [u8; 4] {
        let idx = (usize::from(y) * usize::from(w) + usize::from(x)) * 4;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    #[test]
    fn paints_independent_per_side_solid_borders() {
        let sides = BorderSides {
            top: BorderSide::solid(6.0, RED),
            right: BorderSide::solid(6.0, GREEN),
            bottom: BorderSide::solid(6.0, BLUE),
            left: BorderSide::solid(6.0, YELLOW),
        };
        let buf = render(80, 80, |ctx| {
            paint_borders(
                ctx,
                KRect::new(10.0, 10.0, 70.0, 70.0),
                &sides,
                BorderRadii::ZERO,
                None,
                1.0,
                1.0,
            );
        });
        assert_eq!(px(&buf, 80, 40, 13), [255, 0, 0, 255]);
        assert_eq!(px(&buf, 80, 67, 40), [0, 255, 0, 255]);
        assert_eq!(px(&buf, 80, 40, 67), [0, 0, 255, 255]);
        assert_eq!(px(&buf, 80, 13, 40), [255, 255, 0, 255]);
        assert_eq!(px(&buf, 80, 40, 40), [255, 255, 255, 255]);
    }

    #[test]
    fn paints_dashed_dotted_and_double_borders() {
        let rect = KRect::new(4.0, 10.0, 96.0, 40.0);
        for style in [
            BorderSideStyle::Dashed,
            BorderSideStyle::Dotted,
            BorderSideStyle::Double,
        ] {
            let sides = BorderSides {
                top: BorderSide {
                    width: 6.0,
                    style,
                    color: Some(RED),
                },
                ..BorderSides::default()
            };
            let buf = render(100, 50, |ctx| {
                paint_borders(ctx, rect, &sides, BorderRadii::ZERO, None, 1.0, 1.0);
            });
            let painted = (4..96u16)
                .filter(|&x| px(&buf, 100, x, 13)[0] > 200 && px(&buf, 100, x, 13)[1] < 50)
                .count();
            let gaps = (4..96u16)
                .filter(|&x| px(&buf, 100, x, 13)[1] > 200)
                .count();
            if style == BorderSideStyle::Double {
                assert_eq!(gaps, 92, "double gap row must stay white");
                assert_eq!(px(&buf, 100, 50, 11), [255, 0, 0, 255]);
                assert_eq!(px(&buf, 100, 50, 15), [255, 0, 0, 255]);
            } else {
                assert!(
                    painted > 0 && gaps > 0,
                    "{style:?} must paint segments and gaps"
                );
            }
        }
    }

    #[test]
    fn paints_elliptical_border_radii_without_clipping_corner_interior() {
        let sides = BorderSides::uniform(BorderSide::solid(4.0, BLUE));
        let buf = render(120, 80, |ctx| {
            paint_borders(
                ctx,
                KRect::new(10.0, 10.0, 110.0, 70.0),
                &sides,
                BorderRadii::elliptical(30.0, 15.0),
                None,
                1.0,
                1.0,
            );
        });
        assert_eq!(px(&buf, 120, 11, 11), [255, 255, 255, 255]);
        assert_eq!(px(&buf, 120, 60, 12), [0, 0, 255, 255]);
    }

    #[test]
    fn paints_outline_with_outline_offset_outside_border_box() {
        let outline = Outline {
            width: 3.0,
            style: OutlineStyle::Solid,
            color: Some(RED),
            offset: 4.0,
        };
        let buf = render(80, 80, |ctx| {
            paint_outline(
                ctx,
                KRect::new(20.0, 20.0, 60.0, 60.0),
                BorderRadii::ZERO,
                &outline,
                None,
                1.0,
                1.0,
            );
        });
        assert_eq!(px(&buf, 80, 40, 18), [255, 255, 255, 255]);
        assert_eq!(px(&buf, 80, 40, 14), [255, 0, 0, 255]);
    }

    #[test]
    fn paints_multi_layer_outer_and_inset_box_shadows() {
        let rect = KRect::new(20.0, 20.0, 60.0, 60.0);
        let shadows = vec![
            BoxShadow {
                inset: false,
                offset_x: 6.0,
                offset_y: 6.0,
                blur: 0.0,
                spread: 0.0,
                color: RED,
            },
            BoxShadow {
                inset: false,
                offset_x: 12.0,
                offset_y: 12.0,
                blur: 0.0,
                spread: 0.0,
                color: BLUE,
            },
            BoxShadow {
                inset: true,
                offset_x: 6.0,
                offset_y: 6.0,
                blur: 0.0,
                spread: 0.0,
                color: GREEN,
            },
        ];
        let buf = render(90, 90, |ctx| {
            paint_outer_box_shadows(ctx, rect, BorderRadii::ZERO, &shadows, 1.0, 1.0);
            ctx.set_paint(AlphaColor::<Srgb>::WHITE);
            ctx.fill_rect(&rect);
            paint_inset_box_shadows(
                ctx,
                rect,
                &BorderSides::default(),
                BorderRadii::ZERO,
                &shadows,
                1.0,
                1.0,
            );
        });
        assert_eq!(px(&buf, 90, 63, 63), [255, 0, 0, 255]);
        assert_eq!(px(&buf, 90, 69, 69), [0, 0, 255, 255]);
        assert_eq!(px(&buf, 90, 22, 22), [0, 255, 0, 255]);
        assert_eq!(px(&buf, 90, 45, 45), [255, 255, 255, 255]);
    }

    #[test]
    fn outer_box_shadow_does_not_fill_transparent_box_interior() {
        let rect = KRect::new(20.0, 20.0, 60.0, 60.0);
        for blur in [0.0_f32, 3.0_f32] {
            let shadows = vec![BoxShadow {
                inset: false,
                offset_x: 2.0,
                offset_y: 2.0,
                blur,
                spread: 0.0,
                color: Color {
                    r: 0x33,
                    g: 0x33,
                    b: 0x33,
                    a: 255,
                },
            }];
            let buf = render(90, 90, |ctx| {
                // Intentionally do NOT paint white over `rect` so any leaked shadow fill shows up.
                paint_outer_box_shadows(ctx, rect, BorderRadii::ZERO, &shadows, 1.0, 1.0);
            });
            assert_eq!(
                px(&buf, 90, 40, 40),
                [255, 255, 255, 255],
                "outer box-shadow with blur={blur} must not paint inside box interior"
            );
            let outer = px(&buf, 90, 61, 40);
            assert!(
                outer[0] < 250,
                "outer box-shadow with blur={blur} must paint outside right edge, got {outer:?}"
            );
        }
    }
}
