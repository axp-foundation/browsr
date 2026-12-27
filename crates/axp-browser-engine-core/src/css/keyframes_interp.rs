//! CSS animation/transition value interpolation and easing curve solvers.

use crate::layout::Viewport;

use super::background_props::{CssFilter, DropShadowSpec};
use super::border_format::format_color_css;
use super::border_props::BoxShadow;
use super::color::parse_color_with_current;
use super::keyframes_interp_ext::{
    add_lengths, compose_transform, compose_transform_origin, fmt_length_clean, fmt_num_clean,
    is_color_prop, join_non_none, try_canonical_endpoint, try_interp_angle, try_interp_bg_pos_axis,
    try_interp_border_radius, try_interp_box_shadow, try_interp_clip_path, try_interp_color,
    try_interp_filter, try_interp_length, try_interp_number, try_interp_position,
    try_interp_transform, try_interp_transform_origin,
};
pub(super) use super::keyframes_interp_ext::{format_transform_ops, format_transform_origin_css};
use super::transform_props::TransformOp;
use super::types::{Color, Length};
use super::units::{LengthContext, parse_length_percentage, parse_number};
use super::values::split_top_level_commas;

/// Linearly interpolate two finite scalars at progress `t`.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_number(from: f32, to: f32, t: f32) -> f32 {
    if !from.is_finite() || !to.is_finite() || !t.is_finite() {
        return if t >= 0.5 { to } else { from };
    }
    from + (to - from) * t
}

fn lerp_f64(from: f64, to: f64, t: f64) -> f64 {
    if !from.is_finite() || !to.is_finite() || !t.is_finite() {
        return if t >= 0.5 { to } else { from };
    }
    from + (to - from) * t
}

/// Interpolate two sRGBA colors in premultiplied alpha space at progress `t`.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_color(from: Color, to: Color, t: f32) -> Color {
    if t == 0.0 {
        return from;
    }
    if t == 1.0 {
        return to;
    }
    let (a0, a1) = (f32::from(from.a) / 255.0, f32::from(to.a) / 255.0);
    let a = (a0 + (a1 - a0) * t).clamp(0.0, 1.0);
    if a <= 1e-6 {
        return Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        };
    }
    let ch = |c0: u8, c1: u8| {
        let (p0, p1) = (f32::from(c0) / 255.0 * a0, f32::from(c1) / 255.0 * a1);
        (((p0 + (p1 - p0) * t) / a).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    Color {
        r: ch(from.r, to.r),
        g: ch(from.g, to.g),
        b: ch(from.b, to.b),
        a: (a * 255.0).round() as u8,
    }
}

/// Interpolate two CSS lengths at progress `t`, promoting mixed `px`/`%` into `calc()`.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_length(from: Length, to: Length, t: f32) -> Length {
    if t == 0.0 {
        return from;
    }
    if t == 1.0 {
        return to;
    }
    let l = |a: f32, b: f32| interpolate_number(a, b, t);
    let calc = |v| match v {
        Length::Px(px) => Some((px, 0.0)),
        Length::Percent(pct) => Some((0.0, pct)),
        Length::Calc { px, pct } => Some((px, pct)),
        _ => None,
    };
    match (from, to) {
        (Length::Px(a), Length::Px(b)) => Length::Px(l(a, b)),
        (Length::Percent(a), Length::Percent(b)) => Length::Percent(l(a, b)),
        (Length::Vw(a), Length::Vw(b)) => Length::Vw(l(a, b)),
        (Length::Vh(a), Length::Vh(b)) => Length::Vh(l(a, b)),
        (Length::Vmin(a), Length::Vmin(b)) => Length::Vmin(l(a, b)),
        (Length::Vmax(a), Length::Vmax(b)) => Length::Vmax(l(a, b)),
        (a, b) => match (calc(a), calc(b)) {
            (Some((ap, ac)), Some((bp, bc))) => match (l(ap, bp), l(ac, bc)) {
                (px, 0.0) => Length::Px(px),
                (0.0, pct) => Length::Percent(pct),
                (px, pct) => Length::Calc { px, pct },
            },
            _ if t < 0.5 => a,
            _ => b,
        },
    }
}

/// Interpolate two CSS lengths at progress `t`, resolving mismatched viewport units via `vp`.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_length_with_viewport(from: Length, to: Length, t: f32, vp: Viewport) -> Length {
    if t == 0.0 || t == 1.0 || matches!((from, to), (Length::Auto, _) | (_, Length::Auto)) {
        return interpolate_length(from, to, t);
    }
    let rf = from
        .resolve_viewport_px(vp.width, vp.height)
        .map(Length::Px);
    let rt = to.resolve_viewport_px(vp.width, vp.height).map(Length::Px);
    if std::mem::discriminant(&from) != std::mem::discriminant(&to)
        && (rf.is_some() || rt.is_some())
    {
        return interpolate_length(rf.unwrap_or(from), rt.unwrap_or(to), t);
    }
    interpolate_length(from, to, t)
}

