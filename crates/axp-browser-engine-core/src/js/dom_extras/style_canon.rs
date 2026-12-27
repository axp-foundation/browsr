//! Inline CSS value canonicalization helpers for `CSSStyleDeclaration`.

use std::borrow::Cow;

pub(super) fn is_inline_color_prop(key: &str) -> bool {
    key.eq_ignore_ascii_case("color")
        || key.eq_ignore_ascii_case("background-color")
        || key.eq_ignore_ascii_case("border-top-color")
        || key.eq_ignore_ascii_case("border-right-color")
        || key.eq_ignore_ascii_case("border-bottom-color")
        || key.eq_ignore_ascii_case("border-left-color")
        || key.eq_ignore_ascii_case("border-block-start-color")
        || key.eq_ignore_ascii_case("border-block-end-color")
        || key.eq_ignore_ascii_case("border-inline-start-color")
        || key.eq_ignore_ascii_case("border-inline-end-color")
        || key.eq_ignore_ascii_case("outline-color")
        || key.eq_ignore_ascii_case("text-decoration-color")
        || key.eq_ignore_ascii_case("caret-color")
        || key.eq_ignore_ascii_case("accent-color")
        || key.eq_ignore_ascii_case("column-rule-color")
}

pub(super) fn canonicalize_inline_value(key: &str, value: &str) -> Cow<'static, str> {
    if is_inline_color_prop(key)
        && let Some(canon) = crate::css::canonicalize_inline_color(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("columns")
        && let Some(c) = canonicalize_columns_shorthand(value)
    {
        return Cow::Owned(c);
    }
    if key.eq_ignore_ascii_case("word-spacing") {
        return Cow::Owned(canonicalize_width_token(value));
    }
    if let Some(canon) = crate::css::canonicalize_calc_length(value) {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("transform")
        && let Some(canon) = canonicalize_transform_math(value)
    {
        return Cow::Owned(canon);
    }
    if let Some(canon) = canonicalize_logical_border_prop(key, value) {
        return Cow::Owned(canon);
    }
    if (key.eq_ignore_ascii_case("filter") || key.eq_ignore_ascii_case("backdrop-filter"))
        && let Some(canon) = crate::css::canonicalize_filter_value(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("display")
        && let Some(canon) = crate::css::normalize_display_value(value)
    {
        return Cow::Borrowed(canon);
    }
    if key.eq_ignore_ascii_case("font-palette")
        && let Some(canon) = crate::css::canonicalize_palette_mix(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("counter-increment")
        && let Some(canon) = crate::css::canonicalize_counter_ops(value, 1)
    {
        return Cow::Owned(canon);
    }
    if (key.eq_ignore_ascii_case("counter-reset") || key.eq_ignore_ascii_case("counter-set"))
        && let Some(canon) = crate::css::canonicalize_counter_ops(value, 0)
    {
        return Cow::Owned(canon);
    }
    let is_image_prop = key.eq_ignore_ascii_case("background-image")
        || key.eq_ignore_ascii_case("content")
        || key.eq_ignore_ascii_case("border-image-source")
        || key.eq_ignore_ascii_case("list-style-image")
        || key.eq_ignore_ascii_case("mask-image");
    let is_cursor = key.eq_ignore_ascii_case("cursor");
    if is_image_prop || is_cursor {
        let allow_gradients = !is_cursor;
        if let Some(canon) = crate::css::canonicalize_image_set(value, allow_gradients) {
            return Cow::Owned(canon);
        }
        if allow_gradients && let Some(canon) = crate::css::canonicalize_gradient(value) {
            return Cow::Owned(canon);
        }
    }
    Cow::Owned(value.to_owned())
}

fn split_top_level_ws(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (idx, ch) in value.char_indices() {
        match ch {
            '(' => {
                depth = depth.saturating_add(1);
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

fn collapse_pair(a: &str, b: &str) -> String {
    if a == b {
        a.to_owned()
    } else {
        format!("{a} {b}")
    }
}

fn canonicalize_columns_shorthand(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let (head_str, tail_str) = match trimmed.split_once('/') {
        Some((h, t)) => (h.trim(), Some(t.trim())),
        None => (trimmed, None),
    };
    let toks = split_top_level_ws(head_str);
    if toks.is_empty() || toks.len() > 2 {
        return None;
    }
    let mut width: Option<String> = None;
    let mut count: Option<String> = None;
    for tok in toks {
        let lower = tok.to_ascii_lowercase();
        if lower == "auto" {
            continue;
        }
        if count.is_none()
            && !tok.is_empty()
            && tok.bytes().all(|b| b.is_ascii_digit())
            && tok.parse::<u32>().is_ok_and(|n| n >= 1)
        {
            count = Some(lower);
        } else if width.is_none() {
            width = Some(canonicalize_width_token(tok));
        } else {
            return None;
        }
    }
    let mut out = match (width, count) {
        (Some(w), Some(c)) => format!("{w} {c}"),
        (Some(w), None) => w,
        (None, Some(c)) => c,
        (None, None) => "auto".to_owned(),
    };
    if let Some(tail) = tail_str {
        let ct = canonicalize_width_token(tail);
        if ct != "auto" {
            out.push_str(" / ");
            out.push_str(&ct);
        }
    }
    Some(out)
}

fn canonicalize_logical_border_prop(key: &str, value: &str) -> Option<String> {
    let k = key.to_ascii_lowercase();
    match k.as_str() {
        "border-block-color" | "border-inline-color" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => crate::css::canonicalize_inline_color(a),
                [a, b] => {
                    let ca = crate::css::canonicalize_inline_color(a)?;
                    let cb = crate::css::canonicalize_inline_color(b)?;
                    Some(collapse_pair(&ca, &cb))
                }
                _ => None,
            }
        }
        "border-block-style" | "border-inline-style" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => Some(a.to_ascii_lowercase()),
                [a, b] => Some(collapse_pair(
                    &a.to_ascii_lowercase(),
                    &b.to_ascii_lowercase(),
                )),
                _ => None,
            }
        }
        "border-block-width" | "border-inline-width" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => Some(canonicalize_width_token(a)),
                [a, b] => {
                    let ca = canonicalize_width_token(a);
                    let cb = canonicalize_width_token(b);
                    Some(collapse_pair(&ca, &cb))
                }
                _ => None,
            }
        }
        "border-block-start-width"
        | "border-block-end-width"
        | "border-inline-start-width"
        | "border-inline-end-width" => Some(canonicalize_width_token(value)),
        _ => None,
    }
}

fn canonicalize_width_token(tok: &str) -> String {
    let t = tok.trim();
    if t == "0" {
        return "0px".to_owned();
    }
    let lower = t.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))
        && let Some(canon) = canonicalize_calc_sum(inner)
    {
        return format!("calc({canon})");
    }
    lower
}

