//! Authoritative CSS property lookup and declaration validation table.

use super::alignment::{AlignProperty, Alignment};
use super::background_props_effects::parse_filter;
use super::color::parse_color_with_current;
use super::custom_props::contains_var_call;
use super::expand::{WideKeyword, canonical_name, expand_shorthand, shorthand_longhands};
use super::flex_grid::split_top_level_whitespace;
use super::presentation::{
    Float, TextTransform, WhiteSpace, parse_css_direction, parse_font_family_list,
};
pub use super::property_table_data::{PROPERTY_TABLE, PropertyMeta, PropertyValueKind};
use super::property_table_wave5::PROPERTY_TABLE_WAVE5;
use super::types::{Color, Length, Overflow};
use super::ua_defaults::{parse_font_size, parse_font_stretch, parse_font_weight};
use super::units::{
    LengthContext, has_valid_transform_angles, parse_integer, parse_length_percentage,
    parse_number, parse_px_length,
};
use super::values::{parse_linear_gradient, parse_transform, split_top_level_commas};
use super::values_ext::{SafeAreaInsets, resolve_env_references};
use std::borrow::Cow;

const DUMMY_CURRENT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Return `true` when `name` is a valid CSS custom property name (`--*`, length > 2).
#[must_use]
pub fn is_valid_custom_property_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.len() > 2
        && trimmed.starts_with("--")
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || !b.is_ascii())
}

/// Look up canonical metadata for `name`, resolving ASCII case and legacy/prefixed aliases.
#[must_use]
pub fn lookup_property(name: &str) -> Option<&'static PropertyMeta> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with("--") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let canonical = canonical_name(&lower);
    if let Ok(idx) = PROPERTY_TABLE.binary_search_by_key(&canonical, |meta| meta.name) {
        return Some(&PROPERTY_TABLE[idx]);
    }
    let idx = PROPERTY_TABLE_WAVE5
        .binary_search_by_key(&canonical, |meta| meta.name)
        .ok()?;
    Some(&PROPERTY_TABLE_WAVE5[idx])
}

/// Iterate over every canonical CSS property in both `PROPERTY_TABLE` and `PROPERTY_TABLE_WAVE5`.
pub fn all_properties() -> impl Iterator<Item = &'static PropertyMeta> {
    PROPERTY_TABLE.iter().chain(PROPERTY_TABLE_WAVE5.iter())
}

/// Return `true` when `name` is a supported CSS property (excluding custom properties).
#[must_use]
pub fn is_supported_property(name: &str) -> bool {
    lookup_property(name).is_some()
}

/// Return `true` for CSS Syntax 3 §4.2 whitespace characters (excludes U+000B vertical tab).
fn is_css_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

fn trim_css_ws(s: &str) -> &str {
    s.trim_matches(is_css_ws)
}

fn has_vertical_tab_outside_strings(value: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '\x0B' => return true,
            _ => {}
        }
    }
    false
}

/// Validate a `(property, value)` CSS declaration for `@supports`, `CSS.supports()`, and CSSOM.
#[must_use]
pub fn validate_property_value(name: &str, value: &str) -> bool {
    let raw_name = trim_css_ws(name);
    let raw_val = trim_css_ws(value);
    if raw_name.is_empty() || raw_val.is_empty() {
        return false;
    }
    if has_vertical_tab_outside_strings(raw_val) {
        return false;
    }
    if raw_name.starts_with("--") {
        return is_valid_custom_property_name(raw_name) && has_balanced_syntax(raw_val, false);
    }
    if !raw_name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    if !has_balanced_syntax(raw_val, true) || has_important_suffix(raw_val) {
        return false;
    }
    let Some(meta) = lookup_property(raw_name) else {
        return false;
    };
    if WideKeyword::parse(raw_val).is_some() {
        return true;
    }
    if contains_var_call(raw_val) {
        return true;
    }
    let resolved = if raw_val.contains("env(") || raw_val.contains("ENV(") {
        Cow::Owned(resolve_env_references(raw_val, SafeAreaInsets::default()))
    } else {
        Cow::Borrowed(raw_val)
    };
    let lower = trim_css_ws(&resolved).to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if raw_name.eq_ignore_ascii_case("-webkit-perspective")
        && super::units::parse_number(&lower).is_some_and(|n| n >= 0.0)
    {
        return true;
    }
    if shorthand_longhands(meta.name).is_some() {
        let Some(expanded) = expand_shorthand(meta.name, &lower) else {
            return false;
        };
        return expanded
            .into_iter()
            .all(|(longhand, longhand_val)| validate_property_value(longhand, &longhand_val));
    }
    validate_typed_value(meta.name, meta.kind, trim_css_ws(&resolved), &lower)
}

