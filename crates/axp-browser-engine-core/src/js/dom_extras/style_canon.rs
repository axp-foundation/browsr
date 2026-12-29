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
        && !super::style_shorthands::has_deferred_color_fn_cqw(value)
        && let Some(canon) = crate::css::canonicalize_inline_color(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("-webkit-perspective") {
        let t = value.trim();
        if let Ok(n) = t.parse::<f64>()
            && n.is_finite()
            && n >= 0.0
        {
            return Cow::Owned(format!("{t}px"));
        }
    }
    if key.eq_ignore_ascii_case("columns")
        && let Some(c) = canonicalize_columns_shorthand(value)
    {
        return Cow::Owned(c);
    }
    if key.eq_ignore_ascii_case("background-position")
        && let Some(c) = canonicalize_background_position(value)
    {
        return Cow::Owned(c);
    }
    if key.eq_ignore_ascii_case("word-spacing") {
        return Cow::Owned(canonicalize_width_token(value));
    }
    if key.eq_ignore_ascii_case("margin-trim")
        && let Some(c) = canonicalize_margin_trim(value)
    {
        return Cow::Borrowed(c);
    }
    if key.eq_ignore_ascii_case("text-box")
        && let Some(c) = canonicalize_text_box(value)
    {
        return Cow::Owned(c);
    }
    if key.eq_ignore_ascii_case("font-variant-east-asian")
        && let Some(c) = canonicalize_east_asian_inline(value)
    {
        return Cow::Owned(c);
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
    if is_cursor && let Some(c) = super::style_shorthands::canonicalize_cursor_value(value) {
        return Cow::Owned(c);
    }
    if is_image_prop {
        if let Some(canon) = crate::css::canonicalize_image_set(value, true) {
            return Cow::Owned(canon);
        }
        if let Some(canon) = crate::css::canonicalize_gradient(value) {
            return Cow::Owned(canon);
        }
    }
    if let Some(canon) = super::style_shorthands::canonicalize_decimal_token(key, value) {
        return Cow::Owned(canon);
    }
    Cow::Owned(value.to_owned())
}

use super::style_shorthands::split_top_level_ws_items as split_top_level_ws;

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
    let (mut width, mut count) = (None::<String>, None::<String>);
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
        "border-block-width" | "border-inline-width" | "inset-block" | "inset-inline" => {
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
        | "border-inline-end-width"
        | "inset-block-start"
        | "inset-block-end"
        | "inset-inline-start"
        | "inset-inline-end" => Some(canonicalize_width_token(value)),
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

fn canonicalize_margin_trim(value: &str) -> Option<&'static str> {
    let lower = value.trim().to_ascii_lowercase();
    let toks = split_top_level_ws(&lower);
    match toks.as_slice() {
        ["none"] => Some("none"),
        ["block"] => Some("block"),
        ["block-start"] => Some("block-start"),
        ["block-end"] => Some("block-end"),
        ["block-start", "block-end"] | ["block-end", "block-start"] => Some("block"),
        _ => None,
    }
}

fn canonicalize_text_box_edge(toks: &[&str]) -> Option<String> {
    match toks {
        [] | ["auto"] => Some("auto".to_owned()),
        [a] => Some((*a).to_owned()),
        [a, b] if a == b => Some((*a).to_owned()),
        [a @ ("cap" | "ex"), "text"] => Some((*a).to_owned()),
        ["text", "alphabetic"] => Some("alphabetic".to_owned()),
        [a, b] => Some(format!("{a} {b}")),
        _ => None,
    }
}

fn canonicalize_text_box(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "normal" {
        return Some("normal".to_owned());
    }
    let toks = split_top_level_ws(&lower);
    let is_trim = |t: &str| matches!(t, "none" | "trim-start" | "trim-end" | "trim-both");
    let (trim, edge_toks) = match toks.as_slice() {
        [only] if is_trim(only) => (*only, &toks[..0]),
        [first, rest @ ..] if is_trim(first) => (*first, rest),
        [rest @ .., last] if is_trim(last) => (*last, rest),
        _ => ("trim-both", toks.as_slice()),
    };
    let edge = canonicalize_text_box_edge(edge_toks)?;
    Some(match (trim, edge.as_str()) {
        ("none", "auto") => "normal".to_owned(),
        (t, "auto") => t.to_owned(),
        ("trim-both", e) => e.to_owned(),
        (t, e) => format!("{t} {e}"),
    })
}

fn canonicalize_east_asian_inline(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let tokens = split_top_level_ws(&lower);
    if tokens.is_empty() {
        return None;
    }
    if tokens == ["normal"] {
        return Some("normal".to_owned());
    }
    let (mut variant, mut width, mut ruby) = (None::<&str>, None::<&str>, false);
    for tok in tokens {
        match tok {
            "jis78" | "jis83" | "jis90" | "jis04" | "simplified" | "traditional" => {
                if variant.replace(tok).is_some() {
                    return None;
                }
            }
            "full-width" | "proportional-width" => {
                if width.replace(tok).is_some() {
                    return None;
                }
            }
            "ruby" if !ruby => ruby = true,
            _ => return None,
        }
    }
    let mut out = Vec::with_capacity(3);
    if let Some(v) = variant {
        out.push(v);
    }
    if let Some(w) = width {
        out.push(w);
    }
    if ruby {
        out.push("ruby");
    }
    (!out.is_empty()).then(|| out.join(" "))
}

pub(super) fn four_sides_longhands(shorthand: &str) -> Option<[&'static str; 4]> {
    if shorthand.eq_ignore_ascii_case("padding") {
        Some([
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ])
    } else if shorthand.eq_ignore_ascii_case("margin") {
        Some(["margin-top", "margin-right", "margin-bottom", "margin-left"])
    } else if shorthand.eq_ignore_ascii_case("border-color") {
        Some([
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ])
    } else if shorthand.eq_ignore_ascii_case("border-width") {
        Some([
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ])
    } else {
        None
    }
}

pub(super) fn expand_four_sides_inline(
    shorthand: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    if crate::css::contains_var_call(value) {
        return None;
    }
    let names = four_sides_longhands(shorthand)?;
    let parts = split_top_level_ws(value.trim());
    let [t, r, b, l] = match parts.as_slice() {
        [a] => [*a, *a, *a, *a],
        [v, h] => [*v, *h, *v, *h],
        [t, h, b] => [*t, *h, *b, *h],
        [t, r, b, l] => [*t, *r, *b, *l],
        _ => return None,
    };
    Some(vec![
        (names[0], t.to_owned()),
        (names[1], r.to_owned()),
        (names[2], b.to_owned()),
        (names[3], l.to_owned()),
    ])
}

pub(super) fn format_four_sides_shortest(t: &str, r: &str, b: &str, l: &str) -> String {
    if t == r && r == b && b == l {
        t.to_owned()
    } else if t == b && r == l {
        format!("{t} {r}")
    } else if r == l {
        format!("{t} {r} {b}")
    } else {
        format!("{t} {r} {b} {l}")
    }
}

pub(super) fn get_four_sides_shorthand(css: &str, key: &str, names: [&str; 4]) -> String {
    let mut vals: [Option<String>; 4] = [None, None, None, None];
    for part in css.split(';').rev() {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case(key) {
            if let Some(pairs) = expand_four_sides_inline(k, v) {
                if !pairs
                    .iter()
                    .all(|(lh, lv)| crate::css::validate_property_value(lh, lv))
                {
                    continue;
                }
                for (i, (_, pv)) in pairs.into_iter().enumerate() {
                    vals[i].get_or_insert(pv);
                }
            } else if !crate::css::validate_property_value(k, v) {
                continue;
            } else if vals.iter().all(Option::is_none) {
                return v.to_owned();
            }
        } else {
            for (i, name) in names.iter().enumerate() {
                if vals[i].is_none() && k.eq_ignore_ascii_case(name) {
                    vals[i] = Some(v.to_owned());
                    break;
                }
            }
        }
        if let [Some(t), Some(r), Some(b), Some(l)] = &vals {
            return format_four_sides_shortest(t, r, b, l);
        }
    }
    String::new()
}

pub(super) fn grid_placement_longhands(shorthand: &str) -> Option<(&'static str, &'static str)> {
    if shorthand.eq_ignore_ascii_case("grid-row") {
        Some(("grid-row-start", "grid-row-end"))
    } else if shorthand.eq_ignore_ascii_case("grid-column") {
        Some(("grid-column-start", "grid-column-end"))
    } else {
        None
    }
}

fn is_inline_grid_ident(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "auto" | "span" | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    ) {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '-')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii())
}