/// Interpolate two transform lists component-wise, padding `none` with identity operations.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_transform_ops(
    from: &[TransformOp],
    to: &[TransformOp],
    t: f32,
) -> Vec<TransformOp> {
    if t == 0.0 {
        return from.to_vec();
    }
    if t == 1.0 {
        return to.to_vec();
    }
    let flip = || if t < 0.5 { from.to_vec() } else { to.to_vec() };
    if from.is_empty() && to.is_empty() {
        return Vec::new();
    }
    let Some(pairs) = pad_transform_pairs(from, to) else {
        return flip();
    };
    pairs
        .into_iter()
        .map(|(a, b)| lerp_op(a, b, t))
        .collect::<Option<_>>()
        .unwrap_or_else(flip)
}

fn identity_op(op: TransformOp) -> Option<TransformOp> {
    use TransformOp as O;
    let z = Length::Px(0.0);
    Some(match op {
        O::Matrix(_) => O::Matrix([1., 0., 0., 1., 0., 0.]),
        O::Matrix3d(_) => O::Matrix3d([
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ]),
        O::Translate(..) => O::Translate(z, z),
        O::TranslateX(_) => O::TranslateX(z),
        O::TranslateY(_) => O::TranslateY(z),
        O::TranslateZ(_) => O::TranslateZ(0.0),
        O::Translate3d(..) => O::Translate3d(z, z, 0.0),
        O::Scale(..) => O::Scale(1.0, 1.0),
        O::ScaleX(_) => O::ScaleX(1.0),
        O::ScaleY(_) => O::ScaleY(1.0),
        O::ScaleZ(_) => O::ScaleZ(1.0),
        O::Scale3d(..) => O::Scale3d(1.0, 1.0, 1.0),
        O::Rotate(_) => O::Rotate(0.0),
        O::RotateX(_) => O::RotateX(0.0),
        O::RotateY(_) => O::RotateY(0.0),
        O::RotateZ(_) => O::RotateZ(0.0),
        O::Rotate3d(x, y, z, _) => O::Rotate3d(x, y, z, 0.0),
        O::Skew(..) => O::Skew(0.0, 0.0),
        O::SkewX(_) => O::SkewX(0.0),
        O::SkewY(_) => O::SkewY(0.0),
        O::Perspective(_) => O::Perspective(f64::INFINITY),
    })
}

fn pad_transform_pairs(
    from: &[TransformOp],
    to: &[TransformOp],
) -> Option<Vec<(TransformOp, TransformOp)>> {
    let n = from.len().max(to.len());
    let mut pairs = Vec::with_capacity(n);
    for i in 0..n {
        match (from.get(i), to.get(i)) {
            (Some(&a), Some(&b)) => pairs.push((a, b)),
            (Some(&a), None) => pairs.push((a, identity_op(a)?)),
            (None, Some(&b)) => pairs.push((identity_op(b)?, b)),
            (None, None) => {}
        }
    }
    Some(pairs)
}

fn lerp_perspective(d1: f64, d2: f64, tf: f64) -> TransformOp {
    let inv = |d: f64| {
        if d.is_finite() && d > 0.0 {
            -1.0 / d
        } else {
            0.0
        }
    };
    let p = lerp_f64(inv(d1), inv(d2), tf);
    TransformOp::Perspective(if p < -1e-12 { -1.0 / p } else { f64::INFINITY })
}

fn lerp_op(a: TransformOp, b: TransformOp, t: f32) -> Option<TransformOp> {
    use TransformOp as O;
    let tf = f64::from(t);
    let ll = |x, y| interpolate_length(x, y, t);
    let lf = |x, y| lerp_f64(x, y, tf);
    if let (Some(ra), Some(rb)) = (rotation_axis_angle(a), rotation_axis_angle(b)) {
        return lerp_rotation_pair(a, b, ra, rb, tf);
    }
    Some(match (a, b) {
        (O::Matrix(m1), O::Matrix(m2)) => O::Matrix(std::array::from_fn(|i| lf(m1[i], m2[i]))),
        (O::Matrix3d(m1), O::Matrix3d(m2)) => {
            O::Matrix3d(std::array::from_fn(|i| lf(m1[i], m2[i])))
        }
        (O::Translate(x1, y1), O::Translate(x2, y2)) => O::Translate(ll(x1, x2), ll(y1, y2)),
        (O::TranslateX(x1), O::TranslateX(x2)) => O::TranslateX(ll(x1, x2)),
        (O::TranslateY(y1), O::TranslateY(y2)) => O::TranslateY(ll(y1, y2)),
        (O::TranslateZ(z1), O::TranslateZ(z2)) => O::TranslateZ(interpolate_number(z1, z2, t)),
        (O::Translate3d(x1, y1, z1), O::Translate3d(x2, y2, z2)) => {
            O::Translate3d(ll(x1, x2), ll(y1, y2), interpolate_number(z1, z2, t))
        }
        (O::Scale(x1, y1), O::Scale(x2, y2)) => O::Scale(lf(x1, x2), lf(y1, y2)),
        (O::ScaleX(x1), O::ScaleX(x2)) => O::ScaleX(lf(x1, x2)),
        (O::ScaleY(y1), O::ScaleY(y2)) => O::ScaleY(lf(y1, y2)),
        (O::ScaleZ(z1), O::ScaleZ(z2)) => O::ScaleZ(lf(z1, z2)),
        (O::Scale3d(x1, y1, z1), O::Scale3d(x2, y2, z2)) => {
            O::Scale3d(lf(x1, x2), lf(y1, y2), lf(z1, z2))
        }
        (O::Skew(x1, y1), O::Skew(x2, y2)) => O::Skew(lf(x1, x2), lf(y1, y2)),
        (O::SkewX(x1), O::SkewX(x2)) => O::SkewX(lf(x1, x2)),
        (O::SkewY(y1), O::SkewY(y2)) => O::SkewY(lf(y1, y2)),
        (O::Perspective(d1), O::Perspective(d2)) => lerp_perspective(d1, d2, tf),
        _ => return None,
    })
}

