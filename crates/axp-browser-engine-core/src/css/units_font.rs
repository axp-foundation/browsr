//! Font-relative `calc()` parsing and declaration helpers.

use super::types::{ComputedStyle, InheritedFlags};
use super::units::{LengthContext, format_finite_css_num, parse_number_with_ctx};

/// Parse `calc(<expr> * 1<unit_suffix>)` evaluating relative lengths against `ctx`.
pub(super) fn parse_scaled_calc_value(
    expr: &str,
    unit_suffix: &str,
    ctx: &LengthContext,
) -> Option<f32> {
    let inner = expr
        .trim()
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))?
        .trim();
    let lhs = inner.strip_suffix(&format!("* 1{unit_suffix}"))?;
    parse_number_with_ctx(&format!("calc({})", lhs.trim()), ctx)
}

/// Format comma-separated `"<tag>" calc(...)` font feature/variation pairs using `ctx`.
pub(super) fn format_font_tag_calc_list(raw: &str, ctx: &LengthContext) -> Option<String> {
    let mut parts = Vec::new();
    for entry in super::values::split_top_level_commas(raw) {
        let (tag_raw, val_raw) = entry.trim().split_once(char::is_whitespace)?;
        let tag = tag_raw.trim();
        let quoted = (tag.starts_with('"') && tag.ends_with('"'))
            || (tag.starts_with('\'') && tag.ends_with('\''));
        if tag.len() != 6 || !quoted {
            return None;
        }
        let n = parse_number_with_ctx(val_raw.trim(), ctx)?;
        let inner_tag = &tag[1..tag.len() - 1];
        parts.push(format!("\"{inner_tag}\" {}", format_finite_css_num(n)));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Apply `font-*` properties containing `calc()` using the parent's `font-size`.
pub(super) fn try_apply_font_relative_prop(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    parent_font_size: f32,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) -> bool {
    let parent_ctx = LengthContext {
        font_size: parent_font_size,
        ..flags.lengths
    };
    if property == "font-size" {
        if let Some(px) = super::ua_defaults::parse_font_size(normalized_value, &parent_ctx) {
            style.font_size = px;
            flags.font_size_set = true;
            return true;
        }
        return false;
    }
    if !normalized_value.contains("calc(") {
        if matches!(
            property,
            "font-style"
                | "font-feature-settings"
                | "font-variation-settings"
                | "font-width"
                | "font-palette"
                | "font-variant-alternates"
        ) && let Some(map) = &mut style.computed_colors
        {
            map.remove(property);
        }
        return false;
    }
    let set = |s: &mut ComputedStyle, k: &str, v: String| {
        s.computed_colors
            .get_or_insert_with(Box::default)
            .insert(k.to_owned(), v);
    };
    match property {
        "font-weight" => {
            if let Some(n) = parse_number_with_ctx(normalized_value, &parent_ctx) {
                style.font_weight = n.clamp(1.0, 1000.0).round() as u16;
                return true;
            }
        }
        "font-size-adjust" => {
            if let Some(n) = parse_number_with_ctx(normalized_value, &parent_ctx) {
                set(style, "font-size-adjust", format_finite_css_num(n));
                return true;
            }
        }
        "font-style" => {
            if let Some(rest) = normalized_value.strip_prefix("oblique ")
                && let Some(deg) = parse_scaled_calc_value(rest, "deg", &parent_ctx)
            {
                style.font_italic = true;
                set(
                    style,
                    "font-style",
                    format!("oblique {}deg", format_finite_css_num(deg)),
                );
                return true;
            }
        }
        "font-width" => {
            if let Some(pct) = parse_scaled_calc_value(normalized_value, "%", &parent_ctx) {
                style.font_stretch = pct.clamp(50.0, 200.0);
                set(
                    style,
                    "font-width",
                    format!("{}%", format_finite_css_num(pct)),
                );
                return true;
            }
        }
        "font-feature-settings" | "font-variation-settings" => {
            if let Some(fmt) = format_font_tag_calc_list(raw_value, &parent_ctx) {
                set(style, property, fmt);
                return true;
            }
        }
        "font-palette" | "font-variant-alternates" => {
            return super::calc_size::try_apply_font_ident_prop(
                style,
                property,
                raw_value,
                &parent_ctx,
            );
        }
        _ => {}
    }
    false
}

/// Return `true` when `lower` is a valid CSS Text 3 `text-indent` value.
pub(super) fn is_valid_text_indent(lower: &str, ctx: &LengthContext) -> bool {
    parse_text_indent_parts(lower, ctx).is_some()
}

fn parse_text_indent_parts(
    lower: &str,
    ctx: &LengthContext,
) -> Option<(super::types::Length, bool, bool)> {
    let mut len = None;
    let mut hanging = false;
    let mut each_line = false;
    for tok in super::flex_grid::split_top_level_whitespace(lower) {
        match tok {
            "hanging" if !hanging => hanging = true,
            "each-line" if !each_line => each_line = true,
            _ if len.is_none() => {
                let parsed = super::units::parse_length_percentage(tok, ctx)?;
                if matches!(parsed, super::types::Length::Auto) {
                    return None;
                }
                len = Some(parsed);
            }
            _ => return None,
        }
    }
    Some((len?, hanging, each_line))
}

fn format_indent_length(len: super::types::Length) -> String {
    match len {
        super::types::Length::Px(px) => format!("{}px", format_finite_css_num(px)),
        super::types::Length::Percent(pct) => format!("{}%", format_finite_css_num(pct)),
        super::types::Length::Calc { px, pct } => {
            if pct.abs() < 1e-4 {
                format!("{}px", format_finite_css_num(px))
            } else if px.abs() < 1e-4 {
                format!("{}%", format_finite_css_num(pct))
            } else if px < 0.0 {
                format!(
                    "calc({}% - {}px)",
                    format_finite_css_num(pct),
                    format_finite_css_num(-px)
                )
            } else {
                format!(
                    "calc({}% + {}px)",
                    format_finite_css_num(pct),
                    format_finite_css_num(px)
                )
            }
        }
        _ => "0px".to_owned(),
    }
}

/// Return the CSS initial value for masking or wave properties tracked in `computed_colors`.
pub(super) fn wave_computed_initial(property: &str) -> Option<&'static str> {
    match property {
        "alignment-baseline" => Some("baseline"),
        "baseline-shift" | "text-indent" => Some("0px"),
        "baseline-source" => Some("auto"),
        "color-interpolation-filters" => Some("linearrgb"),
        "flood-color" => Some("rgb(0, 0, 0)"),
        "flood-opacity" => Some("1"),
        "lighting-color" => Some("rgb(255, 255, 255)"),
        "clip" | "scrollbar-color" | "scrollbar-width" => Some("auto"),
        "clip-rule" => Some("nonzero"),
        "mask-clip" => Some("border-box"),
        "mask-composite" => Some("add"),
        "mask-mode" => Some("match-source"),
        "mask-origin" => Some("border-box"),
        "mask-position" => Some("0% 0%"),
        "mask-size" => Some("auto"),
        "mask-type" => Some("luminance"),
        "initial-letters" | "initial-sizing" => Some("normal"),
        "initial-letters-align" => Some("alphabetic"),
        "initial-letters-wrap" => Some("none"),
        "reading-order" => Some("0"),
        "text-box-trim" => Some("none"),
        _ => None,
    }
}

/// Apply masking properties (`clip-rule`, `mask-*`) into `computed_colors`.
pub(super) fn apply_masking_computed_prop(
    style: &mut ComputedStyle,
    property: &str,
    normalized_value: &str,
) {
    let valid = match property {
        "clip-rule" => matches!(normalized_value, "nonzero" | "evenodd"),
        "mask-type" => matches!(normalized_value, "luminance" | "alpha"),
        "mask-clip" | "mask-composite" | "mask-mode" | "mask-origin" | "mask-position"
        | "mask-size" | "scrollbar-color" | "scrollbar-width" => {
            super::validate_property_value(property, normalized_value)
        }
        _ => return,
    };
    if valid {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), normalized_value.to_owned());
    }
}