fn validate_typed_value(name: &str, kind: PropertyValueKind, raw: &str, lower: &str) -> bool {
    use PropertyValueKind as K;
    let ctx = LengthContext::default();
    match kind {
        K::Display => is_valid_display(lower),
        K::Visibility => matches!(lower, "visible" | "hidden" | "collapse"),
        K::Opacity => super::units::parse_number_allow_nonfinite(lower.strip_suffix('%').unwrap_or(lower)).is_some(),
        K::Position => matches!(
            lower,
            "static" | "relative" | "absolute" | "fixed" | "sticky"
        ),
        K::ZIndex => lower == "auto" || parse_integer(lower).is_some(),
        K::Order => lower.parse::<i32>().is_ok(),
        K::PointerEvents => matches!(lower, "auto" | "none" | "all"),
        K::Overflow => Overflow::parse(lower).is_some(),
        K::TextOverflow => matches!(lower, "clip" | "ellipsis"),
        K::BoxSizing => matches!(lower, "content-box" | "border-box"),
        K::Size => is_non_neg_size_or_auto(lower, &ctx),
        K::MaxSize => lower == "none" || is_non_neg_size_or_auto(lower, &ctx),
        K::Inset => parse_length_percentage(lower, &ctx).is_some(),
        K::MarginSide => lower == "auto" || parse_length_percentage(lower, &ctx).is_some(),
        K::NonNegLength if name.starts_with("padding-") => is_non_neg_len_pct(lower, &ctx),
        K::NonNegLength => is_non_neg_px(lower, &ctx),
        K::Gap => lower == "normal" || is_non_neg_len_pct(lower, &ctx),
        K::Color => is_valid_color(raw),
        K::Background => is_valid_background(lower, &ctx),
        K::BackgroundImage => is_valid_background_image(lower),
        K::Border => is_valid_border(lower, &ctx),
        K::BorderRadius => is_valid_border_radius(lower, &ctx),
        K::CornerRadius => is_valid_corner_radius(lower, &ctx),
        K::BoxShadow => is_valid_box_shadow(lower, &ctx),
        K::FontSize => parse_font_size(lower, &ctx).is_some(),
        K::FontFamily => parse_font_family_list(raw).is_some(),
        K::FontWeight => {
            parse_font_weight(lower).is_some()
                || (lower.contains('(') && super::units::parse_number(lower).is_some())
        }
        K::FontStyle => is_valid_font_style(lower),
        K::FontStretch => parse_font_stretch(lower).is_some(),
        K::WhiteSpace => WhiteSpace::parse(lower).is_some(),
        K::Direction => parse_css_direction(lower).is_some(),
        K::Float => Float::parse(lower).is_some(),
        K::TextTransform => TextTransform::parse(lower).is_some(),
        K::Cursor => is_valid_cursor(lower),
        K::TextSecurity => matches!(lower, "none" | "circle" | "disc" | "square"),
        K::Isolation => matches!(lower, "auto" | "isolate"),
        K::Transform => has_valid_transform_angles(raw) && parse_transform(raw, &ctx).is_some(),
        K::Filter => parse_filter(raw).is_some(),
        K::ClipPath => super::property_table_wave1::validate_clip_path(raw, lower),
        K::Contain => is_valid_contain(lower),
        K::AspectRatio => is_valid_aspect_ratio(lower),
        K::FlexDirection => matches!(lower, "row" | "column" | "row-reverse" | "column-reverse"),
        K::FlexWrap => matches!(lower, "nowrap" | "wrap" | "wrap-reverse"),
        K::NonNegNumber => parse_number(lower).is_some_and(|n| n >= 0.0),
        K::FlexBasis => matches!(lower, "auto" | "content") || is_non_neg_size_or_auto(lower, &ctx),
        K::Flex => is_valid_flex_shorthand(lower, &ctx),
        K::JustifyContent => Alignment::parse(lower, AlignProperty::JustifyContent).is_some(),
        K::AlignContent => Alignment::parse(lower, AlignProperty::AlignContent).is_some(),
        K::AlignItems => Alignment::parse(lower, AlignProperty::AlignItems).is_some(),
        K::JustifyItems => Alignment::parse(lower, AlignProperty::JustifyItems).is_some(),
        K::AlignSelf => Alignment::parse(lower, AlignProperty::AlignSelf).is_some(),
        K::JustifySelf => Alignment::parse(lower, AlignProperty::JustifySelf).is_some(),
        K::GridTemplate => is_valid_grid_template(raw, &ctx),
        K::GridLine => is_valid_grid_line(lower),
        K::ContainerType => matches!(lower, "normal" | "size" | "inline-size"),
        K::ContainerName => is_valid_container_name(raw),
        K::Container => is_valid_container_shorthand(raw),
        K::Animation => is_valid_animation_shorthand(raw),
        K::AnimationName => is_valid_animation_name(raw),
        K::AnimationDuration => is_valid_time_list(lower, false, true),
        K::AnimationDelay => is_valid_time_list(lower, true, false),
        K::AnimationFillMode => is_valid_fill_mode_list(lower),
        K::Content => super::property_table_wave1::is_valid_content(raw),
        K::Wave1 => super::property_table_wave1::validate_wave1_property(name, raw, lower),
        K::Wave2 => super::property_table_wave1::validate_wave2_property(name, raw, lower, &ctx),
        K::Wave4 => super::property_table_wave1::validate_text_wrap_property(name, lower)
            .or_else(|| super::property_table_wave1::validate_font_variant_east_asian(name, lower))
            .or_else(|| validate_writing_mode_property(name, lower))
            .or_else(|| validate_logical_border_property(name, raw, lower, &ctx))
            .unwrap_or_else(|| {
                super::property_table_wave4::validate_wave4_property(name, raw, lower, &ctx)
            }),
        K::Shorthand => false,
    }
}