pub(super) fn rotation_axis_angle(op: TransformOp) -> Option<(f64, f64, f64, f64)> {
    match op {
        TransformOp::Rotate(a) | TransformOp::RotateZ(a) => Some((0.0, 0.0, 1.0, a)),
        TransformOp::RotateX(a) => Some((1.0, 0.0, 0.0, a)),
        TransformOp::RotateY(a) => Some((0.0, 1.0, 0.0, a)),
        TransformOp::Rotate3d(x, y, z, a) => Some((x, y, z, a)),
        _ => None,
    }
}

pub(super) fn rotations_share_axis(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    let n1 = (a.0 * a.0 + a.1 * a.1 + a.2 * a.2).sqrt();
    let n2 = (b.0 * b.0 + b.1 * b.1 + b.2 * b.2).sqrt();
    if a.3.abs() <= 1e-12 || b.3.abs() <= 1e-12 || n1 <= 1e-12 || n2 <= 1e-12 {
        return true;
    }
    (a.0 / n1 - b.0 / n2).abs() <= 1e-6
        && (a.1 / n1 - b.1 / n2).abs() <= 1e-6
        && (a.2 / n1 - b.2 / n2).abs() <= 1e-6
}

fn lerp_rotation_pair(
    op_a: TransformOp,
    op_b: TransformOp,
    a: (f64, f64, f64, f64),
    b: (f64, f64, f64, f64),
    tf: f64,
) -> Option<TransformOp> {
    if !rotations_share_axis(a, b) {
        return None;
    }
    let angle = lerp_f64(a.3, b.3, tf);
    let template = if a.3.abs() <= 1e-12 && b.3.abs() > 1e-12 {
        op_b
    } else {
        op_a
    };
    Some(match template {
        TransformOp::Rotate(_) => TransformOp::Rotate(angle),
        TransformOp::RotateX(_) => TransformOp::RotateX(angle),
        TransformOp::RotateY(_) => TransformOp::RotateY(angle),
        TransformOp::RotateZ(_) => TransformOp::RotateZ(angle),
        TransformOp::Rotate3d(x, y, z, _) => {
            let n = (x * x + y * y + z * z).sqrt();
            if n <= 1e-12 {
                TransformOp::Rotate3d(0.0, 0.0, 1.0, 0.0)
            } else {
                TransformOp::Rotate3d(x / n, y / n, z / n, angle)
            }
        }
        _ => return None,
    })
}

fn lerp_list<T: Clone>(
    from: &[T],
    to: &[T],
    t: f32,
    id: impl Fn(&T) -> T,
    merge: impl Fn(&T, &T, f32) -> Option<T>,
) -> Vec<T> {
    let max_len = from.len().max(to.len());
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let (a, b) = match (from.get(i), to.get(i)) {
            (Some(a), Some(b)) => (a.clone(), b.clone()),
            (Some(a), None) => (a.clone(), id(a)),
            (None, Some(b)) => (id(b), b.clone()),
            (None, None) => continue,
        };
        let Some(m) = merge(&a, &b, t) else {
            return if t < 0.5 { from.to_vec() } else { to.to_vec() };
        };
        out.push(if t == 0.0 {
            a
        } else if t == 1.0 {
            b
        } else {
            m
        });
    }
    out
}

/// Interpolate two `box-shadow` lists, padding the shorter list with zero transparent shadows.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_box_shadows(from: &[BoxShadow], to: &[BoxShadow], t: f32) -> Vec<BoxShadow> {
    let transparent = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    lerp_list(
        from,
        to,
        t,
        |s: &BoxShadow| BoxShadow {
            inset: s.inset,
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 0.0,
            spread: 0.0,
            color: transparent,
        },
        |a, b, p| {
            (a.inset == b.inset).then(|| BoxShadow {
                inset: a.inset,
                offset_x: interpolate_number(a.offset_x, b.offset_x, p),
                offset_y: interpolate_number(a.offset_y, b.offset_y, p),
                blur: interpolate_number(a.blur, b.blur, p).max(0.0),
                spread: interpolate_number(a.spread, b.spread, p),
                color: interpolate_color(a.color, b.color, p),
            })
        },
    )
}