/// Return `true` when `property` is a non-inherited masking or wave property.
pub(super) fn is_wave_computed_non_inherited(property: &str) -> bool {
    matches!(
        property,
        "clip"
            | "mask-clip"
            | "mask-composite"
            | "mask-mode"
            | "mask-origin"
            | "mask-position"
            | "mask-size"
            | "mask-type"
            | "appearance"
            | "resize"
            | "user-select"
            | "transform-box"
            | "alignment-baseline"
            | "baseline-shift"
            | "baseline-source"
            | "flood-color"
            | "flood-opacity"
            | "lighting-color"
            | "initial-letters"
            | "initial-sizing"
            | "scrollbar-width"
            | "reading-order"
            | "text-box-trim"
    )
}

/// Return `true` when `property` is an inherited wave property tracked in `computed_colors`.
pub(super) fn is_wave_computed_inherited(property: &str) -> bool {
    matches!(
        property,
        "color-interpolation-filters"
            | "text-indent"
            | "initial-letters-align"
            | "initial-letters-wrap"
            | "scrollbar-color"
    )
}

/// Apply `baseline-shift`, `text-indent`, and filter-effects properties into `computed_colors`.
pub(super) fn apply_wave_computed_prop(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) -> bool {
    match property {
        "baseline-shift" => {
            let formatted = if matches!(
                normalized_value,
                "sub" | "super" | "top" | "center" | "bottom"
            ) {
                normalized_value.to_owned()
            } else if let Some(len) =
                super::units::parse_length_percentage(normalized_value, &flags.lengths)
                    .filter(|l| !matches!(l, super::types::Length::Auto))
            {
                format_indent_length(len)
            } else {
                return true;
            };
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), formatted);
            true
        }
        "text-indent" => {
            if let Some((len, hanging, each_line)) =
                parse_text_indent_parts(normalized_value, &flags.lengths)
            {
                style.text_indent = len;
                flags.text_indent_set = true;
                if hanging || each_line {
                    let mut out = format_indent_length(len);
                    if hanging {
                        out.push_str(" hanging");
                    }
                    if each_line {
                        out.push_str(" each-line");
                    }
                    style
                        .computed_colors
                        .get_or_insert_with(Box::default)
                        .insert(property.to_owned(), out);
                } else if let Some(map) = &mut style.computed_colors {
                    map.remove(property);
                }
            }
            true
        }
        "color-interpolation-filters" => {
            if matches!(normalized_value, "auto" | "srgb" | "linearrgb") {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(property.to_owned(), normalized_value.to_owned());
            }
            true
        }
        "flood-color" | "lighting-color" => {
            if let Some(c) = super::color::parse_color_with_current(raw_value, style.color) {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(
                        property.to_owned(),
                        super::border_format::format_color_css(c),
                    );
            }
            true
        }
        "flood-opacity" => {
            let parsed = if let Some(pct) = normalized_value.strip_suffix('%') {
                super::units::parse_number(pct).map(|n| n / 100.0)
            } else {
                super::units::parse_number(normalized_value)
            };
            if let Some(op) = parsed {
                let clamped = op.clamp(0.0, 1.0);
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(property.to_owned(), format_finite_css_num(clamped));
            }
            true
        }
        "reading-order" => apply_reading_order_prop(style, flags, property, normalized_value),
        "text-box-trim" => {
            if matches!(
                normalized_value,
                "none" | "trim-start" | "trim-end" | "trim-both"
            ) {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(property.to_owned(), normalized_value.to_owned());
            }
            true
        }
        _ => false,
    }
}

