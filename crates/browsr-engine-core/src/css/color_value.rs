//! Style-application bridge re-exporting pure CSS Color 4 types from `stylr`.

use super::color_spaces::ColorParseContext;
use stylr::color_value::split_top_ws;
pub use stylr::color_value::{
    format_computed_color_with_font_size, parse_computed_color_with_container,
};

#[cfg(test)]
#[path = "color_cascade_tests.rs"]
mod cascade_tests;

pub(super) fn is_color4_property(property: &str) -> bool {
    matches!(
        property,
        "color"
            | "background-color"
            | "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "outline-color"
            | "text-decoration-color"
            | "caret-color"
            | "accent-color"
            | "column-rule-color"
            | "fill"
            | "stroke"
    )
}

pub(super) fn normalize_display_with_math(normalized_value: &str) -> Option<&'static str> {
    if let Some(norm) = super::display_parse::normalize_display_value(normalized_value) {
        return Some(norm);
    }
    match normalized_value
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["math"] | ["inline", "math"] | ["math", "inline"] => Some("inline"),
        ["block", "math"] | ["math", "block"] => Some("block"),
        _ => None,
    }
}

pub(super) fn record_zoom_factor(style: &mut super::types::ComputedStyle, normalized_value: &str) {
    let raw = normalized_value.trim();
    let parsed = raw.strip_suffix('%').map_or_else(
        || raw.parse::<f32>().ok(),
        |p| p.trim().parse::<f32>().ok().map(|v| v / 100.0),
    );
    let Some(z) = parsed.filter(|v| v.is_finite() && *v >= 0.0) else {
        return;
    };
    if (z - 1.0).abs() < 1e-6 {
        if let Some(map) = &mut style.computed_colors {
            map.remove("zoom");
        }
    } else {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("zoom".to_owned(), z.to_string());
    }
}

pub(super) fn copy_computed_color_key(
    style: &mut super::types::ComputedStyle,
    src: Option<&super::types::ComputedStyle>,
    property: &str,
    initial: Option<&'static str>,
) {
    let val = src.and_then(|s| s.computed_colors.as_deref()?.get(property).cloned());
    if let Some(v) = val {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), v);
    } else if let Some(init) = initial {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), init.to_owned());
    } else if let Some(map) = &mut style.computed_colors {
        map.remove(property);
    }
}

pub(super) fn is_inherited_color_property(property: &str) -> bool {
    matches!(
        property,
        "color" | "caret-color" | "text-shadow" | "fill" | "stroke"
    )
}

fn resolve_shadow_system_colors(normalized: &str, is_dark: bool) -> Option<String> {
    let mut changed = false;
    let mut out = String::with_capacity(normalized.len() + 16);
    for (ci, part) in normalized.split(',').enumerate() {
        if ci > 0 {
            out.push_str(", ");
        }
        for (ti, tok) in part.split_ascii_whitespace().enumerate() {
            if ti > 0 {
                out.push(' ');
            }
            if let Some(c) = super::color::parse_system_color(tok, is_dark) {
                out.push_str(&format!("rgb({}, {}, {})", c.r, c.g, c.b));
                changed = true;
            } else {
                out.push_str(tok);
            }
        }
    }
    changed.then_some(out)
}

fn has_color4_syntax(normalized: &str) -> bool {
    normalized.contains("color(")
        || normalized.contains("lab(")
        || normalized.contains("oklab(")
        || normalized.contains("lch(")
        || normalized.contains("oklch(")
        || normalized.contains("hwb(")
        || normalized.contains("color-mix(")
        || normalized.contains("light-dark(")
        || normalized.contains(" from ")
        || normalized.contains("(from ")
        || normalized.contains("none")
        || normalized.contains("calc(")
        || super::color::is_system_color(normalized)
}

pub(super) fn is_dark_color_scheme(style: &super::types::ComputedStyle) -> bool {
    style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("color-scheme"))
        .is_some_and(|v| {
            let mut has_dark = false;
            let mut has_light = false;
            for tok in v.split_ascii_whitespace() {
                if tok.eq_ignore_ascii_case("dark") {
                    has_dark = true;
                } else if tok.eq_ignore_ascii_case("light") {
                    has_light = true;
                }
            }
            has_dark && !has_light
        })
}

fn is_valid_color_scheme(normalized: &str) -> bool {
    if normalized == "normal" {
        return true;
    }
    let mut parts = normalized.split_ascii_whitespace().peekable();
    parts.peek().is_some() && parts.all(|p| matches!(p, "light" | "dark" | "only"))
}