const CURSOR_KEYWORDS: &[&str] = &[
    "auto",
    "default",
    "none",
    "context-menu",
    "help",
    "pointer",
    "progress",
    "wait",
    "cell",
    "crosshair",
    "text",
    "vertical-text",
    "alias",
    "copy",
    "move",
    "no-drop",
    "not-allowed",
    "grab",
    "grabbing",
    "all-scroll",
    "col-resize",
    "row-resize",
    "n-resize",
    "e-resize",
    "s-resize",
    "w-resize",
    "ne-resize",
    "nw-resize",
    "se-resize",
    "sw-resize",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "zoom-in",
    "zoom-out",
];

fn has_balanced_syntax(value: &str, reject_braces: bool) -> bool {
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            ';' if reject_braces || (paren_depth == 0 && brace_depth == 0) => return false,
            '{' if reject_braces => return false,
            '}' if reject_braces => return false,
            '{' => brace_depth = brace_depth.saturating_add(1),
            '}' => {
                let Some(next) = brace_depth.checked_sub(1) else {
                    return false;
                };
                brace_depth = next;
            }
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => {
                let Some(next) = paren_depth.checked_sub(1) else {
                    return false;
                };
                paren_depth = next;
            }
            '[' => bracket_depth = bracket_depth.saturating_add(1),
            ']' => {
                let Some(next) = bracket_depth.checked_sub(1) else {
                    return false;
                };
                bracket_depth = next;
            }
            _ => {}
        }
    }
    quote.is_none() && paren_depth == 0 && brace_depth == 0 && bracket_depth == 0
}

fn has_important_suffix(value: &str) -> bool {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
            .is_some()
    {
        return true;
    }
    false
}

fn validate_writing_mode_property(name: &str, lower: &str) -> Option<bool> {
    if name == "text-orientation" {
        return Some(matches!(lower, "mixed" | "upright" | "sideways"));
    }
    (name == "text-combine-upright").then(|| match split_top_level_whitespace(lower).as_slice() {
        ["none" | "all" | "digits"] => true,
        ["digits", n] => parse_integer(n).is_some_and(|i| (2..=4).contains(&i)),
        _ => false,
    })
}

fn validate_logical_border_property(
    name: &str,
    raw: &str,
    lower: &str,
    ctx: &LengthContext,
) -> Option<bool> {
    match name {
        "border-block-start-color"
        | "border-block-end-color"
        | "border-inline-start-color"
        | "border-inline-end-color" => Some(is_valid_color(raw)),
        "border-block-start-style"
        | "border-block-end-style"
        | "border-inline-start-style"
        | "border-inline-end-style" => Some(is_border_style(lower)),
        "border-block-start-width"
        | "border-block-end-width"
        | "border-inline-start-width"
        | "border-inline-end-width" => {
            Some(matches!(lower, "thin" | "medium" | "thick") || is_non_neg_px(lower, ctx))
        }
        "border-block"
        | "border-block-start"
        | "border-block-end"
        | "border-inline"
        | "border-inline-start"
        | "border-inline-end" => Some(is_valid_border(lower, ctx)),
        _ => None,
    }
}