fn apply_reading_order_prop(
    style: &mut ComputedStyle,
    flags: &InheritedFlags,
    property: &str,
    normalized_value: &str,
) -> bool {
    let parsed = normalized_value.parse::<i32>().ok().or_else(|| {
        parse_number_with_ctx(normalized_value, &flags.lengths)
            .filter(|n| n.is_finite())
            .map(|n| (n + 0.5).floor() as i32)
    });
    if let Some(n) = parsed {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), n.to_string());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_baseline_shift_text_indent_and_filter_effects() {
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        flags.lengths.font_size = 40.0;
        fn get<'a>(s: &'a ComputedStyle, k: &str) -> Option<&'a str> {
            s.computed_colors
                .as_deref()
                .and_then(|m| m.get(k))
                .map(String::as_str)
        }
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "baseline-shift",
            "calc(10px - 0.5em)",
            "calc(10px - 0.5em)"
        ));
        assert_eq!(get(&style, "baseline-shift"), Some("-10px"));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "baseline-shift",
            "super",
            "super"
        ));
        assert_eq!(get(&style, "baseline-shift"), Some("super"));

        assert!(is_valid_text_indent(
            "each-line hanging calc(10px + 0.5em)",
            &flags.lengths
        ));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "text-indent",
            "each-line hanging calc(10px + 0.5em)",
            "each-line hanging calc(10px + 0.5em)"
        ));
        assert_eq!(get(&style, "text-indent"), Some("30px hanging each-line"));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "text-indent",
            "10px",
            "10px"
        ));
        assert_eq!(get(&style, "text-indent"), None);

        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "flood-opacity",
            "0.5",
            "0.5"
        ));
        assert_eq!(get(&style, "flood-opacity"), Some("0.5"));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "color-interpolation-filters",
            "srgb",
            "srgb"
        ));
        assert_eq!(get(&style, "color-interpolation-filters"), Some("srgb"));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "flood-color",
            "rgb(42, 53, 64)",
            "rgb(42, 53, 64)"
        ));
        assert_eq!(get(&style, "flood-color"), Some("rgb(42, 53, 64)"));
        assert!(apply_wave_computed_prop(
            &mut style,
            &mut flags,
            "lighting-color",
            "rgb(42, 53, 64)",
            "rgb(42, 53, 64)"
        ));
        assert_eq!(get(&style, "lighting-color"), Some("rgb(42, 53, 64)"));
    }

    #[test]
    fn computes_text_box_trim_and_reading_order() {
        let mut style = ComputedStyle::default();
        let flags = InheritedFlags::default();
        for (val, expected) in [
            ("none", "none"),
            ("trim-start", "trim-start"),
            ("trim-end", "trim-end"),
            ("trim-both", "trim-both"),
        ] {
            assert!(apply_wave_computed_prop(
                &mut style,
                &mut flags.clone(),
                "text-box-trim",
                val,
                val
            ));
            assert_eq!(
                style
                    .computed_colors
                    .as_deref()
                    .and_then(|m| m.get("text-box-trim"))
                    .map(String::as_str),
                Some(expected)
            );
        }
        for (val, expected) in [("-1", "-1"), ("34", "34"), ("calc(34.1)", "34")] {
            assert!(apply_wave_computed_prop(
                &mut style,
                &mut flags.clone(),
                "reading-order",
                val,
                val
            ));
            assert_eq!(
                style
                    .computed_colors
                    .as_deref()
                    .and_then(|m| m.get("reading-order"))
                    .map(String::as_str),
                Some(expected)
            );
        }
        assert_eq!(wave_computed_initial("reading-order"), Some("0"));
        assert_eq!(wave_computed_initial("text-box-trim"), Some("none"));
        assert!(is_wave_computed_non_inherited("reading-order"));
        assert!(is_wave_computed_non_inherited("text-box-trim"));
    }
}
