//! CSS animation/transition value interpolation and easing curve solvers.

use crate::layout::Viewport;

use super::background_props::{CssFilter, DropShadowSpec};
use super::background_props_effects::parse_filter;
use super::background_props_fmt::format_filter;
use super::background_props_parse::parse_background_position;
use super::border_format::{format_box_shadows, format_color_css, parse_box_shadows_css};
use super::border_props::BoxShadow;
use super::color::parse_color_with_current;
use super::transform_props::{TransformOp, format_transform_matrix, parse_transform_list};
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

fn pad_transform_pairs(from: &[TransformOp], to: &[TransformOp]) -> Option<Vec<(TransformOp, TransformOp)>> {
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
    let inv = |d: f64| if d.is_finite() && d > 0.0 { -1.0 / d } else { 0.0 };
    let p = lerp_f64(inv(d1), inv(d2), tf);
    TransformOp::Perspective(if p < -1e-12 { -1.0 / p } else { f64::INFINITY })
}

fn lerp_op(a: TransformOp, b: TransformOp, t: f32) -> Option<TransformOp> {
    use TransformOp as O;
    let tf = f64::from(t);
    let ll = |x, y| interpolate_length(x, y, t);
    let lf = |x, y| lerp_f64(x, y, tf);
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
        (O::Rotate(a1), O::Rotate(a2)) => O::Rotate(lf(a1, a2)),
        (O::RotateX(a1), O::RotateX(a2)) => O::RotateX(lf(a1, a2)),
        (O::RotateY(a1), O::RotateY(a2)) => O::RotateY(lf(a1, a2)),
        (O::RotateZ(a1), O::RotateZ(a2)) => O::RotateZ(lf(a1, a2)),
        (O::Rotate3d(x1, y1, z1, a1), O::Rotate3d(x2, y2, z2, a2)) => {
            lerp_rotate3d((x1, y1, z1, a1), (x2, y2, z2, a2), tf)?
        }
        (O::Skew(x1, y1), O::Skew(x2, y2)) => O::Skew(lf(x1, x2), lf(y1, y2)),
        (O::SkewX(x1), O::SkewX(x2)) => O::SkewX(lf(x1, x2)),
        (O::SkewY(y1), O::SkewY(y2)) => O::SkewY(lf(y1, y2)),
        (O::Perspective(d1), O::Perspective(d2)) => lerp_perspective(d1, d2, tf),
        _ => return None,
    })
}

fn lerp_rotate3d(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64), tf: f64) -> Option<TransformOp> {
    let (n1, n2) = (
        (a.0 * a.0 + a.1 * a.1 + a.2 * a.2).sqrt(),
        (b.0 * b.0 + b.1 * b.1 + b.2 * b.2).sqrt(),
    );
    if n1 <= 1e-12 && n2 <= 1e-12 {
        return Some(TransformOp::Rotate3d(0.0, 0.0, 1.0, 0.0));
    }
    let same = n1 > 1e-12
        && n2 > 1e-12
        && (a.0 / n1 - b.0 / n2).abs() <= 1e-6
        && (a.1 / n1 - b.1 / n2).abs() <= 1e-6
        && (a.2 / n1 - b.2 / n2).abs() <= 1e-6;
    same.then(|| TransformOp::Rotate3d(a.0 / n1, a.1 / n1, a.2 / n1, lerp_f64(a.3, b.3, tf)))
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
        out.push(if t == 0.0 { a } else if t == 1.0 { b } else { m });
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
        F::DropShadow(_) => F::DropShadow(DropShadowSpec {
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 0.0,
            color: Color { r: 0, g: 0, b: 0, a: 0 },
        }),
        _ => f.clone(),
    }
}

