//! Inline CSS value canonicalization helpers for `CSSStyleDeclaration`.

use std::borrow::Cow;

pub(super) fn is_inline_color_prop(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "color"
            | "background-color"
            | "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "border-block-start-color"
            | "border-block-end-color"
            | "border-inline-start-color"
            | "border-inline-end-color"
            | "outline-color"
            | "text-decoration-color"
            | "caret-color"
            | "accent-color"
            | "column-rule-color"
            | "flood-color"
            | "lighting-color"
    )
}

pub(super) fn canonicalize_inline_value(key: &str, value: &str) -> Cow<'static, str> {
    if is_inline_color_prop(key)
        && !super::style_shorthands::has_deferred_color_fn_cqw(value)
        && let Some(canon) = crate::css::canonicalize_inline_color(value)
    {
        return Cow::Owned(canon);
    }
    let k = key.to_ascii_lowercase();
    let early = match k.as_str() {
        "-webkit-perspective" => value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|_| Cow::Owned(format!("{}px", value.trim()))),
        "columns" => canonicalize_columns_shorthand(value).map(Cow::Owned),
        "background-position" => canonicalize_background_position(value).map(Cow::Owned),
        "word-spacing" => Some(Cow::Owned(canonicalize_width_token(value))),
        "margin-trim" => canonicalize_margin_trim(value).map(Cow::Borrowed),
        "color-interpolation-filters" => match value.trim().to_ascii_lowercase().as_str() {
            "srgb" => Some(Cow::Borrowed("srgb")),
            "linearrgb" => Some(Cow::Borrowed("linearrgb")),
            _ => None,
        },
        "text-box" => canonicalize_text_box(value).map(Cow::Owned),
        "font-variant-east-asian" => canonicalize_east_asian_inline(value).map(Cow::Owned),
        _ => None,
    };
    if let Some(c) = early {
        return c;
    }
    if let Some(c) = crate::css::canonicalize_calc_length(value) {
        return Cow::Owned(c);
    }
    let late = match k.as_str() {
        "transform" => canonicalize_transform_math(value).map(Cow::Owned),
        "filter" | "backdrop-filter" => {
            crate::css::canonicalize_filter_value(value).map(Cow::Owned)
        }
        "display" => crate::css::normalize_display_value(value).map(Cow::Borrowed),
        "font-palette" => crate::css::canonicalize_palette_mix(value).map(Cow::Owned),
        "counter-increment" => crate::css::canonicalize_counter_ops(value, 1).map(Cow::Owned),
        "counter-reset" | "counter-set" => {
            crate::css::canonicalize_counter_ops(value, 0).map(Cow::Owned)
        }
        "cursor" => super::style_shorthands::canonicalize_cursor_value(value).map(Cow::Owned),
        "animation-range" => {
            super::style_shorthands::canonicalize_animation_range(value).map(Cow::Owned)
        }
        "background-image"
        | "content"
        | "border-image-source"
        | "list-style-image"
        | "mask-image" => crate::css::canonicalize_image_set(value, true)
            .or_else(|| crate::css::canonicalize_gradient(value))
            .map(Cow::Owned),
        _ => canonicalize_logical_border_prop(&k, value).map(Cow::Owned),
    };
    late.or_else(|| super::style_shorthands::canonicalize_decimal_token(key, value).map(Cow::Owned))
        .unwrap_or_else(|| Cow::Owned(value.to_owned()))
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

fn canonicalize_logical_border_prop(k: &str, value: &str) -> Option<String> {
    match k {
        "border-block-color" | "border-inline-color" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => crate::css::canonicalize_inline_color(a),
                [a, b] => Some(collapse_pair(
                    &crate::css::canonicalize_inline_color(a)?,
                    &crate::css::canonicalize_inline_color(b)?,
                )),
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
                [a, b] => Some(collapse_pair(
                    &canonicalize_width_token(a),
                    &canonicalize_width_token(b),
                )),
                _ => None,
            }
        }
        "inset" => {
            let toks = split_top_level_ws(value.trim());
            let [t, r, b, l] = match toks.as_slice() {
                [a] => [*a, *a, *a, *a],
                [v, h] => [*v, *h, *v, *h],
                [t, h, b] => [*t, *h, *b, *h],
                [t, r, b, l] => [*t, *r, *b, *l],
                _ => return None,
            };
            Some(format_four_sides_shortest(
                &canonicalize_width_token(t),
                &canonicalize_width_token(r),
                &canonicalize_width_token(b),
                &canonicalize_width_token(l),
            ))
        }
        "border-inline"
        | "border-inline-start"
        | "border-inline-end"
        | "border-block"
        | "border-block-start"
        | "border-block-end" => canonicalize_border_shorthand(value),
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

