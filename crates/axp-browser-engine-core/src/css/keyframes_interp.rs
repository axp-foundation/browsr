//! CSS animation/transition value interpolation and easing curve solvers.

use crate::layout::Viewport;

use super::background_props::{CssFilter, DropShadowSpec};
use super::border_props::BoxShadow;
use super::transform_props::TransformOp;
use super::types::{Color, Length};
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
    let pairs: Vec<_> = match (from.is_empty(), to.is_empty()) {
        (true, true) => return Vec::new(),
        (true, false) => match to
            .iter()
            .copied()
            .map(identity_op)
            .collect::<Option<Vec<_>>>()
        {
            Some(ids) => ids.into_iter().zip(to.iter().copied()).collect(),
            None => return flip(),
        },
        (false, true) => match from
            .iter()
            .copied()
            .map(identity_op)
            .collect::<Option<Vec<_>>>()
        {
            Some(ids) => from.iter().copied().zip(ids).collect(),
            None => return flip(),
        },
        (false, false) if from.len() == to.len() => {
            from.iter().copied().zip(to.iter().copied()).collect()
        }
        _ => return flip(),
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
        O::Perspective(_) => return None,
    })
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
        (O::Perspective(d1), O::Perspective(d2)) => O::Perspective(lf(d1, d2).max(0.0)),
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

fn lerp_list<T: Copy>(
    from: &[T],
    to: &[T],
    t: f32,
    id: impl Fn(T) -> T,
    merge: impl Fn(T, T, f32) -> Option<T>,
) -> Vec<T> {
    if t == 0.0 {
        return from.to_vec();
    }
    if t == 1.0 {
        return to.to_vec();
    }
    let mut out = Vec::with_capacity(from.len().max(to.len()));
    for i in 0..from.len().max(to.len()) {
        let (a, b) = match (from.get(i), to.get(i)) {
            (Some(&a), Some(&b)) => (a, b),
            (Some(&a), None) => (a, id(a)),
            (None, Some(&b)) => (id(b), b),
            (None, None) => continue,
        };
        let Some(m) = merge(a, b, t) else {
            return if t < 0.5 { from.to_vec() } else { to.to_vec() };
        };
        out.push(m);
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
        |s| BoxShadow {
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

/// Interpolate two CSS `filter` lists, padding missing tail entries with identity filters.
#[must_use]
#[allow(dead_code)]
pub fn interpolate_filters(from: &[CssFilter], to: &[CssFilter], t: f32) -> Vec<CssFilter> {
    use CssFilter as F;
    let id = |f| match f {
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
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
        }),
    };
    lerp_list(from, to, t, id, |a, b, p| {
        let l = |x, y| interpolate_number(x, y, p);
        Some(match (a, b) {
            (F::Blur(x), F::Blur(y)) => F::Blur(l(x, y).max(0.0)),
            (F::Brightness(x), F::Brightness(y)) => F::Brightness(l(x, y).max(0.0)),
            (F::Contrast(x), F::Contrast(y)) => F::Contrast(l(x, y).max(0.0)),
            (F::Grayscale(x), F::Grayscale(y)) => F::Grayscale(l(x, y).clamp(0.0, 1.0)),
            (F::Opacity(x), F::Opacity(y)) => F::Opacity(l(x, y).clamp(0.0, 1.0)),
            (F::Saturate(x), F::Saturate(y)) => F::Saturate(l(x, y).max(0.0)),
            (F::Sepia(x), F::Sepia(y)) => F::Sepia(l(x, y).clamp(0.0, 1.0)),
            (F::Invert(x), F::Invert(y)) => F::Invert(l(x, y).clamp(0.0, 1.0)),
            (F::HueRotate(x), F::HueRotate(y)) => F::HueRotate(l(x, y)),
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
}
