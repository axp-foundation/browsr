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
    for part in crate::css::split_declarations(css).rev() {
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
    for part in crate::css::split_declarations(css).rev() {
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

pub(super) fn has_deferred_color_fn_cqw(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let is_non_hsl_fn = [
        "lab(",
        "oklab(",
        "lch(",
        "oklch(",
        "color(",
        "rgb(",
        "rgba(",
        "hwb(",
        "color-mix(",
    ]
    .iter()
    .any(|p| lower.starts_with(p));
    is_non_hsl_fn
        && ["cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax"]
            .iter()
            .any(|u| lower.contains(u))
}

fn split_top_level_char(value: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c == delim && depth == 0 => {
                parts.push(trim_css_ws(&value[start..idx]));
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(trim_css_ws(&value[start..]));
    parts
}

pub(super) fn split_top_level_ws_items(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (idx, ch) in value.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                start.get_or_insert(idx);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                start.get_or_insert(idx);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    parts.push(&value[s..idx]);
                }
            }
            _ => {
                start.get_or_insert(idx);
            }
        }
    }
    if let Some(s) = start {
        parts.push(&value[s..]);
    }
    parts
}

fn canonicalize_cursor_image(img: &str) -> Option<String> {
    let t = trim_css_ws(img);
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("image-set(") || lower.starts_with("-webkit-image-set(") {
        return crate::css::canonicalize_image_set(t, false);
    }
    if lower.starts_with("light-dark(")
        && let Some(inner) = t
            .get("light-dark(".len()..)
            .and_then(|s| s.strip_suffix(')'))
    {
        let branches = split_top_level_char(inner, ',');
        if branches.len() == 2 {
            let mut changed = false;
            let mapped: Vec<String> = branches
                .into_iter()
                .map(|b| {
                    if let Some(c) = canonicalize_cursor_image(b) {
                        changed = true;
                        c
                    } else {
                        b.to_owned()
                    }
                })
                .collect();
            if changed {
                return Some(format!("light-dark({}, {})", mapped[0], mapped[1]));
            }
        }
    }
    None
}

pub(super) fn canonicalize_cursor_value(value: &str) -> Option<String> {
    let parts = split_top_level_char(value, ',');
    if parts.len() < 2 {
        return crate::css::canonicalize_image_set(value, false);
    }
    let last_idx = parts.len() - 1;
    let mut changed = false;
    let mut out = Vec::with_capacity(parts.len());
    for (i, part) in parts.into_iter().enumerate() {
        if i == last_idx {
            out.push(part.to_owned());
            continue;
        }
        let toks = split_top_level_ws_items(part);
        if let Some((first, rest)) = toks.split_first()
            && let Some(canon_img) = canonicalize_cursor_image(first)
        {
            changed = true;
            let mut item = canon_img;
            for r in rest {
                item.push(' ');
                item.push_str(r);
            }
            out.push(item);
        } else {
            out.push(part.to_owned());
        }
    }
    changed.then(|| out.join(", "))
}

