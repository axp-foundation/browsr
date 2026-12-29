//! CSS border/outline/radius/shadow declaration application and CSSOM serialization.

use super::border_props::{
    BorderRadii, BorderSide, BorderSideKey, BorderSideStyle, BorderSides, BoxShadow, CornerRadius,
    Outline, OutlineStyle, parse_border_radii_spec, parse_border_side_shorthand,
    parse_border_width, parse_box_shadows, parse_corner_radius_spec, parse_outline_shorthand,
};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::types::{Color, Length};
use super::units::{LengthContext, parse_length_percentage, parse_px_length};

/// Apply a `border` shorthand or per-side longhand declaration onto `sides`.
pub(crate) fn apply_border_property(
    sides: &mut BorderSides,
    prop: &str,
    val: &str,
    cur: Option<Color>,
    ctx: &LengthContext,
) -> bool {
    let pl = |s: &str| parse_px_length(s, ctx);
    let pc = |s: &str| parse_color_with_current(s, cur);
    let col = |t: &str| {
        if t.trim().eq_ignore_ascii_case("currentcolor") {
            Some(cur)
        } else {
            pc(t.trim()).map(Some)
        }
    };
    let key = |p: &str| {
        if p.starts_with("border-top") {
            BorderSideKey::Top
        } else if p.starts_with("border-right") {
            BorderSideKey::Right
        } else if p.starts_with("border-bottom") {
            BorderSideKey::Bottom
        } else {
            BorderSideKey::Left
        }
    };
    match prop {
        "border" => parse_border_side_shorthand(val, cur, &pl, &pc).is_some_and(|s| {
            *sides = BorderSides::uniform(s);
            true
        }),
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            parse_border_side_shorthand(val, cur, &pl, &pc).is_some_and(|s| {
                *sides.side_mut(key(prop)) = s;
                true
            })
        }
        "border-width" => apply_four(sides, val, &|t| parse_border_width(t, &pl), |s, v| {
            s.width = v
        }),
        "border-style" => apply_four(sides, val, &BorderSideStyle::parse, |s, v| s.style = v),
        "border-color" => apply_four(sides, val, &col, |s, v| s.color = v),
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            parse_border_width(val, &pl).is_some_and(|w| {
                sides.side_mut(key(prop)).width = w;
                true
            })
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            BorderSideStyle::parse(val).is_some_and(|st| {
                sides.side_mut(key(prop)).style = st;
                true
            })
        }
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            col(val).is_some_and(|c| {
                sides.side_mut(key(prop)).color = c;
                true
            })
        }
        _ => false,
    }
}

/// Apply a `border-radius` shorthand or corner longhand declaration onto `radii`.
pub(crate) fn apply_border_radius_property(
    radii: &mut BorderRadii,
    prop: &str,
    val: &str,
    sz: Option<(f32, f32)>,
    ctx: &LengthContext,
) -> bool {
    let res = |s: &str, b: Option<f32>| match parse_length_percentage(s, ctx)? {
        Length::Px(px) => Some((px, 0.0)),
        Length::Percent(p) => Some(match b {
            Some(v) => (v * p / 100.0, 0.0),
            None => (0.0, p),
        }),
        Length::Calc { px, pct } => Some(match b {
            Some(v) => (px + v * pct / 100.0, 0.0),
            None => (px, pct),
        }),
        o => o
            .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
            .map(|px| (px, 0.0)),
    };
    let px = |s: &str| res(s, sz.map(|x| x.0));
    let py = |s: &str| res(s, sz.map(|x| x.1));
    let dst = match prop {
        "border-radius" => {
            return parse_border_radii_spec(val, &px, &py).is_some_and(|r| {
                *radii = r;
                true
            });
        }
        "border-top-left-radius" => &mut radii.top_left,
        "border-top-right-radius" => &mut radii.top_right,
        "border-bottom-right-radius" => &mut radii.bottom_right,
        "border-bottom-left-radius" => &mut radii.bottom_left,
        _ => return false,
    };
    parse_corner_radius_spec(val, &px, &py).is_some_and(|c| {
        *dst = c;
        true
    })
}

fn parse_outline_width(val: &str, len_fn: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
    if let Some(w) = parse_border_width(val, len_fn) {
        return Some(w);
    }
    let trimmed = val.trim();
    if trimmed.contains('(') {
        return len_fn(trimmed)
            .filter(|px| px.is_finite())
            .map(|px| px.max(0.0));
    }
    None
}

