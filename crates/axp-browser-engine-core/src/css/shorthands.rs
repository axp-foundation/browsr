//! CSS shorthand property expansion into longhands on `ComputedStyle` and `RareStyle`.

use super::color::parse_color_with_current;
use super::flex_grid::{apply_flex_grid_declaration, split_top_level_whitespace};
use super::rare_style::set_rare_value;
use super::types::{ComputedStyle, InheritedFlags};
use super::units::{LengthContext, parse_length_percentage, parse_px_length};

/// Apply a shorthand declaration that expands into multiple longhands.
///
/// Returns `true` when `property` was handled as a shorthand.
pub(super) fn apply_shorthand_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    v: &str,
) -> bool {
    match property {
        "border-style" | "border-color" | "border-width" => {
            apply_border_axis_shorthand(style, property, v);
        }
        "border" => apply_border_all(style, v),
        "border-top" => apply_border_side(
            style,
            ("border-top-width", "border-top-style", "border-top-color"),
            v,
        ),
        "border-right" => apply_border_side(
            style,
            (
                "border-right-width",
                "border-right-style",
                "border-right-color",
            ),
            v,
        ),
        "border-bottom" => apply_border_side(
            style,
            (
                "border-bottom-width",
                "border-bottom-style",
                "border-bottom-color",
            ),
            v,
        ),
        "border-left" => apply_border_side(
            style,
            (
                "border-left-width",
                "border-left-style",
                "border-left-color",
            ),
            v,
        ),
        "overflow" => apply_overflow_shorthand(style, v),
        "overscroll-behavior" => {
            apply_two_value_rare(style, "overscroll-behavior-x", "overscroll-behavior-y", v)
        }
        "inset" => apply_inset_shorthand(style, v),
        "flex-flow" => apply_flex_flow(style, v),
        "grid-area" => apply_grid_area(style, v),
        "place-items" => apply_two_value_core_rare(style, flags, "align-items", "justify-items", v),
        "place-content" => {
            apply_two_value_core_rare(style, flags, "align-content", "justify-content", v);
        }
        "place-self" => apply_two_value_rare(style, "align-self", "justify-self", v),
        "outline" => apply_line_shorthand(
            style,
            ("outline-style", "outline-width", "outline-color"),
            v,
        ),
        "column-rule" => apply_line_shorthand(
            style,
            (
                "column-rule-style",
                "column-rule-width",
                "column-rule-color",
            ),
            v,
        ),
        "text-decoration" => apply_text_decoration_shorthand(style, v),
        "transition" => apply_transition_shorthand(style, v),
        "list-style" => apply_list_style_shorthand(style, v),
        "columns" => apply_columns_shorthand(style, v),
        "font" => apply_font_shorthand(style, flags, v),
        _ => return false,
    }
    true
}

fn apply_border_axis_shorthand(style: &mut ComputedStyle, property: &str, v: &str) {
    let side_prop = match property {
        "border-style" => "style",
        "border-color" => "color",
        "border-width" => "width",
        _ => return,
    };
    expand_border_four_side(style, side_prop, v);
    let _ = super::border_format::apply_border_property(
        &mut style.border_sides,
        property,
        v,
        style.color,
        &LengthContext::default(),
    );
    match property {
        "border-color" => {
            if let Some(first) = split_top_level_whitespace(v).into_iter().next()
                && let Some(c) = parse_color_with_current(first, style.color)
            {
                style.border_color = Some(c);
            }
        }
        "border-width" => {
            if let Some(first) = split_top_level_whitespace(v).into_iter().next() {
                style.border_width = parse_px_length(first, &LengthContext::default())
                    .unwrap_or(0.0)
                    .max(0.0);
            }
        }
        _ => {}
    }
}

