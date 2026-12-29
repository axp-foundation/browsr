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
use super::keyframes_interp_matrix::{
    IDENTITY_MAT4, accumulate_matrix_2d, accumulate_matrix_3d, interpolate_matrix_2d,
    interpolate_matrix_3d,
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
        "font-size"
            | "font-stretch"
            | "line-height"
            | "width"
            | "height"
            | "block-size"
            | "inline-size"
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
        other => other
            .format_keyword_or_math()
            .unwrap_or_else(|| "auto".to_owned()),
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
    let (x, y) = (
        interpolate_length(p0.x, p1.x, t),
        interpolate_length(p0.y, p1.y, t),
    );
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
        .into_iter()
        .map(parse_one)
        .collect::<Option<_>>()?;
    let b: Vec<Length> = super::values::split_top_level_commas(to)
        .into_iter()
        .map(parse_one)
        .collect::<Option<_>>()?;
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let (mut g, mut y) = (a.len(), b.len());
    while y != 0 {
        let r = g % y;
        g = y;
        y = r;
    }
    let lcm = (a.len() / g).saturating_mul(b.len()).min(64);
    let out: Vec<String> = (0..lcm)
        .map(|i| fmt_length_clean(interpolate_length(a[i % a.len()], b[i % b.len()], t)))
        .collect();
    Some(out.join(", "))
}

pub(super) fn try_interp_angle(from: &str, to: &str, t: f32) -> Option<String> {
    let (a0, a1) = (eval_angle_value(from)?, eval_angle_value(to)?);
    Some(format!(
        "{}deg",
        fmt_num_clean(interpolate_number(a0, a1, t))
    ))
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
        let (l, r) = (
            eval_angle_math(&s[..i], is_angle)?,
            eval_angle_math(&s[i + 1..], is_angle)?,
        );
        let v = match op {
            b'+' => l + r,
            b'-' => l - r,
            b'*' => l * r,
            _ if r.abs() > 1e-12 => l / r,
            _ => return None,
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
        return Some(if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        });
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
        ([O::Matrix3d(a)], [O::Matrix3d(b)]) => {
            Some(format_matrix3d(interpolate_matrix_3d(*a, *b, t)))
        }
        ([], [O::Matrix3d(b)]) => {
            Some(format_matrix3d(interpolate_matrix_3d(IDENTITY_MAT4, *b, t)))
        }
        ([O::Matrix3d(a)], []) => {
            Some(format_matrix3d(interpolate_matrix_3d(*a, IDENTITY_MAT4, t)))
        }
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

pub(super) fn compose_transform_origin(base: &str, val: &str) -> Option<String> {
    let ctx = LengthContext::default();
    let (o0, o1) = (
        parse_transform_origin(base, &ctx)?,
        parse_transform_origin(val, &ctx)?,
    );
    let (x, y) = (add_lengths(o0.x, o1.x)?, add_lengths(o0.y, o1.y)?);
    Some(format_transform_origin_css(TransformOrigin {
        x,
        y,
        z: o0.z + o1.z,
    }))
}
pub(super) fn try_interp_transform_origin(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let (o0, o1) = (
        parse_transform_origin(from, &ctx)?,
        parse_transform_origin(to, &ctx)?,
    );
    Some(format_transform_origin_css(TransformOrigin {
        x: interpolate_length(o0.x, o1.x, t),
        y: interpolate_length(o0.y, o1.y, t),
        z: interpolate_number(o0.z, o1.z, t),
    }))
}
pub(super) fn format_transform_origin_css(origin: TransformOrigin) -> String {
    let (x, y) = (fmt_length_clean(origin.x), fmt_length_clean(origin.y));
    if origin.z.abs() <= 1e-6 {
        format!("{x} {y}")
    } else {
        format!("{x} {y} {}px", fmt_num_clean(origin.z))
    }
}

pub(super) fn try_interp_box_shadow(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let (s0, s1) = (
        parse_box_shadows_css(from, None, &ctx)?,
        parse_box_shadows_css(to, None, &ctx)?,
    );
    Some(format_box_shadows(&interpolate_box_shadows(&s0, &s1, t)))
}
pub(super) fn try_interp_filter(from: &str, to: &str, t: f32) -> Option<String> {
    Some(format_filter(&interpolate_filters(
        &parse_filter_unclamped(from)?,
        &parse_filter_unclamped(to)?,
        t,
    )))
}

pub(super) fn filters_are_discrete(from: &str, to: &str) -> bool {
    let (Some(a), Some(b)) = (parse_filter_unclamped(from), parse_filter_unclamped(to)) else {
        return true;
    };
    a.iter().zip(b.iter()).any(|(x, y)| {
        !matches!(
            (x, y),
            (
                super::background_props::CssFilter::DropShadow(_),
                super::background_props::CssFilter::DropShadowCurrent { .. }
            ) | (
                super::background_props::CssFilter::DropShadowCurrent { .. },
                super::background_props::CssFilter::DropShadow(_)
            )
        ) && std::mem::discriminant(x) != std::mem::discriminant(y)
    })
}

pub(super) fn split_clip_path_box(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return ("none", None);
    }
    let Some(pos) = trimmed.rfind(|c: char| c.is_ascii_whitespace()) else {
        return (trimmed, None);
    };
    let tail = trimmed[pos..].trim();
    let is_box = matches!(
        tail.to_ascii_lowercase().as_str(),
        "border-box"
            | "padding-box"
            | "content-box"
            | "margin-box"
            | "fill-box"
            | "stroke-box"
            | "view-box"
    );
    if is_box {
        (trimmed[..pos].trim_end(), Some(tail))
    } else {
        (trimmed, None)
    }
}