pub(crate) fn canonicalize_decimal_token(key: &str, value: &str) -> Option<String> {
    let t = trim_css_ws(value);
    if t.is_empty() || t.contains(char::is_whitespace) || t.contains('(') {
        return None;
    }
    let is_line_height = key.eq_ignore_ascii_case("line-height");
    let num_end = t
        .bytes()
        .position(|b| !(b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-')))
        .unwrap_or(t.len());
    let (num_str, unit) = (&t[..num_end], &t[num_end..]);
    if num_str.is_empty() || (unit.is_empty() && !is_line_height) {
        return None;
    }
    if !unit.is_empty() && !unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%') {
        return None;
    }
    let unsigned = num_str
        .strip_prefix('+')
        .or_else(|| num_str.strip_prefix('-'))
        .unwrap_or(num_str);
    let (int_part, frac_part) = unsigned.split_once('.')?;
    if frac_part.is_empty() || frac_part.contains('.') {
        return None;
    }
    let needs_canon = int_part.is_empty() || frac_part.ends_with('0');
    if !needs_canon {
        return None;
    }
    let n = num_str.parse::<f64>().ok()?;
    if !n.is_finite() {
        return None;
    }
    let norm = if n == 0.0 { 0.0 } else { n };
    let formatted = format!("{norm:.8}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    Some(format!("{trimmed}{unit}"))
}

/// Expand a `text-decoration` shorthand value into its four CSS Text Decoration longhands.
pub(super) fn expand_text_decoration_shorthand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let tokens = split_top_level_ws_items(trim_css_ws(value));
    if tokens.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    let (mut none_ok, mut style, mut thickness, mut color) = (false, None, None, None);
    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if lower == "none" {
            if !lines.is_empty() || none_ok {
                return None;
            }
            none_ok = true;
        } else if matches!(
            lower.as_str(),
            "underline"
                | "overline"
                | "line-through"
                | "blink"
                | "spelling-error"
                | "grammar-error"
        ) {
            if none_ok || lines.contains(&lower) {
                return None;
            }
            lines.push(lower);
        } else if style.is_none() && crate::css::TextDecorationStyle::parse(&lower).is_some() {
            style = Some(lower);
        } else if thickness.is_none()
            && (lower == "auto"
                || lower == "from-font"
                || validate_property_value("text-decoration-thickness", tok))
        {
            thickness = Some(lower);
        } else if color.is_none()
            && (lower == "currentcolor" || validate_property_value("text-decoration-color", tok))
        {
            color = Some(lower);
        } else {
            return None;
        }
    }
    let line_val = if lines.is_empty() {
        "none".to_owned()
    } else {
        lines.join(" ")
    };
    let color_val = match color {
        Some(c) if c != "currentcolor" => c,
        _ => "initial".to_owned(),
    };
    Some(vec![
        ("text-decoration-line", line_val),
        (
            "text-decoration-thickness",
            thickness.unwrap_or_else(|| "auto".to_owned()),
        ),
        (
            "text-decoration-style",
            style.unwrap_or_else(|| "solid".to_owned()),
        ),
        ("text-decoration-color", color_val),
    ])
}

pub(super) fn get_column_rule_shorthand(css: &str) -> String {
    let (mut width, mut style, mut color) = (None::<String>, None::<String>, None::<String>);
    for part in crate::css::split_declarations(css).rev() {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("column-rule") {
            if let Some(pairs) = crate::css::expand_column_rule_shorthand(v) {
                for (lh, lv) in pairs {
                    if let Some(slot) = match lh {
                        "column-rule-width" => Some(&mut width),
                        "column-rule-style" => Some(&mut style),
                        "column-rule-color" => Some(&mut color),
                        _ => None,
                    } {
                        slot.get_or_insert(lv);
                    }
                }
            }
        } else if width.is_none() && k.eq_ignore_ascii_case("column-rule-width") {
            width = Some(v.to_owned());
        } else if style.is_none() && k.eq_ignore_ascii_case("column-rule-style") {
            style = Some(v.to_owned());
        } else if color.is_none() && k.eq_ignore_ascii_case("column-rule-color") {
            color = Some(v.to_owned());
        }
        if width.is_some() && style.is_some() && color.is_some() {
            break;
        }
    }
    let (Some(w), Some(s), Some(c)) = (width, style, color) else {
        return String::new();
    };
    let mut parts = Vec::with_capacity(3);
    if !w.eq_ignore_ascii_case("medium") {
        parts.push(w);
    }
    if !s.eq_ignore_ascii_case("none") {
        parts.push(s);
    }
    if !c.eq_ignore_ascii_case("currentcolor") {
        parts.push(c);
    }
    if parts.is_empty() {
        "medium".to_owned()
    } else {
        parts.join(" ")
    }
}

fn is_animation_range_name(tok: &str) -> bool {
    matches!(
        tok,
        "cover" | "contain" | "entry" | "exit" | "entry-crossing" | "exit-crossing"
    )
}

fn format_animation_range_point(name: &str, offset: Option<&str>, default_offset: &str) -> String {
    if name == "normal" {
        return "normal".to_owned();
    }
    match offset {
        Some(off) if off != default_offset => format!("{name} {off}"),
        Some(_) if !name.is_empty() => name.to_owned(),
        Some(off) => off.to_owned(),
        None => name.to_owned(),
    }
}

pub(super) fn canonicalize_animation_range(value: &str) -> Option<String> {
    let items = split_top_level_char(value, ',');
    if items.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    let mut changed = false;
    for item in items {
        let lower = item.to_ascii_lowercase();
        let toks = split_top_level_ws_items(&lower);
        let mut points: Vec<(&str, Option<&str>)> = Vec::with_capacity(2);
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            if t == "normal" {
                points.push(("normal", None));
                i += 1;
            } else if is_animation_range_name(t) {
                let off = toks
                    .get(i + 1)
                    .copied()
                    .filter(|next| *next != "normal" && !is_animation_range_name(next));
                points.push((t, off));
                i += if off.is_some() { 2 } else { 1 };
            } else {
                points.push(("", Some(t)));
                i += 1;
            }
        }
        let serialized = match points.as_slice() {
            [(sn, so), (en, eo)] => {
                let s = format_animation_range_point(sn, *so, "0%");
                let e = format_animation_range_point(en, *eo, "100%");
                if s == "normal" && e == "normal" {
                    "normal".to_owned()
                } else {
                    format!("{s} {e}")
                }
            }
            [(sn, so)] => format_animation_range_point(sn, *so, "0%"),
            _ => return None,
        };
        if serialized != item {
            changed = true;
        }
        out.push(serialized);
    }
    changed.then(|| out.join(", "))
}