/// Interpolate two CSS `filter` lists, padding missing tail entries with identity filters.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_filters(from: &[CssFilter], to: &[CssFilter], t: f32) -> Vec<CssFilter> {
    use CssFilter as F;
    lerp_list(from, to, t, filter_identity, |a, b, p| {
        let l = |x, y| interpolate_number(x, y, p);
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
            (F::DropShadow(x), F::DropShadow(y)) => F::DropShadow(DropShadowSpec {
                offset_x: l(x.offset_x, y.offset_x),
                offset_y: l(x.offset_y, y.offset_y),
                blur: l(x.blur, y.blur).max(0.0),
                color: interpolate_color(x.color, y.color, p),
            }),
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
        if matches!(composite, KeyframeComposite::Accumulate)
            && let Some(acc) = super::anim_eval::try_accumulate_filter(base, val)
        {
            return acc;
        }
        return join_non_none(base, val, " ");
    }
    if p == "transform" {
        return join_non_none(base, val, " ");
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

/// Interpolate two raw CSS property values at eased progress `t` without trailing spaces.
#[must_use]
pub fn interpolate_css_value(prop: &str, from: &str, to: &str, t: f32) -> String {
    let (f, b) = (from.trim(), to.trim());
    if !t.is_finite() {
        return if t < 0.0 { f } else { b }.to_owned();
    }
    let p = prop.trim().to_ascii_lowercase();
    if (t == 0.0 || t == 1.0) && p != "box-shadow" {
        let raw = if t == 0.0 { f } else { b };
        return try_canonical_endpoint(&p, raw).unwrap_or_else(|| raw.to_owned());
    }
    let out = match p.as_str() {
        "transform" => try_interp_transform(f, b, t),
        "box-shadow" => try_interp_box_shadow(f, b, t),
        "text-shadow" => super::anim_eval::try_interp_text_shadow(f, b, t),
        "filter" | "backdrop-filter" => try_interp_filter(f, b, t),
        "background-position" | "object-position" => try_interp_position(f, b, t),
        _ if is_color_prop(&p) => try_interp_color(f, b, t),
        _ => None,
    };
    out.or_else(|| try_interp_length(&p, f, b, t))
        .or_else(|| try_interp_number(&p, f, b, t))
        .or_else(|| try_interp_color(f, b, t))
        .unwrap_or_else(|| if t < 0.5 { f } else { b }.to_owned())
}

fn join_non_none(base: &str, val: &str, sep: &str) -> String {
    if base.eq_ignore_ascii_case("none") {
        val.to_owned()
    } else if val.eq_ignore_ascii_case("none") {
        base.to_owned()
    } else {
        format!("{base}{sep}{val}")
    }
}

fn try_canonical_endpoint(p: &str, raw: &str) -> Option<String> {
    if is_color_prop(p) {
        return parse_color_with_current(raw, None).map(format_color_css);
    }
    if p == "transform" {
        return try_interp_transform(raw, raw, 0.0);
    }
    if p == "box-shadow" {
        return parse_box_shadows_css(raw, None, &LengthContext::default())
            .map(|s| format_box_shadows(&s));
    }
    if p == "text-shadow" {
        return super::anim_eval::try_interp_text_shadow(raw, raw, 0.0);
    }
    if p == "filter" || p == "backdrop-filter" {
        return parse_filter(raw).map(|f| format_filter(&f));
    }
    if matches!(p, "background-position" | "object-position") {
        let pos = parse_background_position(raw)?.into_iter().next()?;
        return Some(format!(
            "{} {}",
            fmt_length_clean(pos.x),
            fmt_length_clean(pos.y)
        ));
    }
    None
}

fn is_color_prop(p: &str) -> bool {
    p.ends_with("color") || matches!(p, "fill" | "stroke")
}

fn is_non_negative_prop(p: &str) -> bool {
    matches!(
        p,
        "font-size"
            | "width"
            | "height"
            | "outline-width"
            | "row-gap"
            | "column-gap"
            | "gap"
            | "text-decoration-thickness"
            | "border-width"
    ) || p.starts_with("padding")
        || p.starts_with("min-")
        || p.starts_with("max-")
        || (p.starts_with("border-") && p.ends_with("-width"))
}

fn fmt_num_clean(v: f32) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-6 { 0.0 } else { v });
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

fn fmt_length_clean(len: Length) -> String {
    match len {
        Length::Px(px) => format!("{}px", fmt_num_clean(px)),
        Length::Percent(pct) => format!("{}%", fmt_num_clean(pct)),
        Length::Vw(v) => format!("{}vw", fmt_num_clean(v)),
        Length::Vh(v) => format!("{}vh", fmt_num_clean(v)),
        Length::Vmin(v) => format!("{}vmin", fmt_num_clean(v)),
        Length::Vmax(v) => format!("{}vmax", fmt_num_clean(v)),
        Length::Calc { px: 0.0, pct } => format!("{}%", fmt_num_clean(pct)),
        Length::Calc { px, pct: 0.0 } => format!("{}px", fmt_num_clean(px)),
        Length::Calc { px, pct } => {
            let s = if px >= 0.0 { "+" } else { "-" };
            format!(
                "calc({}% {s} {}px)",
                fmt_num_clean(pct),
                fmt_num_clean(px.abs())
            )
        }
        Length::Auto => "auto".to_owned(),
    }
}

fn add_lengths(a: Length, b: Length) -> Option<Length> {
    let to_calc = |l| match l {
        Length::Px(px) => Some((px, 0.0)),
        Length::Percent(pct) => Some((0.0, pct)),
        Length::Calc { px, pct } => Some((px, pct)),
        _ => None,
    };
    let ((p1, c1), (p2, c2)) = (to_calc(a)?, to_calc(b)?);
    Some(match (p1 + p2, c1 + c2) {
        (px, 0.0) => Length::Px(px),
        (0.0, pct) => Length::Percent(pct),
        (px, pct) => Length::Calc { px, pct },
    })
}

fn try_interp_color(from: &str, to: &str, t: f32) -> Option<String> {
    let c0 = parse_color_with_current(from, None)?;
    let c1 = parse_color_with_current(to, None)?;
    Some(format_color_css(interpolate_color(c0, c1, t)))
}

fn try_interp_position(from: &str, to: &str, t: f32) -> Option<String> {
    let p0 = parse_background_position(from)?.into_iter().next()?;
    let p1 = parse_background_position(to)?.into_iter().next()?;
    let (x, y) = (
        interpolate_length(p0.x, p1.x, t),
        interpolate_length(p0.y, p1.y, t),
    );
    Some(format!("{} {}", fmt_length_clean(x), fmt_length_clean(y)))
}

fn try_interp_transform(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let parse = |s: &str| {
        if s.eq_ignore_ascii_case("none") {
            Some(Vec::new())
        } else {
            parse_transform_list(s, &ctx)
        }
    };
    let mid = interpolate_transform_ops(&parse(from)?, &parse(to)?, t);
    Some(format_transform_matrix(&mid, 0.0, 0.0))
}

fn try_interp_box_shadow(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let s0 = parse_box_shadows_css(from, None, &ctx)?;
    let s1 = parse_box_shadows_css(to, None, &ctx)?;
    Some(format_box_shadows(&interpolate_box_shadows(&s0, &s1, t)))
}

fn try_interp_filter(from: &str, to: &str, t: f32) -> Option<String> {
    Some(format_filter(&interpolate_filters(
        &parse_filter(from)?,
        &parse_filter(to)?,
        t,
    )))
}

fn try_interp_length(prop: &str, from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let (l0, l1) = (
        parse_length_percentage(from, &ctx)?,
        parse_length_percentage(to, &ctx)?,
    );
    if matches!((l0, l1), (Length::Auto, _) | (_, Length::Auto)) {
        return Some(if t < 0.5 { from } else { to }.to_owned());
    }
    let mut mid = interpolate_length(l0, l1, t);
    if is_non_negative_prop(prop) {
        mid = match mid {
            Length::Px(px) => Length::Px(px.max(0.0)),
            Length::Percent(pct) => Length::Percent(pct.max(0.0)),
            other => other,
        };
    }
    Some(fmt_length_clean(mid))
}

fn try_interp_number(prop: &str, from: &str, to: &str, t: f32) -> Option<String> {
    let mid = interpolate_number(parse_number(from)?, parse_number(to)?, t);
    Some(fmt_num_clean(if prop == "opacity" {
        mid.clamp(0.0, 1.0)
    } else {
        mid
    }))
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
            interpolate_css_value("row-gap", "10px", "40px", 0.3),
            "19px"
        );
        assert_eq!(
            interpolate_css_value("row-gap", "10px", "40px", -0.3),
            "1px"
        );
        assert_eq!(
            interpolate_css_value("row-gap", "10px", "40px", -2.0),
            "0px"
        );
        assert_eq!(
            interpolate_css_value("background-color", "rgb(0, 0, 0)", "green", 0.3),
            "rgb(0, 38, 0)"
        );
        assert_eq!(
            interpolate_css_value(
                "background-position",
                "10px 10px",
                "left 20px top 20px",
                0.25
            ),
            "12.5px 12.5px"
        );
        assert_eq!(
            interpolate_css_value("transform", "translateX(0px)", "translateX(100px)", 0.5),
            "matrix(1, 0, 0, 1, 50, 0)"
        );
        assert_eq!(
            interpolate_css_value("filter", "blur(0px)", "blur(10px)", 0.5),
            "blur(5px)"
        );
        assert_eq!(
            interpolate_css_value("display", "grid", "flex", 0.4),
            "grid"
        );
        assert_eq!(
            interpolate_css_value("display", "grid", "flex", 0.5),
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
        assert_eq!(
            interpolate_css_value(
                "transform",
                "perspective(400px)",
                "perspective(500px)",
                0.0
            ),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.0025, 0, 0, 0, 1)"
        );
        assert_eq!(
            interpolate_css_value("transform", "scaleZ(2)", "scaleZ(2) perspective(500px)", 0.5),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, -0.001, 0, 0, 0, 1)"
        );
        assert_eq!(
            interpolate_css_value(
                "box-shadow",
                "rgb(10, 20, 30) 1px 2px 3px 4px, rgb(20, 40, 60) 2px 4px 6px 8px",
                "rgb(200, 200, 200) 20px 40px 60px 80px",
                1.0
            ),
            "rgb(200, 200, 200) 20px 40px 60px 80px, rgba(0, 0, 0, 0) 0px 0px 0px 0px"
        );
    }
}
