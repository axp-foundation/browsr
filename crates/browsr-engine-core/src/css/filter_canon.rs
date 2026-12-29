//! Canonicalization and math-function validation for CSS `filter` / `backdrop-filter` values.

use super::background_props_parse::{find_closing_paren, parse_css_color};
use super::flex_grid::split_top_level_whitespace;
use super::types::Color;

/// Return `true` when `inner` contains a CSS math function (`calc`, `sign`, `abs`, `min`, `max`, `clamp`).
fn contains_math_fn(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("calc(")
        || l.contains("sign(")
        || l.contains("abs(")
        || l.contains("min(")
        || l.contains("max(")
        || l.contains("clamp(")
}

/// Validate and canonicalize a CSS `filter` or `backdrop-filter` value for inline style serialization.
#[must_use]
pub(crate) fn canonicalize_filter_value(value: &str) -> Option<String> {
    let mut rest = value.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Some("none".to_owned());
    }
    if rest.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let tail = rest.get(open..)?;
        // Per CSS Syntax Level 3, EOF auto-closes an open function block.
        let close = find_closing_paren(tail).map_or(rest.len(), |c| open + c);
        let raw_name = rest.get(..open)?;
        if raw_name.is_empty() || raw_name.chars().any(char::is_whitespace) {
            return None;
        }
        let name = raw_name.to_ascii_lowercase();
        let inner = rest.get(open + 1..close)?.trim();
        out.push(canon_single_filter(&name, inner)?);
        rest = rest.get(close + 1..).unwrap_or("").trim_start();
    }
    Some(out.join(" "))
}

fn canon_single_filter(name: &str, inner: &str) -> Option<String> {
    match name {
        "blur" => {
            if inner.is_empty() {
                return Some("blur()".to_owned());
            }
            if contains_math_fn(inner) {
                return Some(format!("blur({inner})"));
            }
            if inner == "0" {
                return Some("blur(0px)".to_owned());
            }
            let v = canon_non_neg_length(inner)?;
            Some(format!("blur({v})"))
        }
        "hue-rotate" => {
            if inner.is_empty() {
                return Some("hue-rotate()".to_owned());
            }
            if contains_math_fn(inner) {
                return Some(format!("hue-rotate({inner})"));
            }
            if inner == "0" {
                return Some("hue-rotate(0deg)".to_owned());
            }
            let v = canon_angle(inner)?;
            Some(format!("hue-rotate({v})"))
        }
        "brightness" | "contrast" | "saturate" => {
            if inner.is_empty() {
                return Some(format!("{name}()"));
            }
            if contains_math_fn(inner) {
                return Some(format!("{name}({inner})"));
            }
            let v = canon_num_or_pct(inner, false, false)?;
            Some(format!("{name}({v})"))
        }
        "grayscale" | "invert" | "opacity" | "sepia" => {
            if inner.is_empty() {
                return Some(format!("{name}()"));
            }
            if contains_math_fn(inner) {
                return Some(format!("{name}({inner})"));
            }
            let v = canon_num_or_pct(inner, false, true)?;
            Some(format!("{name}({v})"))
        }
        "drop-shadow" => canon_drop_shadow(inner),
        "url" => {
            let unquoted = if let Some(s) = inner.strip_prefix('"') {
                s.strip_suffix('"')
            } else if let Some(s) = inner.strip_prefix('\'') {
                s.strip_suffix('\'')
            } else if inner
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')'))
            {
                None
            } else {
                Some(inner)
            }?
            .trim();
            if unquoted.is_empty() {
                return None;
            }
            Some(format!("url(\"{unquoted}\")"))
        }
        _ => None,
    }
}

fn canon_non_neg_length(tok: &str) -> Option<String> {
    let l = tok.trim().to_ascii_lowercase();
    for unit in [
        "px", "em", "rem", "vw", "vh", "vmin", "vmax", "pt", "pc", "cm", "mm", "in", "ch", "ex",
    ] {
        if let Some(num) = l.strip_suffix(unit) {
            let n = num.trim().parse::<f64>().ok()?;
            if !n.is_finite() || n < 0.0 {
                return None;
            }
            return Some(format!("{}{unit}", fmt_f64(n)));
        }
    }
    None
}

fn canon_angle(tok: &str) -> Option<String> {
    let l = tok.trim().to_ascii_lowercase();
    for unit in ["deg", "grad", "rad", "turn"] {
        if let Some(num) = l.strip_suffix(unit) {
            let n = num.trim().parse::<f64>().ok()?;
            if !n.is_finite() {
                return None;
            }
            return Some(format!("{}{unit}", fmt_f64(n)));
        }
    }
    None
}

fn canon_num_or_pct(tok: &str, allow_neg: bool, clamp_one: bool) -> Option<String> {
    let t = tok.trim();
    if let Some(p) = t.strip_suffix('%') {
        let mut n = p.trim().parse::<f64>().ok()?;
        if !n.is_finite() || (!allow_neg && n < 0.0) {
            return None;
        }
        if clamp_one && n > 100.0 {
            n = 100.0;
        }
        return Some(format!("{}%", fmt_f64(n)));
    }
    let mut n = t.parse::<f64>().ok()?;
    if !n.is_finite() || (!allow_neg && n < 0.0) {
        return None;
    }
    if clamp_one && n > 1.0 {
        n = 1.0;
    }
    Some(fmt_f64(n))
}

