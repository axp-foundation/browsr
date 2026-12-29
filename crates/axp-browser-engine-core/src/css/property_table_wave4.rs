//! Declaration validation for Wave 4 CSS properties, CSS Display 3, CSS Images 4, and intrinsic sizes.

use super::background_props_parse::{
    find_closing_paren, parse_angle_deg, parse_background_position, parse_background_repeat,
    parse_background_size, parse_border_image_outset, parse_border_image_repeat,
    parse_border_image_slice, parse_border_image_source, parse_border_image_width,
    parse_object_position,
};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::property_table_wave5::is_valid_rotate;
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
        "font-variant-ligatures" => {
            super::property_table_wave5::is_valid_font_variant_ligatures(lower)
        }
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
        "scale" => super::values::canonicalize_scale(lower).is_some(),
        "translate" => super::transform_translate::is_valid_translate(lower, ctx),
        "clip" => super::property_table_wave5::is_valid_clip(lower, ctx),
        "perspective-origin" => parse_object_position(lower).is_some(),
        "flood-color" | "lighting-color" => {
            parse_color_with_current(raw, Some(DUMMY_COLOR)).is_some()
        }
        "accent-color" | "caret-color" => {
            lower == "auto" || parse_color_with_current(raw, Some(DUMMY_COLOR)).is_some()
        }
        "initial-letters-wrap" => {
            matches!(lower, "none" | "first" | "all" | "grid")
                || parse_length_percentage(lower, ctx).is_some()
        }
        _ => validate_wave5_property(name, raw, lower, ctx),
    }
}

fn validate_wave5_property(name: &str, raw: &str, lower: &str, ctx: &LengthContext) -> bool {
    match name {
        "animation-composition" => comma_kw_list(lower, &["replace", "add", "accumulate"]),
        "animation-range" | "animation-range-start" | "animation-range-end" => {
            is_valid_animation_range(lower, ctx)
        }
        "animation-timeline" => is_valid_animation_timeline(lower),
        "appearance" => matches!(
            lower,
            "none"
                | "auto"
                | "textfield"
                | "menulist-button"
                | "searchfield"
                | "textarea"
                | "push-button"
                | "slider-horizontal"
                | "checkbox"
                | "radio"
                | "square-button"
                | "menulist"
                | "listbox"
                | "meter"
                | "progress-bar"
                | "button"
                | "base-select"
        ),
        "color-scheme" => space_kw_list(lower, &["normal"], &["light", "dark", "only"]),
        "content-visibility" => matches!(lower, "visible" | "auto" | "hidden"),
        "hyphens" => matches!(lower, "none" | "manual" | "auto"),
        "image-rendering" => matches!(
            lower,
            "auto" | "smooth" | "high-quality" | "crisp-edges" | "pixelated"
        ),
        "line-break" => matches!(lower, "auto" | "loose" | "normal" | "strict" | "anywhere"),
        "offset" => lower == "none" || !raw.is_empty(),
        "offset-anchor" => lower == "auto" || parse_object_position(lower).is_some(),
        "offset-distance" => parse_length_percentage(lower, ctx).is_some(),
        "offset-path" => is_valid_offset_path(lower),
        "offset-position" => {
            matches!(lower, "normal" | "auto") || parse_object_position(lower).is_some()
        }
        "offset-rotate" => is_valid_offset_rotate(lower),
        "orphans" | "widows" => lower.parse::<u32>().is_ok_and(|n| n >= 1),
        "overlay" => matches!(lower, "none" | "auto"),
        "overflow-anchor" => matches!(lower, "auto" | "none"),
        "overflow-wrap" => matches!(lower, "normal" | "break-word" | "anywhere"),
        "resize" => matches!(
            lower,
            "none" | "both" | "horizontal" | "vertical" | "block" | "inline"
        ),
        "scroll-margin" => length_count(lower, 1, 4, ctx),
        "scroll-margin-block" | "scroll-margin-inline" => length_count(lower, 1, 2, ctx),
        "scroll-margin-block-end"
        | "scroll-margin-block-start"
        | "scroll-margin-bottom"
        | "scroll-margin-inline-end"
        | "scroll-margin-inline-start"
        | "scroll-margin-left"
        | "scroll-margin-right"
        | "scroll-margin-top" => parse_length_percentage(lower, ctx).is_some(),
        "scroll-padding" => auto_or_non_neg_len_count(lower, 1, 4, ctx),
        "scroll-padding-block" | "scroll-padding-inline" => {
            auto_or_non_neg_len_count(lower, 1, 2, ctx)
        }
        "scroll-padding-block-end"
        | "scroll-padding-block-start"
        | "scroll-padding-bottom"
        | "scroll-padding-inline-end"
        | "scroll-padding-inline-start"
        | "scroll-padding-left"
        | "scroll-padding-right"
        | "scroll-padding-top" => auto_or_non_neg_len_count(lower, 1, 1, ctx),
        "scroll-snap-align" => space_kw_count(lower, 1, 2, &["none", "start", "end", "center"]),
        "scroll-snap-stop" => matches!(lower, "normal" | "always"),
        "scroll-snap-type" => is_valid_scroll_snap_type(lower),
        "tab-size" => {
            parse_number(lower).is_some_and(|n| n >= 0.0)
                || (!lower.starts_with('-') && parse_length_percentage(lower, ctx).is_some())
        }
        "text-align-last" => matches!(
            lower,
            "auto" | "start" | "end" | "left" | "right" | "center" | "justify" | "match-parent"
        ),
        "text-rendering" => matches!(
            lower,
            "auto" | "optimizespeed" | "optimizelegibility" | "geometricprecision"
        ),
        "text-underline-position" => {
            space_kw_list(lower, &["auto"], &["from-font", "under", "left", "right"])
        }
        "touch-action" => is_valid_touch_action(lower),
        "user-select" => matches!(lower, "auto" | "text" | "none" | "contain" | "all"),
        "will-change" => is_valid_will_change(lower),
        "word-break" => matches!(
            lower,
            "normal" | "break-all" | "keep-all" | "break-word" | "auto-phrase"
        ),
        "zoom" => parse_number(lower.strip_suffix('%').unwrap_or(lower)).is_some_and(|n| n >= 0.0),
        _ => validate_wave6_property(name, raw, lower),
    }
}