fn is_valid_display(lower: &str) -> bool {
    super::property_table_wave4::is_valid_display_value(lower)
}

fn is_non_neg_size_or_auto(lower: &str, ctx: &LengthContext) -> bool {
    super::property_table_wave4::is_valid_intrinsic_size(lower, ctx)
}

fn is_non_neg_px(lower: &str, ctx: &LengthContext) -> bool {
    parse_px_length(lower, ctx).is_some_and(|px| px >= 0.0 || lower.contains('('))
        || super::units::is_valid_calc_length_percentage(lower, ctx)
}

fn is_non_neg_len_pct(lower: &str, ctx: &LengthContext) -> bool {
    if lower.starts_with('-') && !lower.contains('(') {
        return false;
    }
    matches!(parse_length_percentage(lower, ctx), Some(len) if len != Length::Auto)
        || super::units::is_valid_calc_length_percentage(lower, ctx)
}

fn is_valid_color(value: &str) -> bool {
    parse_color_with_current(value, Some(DUMMY_CURRENT_COLOR)).is_some()
}

fn is_valid_background_image(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    split_top_level_commas(lower).into_iter().all(|part| {
        let p = part.trim();
        if p.starts_with("image-set(") || p.starts_with("-webkit-image-set(") {
            return super::image_set::canonicalize_image_set(p, true).is_some();
        }
        super::property_table_wave4::is_valid_image_value(p)
            || super::gradient_canon::canonicalize_gradient(p).is_some()
            || parse_linear_gradient(p, |c| {
                parse_color_with_current(c, Some(DUMMY_CURRENT_COLOR))
            })
            .is_some()
    })
}

fn is_valid_background(lower: &str, ctx: &LengthContext) -> bool {
    if lower == "none" || is_valid_color(lower) {
        return true;
    }
    split_top_level_commas(lower).into_iter().all(|layer| {
        let trimmed = layer.trim();
        if trimmed.is_empty() {
            return false;
        }
        split_top_level_whitespace(trimmed)
            .into_iter()
            .all(|tok| is_valid_background_token(tok, ctx))
    })
}

fn is_valid_background_token(tok: &str, ctx: &LengthContext) -> bool {
    if tok == "/"
        || is_valid_color(tok)
        || is_url_fn(tok)
        || super::property_table_wave4::is_valid_image_value(tok)
        || super::image_set::canonicalize_image_set(tok, true).is_some()
        || super::gradient_canon::canonicalize_gradient(tok).is_some()
        || parse_linear_gradient(tok, |c| {
            parse_color_with_current(c, Some(DUMMY_CURRENT_COLOR))
        })
        .is_some()
        || parse_length_percentage(tok, ctx).is_some()
    {
        return true;
    }
    matches!(
        tok,
        "none"
            | "repeat"
            | "repeat-x"
            | "repeat-y"
            | "no-repeat"
            | "space"
            | "round"
            | "scroll"
            | "fixed"
            | "local"
            | "center"
            | "top"
            | "bottom"
            | "left"
            | "right"
            | "cover"
            | "contain"
            | "border-box"
            | "padding-box"
            | "content-box"
            | "border-area"
            | "text"
    )
}

fn is_valid_border(lower: &str, ctx: &LengthContext) -> bool {
    if lower == "none" {
        return true;
    }
    let tokens = split_top_level_whitespace(lower);
    if tokens.is_empty() || tokens.len() > 3 {
        return false;
    }
    let (mut has_w, mut has_s, mut has_c) = (false, false, false);
    for tok in tokens {
        if !has_w && (is_non_neg_px(tok, ctx) || matches!(tok, "thin" | "medium" | "thick")) {
            has_w = true;
        } else if !has_s && is_border_style(tok) {
            has_s = true;
        } else if !has_c && is_valid_color(tok) {
            has_c = true;
        } else {
            return false;
        }
    }
    true
}

fn is_border_style(tok: &str) -> bool {
    matches!(
        tok,
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
}

fn is_valid_border_radius(lower: &str, ctx: &LengthContext) -> bool {
    let mut depth = 0usize;
    let mut slash = None;
    for (idx, ch) in lower.char_indices() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 && slash.replace(idx).is_some() => return false,
            _ => {}
        }
    }
    let sides = match slash {
        Some(idx) => [lower[..idx].trim(), lower[idx + 1..].trim()]
            .into_iter()
            .take(2),
        None => [lower.trim(), ""].into_iter().take(1),
    };
    sides.into_iter().all(|side| {
        let parts = split_top_level_whitespace(side);
        (1..=4).contains(&parts.len()) && parts.into_iter().all(|t| is_non_neg_len_pct(t, ctx))
    })
}

