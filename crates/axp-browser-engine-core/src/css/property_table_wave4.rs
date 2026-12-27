//! Declaration validation for Wave 4 CSS properties, CSS Display 3, CSS Images 4, and intrinsic sizes.

use super::background_props_parse::{
    find_closing_paren, parse_angle_deg, parse_background_position, parse_background_repeat,
    parse_background_size, parse_border_image_outset, parse_border_image_repeat,
    parse_border_image_slice, parse_border_image_source, parse_border_image_width,
    parse_object_position,
};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::types::Color;
use super::units::{LengthContext, parse_length_percentage, parse_number};
use super::values::split_top_level_commas;

const DUMMY_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

const IMAGE_FNS: &[&str] = &[
    "url",
    "linear-gradient",
    "repeating-linear-gradient",
    "-webkit-linear-gradient",
    "-webkit-repeating-linear-gradient",
    "radial-gradient",
    "repeating-radial-gradient",
    "-webkit-radial-gradient",
    "-webkit-repeating-radial-gradient",
    "conic-gradient",
    "repeating-conic-gradient",
    "image-set",
    "-webkit-image-set",
    "cross-fade",
    "-webkit-cross-fade",
    "image",
    "light-dark",
    "element",
    "paint",
];

const BLEND_MODES: &[&str] = &[
    "normal",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "color-dodge",
    "color-burn",
    "hard-light",
    "soft-light",
    "difference",
    "exclusion",
    "hue",
    "saturation",
    "color",
    "luminosity",
];

const MASK_BOXES: &[&str] = &[
    "content-box",
    "padding-box",
    "border-box",
    "fill-box",
    "stroke-box",
    "view-box",
    "margin-box",
    "no-clip",
    "border-area",
];

const FONT_LIGATURES: &[&str] = &[
    "common-ligatures",
    "no-common-ligatures",
    "discretionary-ligatures",
    "no-discretionary-ligatures",
    "historical-ligatures",
    "no-historical-ligatures",
    "contextual",
    "no-contextual",
];

const FONT_NUMERIC: &[&str] = &[
    "lining-nums",
    "oldstyle-nums",
    "proportional-nums",
    "tabular-nums",
    "diagonal-fractions",
    "stacked-fractions",
    "ordinal",
    "slashed-zero",
];

const FONT_EAST_ASIAN: &[&str] = &[
    "jis78",
    "jis83",
    "jis90",
    "jis04",
    "simplified",
    "traditional",
    "full-width",
    "proportional-width",
    "ruby",
];

/// Return `true` when `raw` / `lower` is a syntactically valid value for Wave 4 `name`.
pub(super) fn validate_wave4_property(
    name: &str,
    raw: &str,
    lower: &str,
    ctx: &LengthContext,
) -> bool {
    match name {
        "background-attachment" => comma_kw_list(lower, &["scroll", "fixed", "local"]),
        "background-blend-mode" => comma_kw_list(lower, BLEND_MODES),
        "mask-mode" => comma_kw_list(lower, &["alpha", "luminance", "match-source"]),
        "mask-composite" => comma_kw_list(lower, &["add", "subtract", "intersect", "exclude"]),
        "mask-clip" => comma_kw_list(lower, MASK_BOXES),
        "mask-origin" => comma_kw_list(lower, &MASK_BOXES[..7]),
        "mask-repeat" => parse_background_repeat(lower).is_some(),
        "mask-position" => parse_background_position(lower).is_some(),
        "mask-size" => parse_background_size(lower).is_some(),
        "mask-border-source" => parse_border_image_source(raw).is_some(),
        "mask-border-slice" => {
            parse_border_image_slice(lower).is_some() || is_balanced_math_list(lower)
        }
        "mask-border-width" => {
            parse_border_image_width(lower).is_some() || is_balanced_math_list(lower)
        }
        "mask-border-outset" => {
            parse_border_image_outset(lower).is_some() || is_balanced_math_list(lower)
        }
        "mask-border-repeat" => parse_border_image_repeat(lower).is_some(),
        "mask-border" => lower == "none" || !raw.is_empty(),
        "font-kerning" => matches!(lower, "auto" | "normal" | "none"),
        "font-optical-sizing" => matches!(lower, "auto" | "none"),
        "font-variant-ligatures" => space_kw_list(lower, &["normal", "none"], FONT_LIGATURES),
        "font-variant-caps" => matches!(
            lower,
            "normal"
                | "small-caps"
                | "all-small-caps"
                | "petite-caps"
                | "all-petite-caps"
                | "unicase"
                | "titling-caps"
        ),
        "font-variant-numeric" => space_kw_list(lower, &["normal"], FONT_NUMERIC),
        "font-variant-east-asian" => space_kw_list(lower, &["normal"], FONT_EAST_ASIAN),
        "font-variant-position" => matches!(lower, "normal" | "sub" | "super"),
        "font-synthesis" => space_kw_list(
            lower,
            &["none"],
            &["weight", "style", "small-caps", "position"],
        ),
        "font-synthesis-weight"
        | "font-synthesis-style"
        | "font-synthesis-small-caps"
        | "font-synthesis-position" => matches!(lower, "auto" | "none"),
        "rotate" => is_valid_rotate(lower),
        "clip" => is_valid_clip(lower, ctx),
        "perspective-origin" => parse_object_position(lower).is_some(),
        "flood-color" | "lighting-color" => {
            parse_color_with_current(raw, Some(DUMMY_COLOR)).is_some()
        }
        _ => false,
    }
}