fn validate_wave6_property(name: &str, raw: &str, lower: &str) -> bool {
    const BASE_COMMON: &[&str] = &[
        "auto",
        "text-bottom",
        "alphabetic",
        "ideographic",
        "middle",
        "central",
        "mathematical",
        "hanging",
        "text-top",
    ];
    match name {
        "alignment-baseline" => {
            BASE_COMMON.contains(&lower)
                || matches!(
                    lower,
                    "baseline"
                        | "before-edge"
                        | "text-before-edge"
                        | "after-edge"
                        | "text-after-edge"
                )
        }
        "dominant-baseline" => {
            BASE_COMMON.contains(&lower)
                || matches!(lower, "use-script" | "no-change" | "reset-size")
        }
        "baseline-source" => matches!(lower, "auto" | "first" | "last"),
        "color-interpolation-filters" => matches!(lower, "auto" | "srgb" | "linearrgb"),
        "image-orientation" => match split_top_level_whitespace(lower).as_slice() {
            ["from-image" | "none" | "flip"] => true,
            [ang] | ["flip", ang] | [ang, "flip"] => parse_angle_deg(ang).is_some(),
            _ => false,
        },
        "hyphenate-character" => lower == "auto" || is_css_string(raw),
        "hyphenate-limit-chars" => {
            let t = split_top_level_whitespace(lower);
            (1..=3).contains(&t.len())
                && t.into_iter()
                    .all(|s| s == "auto" || s.parse::<u32>().is_ok_and(|n| n >= 1))
        }
        "hyphenate-limit-lines" => {
            lower == "no-limit" || lower.parse::<u32>().is_ok_and(|n| n >= 1)
        }
        "hanging-punctuation" => is_valid_hanging_punctuation(lower),
        "initial-letter" | "initial-letters" => is_valid_initial_letter(lower),
        "initial-letters-align" => matches!(
            split_top_level_whitespace(lower).as_slice(),
            ["auto" | "border-box" | "alphabetic" | "ideographic" | "hanging" | "leading"]
                | [
                    "border-box",
                    "alphabetic" | "ideographic" | "hanging" | "leading"
                ]
                | [
                    "alphabetic" | "ideographic" | "hanging" | "leading",
                    "border-box"
                ]
        ),
        "initial-sizing" => matches!(lower, "normal" | "drop" | "raise"),
        "interactivity" => matches!(lower, "auto" | "inert"),
        "margin-trim" => is_valid_margin_trim(lower),
        "reading-order" => lower.parse::<i32>().is_ok() || lower.starts_with("calc("),
        "text-box-trim" => matches!(lower, "none" | "trim-start" | "trim-end" | "trim-both"),
        "text-box-edge" => is_valid_text_box_edge(lower),
        "text-box" => is_valid_text_box(lower),
        "text-decoration-skip-ink" => matches!(lower, "auto" | "none" | "all"),
        "text-decoration-skip-spaces" => matches!(
            lower,
            "none" | "all" | "start" | "end" | "start end" | "end start"
        ),
        "text-emphasis" => super::text_props::is_valid_text_emphasis_shorthand(raw),
        "text-emphasis-color" => super::text_props::is_valid_text_emphasis_color(lower),
        "text-emphasis-position" => matches!(
            split_top_level_whitespace(lower).as_slice(),
            ["over" | "under"]
                | ["over" | "under", "right" | "left"]
                | ["right" | "left", "over" | "under"]
        ),
        "text-emphasis-style" => is_valid_text_emphasis_style(raw, lower),
        "font-palette" => {
            matches!(lower, "normal" | "light" | "dark")
                || lower.starts_with("--")
                || super::property_table_wave5::canonicalize_palette_mix(raw).is_some()
                || super::calc_size::resolve_css_ident_fn(
                    raw,
                    &super::units::LengthContext::default(),
                )
                .is_some()
        }
        "view-transition-name" => {
            matches!(lower, "none" | "auto")
                || (lower.starts_with("ident(") && lower.ends_with(')'))
                || is_ident_like(raw)
        }
        _ => super::property_table_wave5::validate_wave7_property(name, lower),
    }
}