pub(super) fn filter_identity(f: &CssFilter) -> CssFilter {
    use CssFilter as F;
    match f {
        F::Blur(_) => F::Blur(0.0),
        F::Brightness(_) => F::Brightness(1.0),
        F::Contrast(_) => F::Contrast(1.0),
        F::Grayscale(_) => F::Grayscale(0.0),
        F::Opacity(_) => F::Opacity(1.0),
        F::Saturate(_) => F::Saturate(1.0),
        F::Sepia(_) => F::Sepia(0.0),
        F::Invert(_) => F::Invert(0.0),
        F::HueRotate(_) => F::HueRotate(0.0),
        F::DropShadowCurrent {
            offset_x,
            offset_y,
            blur,
        } => F::DropShadow(DropShadowSpec {
            offset_x: *offset_x,
            offset_y: *offset_y,
            blur: *blur,
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
        }),
        F::DropShadow(_) => F::DropShadow(DropShadowSpec {
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 0.0,
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
        }),
        _ => f.clone(),
    }
}

pub(super) use super::anim_eval_props::parse_filter_unclamped;

/// Interpolate two CSS `filter` lists, padding missing tail entries with identity filters.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_filters(from: &[CssFilter], to: &[CssFilter], t: f32) -> Vec<CssFilter> {
    use CssFilter as F;
    lerp_list(from, to, t, filter_identity, |a, b, p| {
        let l = |x, y| interpolate_number(x, y, p);
        let ds = |x: &DropShadowSpec, y: &DropShadowSpec| {
            F::DropShadow(DropShadowSpec {
                offset_x: l(x.offset_x, y.offset_x),
                offset_y: l(x.offset_y, y.offset_y),
                blur: l(x.blur, y.blur).max(0.0),
                color: interpolate_color(x.color, y.color, p),
            })
        };
        let cur = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        Some(match (a, b) {
            (F::Blur(x), F::Blur(y)) => F::Blur(l(*x, *y).max(0.0)),
            (F::Brightness(x), F::Brightness(y)) => F::Brightness(l(*x, *y).max(0.0)),
            (F::Contrast(x), F::Contrast(y)) => F::Contrast(l(*x, *y).max(0.0)),
            (F::Grayscale(x), F::Grayscale(y)) => F::Grayscale(l(*x, *y).clamp(0.0, 1.0)),
            (F::Opacity(x), F::Opacity(y)) => F::Opacity(l(*x, *y).clamp(0.0, 1.0)),
            (F::Saturate(x), F::Saturate(y)) => F::Saturate(l(*x, *y).max(0.0)),
            (F::Sepia(x), F::Sepia(y)) => F::Sepia(l(*x, *y).clamp(0.0, 1.0)),
            (F::Invert(x), F::Invert(y)) => F::Invert(l(*x, *y).clamp(0.0, 1.0)),
            (F::HueRotate(x), F::HueRotate(y)) => F::HueRotate(l(*x, *y)),
            (F::DropShadow(x), F::DropShadow(y)) => ds(x, y),
            (
                F::DropShadowCurrent {
                    offset_x,
                    offset_y,
                    blur,
                },
                F::DropShadow(y),
            ) => ds(
                &DropShadowSpec {
                    offset_x: *offset_x,
                    offset_y: *offset_y,
                    blur: *blur,
                    color: cur,
                },
                y,
            ),
            (
                F::DropShadow(x),
                F::DropShadowCurrent {
                    offset_x,
                    offset_y,
                    blur,
                },
            ) => ds(
                x,
                &DropShadowSpec {
                    offset_x: *offset_x,
                    offset_y: *offset_y,
                    blur: *blur,
                    color: cur,
                },
            ),
            _ => return None,
        })
    })
}

/// Evaluate a CSS cubic-bezier curve at progress `x` (Newton-Raphson with bisection fallback).
#[must_use]
#[allow(dead_code)]
pub fn eval_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let x1 = if x1.is_finite() {
        f64::from(x1.clamp(0.0, 1.0))
    } else {
        0.0
    };
    let y1 = if y1.is_finite() { f64::from(y1) } else { 0.0 };
    let x2 = if x2.is_finite() {
        f64::from(x2.clamp(0.0, 1.0))
    } else {
        1.0
    };
    let y2 = if y2.is_finite() { f64::from(y2) } else { 1.0 };
    let xf = f64::from(x);
    if ((x1 - y1).abs() <= 1e-7 && (x2 - y2).abs() <= 1e-7) || xf == 0.0 || xf == 1.0 {
        return x;
    }
    if !(0.0..=1.0).contains(&xf) {
        return bezier_extrapolate(x1, y1, x2, y2, xf);
    }
    let (cx, cy) = (3.0 * x1, 3.0 * y1);
    let (bx, by) = (3.0 * (x2 - x1) - cx, 3.0 * (y2 - y1) - cy);
    let (ax, ay) = (1.0 - cx - bx, 1.0 - cy - by);
    let u = bezier_solve_u(ax, bx, cx, xf);
    (((ay * u + by) * u + cy) * u) as f32
}