pub(super) fn expand_grid_placement_inline(
    shorthand: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    let (start_key, end_key) = grid_placement_longhands(shorthand)?;
    let given: Vec<&str> = value.trim().split('/').map(str::trim).collect();
    if given.is_empty() || given.len() > 2 || given.iter().any(|p| p.is_empty()) {
        return None;
    }
    let start = given[0].to_owned();
    let end = if let Some(&second) = given.get(1) {
        second.to_owned()
    } else if is_inline_grid_ident(&start) {
        start.clone()
    } else {
        "auto".to_owned()
    };
    Some(vec![(start_key, start), (end_key, end)])
}

pub(super) fn format_grid_placement_shortest(start: &str, end: &str) -> String {
    if end == "auto" || (is_inline_grid_ident(start) && start == end) {
        start.to_owned()
    } else {
        format!("{start} / {end}")
    }
}

fn canonicalize_background_position(value: &str) -> Option<String> {
    let mut layers = Vec::new();
    for raw_layer in value.split(',') {
        let lower = raw_layer.trim().to_ascii_lowercase();
        let toks = split_top_level_ws(&lower);
        let is_x = |t: &str| matches!(t, "left" | "right");
        let is_y = |t: &str| matches!(t, "top" | "bottom");
        let is_c = |t: &str| t == "center";
        let canon = match toks.as_slice() {
            [only] => (*only).to_owned(),
            [a, b] if is_y(a) && (is_x(b) || is_c(b)) => format!("{b} {a}"),
            [a, b] if is_c(a) && is_x(b) => format!("{b} {a}"),
            [a, b] => format!("{a} {b}"),
            [c, k, o] if is_c(c) && is_x(k) => format!("{k} {o} center"),
            [c, k, o] if is_c(c) && is_y(k) => format!("center {k} {o}"),
            [k, o, c] if is_c(c) && is_x(k) => format!("{k} {o} center"),
            [k, o, c] if is_c(c) && is_y(k) => format!("center {k} {o}"),
            [yk, xk, xo] if is_y(yk) && is_x(xk) => format!("{xk} {xo} {yk}"),
            [yk, yo, xk] if is_y(yk) && is_x(xk) => format!("{xk} {yk} {yo}"),
            [xk, yk, yo] if is_x(xk) && is_y(yk) => format!("{xk} {yk} {yo}"),
            [xk, xo, yk] if is_x(xk) && is_y(yk) => format!("{xk} {xo} {yk}"),
            [yk, yo, xk, xo] if is_y(yk) && is_x(xk) => format!("{xk} {xo} {yk} {yo}"),
            [xk, xo, yk, yo] if is_x(xk) && is_y(yk) => format!("{xk} {xo} {yk} {yo}"),
            _ => return None,
        };
        layers.push(canon);
    }
    (!layers.is_empty()).then(|| layers.join(", "))
}