fn is_css_string(raw: &str) -> bool {
    let t = raw.trim();
    t.len() >= 2
        && matches!(
            (t.as_bytes()[0], t.as_bytes()[t.len() - 1]),
            (b'"', b'"') | (b'\'', b'\'')
        )
}

fn is_valid_hanging_punctuation(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let toks = split_top_level_whitespace(lower);
    let (mut first, mut end, mut last) = (false, false, false);
    !toks.is_empty()
        && toks.len() <= 3
        && toks.into_iter().all(|t| match t {
            "first" if !first => {
                first = true;
                true
            }
            "force-end" | "allow-end" if !end => {
                end = true;
                true
            }
            "last" if !last => {
                last = true;
                true
            }
            _ => false,
        })
}

fn is_valid_initial_letter(lower: &str) -> bool {
    if lower == "normal" {
        return true;
    }
    let is_sz = |t: &str| parse_number(t).is_some_and(|n| n >= 1.0);
    let is_sink = |t: &str| {
        matches!(t, "drop" | "raise")
            || t.parse::<u32>().is_ok_and(|n| n >= 1)
            || t.starts_with("calc(")
    };
    match split_top_level_whitespace(lower).as_slice() {
        [sz] => is_sz(sz),
        [a, b] => (is_sz(a) && is_sink(b)) || (matches!(*a, "drop" | "raise") && is_sz(b)),
        _ => false,
    }
}

fn is_valid_margin_trim(lower: &str) -> bool {
    if matches!(lower, "none" | "block") {
        return true;
    }
    let mut seen = [false; 2];
    let toks = split_top_level_whitespace(lower);
    !toks.is_empty()
        && toks.into_iter().all(|t| {
            let idx = match t {
                "block-start" => 0,
                "block-end" => 1,
                _ => return false,
            };
            !std::mem::replace(&mut seen[idx], true)
        })
}