fn bezier_extrapolate(x1: f64, y1: f64, x2: f64, y2: f64, xf: f64) -> f32 {
    if xf < 0.0 {
        let s = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else {
            0.0
        };
        return (s * xf) as f32;
    }
    let s = if x2 < 1.0 {
        (y2 - 1.0) / (x2 - 1.0)
    } else if x2 == 1.0 && x1 < 1.0 {
        (y1 - 1.0) / (x1 - 1.0)
    } else {
        0.0
    };
    (1.0 + s * (xf - 1.0)) as f32
}

fn bezier_solve_u(ax: f64, bx: f64, cx: f64, xf: f64) -> f64 {
    let sx = |u: f64| ((ax * u + bx) * u + cx) * u;
    let dx = |u: f64| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let (mut lo, mut hi, mut u) = (0.0_f64, 1.0_f64, xf);
    for _ in 0..8 {
        let err = sx(u) - xf;
        if err.abs() < 1e-7 {
            return u;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let d = dx(u);
        if d.abs() < 1e-6 {
            break;
        }
        let next = u - err / d;
        if next < lo || next > hi {
            break;
        }
        u = next;
    }
    for _ in 0..64 {
        u = 0.5 * (lo + hi);
        let err = sx(u) - xf;
        if err.abs() < 1e-7 || (hi - lo) < 1e-12 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
    }
    u
}

/// Evaluate a CSS `steps(count, position)` easing function at progress `t`.
#[must_use]
#[allow(dead_code)]
pub fn eval_steps(count: u32, jump_start: bool, jumps: u32, t: f32) -> f32 {
    if count == 0 || jumps == 0 || !t.is_finite() {
        return 0.0;
    }
    let jf = jumps as f32;
    let mut step = (t * count as f32).floor() + if jump_start { 1.0 } else { 0.0 };
    if t >= 0.0 && step < 0.0 {
        step = 0.0;
    }
    if t <= 1.0 && step > jf {
        step = jf;
    }
    step / jf
}

/// Evaluate a CSS easing keyword or function string at progress `t`.
#[must_use]
#[allow(dead_code)]
pub fn eval_timing_function(spec: &str, t: f32) -> f32 {
    let lower = spec.trim().to_ascii_lowercase();
    match lower.as_str() {
        "linear" => t,
        "ease" => eval_cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
        "ease-in" => eval_cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
        "ease-out" => eval_cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
        "ease-in-out" => eval_cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
        "step-start" => eval_steps(1, true, 1, t),
        "step-end" => eval_steps(1, false, 1, t),
        _ if lower.starts_with("cubic-bezier(") && lower.ends_with(')') => {
            let args = split_top_level_commas(&lower[13..lower.len() - 1]);
            let nums: Option<[f32; 4]> = (args.len() == 4)
                .then(|| {
                    args.iter()
                        .map(|s| s.parse::<f32>().ok())
                        .collect::<Option<Vec<_>>>()
                })
                .flatten()
                .and_then(|v| v.try_into().ok());
            nums.map_or(t, |[x1, y1, x2, y2]| eval_cubic_bezier(x1, y1, x2, y2, t))
        }
        _ if lower.starts_with("steps(") && lower.ends_with(')') => {
            let args = split_top_level_commas(&lower[6..lower.len() - 1]);
            let Some(n) = args
                .first()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&n| n > 0)
            else {
                return t;
            };
            match args.get(1).copied().unwrap_or("end") {
                "start" | "jump-start" => eval_steps(n, true, n, t),
                "end" | "jump-end" => eval_steps(n, false, n, t),
                "jump-none" if n >= 2 => eval_steps(n, false, n - 1, t),
                "jump-both" => eval_steps(n, true, n + 1, t),
                _ => t,
            }
        }
        _ => t,
    }
}

/// Composite operation for a Web Animations keyframe or effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum KeyframeComposite {
    /// Replace the underlying value with the keyframe value.
    #[default]
    Replace,
    /// Add the keyframe value onto the underlying value.
    Add,
    /// Accumulate the keyframe value onto the underlying value.
    Accumulate,
}

impl KeyframeComposite {
    /// Parse a Web Animations `composite` keyword.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "replace" => Some(Self::Replace),
            "add" => Some(Self::Add),
            "accumulate" => Some(Self::Accumulate),
            _ => None,
        }
    }
}