fn is_valid_corner_radius(lower: &str, ctx: &LengthContext) -> bool {
    let parts = split_top_level_whitespace(lower);
    (1..=2).contains(&parts.len()) && parts.into_iter().all(|t| is_non_neg_len_pct(t, ctx))
}

fn is_valid_box_shadow(lower: &str, ctx: &LengthContext) -> bool {
    if lower == "none" {
        return true;
    }
    split_top_level_commas(lower).into_iter().all(|shadow| {
        let tokens = split_top_level_whitespace(shadow.trim());
        if tokens.is_empty() {
            return false;
        }
        let mut lengths = 0usize;
        let mut has_inset = false;
        let mut has_color = false;
        for tok in tokens {
            if tok == "inset" && !has_inset {
                has_inset = true;
            } else if is_valid_color(tok) && !has_color {
                has_color = true;
            } else if parse_px_length(tok, ctx).is_some() {
                lengths += 1;
            } else {
                return false;
            }
        }
        (2..=4).contains(&lengths)
    })
}

fn is_valid_font_style(lower: &str) -> bool {
    let parts = split_top_level_whitespace(lower);
    match parts.as_slice() {
        ["normal" | "italic" | "oblique"] => true,
        ["oblique", angle] => {
            is_valid_angle(angle)
                || super::units::parse_scaled_calc_value(angle, "deg", &LengthContext::default())
                    .is_some()
        }
        _ => false,
    }
}

fn is_valid_angle(tok: &str) -> bool {
    for unit in ["deg", "rad", "grad", "turn"] {
        if let Some(num) = tok.strip_suffix(unit) {
            return parse_number(num).is_some();
        }
    }
    false
}

fn is_valid_cursor(lower: &str) -> bool {
    let parts = split_top_level_commas(lower);
    let Some((last, fallbacks)) = parts.split_last() else {
        return false;
    };
    if !CURSOR_KEYWORDS.contains(&last.trim()) {
        return false;
    }
    fallbacks.iter().all(|fb| {
        let is_img = |s: &str| {
            is_url_fn(s)
                || super::image_set::canonicalize_image_set(s, false).is_some()
                || s.starts_with("light-dark(")
        };
        let is_coord = |s: &str| s.parse::<f32>().is_ok() || s.starts_with("calc(");
        match split_top_level_whitespace(fb.trim()).as_slice() {
            [img] => is_img(img),
            [img, x, y] => is_img(img) && is_coord(x) && is_coord(y),
            _ => false,
        }
    })
}

fn is_valid_contain(lower: &str) -> bool {
    if matches!(lower, "none" | "strict" | "content") {
        return true;
    }
    let parts = split_top_level_whitespace(lower);
    !parts.is_empty()
        && parts
            .into_iter()
            .all(|t| matches!(t, "size" | "inline-size" | "layout" | "style" | "paint"))
}

fn is_valid_aspect_ratio(lower: &str) -> bool {
    let mut rest = lower;
    let mut has_auto = false;
    if let Some(after) = rest.strip_prefix("auto") {
        has_auto = true;
        rest = after.trim_start();
    } else if let Some(before) = rest.strip_suffix("auto") {
        has_auto = true;
        rest = before.trim_end();
    }
    if rest.is_empty() {
        return has_auto;
    }
    match rest.split_once('/') {
        Some((w, h)) => {
            parse_number(w).is_some_and(|n| n >= 0.0) && parse_number(h).is_some_and(|n| n >= 0.0)
        }
        None => parse_number(rest).is_some_and(|n| n >= 0.0),
    }
}

fn is_valid_flex_shorthand(lower: &str, ctx: &LengthContext) -> bool {
    super::shorthands::is_valid_flex_shorthand(lower, ctx)
}

fn is_valid_grid_template(raw: &str, ctx: &LengthContext) -> bool {
    super::flex_grid::parse_grid_track_list(raw, ctx).is_some()
}

fn is_valid_grid_line(lower: &str) -> bool {
    super::shorthand_expand::is_valid_grid_line_value(lower)
}

fn is_valid_container_name(raw: &str) -> bool {
    if raw.eq_ignore_ascii_case("none") {
        return true;
    }
    let parts = split_top_level_whitespace(raw);
    !parts.is_empty() && parts.into_iter().all(is_css_ident)
}