pub(super) fn logical_pair_longhands(shorthand: &str) -> Option<(&'static str, &'static str)> {
    if shorthand.eq_ignore_ascii_case("margin-block") {
        Some(("margin-block-start", "margin-block-end"))
    } else if shorthand.eq_ignore_ascii_case("margin-inline") {
        Some(("margin-inline-start", "margin-inline-end"))
    } else if shorthand.eq_ignore_ascii_case("border-inline-color") {
        Some(("border-inline-start-color", "border-inline-end-color"))
    } else if shorthand.eq_ignore_ascii_case("border-block-color") {
        Some(("border-block-start-color", "border-block-end-color"))
    } else if shorthand.eq_ignore_ascii_case("border-inline-width") {
        Some(("border-inline-start-width", "border-inline-end-width"))
    } else if shorthand.eq_ignore_ascii_case("border-block-width") {
        Some(("border-block-start-width", "border-block-end-width"))
    } else {
        None
    }
}

pub(super) fn expand_logical_pair_inline(
    shorthand: &str,
    value: &str,
) -> Option<Vec<(&'static str, String)>> {
    if crate::css::contains_var_call(value) {
        return None;
    }
    let (start_key, end_key) = logical_pair_longhands(shorthand)?;
    let parts = split_top_level_ws(value.trim());
    let (s, e) = match parts.as_slice() {
        [a] => (*a, *a),
        [a, b] => (*a, *b),
        _ => return None,
    };
    Some(vec![(start_key, s.to_owned()), (end_key, e.to_owned())])
}

pub(super) fn get_logical_pair_shorthand(
    css: &str,
    key: &str,
    start_name: &str,
    end_name: &str,
) -> String {
    let (mut start, mut end) = (None::<String>, None::<String>);
    for part in css.split(';').rev() {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case(key) {
            if !crate::css::validate_property_value(k, v) {
                continue;
            }
            if let Some(pairs) = expand_logical_pair_inline(k, v) {
                let s = start.get_or_insert_with(|| pairs[0].1.clone());
                let e = end.get_or_insert_with(|| pairs[1].1.clone());
                return collapse_pair(s, e);
            }
        } else if start.is_none() && k.eq_ignore_ascii_case(start_name) {
            start = Some(v.to_owned());
        } else if end.is_none() && k.eq_ignore_ascii_case(end_name) {
            end = Some(v.to_owned());
        }
        if let (Some(s), Some(e)) = (&start, &end) {
            return collapse_pair(s, e);
        }
    }
    String::new()
}