/// Compose a keyframe `value` over `underlying` using `composite`.
#[must_use]
pub fn compose_css_value(
    prop: &str,
    underlying: &str,
    value: &str,
    composite: KeyframeComposite,
) -> String {
    let (base, val) = (underlying.trim(), value.trim());
    if matches!(composite, KeyframeComposite::Replace) || base.is_empty() {
        return val.to_owned();
    }
    let p = prop.trim().to_ascii_lowercase();
    if p == "filter" || p == "backdrop-filter" {
        if matches!(composite, KeyframeComposite::Accumulate) {
            return super::anim_eval_props::try_accumulate_filter(base, val)
                .unwrap_or_else(|| val.to_owned());
        }
        return join_non_none(base, val, " ");
    }
    if p == "transform" {
        return compose_transform(base, val, composite);
    }
    if p == "transform-origin"
        && let Some(composed) = compose_transform_origin(base, val)
    {
        return composed;
    }
    if p == "box-shadow" || p == "text-shadow" {
        return join_non_none(base, val, ", ");
    }
    if let (Some(c0), Some(c1)) = (
        parse_color_with_current(base, None),
        parse_color_with_current(val, None),
    ) {
        return format_color_css(Color {
            r: c0.r.saturating_add(c1.r),
            g: c0.g.saturating_add(c1.g),
            b: c0.b.saturating_add(c1.b),
            a: c0.a.saturating_add(c1.a),
        });
    }
    let ctx = LengthContext::default();
    if let (Some(l0), Some(l1)) = (
        parse_length_percentage(base, &ctx),
        parse_length_percentage(val, &ctx),
    ) && let Some(sum) = add_lengths(l0, l1)
    {
        return fmt_length_clean(sum);
    }
    if let (Some(n0), Some(n1)) = (parse_number(base), parse_number(val)) {
        return fmt_num_clean(n0 + n1);
    }
    val.to_owned()
}