fn is_valid_text_box_edge(lower: &str) -> bool {
    if lower == "auto" {
        return true;
    }
    let over = |t: &str| matches!(t, "text" | "cap" | "ex" | "ideographic" | "ideographic-ink");
    let under = |t: &str| matches!(t, "text" | "alphabetic" | "ideographic" | "ideographic-ink");
    match split_top_level_whitespace(lower).as_slice() {
        [a] => over(a),
        [a, b] => over(a) && under(b),
        _ => false,
    }
}

fn is_valid_text_box(lower: &str) -> bool {
    if lower == "normal" {
        return true;
    }
    let toks = split_top_level_whitespace(lower);
    let is_trim = |t: &str| matches!(t, "none" | "trim-start" | "trim-end" | "trim-both");
    let edge = |s: &[&str]| is_valid_text_box_edge(&s.join(" "));
    match toks.as_slice() {
        [only] => is_trim(only) || edge(&toks),
        [first, rest @ ..] if toks.len() <= 3 && is_trim(first) => edge(rest),
        [rest @ .., last] if toks.len() <= 3 && is_trim(last) => edge(rest),
        _ if toks.len() <= 3 => edge(&toks),
        _ => false,
    }
}

fn is_valid_text_emphasis_style(raw: &str, lower: &str) -> bool {
    if lower == "none" || is_css_string(raw) {
        return true;
    }
    let fill = |t: &str| matches!(t, "filled" | "open");
    let shape = |t: &str| {
        matches!(
            t,
            "dot" | "circle" | "double-circle" | "triangle" | "sesame"
        )
    };
    match split_top_level_whitespace(lower).as_slice() {
        [t] => fill(t) || shape(t),
        [a, b] => (fill(a) && shape(b)) || (shape(a) && fill(b)),
        _ => false,
    }
}

fn is_valid_animation_range(lower: &str, ctx: &LengthContext) -> bool {
    split_top_level_commas(lower).into_iter().all(|part| {
        let toks = split_top_level_whitespace(part.trim());
        !toks.is_empty()
            && toks.len() <= 4
            && toks.into_iter().all(|t| {
                matches!(
                    t,
                    "normal"
                        | "cover"
                        | "contain"
                        | "entry"
                        | "exit"
                        | "entry-crossing"
                        | "exit-crossing"
                ) || parse_length_percentage(t, ctx).is_some()
            })
    })
}

fn is_valid_animation_timeline(lower: &str) -> bool {
    split_top_level_commas(lower).into_iter().all(|part| {
        let t = part.trim();
        matches!(t, "auto" | "none")
            || t.starts_with("scroll(")
            || t.starts_with("view(")
            || t.starts_with("--")
            || is_ident_like(t)
    })
}

fn is_valid_offset_path(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let toks = split_top_level_whitespace(lower);
    !toks.is_empty()
        && toks.into_iter().all(|t| {
            matches!(
                t,
                "border-box"
                    | "padding-box"
                    | "content-box"
                    | "margin-box"
                    | "fill-box"
                    | "stroke-box"
                    | "view-box"
            ) || t.contains('(') && t.ends_with(')')
        })
}

fn is_valid_offset_rotate(lower: &str) -> bool {
    let toks = split_top_level_whitespace(lower);
    match toks.as_slice() {
        ["auto" | "reverse"] => true,
        [ang] => parse_angle_deg(ang).is_some(),
        ["auto" | "reverse", ang] | [ang, "auto" | "reverse"] => parse_angle_deg(ang).is_some(),
        _ => false,
    }
}

fn length_count(lower: &str, min: usize, max: usize, ctx: &LengthContext) -> bool {
    let toks = split_top_level_whitespace(lower);
    (min..=max).contains(&toks.len())
        && toks
            .into_iter()
            .all(|t| parse_length_percentage(t, ctx).is_some())
}

fn auto_or_non_neg_len_count(lower: &str, min: usize, max: usize, ctx: &LengthContext) -> bool {
    let toks = split_top_level_whitespace(lower);
    (min..=max).contains(&toks.len())
        && toks.into_iter().all(|t| {
            t == "auto" || (!t.starts_with('-') && parse_length_percentage(t, ctx).is_some())
        })
}