pub(super) fn format_clip_with_box(shape: &str, box_kw: Option<&str>) -> String {
    match box_kw {
        Some(b) if !b.eq_ignore_ascii_case("border-box") => {
            format!("{shape} {}", b.to_ascii_lowercase())
        }
        _ => shape.to_owned(),
    }
}

fn split_clip_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        if matches!(ch, ' ' | '\t' | ',' | '(' | ')') {
            if start < i {
                out.push(&s[start..i]);
            }
            out.push(&s[i..i + ch.len_utf8()]);
            start = i + ch.len_utf8();
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn interp_clip_px_tokens(s0: &str, s1: &str, t: f32) -> Option<String> {
    let (t0, t1) = (split_clip_tokens(s0), split_clip_tokens(s1));
    if t0.len() != t1.len() {
        return None;
    }
    let mut out = String::with_capacity(s0.len().max(s1.len()));
    for (a, b) in t0.iter().zip(t1.iter()) {
        if let (Some(la), Some(lb)) = (a.strip_suffix("px"), b.strip_suffix("px"))
            && let (Ok(va), Ok(vb)) = (la.parse::<f32>(), lb.parse::<f32>())
            && va.is_finite()
            && vb.is_finite()
        {
            out.push_str(&fmt_num_clean(interpolate_number(va, vb, t)));
            out.push_str("px");
        } else if a.eq_ignore_ascii_case(b) {
            out.push_str(a);
        } else {
            return None;
        }
    }
    Some(out)
}

fn try_interp_clip_shape_same_box(s0: &str, s1: &str, t: f32) -> Option<String> {
    let (l0, l1) = (s0.to_ascii_lowercase(), s1.to_ascii_lowercase());
    if l0.starts_with("circle(") && l1.starts_with("circle(") {
        return super::keyframes_interp_matrix::try_interp_clip_radial("circle", s0, s1, t);
    }
    if l0.starts_with("ellipse(") && l1.starts_with("ellipse(") {
        return super::keyframes_interp_matrix::try_interp_clip_radial("ellipse", s0, s1, t);
    }
    if l0.starts_with("inset(") && l1.starts_with("inset(") {
        return super::keyframes_interp_matrix::try_interp_clip_inset(s0, s1, t);
    }
    (l0.starts_with("shape(") && l1.starts_with("shape("))
        .then(|| interp_clip_px_tokens(s0, s1, t))
        .flatten()
}

pub(super) fn clip_path_is_discrete(from: &str, to: &str) -> bool {
    let (s0, b0) = split_clip_path_box(from);
    let (s1, b1) = split_clip_path_box(to);
    let eff0 = b0.unwrap_or("border-box").to_ascii_lowercase();
    let eff1 = b1.unwrap_or("border-box").to_ascii_lowercase();
    if eff0 != eff1 {
        return true;
    }
    try_interp_clip_shape_same_box(s0, s1, 0.5).is_none()
}

pub(super) fn try_interp_clip_path(from: &str, to: &str, t: f32) -> Option<String> {
    let (s0, b0) = split_clip_path_box(from);
    let (s1, b1) = split_clip_path_box(to);
    let eff0 = b0.unwrap_or("border-box").to_ascii_lowercase();
    let eff1 = b1.unwrap_or("border-box").to_ascii_lowercase();
    if eff0 != eff1 {
        return Some(if t < 0.5 {
            format_clip_with_box(s0, b0)
        } else {
            format_clip_with_box(s1, b1)
        });
    }
    let shape = try_interp_clip_shape_same_box(s0, s1, t)
        .unwrap_or_else(|| if t < 0.5 { s0 } else { s1 }.to_owned());
    Some(format_clip_with_box(&shape, b0))
}
pub(super) fn try_interp_calc_size(
    p: &str,
    from: &str,
    to: &str,
    t: f32,
    allow_kw: bool,
) -> Option<String> {
    if !allow_kw
        || !matches!(
            p,
            "width"
                | "height"
                | "block-size"
                | "inline-size"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
                | "min-block-size"
                | "min-inline-size"
                | "max-block-size"
                | "max-inline-size"
        )
    {
        return None;
    }
    let is_kw = |s: &str| {
        matches!(
            s,
            "auto" | "min-content" | "max-content" | "fit-content" | "stretch"
        )
    };
    let ctx = LengthContext::default();
    let (fl, tl) = (
        from.trim().to_ascii_lowercase(),
        to.trim().to_ascii_lowercase(),
    );
    let (kw, len_t, kw_f) = if is_kw(&fl)
        && let Some(Length::Px(px)) = parse_length_percentage(&tl, &ctx)
    {
        (fl, px * t, 1.0 - t)
    } else if is_kw(&tl)
        && let Some(Length::Px(px)) = parse_length_percentage(&fl, &ctx)
    {
        (tl, px * (1.0 - t), t)
    } else {
        return None;
    };
    Some(format!(
        "calc-size({kw}, {}px + size * {})",
        fmt_num_clean(len_t),
        fmt_num_clean(kw_f)
    ))
}
pub(super) fn try_interp_border_radius(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let parse_pair = |s: &str| {
        let mut parts = s.split_ascii_whitespace();
        let x = parse_length_percentage(parts.next()?, &ctx)?;
        let y = parts
            .next()
            .map_or(Some(x), |tok| parse_length_percentage(tok, &ctx))?;
        parts.next().is_none().then_some((x, y))
    };
    let ((fx, fy), (tx, ty)) = (parse_pair(from)?, parse_pair(to)?);
    let fmt_axis = |a, b| match interpolate_length(a, b, t) {
        Length::Px(px) => fmt_length_clean(Length::Px(px.max(0.0))),
        Length::Percent(pct) => fmt_length_clean(Length::Percent(pct.max(0.0))),
        other => fmt_length_clean(other),
    };
    let (sx, sy) = (fmt_axis(fx, tx), fmt_axis(fy, ty));
    Some(if sx == sy { sx } else { format!("{sx} {sy}") })
}

pub(super) fn try_interp_length(
    prop: &str,
    from: &str,
    to: &str,
    t: f32,
    allow_kw: bool,
) -> Option<String> {
    if let Some(cs) = try_interp_calc_size(prop, from, to, t, allow_kw) {
        return Some(cs);
    }
    let ctx = LengthContext::default();
    let (l0, l1) = (
        super::anim_eval_props::parse_interp_length(prop, from, &ctx)?,
        super::anim_eval_props::parse_interp_length(prop, to, &ctx)?,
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
pub(super) fn try_interp_number(prop: &str, from: &str, to: &str, t: f32) -> Option<String> {
    let mid = interpolate_number(parse_number(from)?, parse_number(to)?, t);
    let clamped = match prop {
        "opacity" => mid.clamp(0.0, 1.0),
        "font-weight" => mid.clamp(1.0, 1000.0),
        "line-height" => mid.max(0.0),
        "column-count" => mid.round().max(1.0),
        _ => mid,
    };
    Some(fmt_num_clean(clamped))
}

pub(super) fn join_non_none(base: &str, val: &str, sep: &str) -> String {
    if base.eq_ignore_ascii_case("none") {
        val.to_owned()
    } else if val.eq_ignore_ascii_case("none") {
        base.to_owned()
    } else {
        format!("{base}{sep}{val}")
    }
}

pub(super) fn try_canonical_endpoint(p: &str, raw: &str) -> Option<String> {
    let ctx = LengthContext::default();
    match p {
        _ if is_color_prop(p) => parse_color_with_current(raw, None).map(format_color_css),
        "transform" => try_interp_transform(raw, raw, 0.0),
        "transform-origin" => parse_transform_origin(raw, &ctx).map(format_transform_origin_css),
        "box-shadow" => parse_box_shadows_css(raw, None, &ctx).map(|s| format_box_shadows(&s)),
        "text-shadow" => super::anim_eval::try_interp_text_shadow(raw, raw, 0.0),
        "filter" | "backdrop-filter" => {
            super::background_props_effects::parse_filter(raw).map(|f| format_filter(&f))
        }
        "clip-path" => {
            let (shape, box_kw) = split_clip_path_box(raw);
            Some(format_clip_with_box(shape, box_kw))
        }
        "background-position" | "object-position" | "perspective-origin" => {
            let pos = parse_background_position(raw)?.into_iter().next()?;
            Some(format!(
                "{} {}",
                fmt_length_clean(pos.x),
                fmt_length_clean(pos.y)
            ))
        }
        _ => None,
    }
}