/// Apply an `outline` shorthand or longhand declaration onto `out`.
pub(crate) fn apply_outline_property(
    out: &mut Outline,
    prop: &str,
    val: &str,
    cur: Option<Color>,
    ctx: &LengthContext,
) -> bool {
    let pl = |s: &str| parse_px_length(s, ctx);
    let pc = |s: &str| parse_color_with_current(s, cur);
    match prop {
        "outline" => parse_outline_shorthand(val, cur, &pl, &pc).is_some_and(|o| {
            out.width = o.width;
            out.style = o.style;
            out.color = o.color;
            true
        }),
        "outline-width" => parse_outline_width(val, &pl).is_some_and(|w| {
            out.width = w;
            true
        }),
        "outline-style" => OutlineStyle::parse(val).is_some_and(|s| {
            out.style = s;
            true
        }),
        "outline-color" if val.trim().eq_ignore_ascii_case("invert") => {
            out.color = None;
            true
        }
        "outline-color" if val.trim().eq_ignore_ascii_case("currentcolor") => {
            out.color = cur;
            true
        }
        "outline-color" => pc(val.trim()).is_some_and(|c| {
            out.color = Some(c);
            true
        }),
        "outline-offset" => pl(val.trim()).filter(|n| n.is_finite()).is_some_and(|o| {
            out.offset = o;
            true
        }),
        _ => false,
    }
}

/// Parse a `box-shadow` declaration list using the active `LengthContext` and `currentColor`.
pub(crate) fn parse_box_shadows_css(
    val: &str,
    cur: Option<Color>,
    ctx: &LengthContext,
) -> Option<Vec<BoxShadow>> {
    parse_box_shadows(val, cur, &|s| parse_px_length(s, ctx), &|s| {
        parse_color_with_current(s, cur)
    })
}

fn expand_four(v: &str) -> Option<[&str; 4]> {
    Some(match split_top_level_whitespace(v.trim()).as_slice() {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d] => [*a, *b, *c, *d],
        _ => return None,
    })
}

fn apply_four<T: Copy>(
    s: &mut BorderSides,
    v: &str,
    f: &dyn Fn(&str) -> Option<T>,
    set: impl Fn(&mut BorderSide, T),
) -> bool {
    let Some(t) = expand_four(v) else {
        return false;
    };
    let (Some(a), Some(b), Some(c), Some(d)) = (f(t[0]), f(t[1]), f(t[2]), f(t[3])) else {
        return false;
    };
    for (dst, x) in [
        (&mut s.top, a),
        (&mut s.right, b),
        (&mut s.bottom, c),
        (&mut s.left, d),
    ] {
        set(dst, x);
    }
    true
}

/// Format a [`Color`] in canonical `rgb(...)` or `rgba(...)` CSSOM form.
#[must_use]
pub fn format_color_css(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, fmt_alpha(c.a))
    }
}

/// Format an 8-bit alpha with two decimals when they round-trip, and with three otherwise (CSSOM).
fn fmt_alpha(alpha: u8) -> String {
    let exact = f32::from(alpha) / 255.0;
    let short = (exact * 100.0).round() / 100.0;
    let round_trips = (short * 255.0).round() == f32::from(alpha);
    fmt_num(if round_trips { short } else { exact })
}

/// Format a [`BorderSide`] shorthand string.
#[must_use]
pub fn format_border_side(s: BorderSide, cur: Color) -> String {
    format!(
        "{} {} {}",
        fmt_px(s.used_width()),
        s.style.as_str(),
        format_color_css(s.color.unwrap_or(cur))
    )
}

/// Format a [`CornerRadius`] (`r` when circular, `rx ry` otherwise).
#[must_use]
pub fn format_corner_radius(c: CornerRadius) -> String {
    let fmt_axis = |px: f32, pct: f32| {
        if pct > 0.0 && px <= 0.001 {
            format!("{}%", fmt_num(pct))
        } else if pct > 0.0 {
            format!("calc({} + {}%)", fmt_px(px.max(0.0)), fmt_num(pct))
        } else {
            fmt_px(px.max(0.0))
        }
    };
    let x = fmt_axis(c.rx, c.rx_pct);
    if c.is_circular() {
        x
    } else {
        format!("{x} {}", fmt_axis(c.ry, c.ry_pct))
    }
}

/// Format [`BorderRadii`] in shortest canonical CSSOM `border-radius` form.
#[must_use]
pub fn format_border_radii(r: BorderRadii) -> String {
    let h = fmt_quad(r.corners().map(|c| c.rx));
    if r.is_circular() {
        h
    } else {
        format!("{h} / {}", fmt_quad(r.corners().map(|c| c.ry)))
    }
}

