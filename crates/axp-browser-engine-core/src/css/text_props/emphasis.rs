//! CSS Text Decoration 3/4 emphasis and extra decoration property helpers.

use super::super::color::parse_color_with_current;
use super::super::types::{Color, ComputedStyle};
use super::super::writing_bidi::WritingMode;
use super::text::format_rgba;

/// Normalize CSS `text-emphasis-style` for computed style serialization given `writing_mode`.
#[must_use]
pub fn normalize_text_emphasis_style(raw: &str, writing_mode: WritingMode) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Some("none".to_owned());
    }
    if trimmed.len() >= 2 {
        let first = trimmed.as_bytes()[0];
        let last = trimmed.as_bytes()[trimmed.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            let inner = &trimmed[1..trimmed.len() - 1];
            let escaped = inner.replace('\\', "\\\\").replace('"', "\\\"");
            return Some(format!("\"{escaped}\""));
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    let (mut fill, mut shape) = (None::<&str>, None::<&str>);
    for tok in lower.split_ascii_whitespace() {
        match tok {
            "filled" | "open" if fill.is_none() => fill = Some(tok),
            "dot" | "circle" | "double-circle" | "triangle" | "sesame" if shape.is_none() => {
                shape = Some(tok);
            }
            _ => return None,
        }
    }
    if fill.is_none() && shape.is_none() {
        return None;
    }
    let default_shape = if writing_mode == WritingMode::HorizontalTb {
        "circle"
    } else {
        "sesame"
    };
    let resolved_shape = shape.unwrap_or(default_shape);
    match fill {
        Some("open") => Some(format!("open {resolved_shape}")),
        _ => Some(resolved_shape.to_owned()),
    }
}

fn normalize_text_emphasis_position(lower: &str) -> Option<String> {
    let toks: Vec<&str> = lower.split_ascii_whitespace().collect();
    match toks.as_slice() {
        [v @ ("over" | "under")] => Some((*v).to_owned()),
        [v @ ("over" | "under"), h @ ("right" | "left")]
        | [h @ ("right" | "left"), v @ ("over" | "under")] => Some(format!("{v} {h}")),
        _ => None,
    }
}

fn apply_text_emphasis_shorthand(style: &mut ComputedStyle, raw_value: &str) {
    let tokens = super::super::flex_grid::split_top_level_whitespace(raw_value.trim());
    if tokens.is_empty() {
        return;
    }
    let mut color_tok: Option<String> = None;
    let mut style_toks: Vec<&str> = Vec::with_capacity(2);
    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if color_tok.is_none()
            && !is_emphasis_style_token(tok, &lower)
            && let Some(c) = parse_color_with_current(&lower, style.color)
        {
            color_tok = if lower == "currentcolor" {
                Some(String::new())
            } else {
                Some(format_rgba_or_rgb(c))
            };
        } else {
            style_toks.push(tok);
        }
    }
    let style_val = if style_toks.is_empty() {
        "none".to_owned()
    } else {
        let Some(norm) = normalize_text_emphasis_style(&style_toks.join(" "), style.writing_mode)
        else {
            return;
        };
        norm
    };
    let map = style.computed_colors.get_or_insert_with(Box::default);
    map.insert("text-emphasis-style".to_owned(), style_val);
    match color_tok {
        Some(c) if !c.is_empty() => {
            map.insert("text-emphasis-color".to_owned(), c);
        }
        _ => {
            map.remove("text-emphasis-color");
        }
    }
}

fn is_emphasis_style_token(raw: &str, lower: &str) -> bool {
    matches!(
        lower,
        "none" | "filled" | "open" | "dot" | "circle" | "double-circle" | "triangle" | "sesame"
    ) || (raw.len() >= 2
        && matches!(
            (raw.as_bytes()[0], raw.as_bytes()[raw.len() - 1]),
            (b'"', b'"') | (b'\'', b'\'')
        ))
}

/// Validate a CSS `text-emphasis-color` declaration value.
pub(in crate::css) fn is_valid_text_emphasis_color(lower: &str) -> bool {
    parse_color_with_current(
        lower,
        Some(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        }),
    )
    .is_some()
}

/// Validate a CSS `text-emphasis` shorthand declaration value.
pub(in crate::css) fn is_valid_text_emphasis_shorthand(raw: &str) -> bool {
    let tokens = super::super::flex_grid::split_top_level_whitespace(raw.trim());
    if tokens.is_empty() {
        return false;
    }
    let dummy = Some(Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    });
    let mut has_color = false;
    let mut style_toks: Vec<&str> = Vec::with_capacity(2);
    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if !has_color
            && !is_emphasis_style_token(tok, &lower)
            && parse_color_with_current(&lower, dummy).is_some()
        {
            has_color = true;
        } else {
            style_toks.push(tok);
        }
    }
    if style_toks.is_empty() {
        return has_color;
    }
    normalize_text_emphasis_style(&style_toks.join(" "), WritingMode::HorizontalTb).is_some()
}

/// Update or clear a computed length-percentage override in `style.computed_colors`.
pub(in crate::css) fn set_computed_decor_length(
    style: &mut ComputedStyle,
    property: &str,
    raw: &str,
    ctx: &super::super::units::LengthContext,
) {
    match super::text::format_computed_length_pct(raw, ctx) {
        Some(s) => {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), s);
        }
        None => {
            if let Some(map) = &mut style.computed_colors {
                map.remove(property);
            }
        }
    }
}

