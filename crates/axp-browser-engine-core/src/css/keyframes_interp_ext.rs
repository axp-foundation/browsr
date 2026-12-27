//! Property-specific CSS interpolation and composition helpers for `keyframes_interp`.

use super::background_props_fmt::format_filter;
use super::background_props_parse::parse_background_position;
use super::border_format::{format_box_shadows, format_color_css, parse_box_shadows_css};
use super::color::parse_color_with_current;
use super::keyframes_interp::{
    KeyframeComposite, interpolate_box_shadows, interpolate_color, interpolate_filters,
    interpolate_length, interpolate_number, interpolate_transform_ops, parse_filter_unclamped,
    rotation_axis_angle, rotations_share_axis,
};
use super::transform_props::{
    TransformOp, TransformOrigin, compose_matrix3d, format_matrix, format_matrix3d,
    format_transform_matrix, is_2d_matrix3d, parse_transform_list, parse_transform_origin,
};
use super::types::Length;
use super::units::{LengthContext, parse_length_percentage, parse_number};

pub(super) fn is_color_prop(p: &str) -> bool {
    p.ends_with("color") || matches!(p, "fill" | "stroke")
}

pub(super) fn is_non_negative_prop(p: &str) -> bool {
    matches!(
        p,
        "font-size" | "font-stretch" | "line-height" | "width" | "height" | "block-size"
            | "inline-size" | "outline-width" | "row-gap" | "column-gap" | "gap"
            | "text-decoration-thickness" | "border-width"
    ) || p.starts_with("padding")
        || p.starts_with("min-")
        || p.starts_with("max-")
        || (p.starts_with("border-") && p.ends_with("-width"))
}

pub(super) fn fmt_num_clean(v: f32) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-6 { 0.0 } else { v });
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