fn space_kw_count(lower: &str, min: usize, max: usize, allowed: &[&str]) -> bool {
    let toks = split_top_level_whitespace(lower);
    (min..=max).contains(&toks.len()) && toks.into_iter().all(|t| allowed.contains(&t))
}

fn is_valid_scroll_snap_type(lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let toks = split_top_level_whitespace(lower);
    match toks.as_slice() {
        [axis] => matches!(*axis, "x" | "y" | "block" | "inline" | "both"),
        [axis, strict] => {
            matches!(*axis, "x" | "y" | "block" | "inline" | "both")
                && matches!(*strict, "mandatory" | "proximity")
        }
        _ => false,
    }
}

fn is_valid_touch_action(lower: &str) -> bool {
    if matches!(lower, "auto" | "none" | "manipulation") {
        return true;
    }
    let toks = split_top_level_whitespace(lower);
    !toks.is_empty()
        && toks.into_iter().all(|t| {
            matches!(
                t,
                "pan-x" | "pan-left" | "pan-right" | "pan-y" | "pan-up" | "pan-down" | "pinch-zoom"
            )
        })
}

fn is_valid_will_change(lower: &str) -> bool {
    if lower == "auto" {
        return true;
    }
    split_top_level_commas(lower).into_iter().all(|part| {
        let t = part.trim();
        !matches!(t, "none" | "all" | "auto" | "default") && is_ident_like(t)
    })
}

fn is_ident_like(tok: &str) -> bool {
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '-')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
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
            | "grid-lanes"
            | "inline-grid-lanes"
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
        } else if matches!(
            tok,
            "flow" | "flow-root" | "table" | "flex" | "grid" | "grid-lanes" | "ruby"
        ) && !has_inner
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
    if fn_name == "light-dark" {
        let parts = split_top_level_commas(inner);
        return parts.len() == 2
            && parts.iter().all(|p| {
                let p = p.trim();
                !p.is_empty() && is_valid_image_value(p)
            });
    }
    if matches!(fn_name.as_str(), "image-set" | "-webkit-image-set") {
        return super::image_set::canonicalize_image_set(trimmed, true).is_some();
    }
    if matches!(
        fn_name.as_str(),
        "linear-gradient"
            | "repeating-linear-gradient"
            | "radial-gradient"
            | "repeating-radial-gradient"
            | "conic-gradient"
            | "repeating-conic-gradient"
    ) {
        return super::gradient_canon::canonicalize_gradient(trimmed).is_some();
    }
    if matches!(fn_name.as_str(), "cross-fade" | "-webkit-cross-fade") {
        return super::filter_canon::is_valid_cross_fade(inner, is_valid_image_value);
    }
    if fn_name == "image" {
        return super::image_set::is_valid_css_image_fn(inner);
    }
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
        || super::units::is_valid_calc_length_percentage(lower, ctx)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_fade_rejects_invalid_filter_arguments() {
        assert!(!is_valid_image_value(
            "cross-fade(filter(url(\"a.png\")), url(\"b.png\"))"
        ));
        assert!(!is_valid_image_value(
            "cross-fade(filter(none, blur(3px)), url(\"b.png\"))"
        ));
        assert!(!is_valid_image_value("cross-fade(none, url(\"b.png\"))"));
        assert!(is_valid_image_value(
            "cross-fade(url(\"a.png\"), url(\"b.png\"))"
        ));
        assert!(is_valid_image_value(
            "cross-fade(url(\"a.png\") 30%, url(\"b.png\"))"
        ));
        assert!(is_valid_image_value(
            "cross-fade(url(\"a.png\"), url(\"b.png\"), 50%)"
        ));
    }

    #[test]
    fn image_fn_validates_color_and_rejects_invalid_args() {
        assert!(!is_valid_image_value("image()"));
        assert!(!is_valid_image_value("image(none)"));
        assert!(!is_valid_image_value("image(red, blue)"));
        assert!(!is_valid_image_value("image(notacolor)"));
        assert!(is_valid_image_value("image(red)"));
        assert!(is_valid_image_value("image(rgba(0, 128, 255, 0.5))"));
        assert!(is_valid_image_value("image(transparent)"));
    }
}