fn is_valid_container_shorthand(raw: &str) -> bool {
    match raw.split_once('/') {
        Some((name, ctype)) => {
            is_valid_container_name(name.trim())
                && matches!(
                    ctype.trim().to_ascii_lowercase().as_str(),
                    "normal" | "size" | "inline-size"
                )
        }
        None => is_valid_container_name(raw),
    }
}

fn is_valid_animation_shorthand(raw: &str) -> bool {
    if raw.eq_ignore_ascii_case("none") {
        return true;
    }
    split_top_level_commas(raw).into_iter().all(|item| {
        let tokens = split_top_level_whitespace(item.trim());
        !tokens.is_empty()
            && tokens.into_iter().all(|tok| {
                let lower = tok.to_ascii_lowercase();
                parse_time_ms(&lower).is_some()
                    || matches!(
                        lower.as_str(),
                        "none"
                            | "forwards"
                            | "backwards"
                            | "both"
                            | "linear"
                            | "ease"
                            | "ease-in"
                            | "ease-out"
                            | "ease-in-out"
                            | "step-start"
                            | "step-end"
                            | "infinite"
                            | "normal"
                            | "reverse"
                            | "alternate"
                            | "alternate-reverse"
                            | "running"
                            | "paused"
                    )
                    || lower.starts_with("cubic-bezier(")
                    || lower.starts_with("steps(")
                    || lower.starts_with("linear(")
                    || parse_number(&lower).is_some_and(|n| n >= 0.0)
                    || is_valid_single_animation_name(tok)
            })
    })
}

fn is_valid_animation_name(raw: &str) -> bool {
    split_top_level_commas(raw)
        .into_iter()
        .all(|item| is_valid_single_animation_name(item.trim()))
}

fn is_valid_single_animation_name(tok: &str) -> bool {
    if tok.is_empty() {
        return false;
    }
    if tok.eq_ignore_ascii_case("none") {
        return true;
    }
    if (tok.starts_with('"') && tok.ends_with('"'))
        || (tok.starts_with('\'') && tok.ends_with('\''))
    {
        return tok.len() >= 2;
    }
    is_css_ident(tok)
}

fn is_valid_time_list(lower: &str, allow_negative: bool, allow_auto: bool) -> bool {
    split_top_level_commas(lower).into_iter().all(|i| {
        (allow_auto && i.trim() == "auto")
            || parse_time_ms(i.trim()).is_some_and(|ms| allow_negative || ms >= 0.0)
    })
}

fn is_valid_fill_mode_list(lower: &str) -> bool {
    split_top_level_commas(lower)
        .into_iter()
        .all(|item| matches!(item.trim(), "none" | "forwards" | "backwards" | "both"))
}