pub(super) fn fmt_length_clean(len: Length) -> String {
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

pub(super) fn add_lengths(a: Length, b: Length) -> Option<Length> {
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

pub(super) fn try_interp_color(from: &str, to: &str, t: f32) -> Option<String> {
    let c0 = parse_color_with_current(from, None)?;
    let c1 = parse_color_with_current(to, None)?;
    Some(format_color_css(interpolate_color(c0, c1, t)))
}

pub(super) fn try_interp_position(from: &str, to: &str, t: f32) -> Option<String> {
    let p0 = parse_background_position(from)?.into_iter().next()?;
    let p1 = parse_background_position(to)?.into_iter().next()?;
    let (x, y) = (interpolate_length(p0.x, p1.x, t), interpolate_length(p0.y, p1.y, t));
    Some(format!("{} {}", fmt_length_clean(x), fmt_length_clean(y)))
}

pub(super) fn try_interp_bg_pos_axis(from: &str, to: &str, t: f32, is_x: bool) -> Option<String> {
    let parse_one = |s: &str| {
        let lower = s.trim().to_ascii_lowercase();
        match (lower.as_str(), is_x) {
            ("left", true) | ("top", false) | ("initial", _) => Some(Length::Percent(0.0)),
            ("center", _) => Some(Length::Percent(50.0)),
            ("right", true) | ("bottom", false) => Some(Length::Percent(100.0)),
            _ => parse_length_percentage(s.trim(), &LengthContext::default()),
        }
    };
    let a: Vec<Length> = super::values::split_top_level_commas(from)
        .into_iter().map(parse_one).collect::<Option<_>>()?;
    let b: Vec<Length> = super::values::split_top_level_commas(to)
        .into_iter().map(parse_one).collect::<Option<_>>()?;
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let (mut g, mut y) = (a.len(), b.len());
    while y != 0 { let r = g % y; g = y; y = r; }
    let lcm = (a.len() / g).saturating_mul(b.len()).min(64);
    let out: Vec<String> = (0..lcm)
        .map(|i| fmt_length_clean(interpolate_length(a[i % a.len()], b[i % b.len()], t)))
        .collect();
    Some(out.join(", "))
}

pub(super) fn try_interp_angle(from: &str, to: &str, t: f32) -> Option<String> {
    let (a0, a1) = (eval_angle_value(from)?, eval_angle_value(to)?);
    Some(format!("{}deg", fmt_num_clean(interpolate_number(a0, a1, t))))
}

fn eval_angle_value(raw: &str) -> Option<f32> {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("calc(")
        && let Some(rest) = s.get(4..)
        && super::background_props_parse::find_closing_paren(rest) == Some(rest.len() - 1)
        && let Some(inner) = rest.get(1..rest.len() - 1)
    {
        return eval_angle_math(inner, true);
    }
    super::background_props_parse::parse_angle_deg(s)
}

fn eval_angle_math(expr: &str, is_angle: bool) -> Option<f32> {
    let s = expr.trim();
    if let Some((i, op)) = find_angle_op(s, b"+-").or_else(|| find_angle_op(s, b"*/")) {
        let (l, r) = (eval_angle_math(&s[..i], is_angle)?, eval_angle_math(&s[i + 1..], is_angle)?);
        let v = match op {
            b'+' => l + r, b'-' => l - r, b'*' => l * r,
            _ if r.abs() > 1e-12 => l / r, _ => return None,
        };
        return v.is_finite().then_some(v);
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("sign(")
        && let Some(rest) = s.get(4..)
        && super::background_props_parse::find_closing_paren(rest) == Some(rest.len() - 1)
        && let Some(inner) = rest.get(1..rest.len() - 1)
    {
        let v = eval_angle_math(inner, false)?;
        return Some(if v > 0.0 { 1.0 } else if v < 0.0 { -1.0 } else { 0.0 });
    }
    if s.starts_with('(')
        && super::background_props_parse::find_closing_paren(s) == Some(s.len() - 1)
        && let Some(inner) = s.get(1..s.len() - 1)
    {
        return eval_angle_math(inner, is_angle);
    }
    if is_angle && let Some(deg) = super::background_props_parse::parse_angle_deg(s) {
        return Some(deg);
    }
    if !is_angle && let Some(px) = super::units::parse_px_length(s, &LengthContext::default()) {
        return Some(px);
    }
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn find_angle_op(s: &str, ops: &[u8]) -> Option<(usize, u8)> {
    let (bytes, mut depth) = (s.as_bytes(), 0usize);
    for (i, &b) in bytes.iter().enumerate().rev() {
        match b {
            b')' => depth += 1,
            b'(' => depth = depth.saturating_sub(1),
            _ if depth == 0 && ops.contains(&b) && i > 0 => {
                if matches!(b, b'+' | b'-')
                    && let Some(&prev) = bytes[..i].iter().rfind(|c| !c.is_ascii_whitespace())
                    && matches!(prev, b'+' | b'-' | b'*' | b'/' | b'(')
                {
                    continue;
                }
                return Some((i, b));
            }
            _ => {}
        }
    }
    None
}

pub(super) fn try_interp_transform(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let parse = |s: &str| {
        if s.eq_ignore_ascii_case("none") {
            Some(Vec::new())
        } else {
            parse_transform_list(s, &ctx)
        }
    };
    let (ops0, ops1) = (parse(from)?, parse(to)?);
    if ops0.is_empty() && ops1.is_empty() {
        return Some("none".to_owned());
    }
    let has_3d = ops0.iter().chain(ops1.iter()).any(TransformOp::is_3d);
    if t == 0.0 && ops0.is_empty() {
        return Some(identity_matrix_str(has_3d));
    }
    if t == 1.0 && ops1.is_empty() {
        return Some(identity_matrix_str(has_3d));
    }
    if let Some(res) = try_interp_matrix_ops(&ops0, &ops1, f64::from(t)) {
        return Some(res);
    }
    if ops0.is_empty() || ops1.is_empty() || ops_lists_compatible(&ops0, &ops1) {
        let mid = interpolate_transform_ops(&ops0, &ops1, t);
        if mid.is_empty() {
            return Some(identity_matrix_str(has_3d));
        }
        return Some(format_transform_matrix(&mid, 0.0, 0.0));
    }
    let m0 = compose_matrix3d(&ops0, 0.0, 0.0);
    let m1 = compose_matrix3d(&ops1, 0.0, 0.0);
    Some(interp_mat4_pair(m0, m1, f64::from(t)))
}

fn identity_matrix_str(is_3d: bool) -> String {
    if is_3d {
        "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)".to_owned()
    } else {
        "matrix(1, 0, 0, 1, 0, 0)".to_owned()
    }
}

fn try_interp_matrix_ops(ops0: &[TransformOp], ops1: &[TransformOp], t: f64) -> Option<String> {
    use TransformOp as O;
    let id2 = [1., 0., 0., 1., 0., 0.];
    match (ops0, ops1) {
        ([O::Matrix(a)], [O::Matrix(b)]) => Some(format_matrix(interpolate_matrix_2d(*a, *b, t))),
        ([], [O::Matrix(b)]) => Some(format_matrix(interpolate_matrix_2d(id2, *b, t))),
        ([O::Matrix(a)], []) => Some(format_matrix(interpolate_matrix_2d(*a, id2, t))),
        ([O::Matrix3d(a)], [O::Matrix3d(b)]) => Some(format_matrix3d(interpolate_matrix_3d(*a, *b, t))),
        ([], [O::Matrix3d(b)]) => Some(format_matrix3d(interpolate_matrix_3d(IDENTITY_MAT4, *b, t))),
        ([O::Matrix3d(a)], []) => Some(format_matrix3d(interpolate_matrix_3d(*a, IDENTITY_MAT4, t))),
        _ => None,
    }
}

fn interp_mat4_pair(m0: [f64; 16], m1: [f64; 16], t: f64) -> String {
    if is_2d_matrix3d(&m0) && is_2d_matrix3d(&m1) {
        let a = [m0[0], m0[1], m0[4], m0[5], m0[12], m0[13]];
        let b = [m1[0], m1[1], m1[4], m1[5], m1[12], m1[13]];
        format_matrix(interpolate_matrix_2d(a, b, t))
    } else {
        format_matrix3d(interpolate_matrix_3d(m0, m1, t))
    }
}

fn ops_lists_compatible(a: &[TransformOp], b: &[TransformOp]) -> bool {
    let n = a.len().max(b.len());
    for i in 0..n {
        if let (Some(&x), Some(&y)) = (a.get(i), b.get(i)) {
            if let (Some(rx), Some(ry)) = (rotation_axis_angle(x), rotation_axis_angle(y)) {
                if !rotations_share_axis(rx, ry) {
                    return false;
                }
            } else if std::mem::discriminant(&x) != std::mem::discriminant(&y) {
                return false;
            }
        }
    }
    true
}

/// Compose `base` and `val` for the `transform` property (`Add` concatenates, `Accumulate` sums primitives or matrices).
pub(super) fn compose_transform(base: &str, val: &str, composite: KeyframeComposite) -> String {
    if base.eq_ignore_ascii_case("none") {
        return val.to_owned();
    }
    if val.eq_ignore_ascii_case("none") {
        return base.to_owned();
    }
    if !matches!(composite, KeyframeComposite::Accumulate) {
        return format!("{base} {val}");
    }
    let ctx = LengthContext::default();
    let (Some(ops0), Some(ops1)) = (
        parse_transform_list(base, &ctx),
        parse_transform_list(val, &ctx),
    ) else {
        return format!("{base} {val}");
    };
    if ops0.is_empty() {
        return val.to_owned();
    }
    if ops1.is_empty() {
        return base.to_owned();
    }
    if ops0.len() == ops1.len()
        && let Some(acc) = ops0
            .iter()
            .zip(ops1.iter())
            .map(|(&a, &b)| accumulate_op(a, b))
            .collect::<Option<Vec<_>>>()
    {
        return format_transform_ops(&acc);
    }
    let m0 = compose_matrix3d(&ops0, 0.0, 0.0);
    let m1 = compose_matrix3d(&ops1, 0.0, 0.0);
    if is_2d_matrix3d(&m0) && is_2d_matrix3d(&m1) {
        let a = [m0[0], m0[1], m0[4], m0[5], m0[12], m0[13]];
        let b = [m1[0], m1[1], m1[4], m1[5], m1[12], m1[13]];
        format_matrix(accumulate_matrix_2d(a, b))
    } else {
        format_matrix3d(accumulate_matrix_3d(m0, m1))
    }
}

fn accumulate_op(a: TransformOp, b: TransformOp) -> Option<TransformOp> {
    use TransformOp as O;
    let al = |x, y| add_lengths(x, y);
    Some(match (a, b) {
        (O::Translate(x1, y1), O::Translate(x2, y2)) => O::Translate(al(x1, x2)?, al(y1, y2)?),
        (O::TranslateX(x1), O::TranslateX(x2)) => O::TranslateX(al(x1, x2)?),
        (O::TranslateY(y1), O::TranslateY(y2)) => O::TranslateY(al(y1, y2)?),
        (O::TranslateZ(z1), O::TranslateZ(z2)) => O::TranslateZ(z1 + z2),
        (O::Translate3d(x1, y1, z1), O::Translate3d(x2, y2, z2)) => {
            O::Translate3d(al(x1, x2)?, al(y1, y2)?, z1 + z2)
        }
        (O::Scale(x1, y1), O::Scale(x2, y2)) => O::Scale(x1 + x2 - 1.0, y1 + y2 - 1.0),
        (O::ScaleX(x1), O::ScaleX(x2)) => O::ScaleX(x1 + x2 - 1.0),
        (O::ScaleY(y1), O::ScaleY(y2)) => O::ScaleY(y1 + y2 - 1.0),
        (O::ScaleZ(z1), O::ScaleZ(z2)) => O::ScaleZ(z1 + z2 - 1.0),
        (O::Scale3d(x1, y1, z1), O::Scale3d(x2, y2, z2)) => {
            O::Scale3d(x1 + x2 - 1.0, y1 + y2 - 1.0, z1 + z2 - 1.0)
        }
        (O::Rotate(a1), O::Rotate(a2)) => O::Rotate(a1 + a2),
        (O::RotateX(a1), O::RotateX(a2)) => O::RotateX(a1 + a2),
        (O::RotateY(a1), O::RotateY(a2)) => O::RotateY(a1 + a2),
        (O::RotateZ(a1), O::RotateZ(a2)) => O::RotateZ(a1 + a2),
        (O::Skew(x1, y1), O::Skew(x2, y2)) => O::Skew(x1 + x2, y1 + y2),
        (O::SkewX(x1), O::SkewX(x2)) => O::SkewX(x1 + x2),
        (O::SkewY(y1), O::SkewY(y2)) => O::SkewY(y1 + y2),
        (O::Perspective(d1), O::Perspective(d2)) => {
            let inv = |d: f64| {
                if d.is_finite() && d > 0.0 {
                    -1.0 / d
                } else {
                    0.0
                }
            };
            let p = inv(d1) + inv(d2);
            O::Perspective(if p < -1e-12 { -1.0 / p } else { f64::INFINITY })
        }
        _ => return None,
    })
}

/// Serialize a [`TransformOp`] list to canonical CSS function syntax (preserving function types).
pub(super) fn format_transform_ops(ops: &[TransformOp]) -> String {
    if ops.is_empty() {
        return "none".to_owned();
    }
    ops.iter()
        .copied()
        .map(format_single_op)
        .collect::<Vec<_>>()
        .join(" ")
}

fn fmt_f64_clean(v: f64) -> String {
    if !v.is_finite() || v.abs() < 1e-7 {
        return "0".to_owned();
    }
    let s = format!("{v:.6}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

fn format_single_op(op: TransformOp) -> String {
    use TransformOp as O;
    let f = fmt_f64_clean;
    let l = fmt_length_clean;
    match op {
        O::Matrix(m) => format_matrix(m),
        O::Matrix3d(m) => format_matrix3d(m),
        O::Translate(x, y) => format!("translate({}, {})", l(x), l(y)),
        O::TranslateX(x) => format!("translateX({})", l(x)),
        O::TranslateY(y) => format!("translateY({})", l(y)),
        O::TranslateZ(z) => format!("translateZ({}px)", fmt_num_clean(z)),
        O::Translate3d(x, y, z) => {
            format!("translate3d({}, {}, {}px)", l(x), l(y), fmt_num_clean(z))
        }
        O::Scale(x, y) => format!("scale({}, {})", f(x), f(y)),
        O::ScaleX(x) => format!("scaleX({})", f(x)),
        O::ScaleY(y) => format!("scaleY({})", f(y)),
        O::ScaleZ(z) => format!("scaleZ({})", f(z)),
        O::Scale3d(x, y, z) => format!("scale3d({}, {}, {})", f(x), f(y), f(z)),
        O::Rotate(a) => format!("rotate({}deg)", f(a)),
        O::RotateX(a) => format!("rotateX({}deg)", f(a)),
        O::RotateY(a) => format!("rotateY({}deg)", f(a)),
        O::RotateZ(a) => format!("rotateZ({}deg)", f(a)),
        O::Rotate3d(x, y, z, a) => format!("rotate3d({}, {}, {}, {}deg)", f(x), f(y), f(z), f(a)),
        O::Skew(x, y) => format!("skew({}deg, {}deg)", f(x), f(y)),
        O::SkewX(x) => format!("skewX({}deg)", f(x)),
        O::SkewY(y) => format!("skewY({}deg)", f(y)),
        O::Perspective(d) => {
            if d.is_finite() {
                format!("perspective({}px)", f(d))
            } else {
                "perspective(none)".to_owned()
            }
        }
    }
}

const IDENTITY_MAT4: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

#[derive(Clone, Copy)]
struct Decomp2d {
    translate: [f64; 2],
    scale: [f64; 2],
    angle: f64,
    skew_x: f64,
}

fn decompose_2d(m: [f64; 6]) -> Option<Decomp2d> {
    let [mut r0x, mut r0y, mut r1x, mut r1y, tx, ty] = m;
    if (r0x * r1y - r0y * r1x).abs() < 1e-12 {
        return None;
    }
    let mut sx = (r0x * r0x + r0y * r0y).sqrt();
    if sx > 1e-12 {
        r0x /= sx;
        r0y /= sx;
    }
    let mut skew = r0x * r1x + r0y * r1y;
    r1x -= r0x * skew;
    r1y -= r0y * skew;
    let sy = (r1x * r1x + r1y * r1y).sqrt();
    if sy > 1e-12 {
        r1x /= sy;
        r1y /= sy;
        skew /= sy;
    }
    if r0x * r1y - r0y * r1x < 0.0 {
        r0x = -r0x;
        r0y = -r0y;
        sx = -sx;
        skew = -skew;
    }
    let angle = r0y.atan2(r0x);
    Some(Decomp2d {
        translate: [tx, ty],
        scale: [sx, sy],
        angle,
        skew_x: skew,
    })
}

fn recompose_2d(d: Decomp2d) -> [f64; 6] {
    let (s, c) = d.angle.sin_cos();
    let (r0x, r0y) = (c, s);
    let (r1x, r1y) = (-s + c * d.skew_x, c + s * d.skew_x);
    [
        r0x * d.scale[0],
        r0y * d.scale[0],
        r1x * d.scale[1],
        r1y * d.scale[1],
        d.translate[0],
        d.translate[1],
    ]
}

fn interpolate_matrix_2d(a: [f64; 6], b: [f64; 6], t: f64) -> [f64; 6] {
    let (Some(d0), Some(d1)) = (decompose_2d(a), decompose_2d(b)) else {
        return if t < 0.5 { a } else { b };
    };
    let mut ang1 = d1.angle;
    let diff = ang1 - d0.angle;
    if diff > std::f64::consts::PI {
        ang1 -= std::f64::consts::TAU;
    } else if diff < -std::f64::consts::PI {
        ang1 += std::f64::consts::TAU;
    }
    let lerp = |x: f64, y: f64| x + (y - x) * t;
    recompose_2d(Decomp2d {
        translate: [lerp(d0.translate[0], d1.translate[0]), lerp(d0.translate[1], d1.translate[1])],
        scale: [lerp(d0.scale[0], d1.scale[0]), lerp(d0.scale[1], d1.scale[1])],
        angle: lerp(d0.angle, ang1),
        skew_x: lerp(d0.skew_x, d1.skew_x),
    })
}

fn accumulate_matrix_2d(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    let (Some(d0), Some(d1)) = (decompose_2d(a), decompose_2d(b)) else { return b; };
    recompose_2d(Decomp2d {
        translate: [d0.translate[0] + d1.translate[0], d0.translate[1] + d1.translate[1]],
        scale: [d0.scale[0] + d1.scale[0] - 1.0, d0.scale[1] + d1.scale[1] - 1.0],
        angle: d0.angle + d1.angle,
        skew_x: d0.skew_x + d1.skew_x,
    })
}

#[derive(Clone, Copy)]
struct Decomp3d {
    translate: [f64; 3],
    scale: [f64; 3],
    skew: [f64; 3],
    perspective: [f64; 4],
    quat: [f64; 4],
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len3(v: [f64; 3]) -> f64 { dot3(v, v).sqrt() }
fn scale3(v: [f64; 3], k: f64) -> [f64; 3] { [v[0] * k, v[1] * k, v[2] * k] }
fn combine3(a: [f64; 3], b: [f64; 3], ka: f64, kb: f64) -> [f64; 3] {
    [a[0] * ka + b[0] * kb, a[1] * ka + b[1] * kb, a[2] * ka + b[2] * kb]
}

fn decompose_3d(raw: [f64; 16]) -> Option<Decomp3d> {
    if raw[15].abs() < 1e-12 || !raw.iter().all(|v| v.is_finite()) {
        return None;
    }
    let m: [f64; 16] = std::array::from_fn(|i| raw[i] / raw[15]);
    let mut pm = m;
    (pm[3], pm[7], pm[11], pm[15]) = (0.0, 0.0, 0.0, 1.0);
    if mat4_det(pm).abs() < 1e-12 {
        return None;
    }
    let perspective = if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 {
        let inv_t = mat4_transpose(mat4_inverse(pm)?);
        let rhs = [m[3], m[7], m[11], m[15]];
        std::array::from_fn(|r| {
            inv_t[r] * rhs[0]
                + inv_t[4 + r] * rhs[1]
                + inv_t[8 + r] * rhs[2]
                + inv_t[12 + r] * rhs[3]
        })
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let translate = [m[12], m[13], m[14]];
    let mut r0 = [m[0], m[1], m[2]];
    let mut r1 = [m[4], m[5], m[6]];
    let mut r2 = [m[8], m[9], m[10]];
    let mut sx = len3(r0);
    r0 = scale3(r0, if sx > 1e-12 { 1.0 / sx } else { 1.0 });
    let mut xy = dot3(r0, r1);
    r1 = combine3(r1, r0, 1.0, -xy);
    let mut sy = len3(r1);
    r1 = scale3(r1, if sy > 1e-12 { 1.0 / sy } else { 1.0 });
    if sy > 1e-12 {
        xy /= sy;
    }
    let mut xz = dot3(r0, r2);
    r2 = combine3(r2, r0, 1.0, -xz);
    let mut yz = dot3(r1, r2);
    r2 = combine3(r2, r1, 1.0, -yz);
    let mut sz = len3(r2);
    r2 = scale3(r2, if sz > 1e-12 { 1.0 / sz } else { 1.0 });
    if sz > 1e-12 {
        xz /= sz;
        yz /= sz;
    }
    if dot3(r0, cross3(r1, r2)) < 0.0 {
        sx = -sx;
        sy = -sy;
        sz = -sz;
        r0 = scale3(r0, -1.0);
        r1 = scale3(r1, -1.0);
        r2 = scale3(r2, -1.0);
    }
    let quat = basis_to_quat(r0, r1, r2);
    Some(Decomp3d {
        translate,
        scale: [sx, sy, sz],
        skew: [xy, xz, yz],
        perspective,
        quat,
    })
}

fn basis_to_quat(r0: [f64; 3], r1: [f64; 3], r2: [f64; 3]) -> [f64; 4] {
    let trace = r0[0] + r1[1] + r2[2];
    if trace > 0.0 {
        let s = 0.5 / (trace + 1.0).sqrt();
        [(r1[2] - r2[1]) * s, (r2[0] - r0[2]) * s, (r0[1] - r1[0]) * s, 0.25 / s]
    } else if r0[0] > r1[1] && r0[0] > r2[2] {
        let s = 2.0 * (1.0 + r0[0] - r1[1] - r2[2]).sqrt();
        [0.25 * s, (r1[0] + r0[1]) / s, (r2[0] + r0[2]) / s, (r1[2] - r2[1]) / s]
    } else if r1[1] > r2[2] {
        let s = 2.0 * (1.0 + r1[1] - r0[0] - r2[2]).sqrt();
        [(r1[0] + r0[1]) / s, 0.25 * s, (r2[1] + r1[2]) / s, (r2[0] - r0[2]) / s]
    } else {
        let s = 2.0 * (1.0 + r2[2] - r0[0] - r1[1]).sqrt();
        [(r2[0] + r0[2]) / s, (r2[1] + r1[2]) / s, 0.25 * s, (r0[1] - r1[0]) / s]
    }
}

fn slerp_quat(q0: [f64; 4], mut q1: [f64; 4], t: f64) -> [f64; 4] {
    let mut dot: f64 = q0.iter().zip(q1.iter()).map(|(a, b)| a * b).sum();
    if dot < 0.0 {
        dot = -dot;
        q1 = q1.map(|v| -v);
    }
    let dot = dot.clamp(-1.0, 1.0);
    if 1.0 - dot < 1e-6 {
        return std::array::from_fn(|i| q0[i] + (q1[i] - q0[i]) * t);
    }
    let theta = dot.acos();
    let sin_t = theta.sin();
    let w0 = ((1.0 - t) * theta).sin() / sin_t;
    let w1 = (t * theta).sin() / sin_t;
    std::array::from_fn(|i| q0[i] * w0 + q1[i] * w1)
}

fn recompose_3d(d: Decomp3d) -> [f64; 16] {
    let mut m = IDENTITY_MAT4;
    (m[3], m[7], m[11], m[15]) = (
        d.perspective[0],
        d.perspective[1],
        d.perspective[2],
        d.perspective[3],
    );
    let mut tr = IDENTITY_MAT4;
    (tr[12], tr[13], tr[14]) = (d.translate[0], d.translate[1], d.translate[2]);
    m = mat4_mul(m, tr);
    let [x, y, z, w] = d.quat;
    let mut rot = IDENTITY_MAT4;
    rot[0] = 1.0 - 2.0 * (y * y + z * z);
    rot[1] = 2.0 * (x * y + z * w);
    rot[2] = 2.0 * (x * z - y * w);
    rot[4] = 2.0 * (x * y - z * w);
    rot[5] = 1.0 - 2.0 * (x * x + z * z);
    rot[6] = 2.0 * (y * z + x * w);
    rot[8] = 2.0 * (x * z + y * w);
    rot[9] = 2.0 * (y * z - x * w);
    rot[10] = 1.0 - 2.0 * (x * x + y * y);
    m = mat4_mul(m, rot);
    let mut skew = IDENTITY_MAT4;
    if d.skew[2] != 0.0 {
        skew[9] = d.skew[2];
        m = mat4_mul(m, skew);
    }
    if d.skew[1] != 0.0 {
        let mut s = IDENTITY_MAT4;
        s[8] = d.skew[1];
        m = mat4_mul(m, s);
    }
    if d.skew[0] != 0.0 {
        let mut s = IDENTITY_MAT4;
        s[4] = d.skew[0];
        m = mat4_mul(m, s);
    }
    let mut sc = IDENTITY_MAT4;
    (sc[0], sc[5], sc[10]) = (d.scale[0], d.scale[1], d.scale[2]);
    mat4_mul(m, sc)
}

fn interpolate_matrix_3d(a: [f64; 16], b: [f64; 16], t: f64) -> [f64; 16] {
    let (Some(d0), Some(d1)) = (decompose_3d(a), decompose_3d(b)) else {
        return if t < 0.5 { a } else { b };
    };
    let lerp = |x: f64, y: f64| x + (y - x) * t;
    recompose_3d(Decomp3d {
        translate: std::array::from_fn(|i| lerp(d0.translate[i], d1.translate[i])),
        scale: std::array::from_fn(|i| lerp(d0.scale[i], d1.scale[i])),
        skew: std::array::from_fn(|i| lerp(d0.skew[i], d1.skew[i])),
        perspective: std::array::from_fn(|i| lerp(d0.perspective[i], d1.perspective[i])),
        quat: slerp_quat(d0.quat, d1.quat, t),
    })
}

fn accumulate_matrix_3d(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    let (Some(d0), Some(d1)) = (decompose_3d(a), decompose_3d(b)) else {
        return b;
    };
    let [ax, ay, az, aw] = d0.quat;
    let [bx, by, bz, bw] = d1.quat;
    let quat = [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ];
    recompose_3d(Decomp3d {
        translate: std::array::from_fn(|i| d0.translate[i] + d1.translate[i]),
        scale: std::array::from_fn(|i| d0.scale[i] + d1.scale[i] - 1.0),
        skew: std::array::from_fn(|i| d0.skew[i] + d1.skew[i]),
        perspective: [
            d0.perspective[0] + d1.perspective[0],
            d0.perspective[1] + d1.perspective[1],
            d0.perspective[2] + d1.perspective[2],
            d0.perspective[3] + d1.perspective[3] - 1.0,
        ],
        quat,
    })
}

fn mat4_mul(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    std::array::from_fn(|i| {
        let (c, r) = (i / 4, i % 4);
        a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3]
    })
}
fn mat4_transpose(m: [f64; 16]) -> [f64; 16] { std::array::from_fn(|i| m[(i % 4) * 4 + (i / 4)]) }
fn mat4_det(m: [f64; 16]) -> f64 {
    (0..4).map(|c| (if c % 2 == 0 { 1.0 } else { -1.0 }) * m[c * 4] * minor3(m, 0, c)).sum()
}
fn mat4_inverse(m: [f64; 16]) -> Option<[f64; 16]> {
    let det = mat4_det(m);
    if det.abs() < 1e-12 { return None; }
    let inv = 1.0 / det;
    Some(std::array::from_fn(|i| (if (i / 4 + i % 4) % 2 == 0 { 1.0 } else { -1.0 }) * minor3(m, i / 4, i % 4) * inv))
}
fn minor3(m: [f64; 16], sr: usize, sc: usize) -> f64 {
    let (mut s, mut k) = ([0.0; 9], 0);
    for c in (0..4).filter(|&c| c != sc) {
        for r in (0..4).filter(|&r| r != sr) { s[k] = m[c * 4 + r]; k += 1; }
    }
    s[0] * (s[4] * s[8] - s[5] * s[7]) - s[3] * (s[1] * s[8] - s[2] * s[7]) + s[6] * (s[1] * s[5] - s[2] * s[4])
}

pub(super) fn compose_transform_origin(base: &str, val: &str) -> Option<String> {
    let ctx = LengthContext::default();
    let (o0, o1) = (parse_transform_origin(base, &ctx)?, parse_transform_origin(val, &ctx)?);
    let (x, y) = (add_lengths(o0.x, o1.x)?, add_lengths(o0.y, o1.y)?);
    Some(format_transform_origin_css(TransformOrigin { x, y, z: o0.z + o1.z }))
}
pub(super) fn try_interp_transform_origin(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let (o0, o1) = (parse_transform_origin(from, &ctx)?, parse_transform_origin(to, &ctx)?);
    Some(format_transform_origin_css(TransformOrigin {
        x: interpolate_length(o0.x, o1.x, t),
        y: interpolate_length(o0.y, o1.y, t),
        z: interpolate_number(o0.z, o1.z, t),
    }))
}
pub(super) fn format_transform_origin_css(origin: TransformOrigin) -> String {
    let (x, y) = (fmt_length_clean(origin.x), fmt_length_clean(origin.y));
    if origin.z.abs() <= 1e-6 { format!("{x} {y}") } else { format!("{x} {y} {}px", fmt_num_clean(origin.z)) }
}

pub(super) fn try_interp_box_shadow(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let (s0, s1) = (parse_box_shadows_css(from, None, &ctx)?, parse_box_shadows_css(to, None, &ctx)?);
    Some(format_box_shadows(&interpolate_box_shadows(&s0, &s1, t)))
}
pub(super) fn try_interp_filter(from: &str, to: &str, t: f32) -> Option<String> {
    Some(format_filter(&interpolate_filters(&parse_filter_unclamped(from)?, &parse_filter_unclamped(to)?, t)))
}
pub(super) fn try_interp_calc_size(p: &str, from: &str, to: &str, t: f32, allow_kw: bool) -> Option<String> {
    if !allow_kw || !matches!(
        p, "min-width" | "min-height" | "max-width" | "max-height"
            | "min-block-size" | "min-inline-size" | "max-block-size" | "max-inline-size"
    ) { return None; }
    let is_kw = |s: &str| matches!(s, "auto" | "min-content" | "max-content" | "fit-content" | "stretch");
    let ctx = LengthContext::default();
    let (fl, tl) = (from.trim().to_ascii_lowercase(), to.trim().to_ascii_lowercase());
    let (kw, len_t, kw_f) = if is_kw(&fl) && let Some(Length::Px(px)) = parse_length_percentage(&tl, &ctx) {
        (fl, px * t, 1.0 - t)
    } else if is_kw(&tl) && let Some(Length::Px(px)) = parse_length_percentage(&fl, &ctx) {
        (tl, px * (1.0 - t), t)
    } else { return None };
    Some(format!("calc-size({kw}, {}px + size * {})", fmt_num_clean(len_t), fmt_num_clean(kw_f)))
}
pub(super) fn try_interp_length(prop: &str, from: &str, to: &str, t: f32, allow_kw: bool) -> Option<String> {
    if let Some(cs) = try_interp_calc_size(prop, from, to, t, allow_kw) { return Some(cs); }
    let ctx = LengthContext::default();
    let (l0, l1) = (parse_length_percentage(from, &ctx)?, parse_length_percentage(to, &ctx)?);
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
pub(super) fn try_interp_number(prop: &str, from: &str, to: &str, t: f32) -> Option<String> {
    let mid = interpolate_number(parse_number(from)?, parse_number(to)?, t);
    let clamped = match prop {
        "opacity" => mid.clamp(0.0, 1.0),
        "font-weight" => mid.clamp(1.0, 1000.0),
        "line-height" => mid.max(0.0),
        _ => mid,
    };
    Some(fmt_num_clean(clamped))
}