pub(super) fn get_column_rule_shorthand(css: &str) -> String {
    let (mut width, mut style, mut color) = (None::<String>, None::<String>, None::<String>);
    for part in css.split(';').rev() {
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
                    match lh {
                        "column-rule-width" => {
                            width.get_or_insert(lv);
                        }
                        "column-rule-style" => {
                            style.get_or_insert(lv);
                        }
                        "column-rule-color" => {
                            color.get_or_insert(lv);
                        }
                        _ => {}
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

pub(super) fn get_grid_placement_shorthand(
    css: &str,
    key: &str,
    start_name: &str,
    end_name: &str,
) -> String {
    let (mut start, mut end) = (None::<String>, None::<String>);
    for part in css.split(';').rev() {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case(key) {
            if !crate::css::validate_property_value(k, v) {
                continue;
            }
            if let Some(pairs) = expand_grid_placement_inline(k, v) {
                let s = start.get_or_insert_with(|| pairs[0].1.clone());
                let e = end.get_or_insert_with(|| pairs[1].1.clone());
                return format_grid_placement_shortest(s, e);
            }
        } else if start.is_none() && k.eq_ignore_ascii_case(start_name) {
            start = Some(v.to_owned());
        } else if end.is_none() && k.eq_ignore_ascii_case(end_name) {
            end = Some(v.to_owned());
        }
        if let (Some(s), Some(e)) = (&start, &end) {
            return format_grid_placement_shortest(s, e);
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_text_box_values() {
        for (input, expected) in [
            ("normal", "normal"),
            ("none", "normal"),
            ("none auto", "normal"),
            ("auto none", "normal"),
            ("auto", "trim-both"),
            ("text alphabetic", "alphabetic"),
            ("trim-start auto", "trim-start"),
            ("trim-both auto", "trim-both"),
            ("auto trim-both", "trim-both"),
            ("text text none", "none text"),
            ("none cap text", "none cap"),
            ("cap alphabetic none", "none cap alphabetic"),
            ("ideographic none", "none ideographic"),
            ("trim-both text", "text"),
            ("text text trim-both", "text"),
            ("text text trim-end", "trim-end text"),
            ("cap alphabetic trim-start", "trim-start cap alphabetic"),
            ("trim-both cap alphabetic", "cap alphabetic"),
            (
                "trim-start ideographic ideographic",
                "trim-start ideographic",
            ),
            (
                "trim-start ideographic-ink ideographic-ink",
                "trim-start ideographic-ink",
            ),
            ("trim-end cap text", "trim-end cap"),
            ("trim-end ex text", "trim-end ex"),
            ("trim-end text alphabetic", "trim-end alphabetic"),
            ("cap text trim-end", "trim-end cap"),
            ("ex text trim-end", "trim-end ex"),
            ("text alphabetic trim-end", "trim-end alphabetic"),
            ("cap text trim-both", "cap"),
            ("ex text trim-both", "ex"),
            ("text alphabetic trim-both", "alphabetic"),
        ] {
            assert_eq!(
                canonicalize_text_box(input).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn canonicalizes_background_position_axis_order() {
        for (input, expected) in [
            ("center left", "left center"),
            ("center right 7%", "right 7% center"),
            ("top 15px center", "center top 15px"),
            ("bottom 16% left", "left bottom 16%"),
            ("top 17px right 18px", "right 18px top 17px"),
            ("bottom center", "center bottom"),
            ("top left", "left top"),
            ("bottom right 19%", "right 19% bottom"),
            ("left 12px top 13px", "left 12px top 13px"),
            ("right 11% bottom", "right 11% bottom"),
            ("1px", "1px"),
            ("center", "center"),
        ] {
            assert_eq!(
                canonicalize_background_position(input).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn expands_and_reconstructs_margin_logical_pairs() {
        assert_eq!(
            expand_logical_pair_inline("margin-block", "10px"),
            Some(vec![
                ("margin-block-start", "10px".to_owned()),
                ("margin-block-end", "10px".to_owned()),
            ])
        );
        assert_eq!(
            expand_logical_pair_inline("margin-inline", "auto 40px"),
            Some(vec![
                ("margin-inline-start", "auto".to_owned()),
                ("margin-inline-end", "40px".to_owned()),
            ])
        );
        assert_eq!(
            get_logical_pair_shorthand(
                "margin-block-start: 10px; margin-block-end: 10px",
                "margin-block",
                "margin-block-start",
                "margin-block-end"
            ),
            "10px"
        );
    }

    #[test]
    fn reconstructs_column_rule_shorthand_omitting_defaults() {
        assert_eq!(
            get_column_rule_shorthand(
                "column-rule-width: 10px; column-rule-style: none; column-rule-color: currentcolor"
            ),
            "10px"
        );
        assert_eq!(
            get_column_rule_shorthand(
                "column-rule-width: medium; column-rule-style: hidden; column-rule-color: currentcolor"
            ),
            "hidden"
        );
        assert_eq!(
            get_column_rule_shorthand(
                "column-rule-width: medium; column-rule-style: none; column-rule-color: currentcolor"
            ),
            "medium"
        );
    }

    #[test]
    fn canonicalizes_margin_trim_pairs_and_rejects_inline() {
        assert_eq!(canonicalize_margin_trim("none"), Some("none"));
        assert_eq!(canonicalize_margin_trim("block"), Some("block"));
        assert_eq!(canonicalize_margin_trim("block-start"), Some("block-start"));
        assert_eq!(canonicalize_margin_trim("block-end"), Some("block-end"));
        assert_eq!(
            canonicalize_margin_trim("block-start block-end"),
            Some("block")
        );
        assert_eq!(
            canonicalize_margin_trim("block-end block-start"),
            Some("block")
        );
        assert_eq!(canonicalize_margin_trim("inline"), None);
    }

    #[test]
    fn canonicalizes_webkit_perspective_unitless_lengths() {
        assert_eq!(
            canonicalize_inline_value("-webkit-perspective", "1000"),
            "1000px"
        );
        assert_eq!(
            canonicalize_inline_value("-webkit-perspective", "25"),
            "25px"
        );
        assert_eq!(
            canonicalize_inline_value("-webkit-perspective", "12px"),
            "12px"
        );
        assert_eq!(
            canonicalize_inline_value("-webkit-perspective", "3.5em"),
            "3.5em"
        );
        assert_eq!(
            canonicalize_inline_value("-webkit-perspective", "none"),
            "none"
        );
    }

    #[test]
    fn canonicalizes_inset_block_and_inline_values() {
        for (prop, input, expected) in [
            ("inset-block-start", "auto", "auto"),
            ("inset-block-end", "-10px", "-10px"),
            ("inset-inline-start", "-20%", "-20%"),
            (
                "inset-inline-end",
                "calc(10px - 0.5em)",
                "calc(-0.5em + 10px)",
            ),
            ("inset-block", "auto", "auto"),
            ("inset-block", "-10px", "-10px"),
            (
                "inset-block",
                "calc(10px - 0.5em) -20%",
                "calc(-0.5em + 10px) -20%",
            ),
            ("inset-block", "auto auto", "auto"),
            ("inset-inline", "-20%", "-20%"),
            ("inset-inline", "calc(10px - 0.5em)", "calc(-0.5em + 10px)"),
            ("inset-inline", "-10px auto", "-10px auto"),
            (
                "inset-inline",
                "auto calc(10px + 0.5em)",
                "auto calc(0.5em + 10px)",
            ),
        ] {
            assert_eq!(
                canonicalize_inline_value(prop, input),
                expected,
                "{prop}: {input}"
            );
        }
    }

    #[test]
    fn serializes_border_color_and_width_four_sides_shorthands() {
        assert_eq!(
            get_four_sides_shorthand(
                "border-color: rgb(1, 1, 1) rgb(2, 2, 2) rgb(3, 3, 3) rgb(4, 4, 4)",
                "border-color",
                four_sides_longhands("border-color").unwrap()
            ),
            "rgb(1, 1, 1) rgb(2, 2, 2) rgb(3, 3, 3) rgb(4, 4, 4)"
        );
        assert_eq!(
            get_four_sides_shorthand(
                "border-width: 1px 2px 3px 4px",
                "border-width",
                four_sides_longhands("border-width").unwrap()
            ),
            "1px 2px 3px 4px"
        );
        assert_eq!(
            get_four_sides_shorthand(
                "border-color: rgb(1, 1, 1) not-a-color",
                "border-color",
                four_sides_longhands("border-color").unwrap()
            ),
            ""
        );
        assert_eq!(
            get_four_sides_shorthand(
                "border-width: 1px -2px",
                "border-width",
                four_sides_longhands("border-width").unwrap()
            ),
            ""
        );
    }
}