fn canon_drop_shadow(inner: &str) -> Option<String> {
    let mut lens: Vec<String> = Vec::with_capacity(3);
    let mut color: Option<String> = None;
    let mut saw_color = false;
    for tok in split_top_level_whitespace(inner) {
        if contains_math_fn(tok) {
            lens.push(tok.to_owned());
        } else if tok == "0" {
            lens.push("0px".to_owned());
        } else if let Some(l) = if lens.len() == 2 {
            canon_non_neg_length(tok)
        } else {
            canon_signed_length(tok)
        } {
            lens.push(l);
        } else if !saw_color && let Some(c) = parse_css_color(tok) {
            saw_color = true;
            color = Some(fmt_drop_shadow_color(tok, c));
        } else if !saw_color && tok.eq_ignore_ascii_case("currentcolor") {
            saw_color = true;
            color = Some("currentcolor".to_owned());
        } else {
            return None;
        }
    }
    if lens.len() < 2 || lens.len() > 3 {
        return None;
    }
    let mut parts = Vec::with_capacity(4);
    if let Some(c) = color {
        parts.push(c);
    }
    parts.extend(lens);
    Some(format!("drop-shadow({})", parts.join(" ")))
}

fn canon_signed_length(tok: &str) -> Option<String> {
    let l = tok.trim().to_ascii_lowercase();
    for unit in [
        "px", "em", "rem", "vw", "vh", "vmin", "vmax", "pt", "pc", "cm", "mm", "in", "ch", "ex",
    ] {
        if let Some(num) = l.strip_suffix(unit) {
            let n = num.trim().parse::<f64>().ok()?;
            if !n.is_finite() {
                return None;
            }
            return Some(format!("{}{unit}", fmt_f64(n)));
        }
    }
    None
}

fn fmt_drop_shadow_color(raw: &str, c: Color) -> String {
    let t = raw.trim();
    if t.starts_with('#') || t.to_ascii_lowercase().starts_with("rgb") {
        super::border_format::format_color_css(c)
    } else {
        t.to_ascii_lowercase()
    }
}

/// Return `true` when `inner` is a valid `cross-fade()` / `-webkit-cross-fade()` argument list.
pub(super) fn is_valid_cross_fade(inner: &str, is_image: impl Fn(&str) -> bool) -> bool {
    let args = super::values::split_top_level_commas(inner);
    !args.is_empty()
        && args.iter().enumerate().all(|(idx, arg)| {
            let toks = split_top_level_whitespace(arg.trim());
            let pct = |t: &str| {
                t.strip_suffix('%')
                    .and_then(super::units::parse_number)
                    .is_some()
            };
            if args.len() == 3 && idx == 2 && toks.len() == 1 {
                return pct(toks[0]) || super::units::parse_number(toks[0]).is_some();
            }
            let img = |t: &str| {
                !t.eq_ignore_ascii_case("none")
                    && (is_image(t)
                        || parse_css_color(t).is_some()
                        || t.eq_ignore_ascii_case("currentcolor"))
            };
            matches!(toks.as_slice(), [a] if img(a))
                || matches!(toks.as_slice(), [a, b] if (img(a) && pct(b)) || (pct(a) && img(b)))
        })
}

fn fmt_f64(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        return format!("{}", v.round() as i64);
    }
    format!("{v:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_filter_parsing_valid_cases() {
        assert_eq!(canonicalize_filter_value("none").as_deref(), Some("none"));
        assert_eq!(
            canonicalize_filter_value("blur(0)").as_deref(),
            Some("blur(0px)")
        );
        assert_eq!(
            canonicalize_filter_value("blur(calc(100px + (50px * sign(2cqw - 10px))))").as_deref(),
            Some("blur(calc(100px + (50px * sign(2cqw - 10px))))")
        );
        assert_eq!(
            canonicalize_filter_value("brightness(1.0)").as_deref(),
            Some("brightness(1)")
        );
        assert_eq!(
            canonicalize_filter_value("grayscale(300%)").as_deref(),
            Some("grayscale(100%)")
        );
        assert_eq!(
            canonicalize_filter_value("opacity(2)").as_deref(),
            Some("opacity(1)")
        );
        assert_eq!(
            canonicalize_filter_value("hue-rotate(0)").as_deref(),
            Some("hue-rotate(0deg)")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(1px 2px rgb(4, 5, 6))").as_deref(),
            Some("drop-shadow(rgb(4, 5, 6) 1px 2px)")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(#abc 0 0 0)").as_deref(),
            Some("drop-shadow(rgb(170, 187, 204) 0px 0px 0px)")
        );
        assert_eq!(
            canonicalize_filter_value("url('#a')").as_deref(),
            Some("url(\"#a\")")
        );
        assert_eq!(canonicalize_filter_value("url(#a #b)"), None);
        assert_eq!(
            canonicalize_filter_value("url(\"#a #b\")").as_deref(),
            Some("url(\"#a #b\")")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(rgba(4, 5, 6, 0.75) 1px 2px 3px)").as_deref(),
            Some("drop-shadow(rgba(4, 5, 6, 0.75) 1px 2px 3px)")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(10px 10px -1px red)"),
            None
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(-10px -10px 0px red)").as_deref(),
            Some("drop-shadow(red -10px -10px 0px)")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(10px 10px -0px red)").as_deref(),
            Some("drop-shadow(red 10px 10px 0px)")
        );
        assert_eq!(
            canonicalize_filter_value("drop-shadow(20px 10px #00FF00").as_deref(),
            Some("drop-shadow(rgb(0, 255, 0) 20px 10px)")
        );
    }
}