fn record_caret_color(
    style: &mut super::types::ComputedStyle,
    flags: &mut super::types::InheritedFlags,
    normalized_value: &str,
) {
    flags.caret_color_set = true;
    if normalized_value == "auto" || normalized_value == "currentcolor" {
        if let Some(map) = &mut style.computed_colors {
            map.remove("caret-color");
        }
        return;
    }
    let fs = if flags.lengths.font_size.is_finite() && flags.lengths.font_size > 0.0 {
        f64::from(flags.lengths.font_size)
    } else {
        16.0
    };
    let ctx = ColorParseContext {
        current_color: style.color,
        is_dark: is_dark_color_scheme(style),
    };
    if let Some(formatted) = format_computed_color_with_font_size(normalized_value, ctx, fs) {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("caret-color".to_owned(), formatted);
    } else if let Some(c) = super::color::parse_color_with_current(normalized_value, style.color) {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(
                "caret-color".to_owned(),
                format!("rgb({}, {}, {})", c.r, c.g, c.b),
            );
    }
}

pub(super) fn record_computed_color(
    style: &mut super::types::ComputedStyle,
    flags: &mut super::types::InheritedFlags,
    property: &str,
    normalized_value: &str,
) {
    if property == "zoom" {
        record_zoom_factor(style, normalized_value);
        return;
    }
    if property == "caret-color" {
        record_caret_color(style, flags, normalized_value);
        return;
    }
    if property == "color-scheme" {
        if is_valid_color_scheme(normalized_value) {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), normalized_value.to_owned());
            flags.color_scheme_set = true;
        }
        return;
    }
    if property == "scale" {
        if let Some(canon) = super::values::canonicalize_scale(normalized_value) {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), canon);
        }
        return;
    }
    if property == "will-change" {
        if normalized_value == "auto" {
            if let Some(map) = &mut style.computed_colors {
                map.remove(property);
            }
        } else {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), normalized_value.to_owned());
        }
        return;
    }
    let fs = if flags.lengths.font_size.is_finite() && flags.lengths.font_size > 0.0 {
        f64::from(flags.lengths.font_size)
    } else {
        16.0
    };
    let is_dark = is_dark_color_scheme(style);
    if property == "background-image" {
        record_background_image_color(style, normalized_value, is_dark, fs);
        return;
    }
    if matches!(property, "box-shadow" | "text-shadow") {
        if let Some(formatted) = resolve_shadow_system_colors(normalized_value, is_dark) {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), formatted);
            return;
        }
        if let Some(map) = &mut style.computed_colors {
            map.remove(property);
        }
        return;
    }
    if property == "border-color" {
        record_border_color_shorthand(style, normalized_value, is_dark, fs);
        return;
    }
    if !is_color4_property(property) {
        return;
    }
    record_color4_property(style, property, normalized_value, is_dark, fs);
}

fn record_border_color_shorthand(
    style: &mut super::types::ComputedStyle,
    normalized_value: &str,
    is_dark: bool,
    fs: f64,
) {
    let toks = split_top_ws(normalized_value);
    let expanded = match toks.as_slice() {
        [a] => [*a, *a, *a, *a],
        [v, h] => [*v, *h, *v, *h],
        [t, h, b] => [*t, *h, *b, *h],
        [t, r, b, l] => [*t, *r, *b, *l],
        _ => return,
    };
    for (prop, val) in [
        ("border-top-color", expanded[0]),
        ("border-right-color", expanded[1]),
        ("border-bottom-color", expanded[2]),
        ("border-left-color", expanded[3]),
    ] {
        record_color4_property(style, prop, val, is_dark, fs);
    }
}

fn record_background_image_color(
    style: &mut super::types::ComputedStyle,
    normalized_value: &str,
    is_dark: bool,
    fs: f64,
) {
    if has_color4_syntax(normalized_value) {
        let ctx = ColorParseContext {
            current_color: style.color,
            is_dark,
        };
        if let Some(formatted) =
            super::gradient_canon::canonicalize_computed_gradient(normalized_value, ctx, fs)
        {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert("background-image".to_owned(), formatted);
            return;
        }
    }
    if let Some(map) = &mut style.computed_colors {
        map.remove("background-image");
    }
}