pub(crate) fn camel_to_kebab(name: &str) -> std::borrow::Cow<'_, str> {
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return std::borrow::Cow::Borrowed(name);
    }
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_cursor_image_set_and_light_dark() {
        assert_eq!(
            canonicalize_cursor_value(r#"image-set("https://example.com/" 1x) 5 6, grab"#)
                .as_deref(),
            Some(r#"image-set(url("https://example.com/") 1x) 5 6, grab"#)
        );
        assert_eq!(
            canonicalize_cursor_value(
                r#"light-dark(image-set("https://example.com/" 1x), url("https://example.com/")) 5 6, grab"#
            )
            .as_deref(),
            Some(
                r#"light-dark(image-set(url("https://example.com/") 1x), url("https://example.com/")) 5 6, grab"#
            )
        );
    }

    #[test]
    fn canonicalizes_decimal_numbers_and_dimensions() {
        assert_eq!(
            canonicalize_decimal_token("line-height", "1.0").as_deref(),
            Some("1")
        );
        assert_eq!(
            canonicalize_decimal_token("line-height", ".1").as_deref(),
            Some("0.1")
        );
        assert_eq!(canonicalize_decimal_token("line-height", "1."), None);
        assert_eq!(
            canonicalize_decimal_token("width", "1.0px").as_deref(),
            Some("1px")
        );
        assert_eq!(
            canonicalize_decimal_token("width", ".1px").as_deref(),
            Some("0.1px")
        );
        assert_eq!(canonicalize_decimal_token("width", "1.px"), None);
    }

    #[test]
    fn detects_deferred_color_fn_with_cqw() {
        assert!(has_deferred_color_fn_cqw(
            "lab(calc(50 + (sign(2cqw - 10px) * 10)) 30 50 / 0.51)"
        ));
        assert!(!has_deferred_color_fn_cqw(
            "hsl(calc(50 + (sign(2cqw - 10px) * 10)) 30% 50%)"
        ));
        assert!(!has_deferred_color_fn_cqw("lab(50 30 50)"));
    }

    #[test]
    fn expands_text_decoration_shorthand_cases() {
        assert_eq!(
            expand_text_decoration_shorthand("overline from-font dotted green"),
            Some(vec![
                ("text-decoration-line", "overline".into()),
                ("text-decoration-thickness", "from-font".into()),
                ("text-decoration-style", "dotted".into()),
                ("text-decoration-color", "green".into()),
            ])
        );
        assert_eq!(
            expand_text_decoration_shorthand("underline"),
            Some(vec![
                ("text-decoration-line", "underline".into()),
                ("text-decoration-thickness", "auto".into()),
                ("text-decoration-style", "solid".into()),
                ("text-decoration-color", "initial".into()),
            ])
        );
        assert_eq!(
            expand_text_decoration_shorthand("currentcolor"),
            Some(vec![
                ("text-decoration-line", "none".into()),
                ("text-decoration-thickness", "auto".into()),
                ("text-decoration-style", "solid".into()),
                ("text-decoration-color", "initial".into()),
            ])
        );
        assert_eq!(expand_text_decoration_shorthand("none underline"), None);
    }

    #[test]
    fn canonicalizes_animation_range_endpoints() {
        assert_eq!(
            canonicalize_animation_range("entry 0% exit 0%").as_deref(),
            Some("entry exit 0%")
        );
        assert_eq!(
            canonicalize_animation_range("normal cover 100%").as_deref(),
            Some("normal cover")
        );
        assert_eq!(
            canonicalize_animation_range("entry 0% exit 100%").as_deref(),
            Some("entry exit")
        );
        assert_eq!(canonicalize_animation_range("normal cover 0%"), None);
        assert_eq!(canonicalize_animation_range("cover 50% exit 0%"), None);
        assert_eq!(canonicalize_animation_range("normal exit 50%"), None);
    }
}