fn canonicalize_border_shorthand(value: &str) -> Option<String> {
    let toks = split_top_level_ws(value.trim());
    if toks.is_empty() || toks.len() > 3 {
        return None;
    }
    let (mut width, mut style, mut color) = (None::<String>, None::<String>, None::<String>);
    for tok in toks {
        let lower = tok.to_ascii_lowercase();
        let is_style = matches!(
            lower.as_str(),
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
        );
        if style.is_none() && is_style {
            style = Some(lower);
        } else if color.is_none()
            && let Some(c) = crate::css::canonicalize_inline_color(tok)
        {
            color = Some(c);
        } else if width.is_none() {
            width = Some(canonicalize_width_token(tok));
        } else {
            return None;
        }
    }
    let out: Vec<String> = [width, style, color].into_iter().flatten().collect();
    (!out.is_empty()).then(|| out.join(" "))
}

pub(super) fn expand_list_style_inline(value: &str) -> Option<Vec<(&'static str, String)>> {
    let ls = crate::css::ParsedListStyle::parse(value)?;
    let img = crate::css::format_single_background_image_with_scheme(&ls.image, false);
    Some(vec![
        ("list-style-type", ls.list_type.to_css()),
        ("list-style-position", ls.position.as_str().to_owned()),
        ("list-style-image", img),
    ])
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
    let mut push_arg = |arg: &str| match crate::css::canonicalize_calc_length(arg) {
        Some(c) => {
            parts.push(c);
            changed = true;
        }
        None => parts.push(arg.to_owned()),
    };
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                push_arg(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    push_arg(inner[start..].trim());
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
    match shorthand.to_ascii_lowercase().as_str() {
        "padding" => Some([
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ]),
        "margin" => Some(["margin-top", "margin-right", "margin-bottom", "margin-left"]),
        "border-color" => Some([
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ]),
        "border-width" => Some([
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ]),
        _ => None,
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
    enum SideVal {
        Concrete(String),
        VarPending(String),
    }
    let set_side = |slot: &mut Option<(SideVal, bool)>, val: SideVal, imp: bool| {
        if slot.as_ref().is_none_or(|(_, old_imp)| imp && !*old_imp) {
            *slot = Some((val, imp));
        }
    };
    let mut vals: [Option<(SideVal, bool)>; 4] = [None, None, None, None];
    for part in crate::css::split_declarations(css).rev() {
        let Some((k, raw_v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, raw_v) = (k.trim(), raw_v.trim());
        if k.is_empty() || raw_v.is_empty() {
            continue;
        }
        let (v, imp) = super::style::split_important(raw_v);
        if v.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case(key) {
            if let Some(pairs) = expand_four_sides_inline(k, v) {
                if pairs
                    .iter()
                    .all(|(lh, lv)| crate::css::validate_property_value(lh, lv))
                {
                    for (i, (_, pv)) in pairs.into_iter().enumerate() {
                        set_side(&mut vals[i], SideVal::Concrete(pv), imp);
                    }
                }
            } else if crate::css::validate_property_value(k, v) {
                for slot in &mut vals {
                    set_side(slot, SideVal::VarPending(v.to_owned()), imp);
                }
            }
        } else {
            for (i, name) in names.iter().enumerate() {
                if k.eq_ignore_ascii_case(name) {
                    set_side(&mut vals[i], SideVal::Concrete(v.to_owned()), imp);
                    break;
                }
            }
        }
    }
    match &vals {
        [
            Some((SideVal::VarPending(a), _)),
            Some((SideVal::VarPending(b), _)),
            Some((SideVal::VarPending(c), _)),
            Some((SideVal::VarPending(d), _)),
        ] if a == b && b == c && c == d => a.clone(),
        [
            Some((SideVal::Concrete(t), _)),
            Some((SideVal::Concrete(r), _)),
            Some((SideVal::Concrete(b), _)),
            Some((SideVal::Concrete(l), _)),
        ] => format_four_sides_shortest(t, r, b, l),
        _ => String::new(),
    }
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
    if first == '-' {
        let Some(second) = chars.next() else {
            return false;
        };
        if !second.is_ascii_alphabetic() && second != '_' && second != '-' && second.is_ascii() {
            return false;
        }
    } else if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii())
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
    match shorthand.to_ascii_lowercase().as_str() {
        "margin-block" => Some(("margin-block-start", "margin-block-end")),
        "margin-inline" => Some(("margin-inline-start", "margin-inline-end")),
        "padding-block" => Some(("padding-block-start", "padding-block-end")),
        "padding-inline" => Some(("padding-inline-start", "padding-inline-end")),
        "border-inline-color" => Some(("border-inline-start-color", "border-inline-end-color")),
        "border-block-color" => Some(("border-block-start-color", "border-block-end-color")),
        "border-inline-width" => Some(("border-inline-start-width", "border-inline-end-width")),
        "border-block-width" => Some(("border-block-start-width", "border-block-end-width")),
        _ => None,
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

type PairExpandFn = fn(&str, &str) -> Option<Vec<(&'static str, String)>>;

fn get_pair_shorthand(
    css: &str,
    key: &str,
    start_name: &str,
    end_name: &str,
    expand: PairExpandFn,
    format: fn(&str, &str) -> String,
) -> String {
    let (mut start, mut end) = (None::<String>, None::<String>);
    for part in crate::css::split_declarations(css).rev() {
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
            if let Some(pairs) = expand(k, v) {
                let s = start.get_or_insert_with(|| pairs[0].1.clone());
                let e = end.get_or_insert_with(|| pairs[1].1.clone());
                return format(s, e);
            }
        } else if start.is_none() && k.eq_ignore_ascii_case(start_name) {
            start = Some(v.to_owned());
        } else if end.is_none() && k.eq_ignore_ascii_case(end_name) {
            end = Some(v.to_owned());
        }
        if let (Some(s), Some(e)) = (&start, &end) {
            return format(s, e);
        }
    }
    String::new()
}

pub(super) fn get_logical_pair_shorthand(
    css: &str,
    key: &str,
    start_name: &str,
    end_name: &str,
) -> String {
    get_pair_shorthand(
        css,
        key,
        start_name,
        end_name,
        expand_logical_pair_inline,
        collapse_pair,
    )
}

pub(super) fn get_grid_placement_shorthand(
    css: &str,
    key: &str,
    start_name: &str,
    end_name: &str,
) -> String {
    get_pair_shorthand(
        css,
        key,
        start_name,
        end_name,
        expand_grid_placement_inline,
        format_grid_placement_shortest,
    )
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
            super::super::style_shorthands::get_column_rule_shorthand(
                "column-rule-width: 10px; column-rule-style: none; column-rule-color: currentcolor"
            ),
            "10px"
        );
        assert_eq!(
            super::super::style_shorthands::get_column_rule_shorthand(
                "column-rule-width: medium; column-rule-style: hidden; column-rule-color: currentcolor"
            ),
            "hidden"
        );
        assert_eq!(
            super::super::style_shorthands::get_column_rule_shorthand(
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

    #[test]
    fn expands_list_style_shorthand_inline() {
        assert_eq!(
            expand_list_style_inline("square url(\"https://127.0.0.1/\") inside"),
            Some(vec![
                ("list-style-type", "square".to_owned()),
                ("list-style-position", "inside".to_owned()),
                ("list-style-image", "url(\"https://127.0.0.1/\")".to_owned()),
            ])
        );
    }

    #[test]
    fn canonicalizes_inset_and_border_inline_shorthands() {
        for (prop, input, expected) in [
            ("inset", "auto auto", "auto"),
            ("inset", "auto auto auto", "auto"),
            ("inset", "auto auto auto auto", "auto"),
            (
                "inset",
                "10px calc(10px - 0.5em) -30px",
                "10px calc(-0.5em + 10px) -30px",
            ),
            (
                "border-inline-start",
                "green double thin",
                "thin double green",
            ),
            (
                "border-inline-end",
                "calc(10px - 0.5em) dotted red",
                "calc(-0.5em + 10px) dotted red",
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
    fn expands_and_reconstructs_padding_logical_pairs() {
        assert_eq!(
            expand_logical_pair_inline("padding-inline", "1px"),
            Some(vec![
                ("padding-inline-start", "1px".to_owned()),
                ("padding-inline-end", "1px".to_owned()),
            ])
        );
        assert_eq!(
            expand_logical_pair_inline("padding-block", "1px 2px"),
            Some(vec![
                ("padding-block-start", "1px".to_owned()),
                ("padding-block-end", "2px".to_owned()),
            ])
        );
        assert_eq!(
            get_logical_pair_shorthand(
                "padding-inline-start: 1px; padding-inline-end: 1px",
                "padding-inline",
                "padding-inline-start",
                "padding-inline-end"
            ),
            "1px"
        );
    }

    #[test]
    fn four_sides_shorthand_respects_important_with_var() {
        let names = ["margin-top", "margin-right", "margin-bottom", "margin-left"];
        assert_eq!(
            get_four_sides_shorthand("margin: var(--prop); margin-top: 10px", "margin", names),
            ""
        );
        assert_eq!(
            get_four_sides_shorthand(
                "margin: var(--prop) !important; margin-top: 10px",
                "margin",
                names
            ),
            "var(--prop)"
        );
        assert_eq!(
            get_four_sides_shorthand(
                "margin: var(--prop); margin-top: 10px !important",
                "margin",
                names
            ),
            ""
        );
    }

    #[test]
    fn grid_placement_rejects_negative_integer_as_ident() {
        assert!(!is_inline_grid_ident("-10"));
        assert!(!is_inline_grid_ident("-"));
        assert!(is_inline_grid_ident("-foo"));
        assert!(is_inline_grid_ident("--custom"));
        assert!(is_inline_grid_ident("last"));
        assert_eq!(format_grid_placement_shortest("-10", "auto"), "-10");
        assert_eq!(format_grid_placement_shortest("last", "auto"), "last");
        assert_eq!(format_grid_placement_shortest("last", "last"), "last");
    }
}