fn is_line_style(tok: &str) -> bool {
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

fn is_length_token(tok: &str) -> bool {
    matches!(tok, "thin" | "medium" | "thick")
        || tok.ends_with("px")
        || tok.ends_with("em")
        || tok.ends_with("rem")
        || tok.ends_with('%')
        || tok == "0"
        || tok.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn parse_line_width_px(tok: &str) -> f32 {
    match tok {
        "thin" => 1.0,
        "medium" => 3.0,
        "thick" => 5.0,
        _ => parse_px_length(tok, &LengthContext::default())
            .unwrap_or(0.0)
            .max(0.0),
    }
}

const BORDER_SIDE_PROPS: [(&str, &str, &str); 4] = [
    ("border-top-width", "border-top-style", "border-top-color"),
    (
        "border-right-width",
        "border-right-style",
        "border-right-color",
    ),
    (
        "border-bottom-width",
        "border-bottom-style",
        "border-bottom-color",
    ),
    (
        "border-left-width",
        "border-left-style",
        "border-left-color",
    ),
];

fn apply_border_all(style: &mut ComputedStyle, v: &str) {
    if v == "none" {
        style.border_width = 0.0;
        style.border_color = None;
        for (w_prop, s_prop, c_prop) in BORDER_SIDE_PROPS {
            let _ = set_rare_value(&mut style.rare, s_prop, "none", style.color);
            let _ = set_rare_value(&mut style.rare, w_prop, "0px", style.color);
            let _ = set_rare_value(&mut style.rare, c_prop, "currentcolor", style.color);
        }
        return;
    }
    for side_props in BORDER_SIDE_PROPS {
        apply_border_side(style, side_props, v);
    }
    for token in split_top_level_whitespace(v) {
        if token == "currentcolor" {
            style.border_color = style.color;
        } else if let Some(color) = parse_color_with_current(token, style.color) {
            style.border_color = Some(color);
        } else if is_length_token(token) && !is_line_style(token) {
            style.border_width = parse_line_width_px(token);
        }
    }
}

fn apply_border_side(
    style: &mut ComputedStyle,
    (w_prop, s_prop, c_prop): (&str, &str, &str),
    v: &str,
) {
    if v == "none" {
        let _ = set_rare_value(&mut style.rare, s_prop, "none", style.color);
        let _ = set_rare_value(&mut style.rare, w_prop, "0px", style.color);
        return;
    }
    let mut set_w = false;
    let mut set_s = false;
    let mut set_c = false;
    for tok in split_top_level_whitespace(v) {
        if is_line_style(tok) {
            let _ = set_rare_value(&mut style.rare, s_prop, tok, style.color);
            set_s = true;
        } else if tok == "currentcolor" || parse_color_with_current(tok, style.color).is_some() {
            let _ = set_rare_value(&mut style.rare, c_prop, tok, style.color);
            set_c = true;
        } else if is_length_token(tok) {
            let _ = set_rare_value(&mut style.rare, w_prop, tok, style.color);
            set_w = true;
        }
    }
    if !set_s {
        let _ = set_rare_value(&mut style.rare, s_prop, "none", style.color);
    }
    if !set_w {
        let _ = set_rare_value(&mut style.rare, w_prop, "0px", style.color);
    }
    if !set_c {
        let _ = set_rare_value(&mut style.rare, c_prop, "currentcolor", style.color);
    }
}

fn expand_border_four_side(style: &mut ComputedStyle, suffix: &str, v: &str) {
    let (p_top, p_right, p_bottom, p_left) = match suffix {
        "style" => (
            "border-top-style",
            "border-right-style",
            "border-bottom-style",
            "border-left-style",
        ),
        "color" => (
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ),
        _ => (
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ),
    };
    let parts = split_top_level_whitespace(v);
    let (t, r, b, l) = match parts.as_slice() {
        [a] => (*a, *a, *a, *a),
        [vert, horiz] => (*vert, *horiz, *vert, *horiz),
        [t, horiz, b] => (*t, *horiz, *b, *horiz),
        [t, r, b, l, ..] => (*t, *r, *b, *l),
        [] => return,
    };
    let _ = set_rare_value(&mut style.rare, p_top, t, style.color);
    let _ = set_rare_value(&mut style.rare, p_right, r, style.color);
    let _ = set_rare_value(&mut style.rare, p_bottom, b, style.color);
    let _ = set_rare_value(&mut style.rare, p_left, l, style.color);
}

fn apply_overflow_shorthand(style: &mut ComputedStyle, v: &str) {
    let parts = split_top_level_whitespace(v);
    let (ox, oy) = match parts.as_slice() {
        [a] => (*a, *a),
        [x, y, ..] => (*x, *y),
        [] => return,
    };
    let parse_ov = |s: &str| match s {
        "hidden" => super::types::Overflow::Hidden,
        "clip" => super::types::Overflow::Clip,
        "scroll" => super::types::Overflow::Scroll,
        "auto" => super::types::Overflow::Auto,
        _ => super::types::Overflow::Visible,
    };
    style.overflow_x = parse_ov(ox);
    style.overflow_y = parse_ov(oy);
    let _ = set_rare_value(&mut style.rare, "overflow-x", ox, style.color);
    let _ = set_rare_value(&mut style.rare, "overflow-y", oy, style.color);
}

fn apply_inset_shorthand(style: &mut ComputedStyle, v: &str) {
    let parts = split_top_level_whitespace(v);
    let (t, r, b, l) = match parts.as_slice() {
        [a] => (*a, *a, *a, *a),
        [vert, horiz] => (*vert, *horiz, *vert, *horiz),
        [t, horiz, b] => (*t, *horiz, *b, *horiz),
        [t, r, b, l, ..] => (*t, *r, *b, *l),
        [] => return,
    };
    let ctx = LengthContext::default();
    style.top = parse_length_percentage(t, &ctx).unwrap_or(super::types::Length::Auto);
    style.right = parse_length_percentage(r, &ctx).unwrap_or(super::types::Length::Auto);
    style.bottom = parse_length_percentage(b, &ctx).unwrap_or(super::types::Length::Auto);
    style.left = parse_length_percentage(l, &ctx).unwrap_or(super::types::Length::Auto);
}

fn apply_flex_flow(style: &mut ComputedStyle, v: &str) {
    let (mut dir, mut wrap) = (None, None);
    for tok in split_top_level_whitespace(v) {
        let slot = if matches!(tok, "row" | "column" | "row-reverse" | "column-reverse") {
            &mut dir
        } else if matches!(tok, "nowrap" | "wrap" | "wrap-reverse") {
            &mut wrap
        } else {
            return;
        };
        if slot.replace(tok).is_some() {
            return;
        }
    }
    if dir.is_none() && wrap.is_none() {
        return;
    }
    let ctx = LengthContext::default();
    apply_flex_grid_declaration(style, "flex-direction", dir.unwrap_or("row"), &ctx);
    apply_flex_grid_declaration(style, "flex-wrap", wrap.unwrap_or("nowrap"), &ctx);
}

fn apply_grid_area(style: &mut ComputedStyle, v: &str) {
    let parts: Vec<&str> = v.split('/').map(str::trim).collect();
    if parts.len() == 1 {
        let name = parts[0];
        if !name.is_empty() && name != "auto" && super::grid_areas::is_css_ident(name) {
            style.grid_area = Some(name.into());
            let _ = set_rare_value(&mut style.rare, "grid-row-start", name, style.color);
            let _ = set_rare_value(&mut style.rare, "grid-column-start", name, style.color);
            let _ = set_rare_value(&mut style.rare, "grid-row-end", name, style.color);
            let _ = set_rare_value(&mut style.rare, "grid-column-end", name, style.color);
            return;
        }
    }
    style.grid_area = None;
    let rs = parts.first().copied().unwrap_or("auto");
    let cs = parts.get(1).copied().unwrap_or("auto");
    let re = parts.get(2).copied().unwrap_or("auto");
    let ce = parts.get(3).copied().unwrap_or("auto");
    let ctx = LengthContext::default();
    apply_flex_grid_declaration(style, "grid-row", &format!("{rs} / {re}"), &ctx);
    apply_flex_grid_declaration(style, "grid-column", &format!("{cs} / {ce}"), &ctx);
    let _ = set_rare_value(&mut style.rare, "grid-row-start", rs, style.color);
    let _ = set_rare_value(&mut style.rare, "grid-column-start", cs, style.color);
    let _ = set_rare_value(&mut style.rare, "grid-row-end", re, style.color);
    let _ = set_rare_value(&mut style.rare, "grid-column-end", ce, style.color);
}

fn apply_two_value_rare(style: &mut ComputedStyle, first: &str, second: &str, v: &str) {
    let parts = split_top_level_whitespace(v);
    let (a, b) = match parts.as_slice() {
        [x] => (*x, *x),
        [x, y, ..] => (*x, *y),
        [] => return,
    };
    let _ = set_rare_value(&mut style.rare, first, a, style.color);
    let _ = set_rare_value(&mut style.rare, second, b, style.color);
}

fn apply_two_value_core_rare(
    style: &mut ComputedStyle,
    _flags: &mut InheritedFlags,
    first: &str,
    second: &str,
    v: &str,
) {
    let parts = split_top_level_whitespace(v);
    let (a, b) = match parts.as_slice() {
        [x] => (*x, *x),
        [x, y, ..] => (*x, *y),
        [] => return,
    };
    let ctx = LengthContext::default();
    if first == "align-items" {
        apply_flex_grid_declaration(style, first, a, &ctx);
    } else {
        let _ = set_rare_value(&mut style.rare, first, a, style.color);
    }
    if second == "justify-content" {
        apply_flex_grid_declaration(style, second, b, &ctx);
    } else {
        let _ = set_rare_value(&mut style.rare, second, b, style.color);
    }
}

fn apply_line_shorthand(
    style: &mut ComputedStyle,
    (s_prop, w_prop, c_prop): (&str, &str, &str),
    v: &str,
) {
    if v == "none" {
        let _ = set_rare_value(&mut style.rare, s_prop, "none", style.color);
        let _ = set_rare_value(&mut style.rare, w_prop, "0px", style.color);
        return;
    }
    for tok in split_top_level_whitespace(v) {
        if is_line_style(tok) {
            let _ = set_rare_value(&mut style.rare, s_prop, tok, style.color);
        } else if tok == "currentcolor" || parse_color_with_current(tok, style.color).is_some() {
            let _ = set_rare_value(&mut style.rare, c_prop, tok, style.color);
        } else if is_length_token(tok) {
            let _ = set_rare_value(&mut style.rare, w_prop, tok, style.color);
        }
    }
}

fn apply_text_decoration_shorthand(style: &mut ComputedStyle, v: &str) {
    let mut lines: Vec<&str> = Vec::new();
    for tok in split_top_level_whitespace(v) {
        if matches!(
            tok,
            "none" | "underline" | "overline" | "line-through" | "blink"
        ) {
            lines.push(tok);
        } else if matches!(tok, "solid" | "double" | "dotted" | "dashed" | "wavy") {
            let _ = set_rare_value(&mut style.rare, "text-decoration-style", tok, style.color);
        } else if tok == "currentcolor" || parse_color_with_current(tok, style.color).is_some() {
            let _ = set_rare_value(&mut style.rare, "text-decoration-color", tok, style.color);
        } else if tok == "auto" || tok == "from-font" || is_length_token(tok) {
            let _ = set_rare_value(
                &mut style.rare,
                "text-decoration-thickness",
                tok,
                style.color,
            );
        }
    }
    if !lines.is_empty() {
        let _ = set_rare_value(
            &mut style.rare,
            "text-decoration-line",
            &lines.join(" "),
            style.color,
        );
    }
}

fn apply_transition_shorthand(style: &mut ComputedStyle, v: &str) {
    let first = v.split(',').next().unwrap_or(v).trim();
    let mut seen_duration = false;
    for tok in split_top_level_whitespace(first) {
        if tok.ends_with("ms") || tok.ends_with('s') {
            if !seen_duration {
                let _ = set_rare_value(&mut style.rare, "transition-duration", tok, style.color);
                seen_duration = true;
            } else {
                let _ = set_rare_value(&mut style.rare, "transition-delay", tok, style.color);
            }
        } else if matches!(
            tok,
            "ease" | "ease-in" | "ease-out" | "ease-in-out" | "linear" | "step-start" | "step-end"
        ) || tok.starts_with("cubic-bezier(")
            || tok.starts_with("steps(")
        {
            let _ = set_rare_value(
                &mut style.rare,
                "transition-timing-function",
                tok,
                style.color,
            );
        } else {
            let _ = set_rare_value(&mut style.rare, "transition-property", tok, style.color);
        }
    }
}

fn apply_list_style_shorthand(style: &mut ComputedStyle, v: &str) {
    for tok in split_top_level_whitespace(v) {
        if matches!(tok, "inside" | "outside") {
            let _ = set_rare_value(&mut style.rare, "list-style-position", tok, style.color);
        } else if tok.starts_with("url(") || tok.starts_with("linear-gradient(") {
            let _ = set_rare_value(&mut style.rare, "list-style-image", tok, style.color);
        } else {
            let _ = set_rare_value(&mut style.rare, "list-style-type", tok, style.color);
        }
    }
}

fn apply_columns_shorthand(style: &mut ComputedStyle, v: &str) {
    for tok in split_top_level_whitespace(v) {
        if tok == "auto" {
            continue;
        }
        if tok.chars().all(|c| c.is_ascii_digit()) {
            let _ = set_rare_value(&mut style.rare, "column-count", tok, style.color);
        } else if is_length_token(tok) {
            let _ = set_rare_value(&mut style.rare, "column-width", tok, style.color);
        }
    }
}

fn apply_font_shorthand(style: &mut ComputedStyle, flags: &mut InheritedFlags, v: &str) {
    let tokens = split_top_level_whitespace(v);
    let mut size_idx = None;
    for (idx, tok) in tokens.iter().enumerate() {
        let size_part = tok.split('/').next().unwrap_or(tok);
        if size_part.ends_with("px")
            || size_part.ends_with("em")
            || size_part.ends_with("rem")
            || size_part.ends_with('%')
            || size_part.ends_with("pt")
        {
            size_idx = Some(idx);
            break;
        }
    }
    let Some(idx) = size_idx else {
        return;
    };
    for tok in &tokens[..idx] {
        if matches!(*tok, "italic" | "oblique") {
            style.font_italic = true;
        } else if *tok == "bold" {
            style.font_weight = 700;
        } else if let Ok(w) = tok.parse::<u16>()
            && (100..=900).contains(&w)
        {
            style.font_weight = w;
        }
    }
    let size_tok = tokens[idx];
    let (size_str, lh_str) = match size_tok.split_once('/') {
        Some((s, lh)) => (s, Some(lh)),
        None => (size_tok, None),
    };
    if let Some(px) = super::ua_defaults::parse_font_size(size_str, &flags.lengths) {
        style.font_size = px;
        flags.font_size_set = true;
    }
    if let Some(lh) = lh_str {
        let _ = set_rare_value(&mut style.rare, "line-height", lh, style.color);
    }
    if idx + 1 < tokens.len() {
        let fam = tokens[idx + 1..].join(" ");
        if let Some(parsed) = super::presentation::parse_font_family_list(&fam) {
            style.font_family = Some(parsed);
        }
    }
}

/// Validate CSS `flex` shorthand syntax (`none | [ <flex-grow> <flex-shrink>? || <flex-basis> ]`).
pub(super) fn is_valid_flex_shorthand(lower: &str, ctx: &LengthContext) -> bool {
    if matches!(lower, "none" | "auto" | "initial") {
        return true;
    }
    let parts = super::flex_grid::split_top_level_whitespace(lower);
    let is_factor = |t: &str| super::units::parse_number(t).is_some_and(|n| n >= 0.0);
    let is_basis = |t: &str| {
        matches!(t, "auto" | "content") || super::units::parse_length_percentage(t, ctx).is_some()
    };
    match parts.as_slice() {
        [s] => is_factor(s) || is_basis(s),
        [a, b] => (is_factor(a) && (is_factor(b) || is_basis(b))) || (is_basis(a) && is_factor(b)),
        [a, b, c] => {
            is_factor(b) && ((is_factor(a) && is_basis(c)) || (is_basis(a) && is_factor(c)))
        }
        _ => false,
    }
}