fn canonicalize_calc_sum(inner: &str) -> Option<String> {
    let mut terms: Vec<(bool, &str, &str)> = Vec::new();
    let mut rest = inner.trim();
    let mut neg = false;
    while !rest.is_empty() {
        let split = find_top_level_add_sub(rest);
        let raw_term = match split {
            Some((idx, _)) => &rest[..idx],
            None => rest,
        }
        .trim();
        let (t_neg, abs_term) = match raw_term.strip_prefix('-') {
            Some(s) => (!neg, s.trim()),
            None => match raw_term.strip_prefix('+') {
                Some(s) => (neg, s.trim()),
                None => (neg, raw_term),
            },
        };
        let unit_idx = abs_term
            .find(|c: char| c.is_ascii_alphabetic() || c == '%')
            .unwrap_or(abs_term.len());
        let unit = &abs_term[unit_idx..];
        if unit.is_empty()
            || abs_term.contains('(')
            || abs_term.contains('*')
            || abs_term.contains('/')
        {
            return None;
        }
        terms.push((t_neg, abs_term, unit));
        match split {
            Some((idx, next_neg)) => {
                neg = next_neg;
                rest = rest[idx + 1..].trim();
            }
            None => break,
        }
    }
    if terms.is_empty() {
        return None;
    }
    terms.sort_by_key(|(_, _, unit)| *unit);
    let mut out = String::new();
    for (i, (is_neg, abs_term, _)) in terms.into_iter().enumerate() {
        if i == 0 {
            if is_neg {
                out.push('-');
            }
            out.push_str(abs_term);
        } else if is_neg {
            out.push_str(" - ");
            out.push_str(abs_term);
        } else {
            out.push_str(" + ");
            out.push_str(abs_term);
        }
    }
    Some(out)
}

fn find_top_level_add_sub(s: &str) -> Option<(usize, bool)> {
    let bytes = s.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if matches!(bytes[i], b'+' | b'-')
            && bytes[i - 1].is_ascii_whitespace()
            && bytes[i + 1].is_ascii_whitespace()
        {
            return Some((i, bytes[i] == b'-'));
        }
    }
    None
}

fn canonicalize_transform_math(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let open = trimmed.find('(')?;
    let fn_name = trimmed[..open].trim().to_ascii_lowercase();
    if !matches!(fn_name.as_str(), "scale" | "scalex" | "scaley") || !trimmed.ends_with(')') {
        return None;
    }
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    let mut parts = Vec::new();
    let mut changed = false;
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let arg = inner[start..i].trim();
                if let Some(c) = crate::css::canonicalize_calc_length(arg) {
                    parts.push(c);
                    changed = true;
                } else {
                    parts.push(arg.to_owned());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = inner[start..].trim();
    if let Some(c) = crate::css::canonicalize_calc_length(last) {
        parts.push(c);
        changed = true;
    } else {
        parts.push(last.to_owned());
    }
    changed.then(|| format!("{}({})", trimmed[..open].trim(), parts.join(", ")))
}
