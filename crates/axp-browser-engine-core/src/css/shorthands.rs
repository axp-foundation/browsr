//! CSS shorthand property expansion into longhands on `ComputedStyle` and `RareStyle`.

use super::color::parse_color_with_current;
use super::flex_grid::{apply_flex_grid_declaration, split_top_level_whitespace};
use super::parser::{parse_length, parse_px};
use super::rare_style::set_rare_value;
use super::types::{ComputedStyle, InheritedFlags};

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
        "border-style" => expand_four_side_rare(style, "border", "style", v),
        "border-color" => {
            expand_four_side_rare(style, "border", "color", v);
            if let Some(first) = split_top_level_whitespace(v).into_iter().next()
                && let Some(c) = parse_color_with_current(first, style.color)
            {
                style.border_color = Some(c);
            }
        }
        "border-width" => {
            expand_four_side_rare(style, "border", "width", v);
            if let Some(first) = split_top_level_whitespace(v).into_iter().next() {
                style.border_width = parse_px(first).max(0.0);
            }
        }
        "border" => apply_border_all(style, v),
        "border-top" => apply_border_side(style, "top", v),
        "border-right" => apply_border_side(style, "right", v),
        "border-bottom" => apply_border_side(style, "bottom", v),
        "border-left" => apply_border_side(style, "left", v),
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
        "outline" => apply_line_shorthand(style, "outline", v),
        "column-rule" => apply_line_shorthand(style, "column-rule", v),
        "text-decoration" => apply_text_decoration_shorthand(style, v),
        "transition" => apply_transition_shorthand(style, v),
        "list-style" => apply_list_style_shorthand(style, v),
        "columns" => apply_columns_shorthand(style, v),
        "font" => apply_font_shorthand(style, flags, v),
        _ => return false,
    }
    true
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
        _ => parse_px(tok).max(0.0),
    }
}

