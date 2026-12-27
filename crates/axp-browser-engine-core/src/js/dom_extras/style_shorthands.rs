//! Shorthand expansion and serialization helpers for `CSSStyleDeclaration`.

use crate::css::validate_property_value;

use super::style::trim_css_ws;

pub(super) fn place_shorthand_longhands(shorthand: &str) -> Option<(&'static str, &'static str)> {
    if shorthand.eq_ignore_ascii_case("place-items") {
        Some(("align-items", "justify-items"))
    } else if shorthand.eq_ignore_ascii_case("place-content") {
        Some(("align-content", "justify-content"))
    } else if shorthand.eq_ignore_ascii_case("place-self") {
        Some(("align-self", "justify-self"))
    } else {
        None
    }
}

fn format_place_shorthand(align: &str, justify: &str) -> String {
    if align.eq_ignore_ascii_case(justify) {
        align.to_owned()
    } else {
        format!("{align} {justify}")
    }
}

pub(super) fn expand_place_pair(
    shorthand: &str,
    value: &str,
) -> Option<[(&'static str, String); 2]> {
    let (align_name, justify_name) = place_shorthand_longhands(shorthand)?;
    let lower = trim_css_ws(value).to_ascii_lowercase();
    let mut groups: Vec<String> = Vec::new();
    let mut prefix: Option<&str> = None;
    for token in lower.split_ascii_whitespace() {
        if matches!(token, "safe" | "unsafe" | "first" | "last" | "legacy") {
            if prefix.replace(token).is_some() {
                return None;
            }
            continue;
        }
        let item = match prefix.take() {
            Some("first") if token == "baseline" => "baseline".to_owned(),
            Some(p) => format!("{p} {token}"),
            None => token.to_owned(),
        };
        groups.push(item);
    }
    if prefix.is_some() {
        return None;
    }
    let (a, j) = match groups.as_slice() {
        [one] if align_name == "align-content" && one.ends_with("baseline") => {
            (one.clone(), "start".to_owned())
        }
        [one] => (one.clone(), one.clone()),
        [a, j] => (a.clone(), j.clone()),
        _ => return None,
    };
    Some([(align_name, a), (justify_name, j)])
}

pub(super) fn get_place_shorthand(
    css: &str,
    key: &str,
    align_name: &str,
    justify_name: &str,
) -> String {
    let mut align: Option<String> = None;
    let mut justify: Option<String> = None;
    for part in css.split(';').rev() {
        let Some((k, v)) = trim_css_ws(part).split_once(':') else {
            continue;
        };
        let (k, v) = (trim_css_ws(k), trim_css_ws(v));
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case(key) {
            if !validate_property_value(k, v) {
                continue;
            }
            if let Some([(_, a), (_, j)]) = expand_place_pair(k, v) {
                let a = align.get_or_insert(a);
                let j = justify.get_or_insert(j);
                return format_place_shorthand(a, j);
            }
            if align.is_none() && justify.is_none() {
                return v.to_owned();
            }
        } else if align.is_none() && k.eq_ignore_ascii_case(align_name) {
            align = Some(v.to_owned());
        } else if justify.is_none() && k.eq_ignore_ascii_case(justify_name) {
            justify = Some(v.to_owned());
        }
        if let (Some(a), Some(j)) = (&align, &justify) {
            return format_place_shorthand(a, j);
        }
    }
    String::new()
}

pub(super) fn get_animation_shorthand(css: &str) -> String {
    const KEYS: [&str; 8] = [
        "animation-duration",
        "animation-timing-function",
        "animation-delay",
        "animation-iteration-count",
        "animation-direction",
        "animation-fill-mode",
        "animation-play-state",
        "animation-name",
    ];
    const DEFS: [&str; 7] = ["0s", "ease", "0s", "1", "normal", "none", "running"];
    let mut vals = [None; 8];
    for part in css.split(';').rev() {
        let Some((k, v)) = trim_css_ws(part).split_once(':') else {
            continue;
        };
        let (k, v) = (trim_css_ws(k), trim_css_ws(v));
        if let Some(i) = KEYS.iter().position(|t| k.eq_ignore_ascii_case(t))
            && !v.is_empty()
            && vals[i].is_none()
        {
            vals[i] = Some(v);
        }
    }
    let Some(name) = vals[7] else {
        return String::new();
    };
    let mut out = DEFS
        .iter()
        .enumerate()
        .map(|(i, d)| vals[i].unwrap_or(d))
        .collect::<Vec<_>>()
        .join(" ");
    out.push(' ');
    out.push_str(name);
    out
}

pub(super) fn canonicalize_timing_function_list(value: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(trim_css_ws(&value[start..idx]));
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(trim_css_ws(&value[start..]));
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        if let Some(tf) = crate::css::TimingFunction::parse(part) {
            out.push(tf.to_css_string());
        } else {
            out.push(part.to_owned());
        }
    }
    Some(out.join(", "))
}
