//! Property-specific CSS interpolation and composition helpers for `keyframes_interp`.

use super::background_props_effects::parse_filter;
use super::background_props_fmt::format_filter;
use super::background_props_parse::parse_background_position;
use super::border_format::{format_box_shadows, format_color_css, parse_box_shadows_css};
use super::color::parse_color_with_current;
use super::keyframes_interp::{
    interpolate_box_shadows, interpolate_color, interpolate_filters, interpolate_length,
    interpolate_number, interpolate_transform_ops,
};
use super::transform_props::{
    TransformOrigin, format_transform_matrix, parse_transform_list, parse_transform_origin,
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
    let (x, y) = (
        interpolate_length(p0.x, p1.x, t),
        interpolate_length(p0.y, p1.y, t),
    );
    Some(format!("{} {}", fmt_length_clean(x), fmt_length_clean(y)))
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
    let mid = interpolate_transform_ops(&parse(from)?, &parse(to)?, t);
    Some(format_transform_matrix(&mid, 0.0, 0.0))
}

pub(super) fn compose_transform_origin(base: &str, val: &str) -> Option<String> {
    let ctx = LengthContext::default();
    let o0 = parse_transform_origin(base, &ctx)?;
    let o1 = parse_transform_origin(val, &ctx)?;
    let x = add_lengths(o0.x, o1.x)?;
    let y = add_lengths(o0.y, o1.y)?;
    Some(format_transform_origin_css(TransformOrigin {
        x,
        y,
        z: o0.z + o1.z,
    }))
}

pub(super) fn try_interp_transform_origin(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let o0 = parse_transform_origin(from, &ctx)?;
    let o1 = parse_transform_origin(to, &ctx)?;
    let mid = TransformOrigin {
        x: interpolate_length(o0.x, o1.x, t),
        y: interpolate_length(o0.y, o1.y, t),
        z: interpolate_number(o0.z, o1.z, t),
    };
    Some(format_transform_origin_css(mid))
}

pub(super) fn format_transform_origin_css(origin: TransformOrigin) -> String {
    let x = fmt_length_clean(origin.x);
    let y = fmt_length_clean(origin.y);
    if origin.z.abs() <= 1e-6 {
        format!("{x} {y}")
    } else {
        format!("{x} {y} {}px", fmt_num_clean(origin.z))
    }
}

pub(super) fn try_interp_box_shadow(from: &str, to: &str, t: f32) -> Option<String> {
    let ctx = LengthContext::default();
    let s0 = parse_box_shadows_css(from, None, &ctx)?;
    let s1 = parse_box_shadows_css(to, None, &ctx)?;
    Some(format_box_shadows(&interpolate_box_shadows(&s0, &s1, t)))
}

pub(super) fn try_interp_filter(from: &str, to: &str, t: f32) -> Option<String> {
    Some(format_filter(&interpolate_filters(
        &parse_filter(from)?,
        &parse_filter(to)?,
        t,
    )))
}

pub(super) fn try_interp_length(prop: &str, from: &str, to: &str, t: f32) -> Option<String> {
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