/// Interpolate two raw CSS property values at eased progress `t`, optionally allowing
/// intrinsic sizing keyword interpolation (`interpolate-size: allow-keywords`).
#[must_use]
pub fn interpolate_css_value_with_options(
    prop: &str,
    from: &str,
    to: &str,
    t: f32,
    allow_keywords: bool,
) -> String {
    let (f, b) = (from.trim(), to.trim());
    if !t.is_finite() {
        return if t < 0.0 { f } else { b }.to_owned();
    }
    let p = prop.trim().to_ascii_lowercase();
    let is_min_max_size = matches!(
        p.as_str(),
        "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "min-block-size"
            | "min-inline-size"
            | "max-block-size"
            | "max-inline-size"
    );
    if (t == 0.0 || t == 1.0)
        && !(allow_keywords && is_min_max_size)
        && !matches!(
            p.as_str(),
            "box-shadow"
                | "text-shadow"
                | "filter"
                | "backdrop-filter"
                | "transform"
                | "background-position-x"
                | "background-position-y"
        )
    {
        if let Some(z) = super::anim_eval::text_decor_zero_endpoint(&p, f, b, t) {
            return z.to_owned();
        }
        let raw = if t == 0.0 { f } else { b };
        return try_canonical_endpoint(&p, raw)
            .or_else(|| {
                (p.starts_with("--")
                    && raw
                        .get(..5)
                        .is_some_and(|s| s.eq_ignore_ascii_case("calc(")))
                .then(|| try_interp_angle(raw, raw, 0.0))
                .flatten()
            })
            .unwrap_or_else(|| raw.to_owned());
    }
    let out = match p.as_str() {
        "transform" => try_interp_transform(f, b, t),
        "transform-origin" => try_interp_transform_origin(f, b, t),
        "box-shadow" => try_interp_box_shadow(f, b, t),
        "text-shadow" => super::anim_eval::try_interp_text_shadow(f, b, t),
        "filter" | "backdrop-filter" => try_interp_filter(f, b, t),
        "clip-path" => try_interp_clip_path(f, b, t),
        "background-position" | "object-position" => try_interp_position(f, b, t),
        "background-position-x" => try_interp_bg_pos_axis(f, b, t, true),
        "background-position-y" => try_interp_bg_pos_axis(f, b, t, false),
        "padding" => super::anim_eval_props::try_interp_padding_shorthand(f, b, t),
        "padding-inline" | "padding-block" => {
            super::anim_eval_props::try_interp_pair_padding(f, b, t)
        }
        "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius" => try_interp_border_radius(f, b, t),
        _ if is_color_prop(&p) => try_interp_color(f, b, t),
        _ => None,
    };
    out.or_else(|| try_interp_angle(f, b, t))
        .or_else(|| try_interp_length(&p, f, b, t, allow_keywords))
        .or_else(|| try_interp_number(&p, f, b, t))
        .or_else(|| try_interp_color(f, b, t))
        .unwrap_or_else(|| if t < 0.5 { f } else { b }.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_numbers_colors_and_lengths() {
        assert!((interpolate_number(10.0, 30.0, 0.25) - 15.0).abs() < 1e-5);
        assert!((interpolate_number(0.0, 1.0, 1.2) - 1.2).abs() < 1e-5);

        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let transparent = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        };
        let mid_fade = interpolate_color(red, transparent, 0.5);
        assert_eq!(mid_fade.r, 255);
        assert_eq!(mid_fade.g, 0);
        assert_eq!(mid_fade.b, 0);
        assert!((i16::from(mid_fade.a) - 128).abs() <= 1);

        assert_eq!(
            interpolate_length(Length::Px(10.0), Length::Px(50.0), 0.5),
            Length::Px(30.0)
        );
        assert_eq!(
            interpolate_length(Length::Px(20.0), Length::Percent(100.0), 0.5),
            Length::Calc {
                px: 10.0,
                pct: 50.0
            }
        );
        assert_eq!(
            interpolate_length(Length::Auto, Length::Px(100.0), 0.2),
            Length::Auto
        );
        assert_eq!(
            interpolate_length(Length::Auto, Length::Px(100.0), 0.8),
            Length::Px(100.0)
        );
        let vp = Viewport {
            width: 1000.0,
            height: 500.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        assert_eq!(
            interpolate_length_with_viewport(Length::Vw(50.0), Length::Px(100.0), 0.5, vp),
            Length::Px(300.0)
        );
    }

    #[test]
    fn interpolates_transforms_shadows_and_filters() {
        let tf = interpolate_transform_ops(
            &[],
            &[
                TransformOp::TranslateX(Length::Px(100.0)),
                TransformOp::Scale(2.0, 4.0),
                TransformOp::Rotate(90.0),
            ],
            0.5,
        );
        assert_eq!(
            tf,
            vec![
                TransformOp::TranslateX(Length::Px(50.0)),
                TransformOp::Scale(1.5, 2.5),
                TransformOp::Rotate(45.0),
            ]
        );

        let shadow = BoxShadow {
            inset: false,
            offset_x: 10.0,
            offset_y: 20.0,
            blur: 8.0,
            spread: 4.0,
            color: Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            },
        };
        let s_mid = interpolate_box_shadows(&[], &[shadow], 0.5);
        assert_eq!(s_mid.len(), 1);
        assert!((s_mid[0].offset_x - 5.0).abs() < 1e-5);
        assert!((s_mid[0].blur - 4.0).abs() < 1e-5);
        assert_eq!(s_mid[0].color.b, 255);

        let f_mid = interpolate_filters(&[CssFilter::Blur(0.0)], &[CssFilter::Blur(10.0)], 0.5);
        assert_eq!(f_mid, vec![CssFilter::Blur(5.0)]);
        let f_pad = interpolate_filters(&[], &[CssFilter::Brightness(2.0)], 0.5);
        assert_eq!(f_pad, vec![CssFilter::Brightness(1.5)]);
    }

    #[test]
    fn evaluates_timing_functions_accurately() {
        assert!((eval_timing_function("ease", 0.5) - 0.8024).abs() < 1e-3);
        assert!((eval_timing_function("linear", 0.3) - 0.3).abs() < 1e-6);
        assert!((eval_timing_function("ease-in", 0.5) - 0.3154).abs() < 1e-3);
        assert!((eval_timing_function("ease-out", 0.5) - 0.6846).abs() < 1e-3);
        assert!((eval_timing_function("ease-in-out", 0.5) - 0.5).abs() < 1e-3);
        assert!((eval_timing_function("steps(4, jump-end)", 0.24) - 0.0).abs() < 1e-6);
        assert!((eval_timing_function("steps(4, jump-end)", 0.25) - 0.25).abs() < 1e-6);
        assert!((eval_timing_function("steps(4, jump-end)", 0.99) - 0.75).abs() < 1e-6);
        assert!((eval_timing_function("steps(4, jump-end)", 1.0) - 1.0).abs() < 1e-6);
        assert!(
            (eval_timing_function("cubic-bezier(0.34, 1.56, 0.64, 1)", 0.5) - 1.069).abs() < 0.05
        );
    }

    #[test]
    fn interpolates_and_composes_css_value_strings() {
        assert_eq!(
            interpolate_css_value_with_options("row-gap", "10px", "40px", 0.3, false),
            "19px"
        );
        assert_eq!(
            interpolate_css_value_with_options("row-gap", "10px", "40px", -0.3, false),
            "1px"
        );
        assert_eq!(
            interpolate_css_value_with_options("row-gap", "10px", "40px", -2.0, false),
            "0px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "background-color",
                "rgb(0, 0, 0)",
                "green",
                0.3,
                false
            ),
            "rgb(0, 38, 0)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "background-position",
                "10px 10px",
                "left 20px top 20px",
                0.25,
                false
            ),
            "12.5px 12.5px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "transform",
                "translateX(0px)",
                "translateX(100px)",
                0.5,
                false
            ),
            "matrix(1, 0, 0, 1, 50, 0)"
        );
        assert_eq!(
            interpolate_css_value_with_options("filter", "blur(0px)", "blur(10px)", 0.5, false),
            "blur(5px)"
        );
        assert_eq!(
            interpolate_css_value_with_options("display", "grid", "flex", 0.4, false),
            "grid"
        );
        assert_eq!(
            interpolate_css_value_with_options("display", "grid", "flex", 0.5, false),
            "flex"
        );
        assert_eq!(
            compose_css_value("margin-bottom", "50px", "100px", KeyframeComposite::Add),
            "150px"
        );
        assert_eq!(
            compose_css_value(
                "color",
                "rgb(50, 50, 50)",
                "rgb(10, 10, 10)",
                KeyframeComposite::Add
            ),
            "rgb(60, 60, 60)"
        );
        assert_eq!(
            compose_css_value(
                "box-shadow",
                "none",
                "rgb(70, 70, 70) 7px 14px 21px 28px",
                KeyframeComposite::Add
            ),
            "rgb(70, 70, 70) 7px 14px 21px 28px"
        );
    }

    #[test]
    fn interpolates_transform_list_and_math_values() {
        assert_eq!(
            interpolate_css_value_with_options(
                "transform",
                "perspective(400px)",
                "perspective(500px)",
                0.0,
                false
            ),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.0025, 0, 0, 0, 1)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "transform",
                "scaleZ(2)",
                "scaleZ(2) perspective(500px)",
                0.5,
                false
            ),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, -0.001, 0, 0, 0, 1)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "background-position-y",
                "300px, 400px",
                "500px, 600px, 700px",
                0.25,
                false
            ),
            "350px, 450px, 400px, 425px, 375px, 475px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "--my-angle",
                "100deg",
                "calc(sign(20rem - 20px) * 180deg)",
                0.125,
                false
            ),
            "110deg"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "box-shadow",
                "rgb(10, 20, 30) 1px 2px 3px 4px, rgb(20, 40, 60) 2px 4px 6px 8px",
                "rgb(200, 200, 200) 20px 40px 60px 80px",
                1.0,
                false
            ),
            "rgb(200, 200, 200) 20px 40px 60px 80px, rgba(0, 0, 0, 0) 0px 0px 0px 0px"
        );
    }

    #[test]
    fn calc_size_logical_min_max_interpolation() {
        // Default (numeric-only) stays discrete.
        assert_eq!(
            interpolate_css_value_with_options("min-width", "auto", "20px", 0.3, false),
            "auto"
        );
        assert_eq!(
            interpolate_css_value_with_options("min-width", "auto", "20px", 0.6, false),
            "20px"
        );
        assert_eq!(
            interpolate_css_value_with_options("min-width", "0px", "stretch", 0.3, false),
            "0px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "min-width",
                "min-content",
                "fit-content",
                0.6,
                false
            ),
            "fit-content"
        );
        // With interpolate-size: allow-keywords enabled, calc-size() interpolates.
        assert_eq!(
            interpolate_css_value_with_options(
                "max-block-size",
                "100px",
                "fit-content",
                -0.3,
                true
            ),
            "calc-size(fit-content, 130px + size * -0.3)"
        );
        assert_eq!(
            interpolate_css_value_with_options("max-block-size", "100px", "fit-content", 0.0, true),
            "calc-size(fit-content, 100px + size * 0)"
        );
        assert_eq!(
            interpolate_css_value_with_options("max-block-size", "100px", "fit-content", 0.3, true),
            "calc-size(fit-content, 70px + size * 0.3)"
        );
        assert_eq!(
            interpolate_css_value_with_options("max-block-size", "100px", "fit-content", 1.0, true),
            "calc-size(fit-content, 0px + size * 1)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "max-inline-size",
                "max-content",
                "100px",
                -0.3,
                true
            ),
            "calc-size(max-content, -30px + size * 1.3)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "max-inline-size",
                "max-content",
                "100px",
                1.5,
                true
            ),
            "calc-size(max-content, 150px + size * -0.5)"
        );
        assert_eq!(
            interpolate_css_value_with_options("min-block-size", "200px", "min-content", 0.6, true),
            "calc-size(min-content, 80px + size * 0.6)"
        );
        assert_eq!(
            interpolate_css_value_with_options("min-inline-size", "auto", "100px", 0.3, true),
            "calc-size(auto, 30px + size * 0.7)"
        );
        assert_eq!(
            interpolate_css_value_with_options("max-inline-size", "none", "100px", 0.3, true),
            "none"
        );
        assert_eq!(
            interpolate_css_value_with_options("max-inline-size", "none", "100px", 0.6, true),
            "100px"
        );
    }

    #[test]
    fn outline_and_border_width_keywords_interpolate() {
        assert_eq!(
            interpolate_css_value_with_options("outline-width", "thick", "15px", -2.0, false),
            "0px"
        );
        assert_eq!(
            interpolate_css_value_with_options("outline-width", "thick", "15px", -0.3, false),
            "2px"
        );
        assert_eq!(
            interpolate_css_value_with_options("outline-width", "thick", "15px", 0.3, false),
            "8px"
        );
        assert_eq!(
            interpolate_css_value_with_options("outline-width", "thick", "15px", 0.6, false),
            "11px"
        );
        assert_eq!(
            interpolate_css_value_with_options("outline-width", "thick", "15px", 1.5, false),
            "20px"
        );
        assert_eq!(
            interpolate_css_value_with_options("border-top-width", "thin", "medium", 0.5, false),
            "2px"
        );
    }

    #[test]
    fn custom_angle_calc_endpoints_canonicalize() {
        assert_eq!(
            interpolate_css_value_with_options(
                "--my-angle",
                "100deg",
                "calc(sign(20rem - 20px) * 180deg)",
                1.0,
                false
            ),
            "180deg"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "--my-angle",
                "calc(sign(20rem - 20px) * 100deg)",
                "calc(sign(20rem - 20px) * 180deg)",
                0.0,
                false
            ),
            "100deg"
        );
    }
}
