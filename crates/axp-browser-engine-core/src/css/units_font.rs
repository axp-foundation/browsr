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