fn apply_border_all(style: &mut ComputedStyle, v: &str) {
    if v == "none" {
        style.border_width = 0.0;
        style.border_color = None;
        for side in ["top", "right", "bottom", "left"] {
            let _ = set_rare_value(
                &mut style.rare,
                &border_prop(side, "style"),
                "none",
                style.color,
            );
            let _ = set_rare_value(
                &mut style.rare,
                &border_prop(side, "width"),
                "0px",
                style.color,
            );
            let _ = set_rare_value(
                &mut style.rare,
                &border_prop(side, "color"),
                "currentcolor",
                style.color,
            );
        }
        return;
    }
    for side in ["top", "right", "bottom", "left"] {
        apply_border_side(style, side, v);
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

fn apply_border_side(style: &mut ComputedStyle, side: &str, v: &str) {
    let w_prop = border_prop(side, "width");
    let s_prop = border_prop(side, "style");
    let c_prop = border_prop(side, "color");
    if v == "none" {
        let _ = set_rare_value(&mut style.rare, &s_prop, "none", style.color);
        let _ = set_rare_value(&mut style.rare, &w_prop, "0px", style.color);
        return;
    }
    let mut set_w = false;
    let mut set_s = false;
    let mut set_c = false;
    for tok in split_top_level_whitespace(v) {
        if is_line_style(tok) {
            let _ = set_rare_value(&mut style.rare, &s_prop, tok, style.color);
            set_s = true;
        } else if tok == "currentcolor" || parse_color_with_current(tok, style.color).is_some() {
            let _ = set_rare_value(&mut style.rare, &c_prop, tok, style.color);
            set_c = true;
        } else if is_length_token(tok) {
            let _ = set_rare_value(&mut style.rare, &w_prop, tok, style.color);
            set_w = true;
        }
    }
    if !set_s {
        let _ = set_rare_value(&mut style.rare, &s_prop, "none", style.color);
    }
    if !set_w {
        let _ = set_rare_value(&mut style.rare, &w_prop, "0px", style.color);
    }
    if !set_c {
        let _ = set_rare_value(&mut style.rare, &c_prop, "currentcolor", style.color);
    }
}

fn border_prop(side: &str, kind: &str) -> String {
    format!("border-{side}-{kind}")
}

fn expand_four_side_rare(style: &mut ComputedStyle, prefix: &str, suffix: &str, v: &str) {
    let parts = split_top_level_whitespace(v);
    let (t, r, b, l) = match parts.as_slice() {
        [a] => (*a, *a, *a, *a),
        [vert, horiz] => (*vert, *horiz, *vert, *horiz),
        [t, horiz, b] => (*t, *horiz, *b, *horiz),
        [t, r, b, l, ..] => (*t, *r, *b, *l),
        [] => return,
    };
    let _ = set_rare_value(
        &mut style.rare,
        &format!("{prefix}-top-{suffix}"),
        t,
        style.color,
    );
    let _ = set_rare_value(
        &mut style.rare,
        &format!("{prefix}-right-{suffix}"),
        r,
        style.color,
    );
    let _ = set_rare_value(
        &mut style.rare,
        &format!("{prefix}-bottom-{suffix}"),
        b,
        style.color,
    );
    let _ = set_rare_value(
        &mut style.rare,
        &format!("{prefix}-left-{suffix}"),
        l,
        style.color,
    );
}

fn apply_overflow_shorthand(style: &mut ComputedStyle, v: &str) {
    let parts = split_top_level_whitespace(v);
    let (ox, oy) = match parts.as_slice() {
        [a] => (*a, *a),
        [x, y, ..] => (*x, *y),
        [] => return,
    };
    style.overflow_hidden = ox == "hidden" || ox == "clip" || oy == "hidden" || oy == "clip";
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
    style.top = parse_length(t);
    style.right = parse_length(r);
    style.bottom = parse_length(b);
    style.left = parse_length(l);
}

fn apply_flex_flow(style: &mut ComputedStyle, v: &str) {
    for tok in split_top_level_whitespace(v) {
        if matches!(tok, "row" | "column" | "row-reverse" | "column-reverse") {
            apply_flex_grid_declaration(style, "flex-direction", tok);
        } else if matches!(tok, "nowrap" | "wrap" | "wrap-reverse") {
            apply_flex_grid_declaration(style, "flex-wrap", tok);
        }
    }
}

fn apply_grid_area(style: &mut ComputedStyle, v: &str) {
    let parts: Vec<&str> = v.split('/').map(str::trim).collect();
    let rs = parts.first().copied().unwrap_or("auto");
    let cs = parts.get(1).copied().unwrap_or("auto");
    let re = parts.get(2).copied().unwrap_or("auto");
    let ce = parts.get(3).copied().unwrap_or("auto");
    apply_flex_grid_declaration(style, "grid-row", &format!("{rs} / {re}"));
    apply_flex_grid_declaration(style, "grid-column", &format!("{cs} / {ce}"));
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
    if first == "align-items" {
        apply_flex_grid_declaration(style, first, a);
    } else {
        let _ = set_rare_value(&mut style.rare, first, a, style.color);
    }
    if second == "justify-content" {
        apply_flex_grid_declaration(style, second, b);
    } else {
        let _ = set_rare_value(&mut style.rare, second, b, style.color);
    }
}

fn apply_line_shorthand(style: &mut ComputedStyle, prefix: &str, v: &str) {
    let s_prop = format!("{prefix}-style");
    let w_prop = format!("{prefix}-width");
    let c_prop = format!("{prefix}-color");
    if v == "none" {
        let _ = set_rare_value(&mut style.rare, &s_prop, "none", style.color);
        let _ = set_rare_value(&mut style.rare, &w_prop, "0px", style.color);
        return;
    }
    for tok in split_top_level_whitespace(v) {
        if is_line_style(tok) {
            let _ = set_rare_value(&mut style.rare, &s_prop, tok, style.color);
        } else if tok == "currentcolor" || parse_color_with_current(tok, style.color).is_some() {
            let _ = set_rare_value(&mut style.rare, &c_prop, tok, style.color);
        } else if is_length_token(tok) {
            let _ = set_rare_value(&mut style.rare, &w_prop, tok, style.color);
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
    if let Some(px) = super::ua_defaults::parse_font_size(size_str, style.font_size) {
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