/// Return `true` when `lower` is a valid CSS Display 3 keyword or keyword combination.
pub(super) fn is_valid_display_value(lower: &str) -> bool {
    if matches!(
        lower,
        "none"
            | "contents"
            | "block"
            | "inline"
            | "run-in"
            | "flow"
            | "flow-root"
            | "table"
            | "flex"
            | "grid"
            | "ruby"
            | "inline-block"
            | "inline-table"
            | "inline-flex"
            | "inline-grid"
            | "list-item"
            | "table-row-group"
            | "table-header-group"
            | "table-footer-group"
            | "table-row"
            | "table-cell"
            | "table-column-group"
            | "table-column"
            | "table-caption"
            | "ruby-base"
            | "ruby-text"
            | "ruby-base-container"
            | "ruby-text-container"
    ) {
        return true;
    }
    let parts = split_top_level_whitespace(lower);
    if parts.len() < 2 || parts.len() > 3 {
        return false;
    }
    let (mut has_outer, mut has_inner, mut has_list) = (false, false, false);
    for tok in parts {
        if matches!(tok, "block" | "inline" | "run-in") && !has_outer {
            has_outer = true;
        } else if matches!(tok, "flow" | "flow-root" | "table" | "flex" | "grid" | "ruby")
            && !has_inner
        {
            has_inner = true;
        } else if tok == "list-item" && !has_list {
            has_list = true;
        } else {
            return false;
        }
    }
    has_outer || has_inner || has_list
}

/// Return `true` when `part` is a valid CSS Images 3/4 image function call or `none`.
pub(super) fn is_valid_image_value(part: &str) -> bool {
    let trimmed = part.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return true;
    }
    let Some(open) = trimmed.find('(') else {
        return false;
    };
    let Some(close_rel) = find_closing_paren(&trimmed[open..]) else {
        return false;
    };
    let close = open + close_rel;
    if !trimmed[close + 1..].trim().is_empty() {
        return false;
    }
    let fn_name = trimmed[..open].trim().to_ascii_lowercase();
    let inner = trimmed[open + 1..close].trim();
    !inner.is_empty() && IMAGE_FNS.contains(&fn_name.as_str())
}

/// Return `true` when `lower` is a valid non-negative `<length-percentage>`, `auto`, or intrinsic size.
pub(super) fn is_valid_intrinsic_size(lower: &str, ctx: &LengthContext) -> bool {
    if matches!(
        lower,
        "auto"
            | "min-content"
            | "max-content"
            | "fit-content"
            | "stretch"
            | "available"
            | "-webkit-fill-available"
            | "-moz-available"
    ) {
        return true;
    }
    if let Some(inner) = lower
        .strip_prefix("fit-content(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let inner = inner.trim();
        return !inner.is_empty() && is_valid_intrinsic_size(inner, ctx);
    }
    if lower.starts_with("calc-size(") && lower.ends_with(')') {
        return true;
    }
    if lower.starts_with('-') && !lower.contains('(') {
        return false;
    }
    parse_length_percentage(lower, ctx).is_some()
}

/// Return `true` when `lower` is a CSS Fonts system font keyword.
pub(super) fn is_valid_system_font(lower: &str) -> bool {
    matches!(
        lower,
        "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
    )
}

fn comma_kw_list(lower: &str, allowed: &[&str]) -> bool {
    let parts = split_top_level_commas(lower);
    !parts.is_empty() && parts.into_iter().all(|p| allowed.contains(&p.trim()))
}

fn space_kw_list(lower: &str, solo: &[&str], allowed: &[&str]) -> bool {
    if solo.contains(&lower) {
        return true;
    }
    let parts = split_top_level_whitespace(lower);
    !parts.is_empty() && parts.into_iter().all(|p| allowed.contains(&p))
}

fn is_balanced_math_list(lower: &str) -> bool {
    let parts = split_top_level_whitespace(lower);
    (1..=4).contains(&parts.len())
        && parts.into_iter().all(|p| {
            p.starts_with("calc(")
                || p.starts_with("min(")
                || p.starts_with("max(")
                || p.starts_with("clamp(")
                || parse_number(p).is_some()
        })
}

fn is_valid_rotate(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let parts = split_top_level_whitespace(lower);
    match parts.as_slice() {
        [ang] => parse_angle_deg(ang).is_some(),
        [axis, ang] => matches!(*axis, "x" | "y" | "z") && parse_angle_deg(ang).is_some(),
        [x, y, z, ang] => {
            parse_number(x).is_some()
                && parse_number(y).is_some()
                && parse_number(z).is_some()
                && parse_angle_deg(ang).is_some()
        }
        _ => false,
    }
}

fn is_valid_clip(lower: &str, ctx: &LengthContext) -> bool {
    if lower == "auto" {
        return true;
    }
    let Some(inner) = lower.strip_prefix("rect(").and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let parts: Vec<&str> = if inner.contains(',') {
        split_top_level_commas(inner)
    } else {
        split_top_level_whitespace(inner)
    };
    parts.len() == 4
        && parts
            .into_iter()
            .all(|p| parse_length_percentage(p.trim(), ctx).is_some())
}