/// Apply extra CSS Text Decoration 3/4 properties into `style.computed_colors`.
pub(in crate::css) fn apply_text_decor_extra(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    if property == "text-emphasis" {
        apply_text_emphasis_shorthand(style, raw_value);
        return true;
    }
    if property == "text-emphasis-color" {
        if v.eq_ignore_ascii_case("currentcolor") {
            if let Some(map) = &mut style.computed_colors {
                map.remove("text-emphasis-color");
            }
        } else if let Some(val) = parse_color_with_current(v, style.color).map(format_rgba_or_rgb) {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), val);
        }
        return true;
    }
    let computed = match property {
        "text-emphasis-style" => normalize_text_emphasis_style(raw_value, style.writing_mode),
        "text-emphasis-position" => normalize_text_emphasis_position(v),
        "text-underline-position" => {
            matches!(v, "auto" | "from-font" | "under" | "left" | "right").then(|| v.to_owned())
        }
        "text-decoration-skip-ink" => matches!(v, "auto" | "none" | "all").then(|| v.to_owned()),
        _ => return false,
    };
    if let Some(val) = computed {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), val);
    }
    true
}

fn format_rgba_or_rgb(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format_rgba(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_emphasis_style_resolves_default_shape_by_writing_mode() {
        assert_eq!(
            normalize_text_emphasis_style("filled", WritingMode::VerticalLr).as_deref(),
            Some("sesame")
        );
        assert_eq!(
            normalize_text_emphasis_style("open", WritingMode::VerticalLr).as_deref(),
            Some("open sesame")
        );
        assert_eq!(
            normalize_text_emphasis_style("filled circle", WritingMode::VerticalLr).as_deref(),
            Some("circle")
        );
        assert_eq!(
            normalize_text_emphasis_style("filled", WritingMode::HorizontalTb).as_deref(),
            Some("circle")
        );
        assert_eq!(
            normalize_text_emphasis_style("open", WritingMode::HorizontalTb).as_deref(),
            Some("open circle")
        );
        assert_eq!(
            normalize_text_emphasis_style("\"*\"", WritingMode::VerticalLr).as_deref(),
            Some("\"*\"")
        );
        assert_eq!(
            normalize_text_emphasis_style("'*'", WritingMode::HorizontalTb).as_deref(),
            Some("\"*\"")
        );
    }

    #[test]
    fn text_emphasis_shorthand_sets_style_and_color() {
        let mut s = ComputedStyle {
            color: Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            }),
            ..ComputedStyle::default()
        };
        apply_text_decor_extra(&mut s, "text-emphasis", "dot red", "dot red");
        let map = s.computed_colors.as_deref().expect("map");
        assert_eq!(
            map.get("text-emphasis-style").map(String::as_str),
            Some("dot")
        );
        assert_eq!(
            map.get("text-emphasis-color").map(String::as_str),
            Some("rgb(255, 0, 0)")
        );

        apply_text_decor_extra(&mut s, "text-emphasis", "'*'", "'*'");
        let map = s.computed_colors.as_deref().expect("map");
        assert_eq!(
            map.get("text-emphasis-style").map(String::as_str),
            Some("\"*\"")
        );
        assert_eq!(map.get("text-emphasis-color"), None);

        apply_text_decor_extra(&mut s, "text-emphasis", "black", "black");
        let map = s.computed_colors.as_deref().expect("map");
        assert_eq!(
            map.get("text-emphasis-style").map(String::as_str),
            Some("none")
        );
        assert_eq!(
            map.get("text-emphasis-color").map(String::as_str),
            Some("rgb(0, 0, 0)")
        );

        apply_text_decor_extra(&mut s, "text-emphasis", "currentColor", "currentcolor");
        let map = s.computed_colors.as_deref().expect("map");
        assert_eq!(
            map.get("text-emphasis-style").map(String::as_str),
            Some("none")
        );
        assert_eq!(map.get("text-emphasis-color"), None);
    }

    #[test]
    fn text_emphasis_position_normalizes_order() {
        assert_eq!(
            normalize_text_emphasis_position("left under").as_deref(),
            Some("under left")
        );
        assert_eq!(
            normalize_text_emphasis_position("over").as_deref(),
            Some("over")
        );
        assert_eq!(normalize_text_emphasis_position("left right"), None);
    }

    #[test]
    fn validates_text_emphasis_shorthand_and_color() {
        for valid in [
            "none",
            "dot",
            "open sesame",
            "'*'",
            "currentColor",
            "black",
            "dot red",
        ] {
            assert!(
                is_valid_text_emphasis_shorthand(valid),
                "must accept: {valid}"
            );
        }
        assert!(!is_valid_text_emphasis_shorthand(""));
        assert!(!is_valid_text_emphasis_shorthand("dot foo"));
        assert!(!is_valid_text_emphasis_shorthand("red blue"));
        assert!(is_valid_text_emphasis_color("rgba(42, 53, 64, 0.75)"));
        assert!(is_valid_text_emphasis_color("currentcolor"));
        assert!(!is_valid_text_emphasis_color("not-a-color"));
    }
}