fn record_color4_property(
    style: &mut super::types::ComputedStyle,
    property: &str,
    normalized_value: &str,
    is_dark: bool,
    fs: f64,
) {
    if property == "outline-color"
        && (normalized_value == "currentcolor" || normalized_value == "invert")
    {
        if let Some(map) = &mut style.computed_colors {
            map.remove(property);
        }
        return;
    }
    if has_color4_syntax(normalized_value)
        || (property == "outline-color" && normalized_value.starts_with("rgba("))
    {
        let ctx = ColorParseContext {
            current_color: style.color,
            is_dark,
        };
        if let Some(formatted) = format_computed_color_with_font_size(normalized_value, ctx, fs) {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), formatted);
            return;
        }
    }
    if let Some(map) = &mut style.computed_colors {
        map.remove(property);
    }
}

pub(super) fn apply_container_color(
    style: &mut super::types::ComputedStyle,
    property: &str,
    value: &str,
    container_w: f64,
    container_h: f64,
) {
    if !is_color4_property(property) {
        return;
    }
    let fs = if style.font_size.is_finite() && style.font_size > 0.0 {
        f64::from(style.font_size)
    } else {
        16.0
    };
    let ctx = ColorParseContext {
        current_color: style.color,
        is_dark: is_dark_color_scheme(style),
    };
    if let Some(parsed) =
        parse_computed_color_with_container(value, ctx, fs, (container_w, container_h))
    {
        if property == "color" {
            style.color = Some(parsed.to_srgb_u8());
        }
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), parsed.to_css_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stylr::color_value::{ComputedColor, parse_computed_color};

    fn fmt(input: &str) -> String {
        parse_computed_color(input, ColorParseContext::default())
            .map(ComputedColor::to_css_string)
            .unwrap_or_else(|| panic!("failed to parse {input}"))
    }

    #[test]
    fn color_function_computed_serialization() {
        assert_eq!(fmt("color(srgb 0% 0% 0%)"), "color(srgb 0 0 0)");
        assert_eq!(fmt("color(srgb .2 .2 25%)"), "color(srgb 0.2 0.2 0.25)");
        assert_eq!(fmt("color(srgb 1 0 0 / 1)"), "color(srgb 1 0 0)");
        assert_eq!(
            fmt("color(srgb 20% 0 10/50%)"),
            "color(srgb 0.2 0 10 / 0.5)"
        );
        assert_eq!(fmt("color(srgb 0 0 0 / -10%)"), "color(srgb 0 0 0 / 0)");
        assert_eq!(fmt("color(srgb 0 0 0 / 110%)"), "color(srgb 0 0 0)");
        assert_eq!(
            fmt("color(display-p3-linear 1.00 50% 0.2)"),
            "color(display-p3-linear 1 0.5 0.2)"
        );
        assert_eq!(
            fmt("color(a98-rgb none none none / none)"),
            "color(a98-rgb none none none / none)"
        );
        assert_eq!(
            fmt("color(prophoto-rgb 200% -200% 0)"),
            "color(prophoto-rgb 2 -2 0)"
        );
        assert_eq!(fmt("color(rec2020 calc(NaN) 0 0)"), "color(rec2020 0 0 0)");
        assert_eq!(
            fmt("color(xyz 1.00 0.50 0.200)"),
            "color(xyz-d65 1 0.5 0.2)"
        );
        assert_eq!(
            fmt("color(xyz-d50 0.2 none none / none)"),
            "color(xyz-d50 0.2 none none / none)"
        );
        assert_eq!(
            fmt("color(srgb calc(50% + (sign(1em - 10px) * 10%)) 0 0 / 0.5)"),
            "color(srgb 0.6 0 0 / 0.5)"
        );
    }

    #[test]
    fn lab_and_lch_computed_serialization() {
        assert_eq!(fmt("lab(20% -50% 90%/0.5)"), "lab(20 -62.5 112.5 / 0.5)");
        assert_eq!(fmt("lab(400 0 10/50%)"), "lab(100 0 10 / 0.5)");
        assert_eq!(
            fmt("lab(none none none / none)"),
            "lab(none none none / none)"
        );
        assert_eq!(
            fmt("oklab(20% 70% -80%/0.5)"),
            "oklab(0.2 0.28 -0.32 / 0.5)"
        );
        assert_eq!(fmt("oklab(-0.4 0 0)"), "oklab(0 0 0)");
        assert_eq!(fmt("lch(10 20 380deg)"), "lch(10 20 20)");
        assert_eq!(fmt("lch(10 20 -340deg)"), "lch(10 20 20)");
        assert_eq!(fmt("lch(10 20 1.28rad)"), "lch(10 20 73.3386)");
        assert_eq!(fmt("oklch(0.1 0.2 1.28rad)"), "oklch(0.1 0.2 73.3386)");
        assert_eq!(fmt("lch(20% 80% 10/0.5)"), "lch(20 120 10 / 0.5)");
        assert_eq!(fmt("lch(50 calc(infinity) 0)"), "lch(50 calc(infinity) 0)");
        assert_eq!(fmt("lch(50 10 calc(NaN))"), "lch(50 10 0)");
        assert_eq!(fmt("oklch(20% 60% 10/0.5)"), "oklch(0.2 0.24 10 / 0.5)");
        assert_eq!(fmt("oklch(calc(infinity) 0 0)"), "oklch(1 0 0)");
    }

    #[test]
    fn powerless_relative_colors() {
        assert_eq!(fmt("hsl(from hwb(180 100% 25%) h s l)"), "hsl(none 0% 80%)");
        assert_eq!(
            fmt("hsl(from hsl(0 50% 50%) h s l)"),
            "color(srgb 0.75 0.25 0.25)"
        );
        assert_eq!(
            fmt("hsl(from hsl(180 0.001% 50%) h calc(s * 1000) l)"),
            "color(srgb 0.495 0.505 0.505)"
        );
        assert_eq!(
            fmt("hsl(from hwb(180 49.999% 50%) h calc(s * 1000) l)"),
            "hsl(none 0% 49.9995%)"
        );
        assert_eq!(fmt("hsl(from rgb(0 0 0) h s l)"), "hsl(none 0% 0%)");
        assert_eq!(fmt("hwb(from rgb(0 0 0) h w b)"), "hwb(none 0% 100%)");
        assert_eq!(fmt("lch(from rgb(0 0 0) l c h)"), "lch(0 0 none)");
        assert_eq!(fmt("oklch(from oklab(0 0 0) l c h)"), "oklch(0 0 none)");
        assert_eq!(
            fmt("lab(calc(50 * 3) calc(0.5 - 1) calc(1.5) / calc(-0.5 + 1))"),
            "lab(100 -0.5 1.5 / 0.5)"
        );
        assert_eq!(
            fmt("lch(calc(-50 * 3) calc(0.5 + 1) calc(-20deg * 2) / calc(-0.5 * 2))"),
            "lch(0 1.5 320 / 0)"
        );
        assert_eq!(fmt("hsl(calc(infinity) 100% 50%)"), "rgb(255, 0, 0)");
    }

    #[test]
    fn alpha_color_function_computed_serialization() {
        assert_eq!(fmt("alpha(from red / 0.5)"), "color(srgb 1 0 0 / 0.5)");
        assert_eq!(fmt("alpha(from blue / 0)"), "color(srgb 0 0 1 / 0)");
        assert_eq!(
            fmt("alpha(from rebeccapurple / 1)"),
            "color(srgb 0.4 0.2 0.6)"
        );
        assert_eq!(fmt("alpha(from red / 50%)"), "color(srgb 1 0 0 / 0.5)");
        assert_eq!(fmt("alpha(from red / none)"), "color(srgb 1 0 0 / none)");
        assert_eq!(
            fmt("color-mix(in srgb, rgb(255 0 0 / 0.5), alpha(from red / none))"),
            "color(srgb 1 0 0 / 0.5)"
        );
        assert_eq!(fmt("alpha(from red / 2)"), "color(srgb 1 0 0)");
        assert_eq!(fmt("alpha(from red / -1)"), "color(srgb 1 0 0 / 0)");
        assert_eq!(
            fmt("alpha(from color(display-p3 1 0 0) / 0.5)"),
            "color(display-p3 1 0 0 / 0.5)"
        );
        assert_eq!(
            fmt("alpha(from rgba(255, 0, 0, 0.8) / calc(alpha + 0.1))"),
            "color(srgb 1 0 0 / 0.9)"
        );
        assert_eq!(
            fmt("alpha(from alpha(from red / 0.5) / calc(alpha + 0.25))"),
            "color(srgb 1 0 0 / 0.75)"
        );
        assert_eq!(
            fmt("alpha(from rgb(none none none / none) / alpha)"),
            "color(srgb none none none / none)"
        );
        assert_eq!(
            fmt("alpha(from rgb(0 255 0 / none) / alpha)"),
            "color(srgb 0 1 0 / none)"
        );
        assert_eq!(
            fmt("alpha(from rgb(0 none 0) / alpha)"),
            "color(srgb 0 none 0)"
        );
        assert_eq!(
            fmt("rgb(from alpha(from red / 0.5) r g b / alpha)"),
            "color(srgb 1 0 0 / 0.5)"
        );
        assert_eq!(
            fmt("oklch(from alpha(from oklch(50% 0.2 120) / 0.5) l c h / alpha)"),
            "oklch(0.5 0.2 120 / 0.5)"
        );
        assert_eq!(
            fmt("color(from alpha(from red / 1.5) srgb r g b / calc(alpha - 0.2))"),
            "color(srgb 1 0 0 / 0.8)"
        );
    }

    #[test]
    fn clamp_color_computed_serialization() {
        assert_eq!(fmt("rgb(clamp(10, 20, 30) 0 0)"), "rgb(20, 0, 0)");
        assert_eq!(fmt("rgb(clamp(none, 30, 33) 0 0)"), "rgb(30, 0, 0)");
        assert_eq!(fmt("rgb(clamp(none, 33, 30) 0 0)"), "rgb(30, 0, 0)");
        assert_eq!(fmt("rgb(clamp(30, 33, none) 0 0)"), "rgb(33, 0, 0)");
        assert_eq!(fmt("rgb(clamp(33, 30, none) 0 0)"), "rgb(33, 0, 0)");
        assert_eq!(fmt("rgb(clamp(none, 30, none) 0 0)"), "rgb(30, 0, 0)");
        assert_eq!(
            fmt("rgb(from red clamp(r, 30, 300) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(30, 300, r) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(3, r, 300) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(3, r, r + 30) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(r - 30, r, 300) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(3, r, none) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(r, 30, none) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(none, r, 300) g b)"),
            "color(srgb 1 0 0)"
        );
        assert_eq!(
            fmt("rgb(from red clamp(none, r, r + 30) g b)"),
            "color(srgb 1 0 0)"
        );
    }

    #[test]
    fn invalid_color_math_dimensions_rejected() {
        assert!(
            parse_computed_color("rgb(sign(0% - 0px), 0, 0)", ColorParseContext::default())
                .is_none()
        );
        assert!(
            parse_computed_color(
                "hsl(calc(0.56turn * -0.43turn), 47%, 4884.6%)",
                ColorParseContext::default()
            )
            .is_none()
        );
    }

    #[test]
    fn container_query_color_calc_resolves_cqw() {
        let ctx = ColorParseContext::default();
        let wide = parse_computed_color_with_container(
            "lab(calc(50 + (sign(2cqw - 10px) * 10)) 30 50 / 0.51)",
            ctx,
            16.0,
            (1000.0, 500.0),
        )
        .unwrap();
        assert_eq!(wide.to_css_string(), "lab(60 30 50 / 0.51)");
        let narrow = parse_computed_color_with_container(
            "oklch(calc(0.5 + (sign(2cqw - 10px) * 0.1)) 0.3 50 / 0.52)",
            ctx,
            16.0,
            (100.0, 500.0),
        )
        .unwrap();
        assert_eq!(narrow.to_css_string(), "oklch(0.4 0.3 50 / 0.52)");
    }

    #[test]
    fn legacy_rgba_alpha_rounds_to_cssom_precision() {
        assert_eq!(fmt("rgba(42, 53, 64, 0.75)"), "rgba(42, 53, 64, 0.75)");
        assert_eq!(fmt("rgba(0, 0, 0, 0.5)"), "rgba(0, 0, 0, 0.5)");
        assert_eq!(fmt("rgba(0, 255, 0, 1)"), "rgb(0, 255, 0)");
    }

    #[test]
    fn border_color_shorthand_resolves_system_color_by_scheme() {
        let mut light = super::super::types::ComputedStyle::default();
        let mut dark = super::super::types::ComputedStyle::default();
        let mut flags = super::super::types::InheritedFlags::default();
        record_computed_color(&mut light, &mut flags, "color-scheme", "light");
        record_computed_color(&mut dark, &mut flags, "color-scheme", "dark");
        record_computed_color(&mut light, &mut flags, "border-color", "menu");
        record_computed_color(&mut dark, &mut flags, "border-color", "menu");
        for prop in [
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ] {
            assert_eq!(
                light
                    .computed_colors
                    .as_deref()
                    .and_then(|m| m.get(prop))
                    .map(String::as_str),
                Some("rgb(255, 255, 255)"),
                "light {prop}"
            );
            assert_eq!(
                dark.computed_colors
                    .as_deref()
                    .and_then(|m| m.get(prop))
                    .map(String::as_str),
                Some("rgb(43, 43, 43)"),
                "dark {prop}"
            );
        }
    }
}