fn parse_time_ms(value: &str) -> Option<f32> {
    if let Some(ms) = value.strip_suffix("ms") {
        let n = ms.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    if let Some(secs) = value.strip_suffix('s') {
        let n = secs.trim().parse::<f32>().ok()?;
        let ms = n * 1000.0;
        return ms.is_finite().then_some(ms);
    }
    None
}

fn is_url_fn(tok: &str) -> bool {
    tok.starts_with("url(") && tok.ends_with(')') && tok.len() > 5
}

fn is_css_ident(tok: &str) -> bool {
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let first_ok = first.is_ascii_alphabetic() || first == '_' || first == '-';
    first_ok
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::at_rules_ext::eval_supports_query;
    use crate::css::expand::{physical_name, shorthand_longhands};

    #[test]
    fn property_table_is_sorted_and_unique() {
        for pair in PROPERTY_TABLE.windows(2) {
            assert!(
                pair[0].name < pair[1].name,
                "PROPERTY_TABLE must be strictly sorted: {} >= {}",
                pair[0].name,
                pair[1].name
            );
        }
        for pair in PROPERTY_TABLE_WAVE5.windows(2) {
            assert!(
                pair[0].name < pair[1].name,
                "PROPERTY_TABLE_WAVE5 must be strictly sorted: {} >= {}",
                pair[0].name,
                pair[1].name
            );
        }
        for meta in PROPERTY_TABLE_WAVE5 {
            assert!(
                PROPERTY_TABLE
                    .binary_search_by_key(&meta.name, |m| m.name)
                    .is_err(),
                "duplicate property across tables: {}",
                meta.name
            );
        }
        for meta in all_properties() {
            if !meta.is_shorthand {
                assert!(
                    !meta.initial_value.is_empty(),
                    "non-shorthand {} has empty initial_value",
                    meta.name
                );
            }
        }
    }

    #[test]
    fn lookup_covers_aliases_logical_and_inheritance_metadata() {
        let color = lookup_property("COLOR").expect("color meta");
        assert!(color.inherited);
        assert_eq!(color.initial_value, "rgb(0, 0, 0)");

        let display = lookup_property("display").expect("display meta");
        assert!(!display.inherited);
        assert_eq!(display.initial_value, "inline");

        assert!(lookup_property("font-size").expect("font-size").inherited);
        assert!(!lookup_property("opacity").expect("opacity").inherited);
        assert_eq!(
            lookup_property("flex-shrink")
                .expect("flex-shrink")
                .initial_value,
            "1"
        );
        assert_eq!(lookup_property("grid-gap").expect("grid-gap").name, "gap");
        assert_eq!(
            lookup_property("-webkit-transform")
                .expect("webkit alias")
                .name,
            "transform"
        );
        assert_eq!(
            lookup_property("padding-inline-start")
                .expect("logical")
                .name,
            "padding-inline-start"
        );
        assert_eq!(physical_name("padding-inline-start", false), "padding-left");
        assert_eq!(
            lookup_property("word-wrap").expect("word-wrap").name,
            "overflow-wrap"
        );
        assert!(lookup_property("backdrop-filter").is_some());
        assert!(lookup_property("mix-blend-mode").is_some());
        assert!(lookup_property("line-height").is_some());
    }

    #[test]
    fn table_covers_every_shorthand_and_longhand_in_expand() {
        for meta in PROPERTY_TABLE {
            if let Some(longhands) = shorthand_longhands(meta.name) {
                assert!(meta.is_shorthand, "{} must be marked shorthand", meta.name);
                for lh in longhands {
                    assert!(
                        lookup_property(lh).is_some(),
                        "missing longhand {lh} for {}",
                        meta.name
                    );
                }
            }
        }
    }

    #[test]
    fn validates_wide_keywords_vars_and_custom_properties() {
        for kw in [
            "initial",
            "inherit",
            "unset",
            "revert",
            "revert-layer",
            "INHERIT",
        ] {
            assert!(validate_property_value("display", kw), "{kw}");
            assert!(validate_property_value("color", kw), "{kw}");
        }
        assert!(validate_property_value("color", "var(--accent)"));
        assert!(validate_property_value("margin", "var(--space, 8px)"));
        assert!(!validate_property_value("color", "var(--accent"));
        assert!(validate_property_value("--custom", "123px"));
        assert!(validate_property_value("--brand-color", "rgb(1, 2, 3)"));
        assert!(!validate_property_value("--", "123px"));
        assert!(!validate_property_value("--custom", ""));
        assert!(!validate_property_value("--custom", "1px; color: red"));
        assert!(!validate_property_value("display", "grid !important"));
    }

    #[test]
    fn validates_typed_values_and_rejects_invalid_ones() {
        let valid = [
            ("display", "grid"),
            ("display", "contents"),
            ("color", "currentColor"),
            ("color", "color-mix(in srgb, red 50%, blue)"),
            ("width", "calc(100% - 16px)"),
            ("margin", "-10px auto"),
            ("z-index", "-1"),
            ("box-shadow", "0 2px 4px rgba(0, 0, 0, 0.2)"),
            ("border", "1px solid currentcolor"),
            ("border-radius", "4px 8px / 2px"),
            ("transform", "translateX(-50%) scale(2)"),
            ("grid-template-columns", "repeat(3, minmax(100px, 1fr))"),
            ("grid-column", "1 / span 2"),
            ("flex", "1 0 auto"),
            ("animation", "1s linear forwards 0.5s fadeIn"),
            ("animation-delay", "-0.5s"),
        ];
        for (prop, val) in valid {
            assert!(validate_property_value(prop, val), "{prop}: {val}");
        }
        let invalid = [
            ("display", "masonry"),
            ("color", "notacolor"),
            ("width", "-10px"),
            ("margin", "1px 2px 3px 4px 5px"),
            ("padding", "-4px"),
            ("z-index", "1.5"),
            ("box-shadow", "1px 2px banana"),
            ("border", "1px solid banana"),
            ("border-radius", "-4px"),
            ("transform", "foo(1px)"),
            ("grid-template-columns", "minmax(1fr, 100px)"),
            ("grid-column", "1 / 2 / 3"),
            ("flex", "banana"),
            ("animation-duration", "-1s"),
            ("animation-delay", "auto"),
        ];
        for (prop, val) in invalid {
            assert!(!validate_property_value(prop, val), "{prop}: {val}");
        }
        assert!(eval_supports_query(
            "((display: grid)) and not (display: masonry)"
        ));
        assert!(eval_supports_query("(color: currentcolor) and (gap: 8px)"));
        assert!(eval_supports_query("(backdrop-filter: blur(4px))"));
        assert!(validate_property_value("gap", "15%"));
        assert!(validate_property_value("gap", "12px 10%"));
        assert!(validate_property_value("gap", "calc(5px + 10%)"));
        assert!(!validate_property_value("gap", "10px -5px"));
        assert!(!validate_property_value("font-weight", "0"));
        assert!(!validate_property_value("font-weight", "-7"));
        assert!(!validate_property_value("font-weight", "1623"));
        assert!(validate_property_value("font-weight", "calc(1em / 1px)"));
        assert!(validate_property_value("font-weight", "400"));
    }

    #[test]
    fn element_style_rejects_invalid_properties_and_values() {
        let html = r#"<!doctype html><html><body><div id="el"></div></body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let mut dom = dom;
        realm
            .eval_script(
                &mut dom,
                r##"
                var el = document.getElementById("el");
                el.style.display = "flex";
                el.style.display = "masonry";
                el.style.notARealProp = "10px";
                el.style.setProperty("color", "red");
                el.style.setProperty("color", "banana");
                el.style.setProperty("--MyToken", "12px");
                el.style.setProperty("opacity", "0.5");
                el.style.setProperty("opacity", "nope");
                el.style.setProperty("opacity", "");
                el.setAttribute("data-supports", [
                    CSS.supports("display", "grid"),
                    CSS.supports("display", "masonry"),
                    CSS.supports("backdrop-filter", "blur(4px)"),
                    CSS.supports("--brand", "#123"),
                    CSS.supports("((display: flex)) and not (display: contents)"),
                ].join(","));
                "##,
                crate::js::JsLimits::default(),
                Some("http://127.0.0.1:8080/"),
                None,
                &cache,
            )
            .expect("eval script");
        let slot = (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some("el"))
            .expect("el slot");
        let node = dom.get(slot).expect("el node");
        let style_attr = node.attr("style").unwrap_or("");
        assert!(style_attr.contains("display: flex"), "style={style_attr}");
        assert!(!style_attr.contains("masonry"), "style={style_attr}");
        assert!(
            !style_attr.contains("not-a-real-prop"),
            "style={style_attr}"
        );
        assert!(style_attr.contains("color: red"), "style={style_attr}");
        assert!(!style_attr.contains("banana"), "style={style_attr}");
        assert!(style_attr.contains("--MyToken: 12px"), "style={style_attr}");
        assert!(!style_attr.contains("opacity"), "style={style_attr}");
        assert_eq!(
            node.attr("data-supports"),
            Some("true,false,true,true,false")
        );
    }

    #[test]
    fn validates_transform_box_caret_shape_and_webkit_perspective() {
        for val in [
            "content-box",
            "border-box",
            "fill-box",
            "stroke-box",
            "view-box",
        ] {
            assert!(validate_property_value("transform-box", val), "{val}");
        }
        assert!(!validate_property_value("transform-box", "margin-box"));

        for val in ["auto", "bar", "block", "underscore"] {
            assert!(validate_property_value("caret-shape", val), "{val}");
        }
        assert!(!validate_property_value("caret-shape", "beam"));

        for val in ["none", "1000", "25", "12px", "3.5em"] {
            assert!(validate_property_value("-webkit-perspective", val), "{val}");
        }
        assert!(!validate_property_value("-webkit-perspective", "-5"));
        assert!(!validate_property_value("-webkit-perspective", "50%"));
        assert!(!validate_property_value("perspective", "1000"));
        assert!(validate_property_value("perspective", "12px"));
    }

    #[test]
    fn validates_text_orientation_and_text_combine_upright() {
        for val in ["mixed", "upright", "sideways"] {
            assert!(validate_property_value("text-orientation", val), "{val}");
        }
        assert!(!validate_property_value(
            "text-orientation",
            "sideways-right"
        ));
        assert!(!validate_property_value("text-orientation", "foo"));

        for val in [
            "none",
            "all",
            "digits",
            "digits 2",
            "digits 3",
            "digits 4",
            "digits calc(1 + 1)",
            "digits calc(1 + 1 + 1)",
            "digits calc(2 + 2)",
            "digits calc(24 / 3 / 2)",
        ] {
            assert!(
                validate_property_value("text-combine-upright", val),
                "{val}"
            );
        }
        for val in ["digits 1", "digits 5", "digits 2.0", "digits calc(1px)"] {
            assert!(
                !validate_property_value("text-combine-upright", val),
                "{val}"
            );
        }
    }
}