/// Format an [`Outline`] shorthand string.
#[must_use]
pub fn format_outline(o: Outline, cur: Color) -> String {
    format!(
        "{} {} {}",
        format_color_css(o.color.unwrap_or(cur)),
        o.style.as_str(),
        fmt_px(o.used_width())
    )
}

/// Format an `outline-offset` length.
#[must_use]
pub fn format_outline_offset(offset: f32) -> String {
    fmt_px(offset)
}

/// Format one [`BoxShadow`] layer (`color ox oy blur spread [inset]`).
#[must_use]
pub fn format_box_shadow(s: BoxShadow) -> String {
    let tail = if s.inset { " inset" } else { "" };
    format!(
        "{} {} {} {} {}{tail}",
        format_color_css(s.color),
        fmt_px(s.offset_x),
        fmt_px(s.offset_y),
        fmt_px(s.blur.max(0.0)),
        fmt_px(s.spread)
    )
}

/// Format a slice of [`BoxShadow`] layers (`"none"` when empty).
#[must_use]
pub fn format_box_shadows(sh: &[BoxShadow]) -> String {
    if sh.is_empty() {
        "none".to_owned()
    } else {
        sh.iter()
            .copied()
            .map(format_box_shadow)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn fmt_quad(raw: [f32; 4]) -> String {
    let r = raw.map(|v| fmt_px(v.max(0.0)));
    let eq = |a: f32, b: f32| (a.max(0.0) - b.max(0.0)).abs() <= 0.001;
    if eq(raw[0], raw[1]) && eq(raw[1], raw[2]) && eq(raw[2], raw[3]) {
        r[0].clone()
    } else if eq(raw[0], raw[2]) && eq(raw[1], raw[3]) {
        format!("{} {}", r[0], r[1])
    } else if eq(raw[1], raw[3]) {
        format!("{} {} {}", r[0], r[1], r[2])
    } else {
        r.join(" ")
    }
}

fn fmt_px(n: f32) -> String {
    format!("{}px", fmt_num(n))
}

fn fmt_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        return format!("{}", r as i64);
    }
    format!("{r:.3}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// Interpolate two CSS `text-shadow` lists component-wise at progress `t`.
pub(super) fn try_interp_text_shadow(from: &str, to: &str, t: f32) -> Option<String> {
    use super::keyframes_interp::{interpolate_color, interpolate_number};
    use super::text_props::TextShadow;

    let ctx = LengthContext::default();
    let (s0, s1) = (
        TextShadow::parse_list(from, &ctx, None)?,
        TextShadow::parse_list(to, &ctx, None)?,
    );
    if s0.is_empty() && s1.is_empty() {
        return Some("none".to_owned());
    }
    let zero = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    let fb = TextShadow {
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 0.0,
        color: Some(zero),
    };
    let max_len = s0.len().max(s1.len());
    let mut mid = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let a = s0.get(i).copied().unwrap_or(fb);
        let b = s1.get(i).copied().unwrap_or(fb);
        mid.push(TextShadow {
            offset_x: interpolate_number(a.offset_x, b.offset_x, t),
            offset_y: interpolate_number(a.offset_y, b.offset_y, t),
            blur: interpolate_number(a.blur, b.blur, t).max(0.0),
            color: Some(interpolate_color(
                a.color.unwrap_or(zero),
                b.color.unwrap_or(zero),
                t,
            )),
        });
    }
    Some(format_text_shadows(&mid, zero))
}

pub(super) fn format_text_shadows(
    shadows: &[super::text_props::TextShadow],
    current: Color,
) -> String {
    if shadows.is_empty() {
        return "none".to_owned();
    }
    shadows
        .iter()
        .map(|s| {
            format!(
                "{} {} {} {}",
                format_color_css(s.color.unwrap_or(current)),
                fmt_px(s.offset_x),
                fmt_px(s.offset_y),
                fmt_px(s.blur)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_width_clamps_negative_calc_and_preserves_fractional_px() {
        let ctx = LengthContext {
            font_size: 40.0,
            ..LengthContext::default()
        };
        let mut out = Outline::default();
        assert!(apply_outline_property(
            &mut out,
            "outline-width",
            "calc(10px - 0.5em)",
            None,
            &ctx,
        ));
        assert_eq!(out.width, 0.0);
        assert!(apply_outline_property(
            &mut out,
            "outline-width",
            "2.5px",
            None,
            &ctx,
        ));
        assert_eq!(out.width, 2.5);
        assert!(!apply_outline_property(
            &mut out,
            "outline-width",
            "-2px",
            None,
            &ctx,
        ));
    }
}
