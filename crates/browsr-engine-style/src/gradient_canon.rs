//! Strict CSS Images 4 gradient parser and canonical serializer (including color interpolation).

use super::flex_grid::split_top_level_whitespace;
use super::values::split_top_level_commas;

/// Canonicalize a CSS Images 4 gradient function call (`linear-gradient`, `radial-gradient`,
/// `conic-gradient`, and `repeating-*-gradient`).
#[must_use]
pub fn canonicalize_gradient(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let open = trimmed.find('(')?;
    let close = open + find_closing_paren(trimmed.get(open..)?)?;
    if !trimmed.get(close + 1..)?.trim().is_empty() {
        return None;
    }
    let name = trimmed.get(..open)?.trim().to_ascii_lowercase();
    let inner = trimmed.get(open + 1..close)?.trim();
    if inner.is_empty() {
        return None;
    }
    let args = split_top_level_commas(inner);
    let (kind, is_repeating) = match name.as_str() {
        "linear-gradient" => (GradKind::Linear, false),
        "repeating-linear-gradient" => (GradKind::Linear, true),
        "radial-gradient" => (GradKind::Radial, false),
        "repeating-radial-gradient" => (GradKind::Radial, true),
        "conic-gradient" => (GradKind::Conic, false),
        "repeating-conic-gradient" => (GradKind::Conic, true),
        _ => return None,
    };
    let _ = is_repeating;
    let first = args.first()?.trim();
    let (spec, raw_interp, stop_args) = match parse_prelude(kind, first) {
        Some((s, interp)) => (s, interp, &args[1..]),
        None => {
            if has_invalid_prelude_keyword(kind, first) {
                return None;
            }
            (String::new(), None, &args[..])
        }
    };
    if stop_args.is_empty() {
        return None;
    }
    let has_non_legacy = stop_args.iter().any(|s| is_non_legacy_stop(s));
    let interp = raw_interp.and_then(|m| {
        let default = if has_non_legacy { "oklab" } else { "srgb" };
        (m != default).then_some(m)
    });
    let stops = stop_args
        .iter()
        .map(|s| canonicalize_specified_stop(s))
        .collect::<Vec<_>>()
        .join(", ");
    let body = match (spec.is_empty(), interp) {
        (true, None) => stops,
        (true, Some(m)) => format!("in {m}, {stops}"),
        (false, None) => format!("{spec}, {stops}"),
        (false, Some(m)) => format!("{spec} in {m}, {stops}"),
    };
    Some(format!("{name}({body})"))
}

fn has_invalid_prelude_keyword(kind: GradKind, prelude: &str) -> bool {
    let toks = split_top_level_whitespace(prelude);
    if toks.iter().any(|tok| tok.eq_ignore_ascii_case("in")) {
        return true;
    }
    matches!(kind, GradKind::Radial | GradKind::Conic)
        && toks.iter().any(|tok| tok.eq_ignore_ascii_case("at"))
}

/// Canonicalize a CSS Images 4 gradient to its computed-value serialization (resolving color stops
/// via CSS Color 4, relative length units to `px`, and position keywords to percentages).
#[must_use]
pub(super) fn canonicalize_computed_gradient(
    value: &str,
    ctx: super::color_spaces::ColorParseContext,
    font_size_px: f64,
) -> Option<String> {
    let trimmed = value.trim();
    let open = trimmed.find('(')?;
    let close = open + find_closing_paren(trimmed.get(open..)?)?;
    if !trimmed.get(close + 1..)?.trim().is_empty() {
        return None;
    }
    let name = trimmed.get(..open)?.trim().to_ascii_lowercase();
    let inner = trimmed.get(open + 1..close)?.trim();
    if inner.is_empty() {
        return None;
    }
    let args = split_top_level_commas(inner);
    let kind = match name.as_str() {
        "linear-gradient" | "repeating-linear-gradient" => GradKind::Linear,
        "radial-gradient" | "repeating-radial-gradient" => GradKind::Radial,
        "conic-gradient" | "repeating-conic-gradient" => GradKind::Conic,
        _ => return None,
    };
    let fs = if font_size_px.is_finite() && font_size_px > 0.0 {
        font_size_px
    } else {
        16.0
    };
    let first = args.first()?.trim();
    let (spec, raw_interp, stop_args) = match parse_computed_prelude(kind, first, fs) {
        Some((s, interp)) => (s, interp, &args[1..]),
        None => {
            if has_invalid_prelude_keyword(kind, first) {
                return None;
            }
            (String::new(), None, &args[..])
        }
    };
    if stop_args.is_empty() {
        return None;
    }
    let has_non_legacy = stop_args.iter().any(|s| is_non_legacy_stop(s));
    let interp = raw_interp.and_then(|m| {
        let default = if has_non_legacy { "oklab" } else { "srgb" };
        (m != default).then_some(m)
    });
    let mut formatted_stops = Vec::with_capacity(stop_args.len());
    for stop in stop_args {
        let toks = split_top_level_whitespace(stop.trim());
        let first_tok = *toks.first()?;
        if let Some(color_str) =
            super::color_value::format_computed_color_with_font_size(first_tok, ctx, fs)
        {
            if toks.len() == 1 {
                formatted_stops.push(color_str);
            } else {
                formatted_stops.push(format!("{color_str} {}", toks[1..].join(" ")));
            }
        } else {
            formatted_stops.push(stop.trim().to_owned());
        }
    }
    let stops = formatted_stops.join(", ");
    let body = match (spec.is_empty(), interp) {
        (true, None) => stops,
        (true, Some(m)) => format!("in {m}, {stops}"),
        (false, None) => format!("{spec}, {stops}"),
        (false, Some(m)) => format!("{spec} in {m}, {stops}"),
    };
    Some(format!("{name}({body})"))
}

fn canonicalize_specified_stop(stop: &str) -> String {
    let trimmed = stop.trim();
    let toks = split_top_level_whitespace(trimmed);
    let Some(&first) = toks.first() else {
        return trimmed.to_owned();
    };
    let canon_first = super::color::canonicalize_inline_color(first)
        .or_else(|| canonicalize_stop_calc(first))
        .unwrap_or_else(|| first.to_owned());
    if toks.len() == 1 {
        return canon_first;
    }
    let mut out = Vec::with_capacity(toks.len());
    out.push(canon_first);
    for &tok in &toks[1..] {
        out.push(canonicalize_stop_calc(tok).unwrap_or_else(|| tok.to_owned()));
    }
    out.join(" ")
}

fn canonicalize_stop_calc(tok: &str) -> Option<String> {
    let lower = tok.trim().to_ascii_lowercase();
    let inner = lower.strip_prefix("calc(")?.strip_suffix(')')?;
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
    Some(format!("calc({out})"))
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

fn parse_computed_prelude(
    kind: GradKind,
    prelude: &str,
    font_size_px: f64,
) -> Option<(String, Option<String>)> {
    let (interp, rest) = extract_strict_interpolation(prelude)?;
    if rest.trim().is_empty() && interp.is_none() {
        return None;
    }
    let spec = match kind {
        GradKind::Linear => normalize_linear_spec(&rest)?,
        GradKind::Radial => normalize_radial_computed(&rest, font_size_px)?,
        GradKind::Conic => normalize_conic_computed(&rest, font_size_px)?,
    };
    Some((spec, interp))
}

fn normalize_radial_computed(spec: &str, font_size_px: f64) -> Option<String> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(String::new());
    }
    let (shape_part, pos_part) = split_at_keyword(s);
    let toks = split_top_level_whitespace(shape_part);
    let mut shape: Option<&str> = None;
    let mut dims = Vec::new();
    let mut size_kw: Option<&str> = None;
    for tok in toks {
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "circle" if shape.is_none() => shape = Some("circle"),
            "ellipse" if shape.is_none() => shape = Some("ellipse"),
            "closest-side" | "farthest-side" | "closest-corner" | "farthest-corner"
                if size_kw.is_none() && dims.is_empty() =>
            {
                size_kw = Some(match lower.as_str() {
                    "closest-side" => "closest-side",
                    "farthest-side" => "farthest-side",
                    "closest-corner" => "closest-corner",
                    _ => "farthest-corner",
                });
            }
            _ if size_kw.is_none() && is_len_pct_token(&lower) => {
                dims.push(resolve_len_pct_computed(&lower, font_size_px));
            }
            _ => return None,
        }
    }
    let mut out = Vec::new();
    if dims.len() == 2 {
        if shape == Some("circle") {
            return None;
        }
        out.extend(dims);
    } else if dims.len() == 1 {
        if shape == Some("ellipse") {
            return None;
        }
        out.push(dims[0].clone());
    } else if !dims.is_empty() {
        return None;
    } else {
        if shape == Some("circle") {
            out.push("circle".to_owned());
        }
        if let Some(kw) = size_kw
            && kw != "farthest-corner"
        {
            out.push(kw.to_owned());
        }
    }
    if let Some(pos) = pos_part {
        let p = resolve_pos_computed(pos, font_size_px)?;
        out.push(format!("at {p}"));
    }
    if out.is_empty() && shape != Some("ellipse") && size_kw != Some("farthest-corner") {
        return None;
    }
    Some(out.join(" "))
}

fn normalize_conic_computed(spec: &str, font_size_px: f64) -> Option<String> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(String::new());
    }
    let (from_part, pos_part) = split_at_keyword(s);
    let mut out = Vec::new();
    let ftoks = split_top_level_whitespace(from_part);
    match ftoks.as_slice() {
        [] => {}
        [kw, ang] if kw.eq_ignore_ascii_case("from") && is_angle_token(ang) => {
            out.push(format!("from {}", ang.to_ascii_lowercase()));
        }
        _ => return None,
    }
    if let Some(pos) = pos_part {
        let p = resolve_pos_computed(pos, font_size_px)?;
        out.push(format!("at {p}"));
    }
    if out.is_empty() {
        return None;
    }
    Some(out.join(" "))
}

fn resolve_pos_computed(pos: &str, font_size_px: f64) -> Option<String> {
    let toks = split_top_level_whitespace(pos.trim());
    let resolved = super::background_props_parse::parse_strict_position_tokens(&toks)?;
    let fmt = |len: super::types::Length| match len {
        super::types::Length::Px(px) => format!("{}px", fmt_num_grad(f64::from(px))),
        super::types::Length::Percent(pct) => format!("{}%", fmt_num_grad(f64::from(pct))),
        _ => "0%".to_owned(),
    };
    let _ = font_size_px;
    Some(format!("{} {}", fmt(resolved.x), fmt(resolved.y)))
}

fn resolve_len_pct_computed(tok: &str, font_size_px: f64) -> String {
    if let Some(em) = tok.strip_suffix("em")
        && let Ok(v) = em.trim().parse::<f64>()
    {
        return format!("{}px", fmt_num_grad(v * font_size_px));
    }
    if let Some(rem) = tok.strip_suffix("rem")
        && let Ok(v) = rem.trim().parse::<f64>()
    {
        return format!("{}px", fmt_num_grad(v * 16.0));
    }
    tok.to_owned()
}

fn fmt_num_grad(v: f64) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

#[derive(Clone, Copy)]
enum GradKind {
    Linear,
    Radial,
    Conic,
}

fn parse_prelude(kind: GradKind, prelude: &str) -> Option<(String, Option<String>)> {
    let (interp, rest) = extract_strict_interpolation(prelude)?;
    if rest.trim().is_empty() && interp.is_none() {
        return None;
    }
    let spec = match kind {
        GradKind::Linear => normalize_linear_spec(&rest)?,
        GradKind::Radial => normalize_radial_spec(&rest)?,
        GradKind::Conic => normalize_conic_spec(&rest)?,
    };
    Some((spec, interp))
}

fn extract_strict_interpolation(prelude: &str) -> Option<(Option<String>, String)> {
    let toks = split_top_level_whitespace(prelude);
    let Some(in_idx) = toks.iter().position(|t| t.eq_ignore_ascii_case("in")) else {
        return Some((None, prelude.trim().to_owned()));
    };
    let (method, consumed) = parse_interp_method(toks.get(in_idx + 1..)?)?;
    let after = in_idx + 1 + consumed;
    if in_idx > 0 && after < toks.len() {
        return None;
    }
    let mut rem = Vec::with_capacity(toks.len().saturating_sub(1 + consumed));
    rem.extend_from_slice(&toks[..in_idx]);
    rem.extend_from_slice(&toks[after..]);
    Some((Some(method), rem.join(" ")))
}

fn parse_interp_method(tokens: &[&str]) -> Option<(String, usize)> {
    let cs_lower = tokens.first()?.to_ascii_lowercase();
    let (canon, is_polar) = match cs_lower.as_str() {
        "lab" => ("lab", false),
        "oklab" => ("oklab", false),
        "srgb" => ("srgb", false),
        "srgb-linear" => ("srgb-linear", false),
        "display-p3" => ("display-p3", false),
        "display-p3-linear" => ("display-p3-linear", false),
        "a98-rgb" => ("a98-rgb", false),
        "prophoto-rgb" => ("prophoto-rgb", false),
        "rec2020" => ("rec2020", false),
        "xyz" | "xyz-d65" => ("xyz-d65", false),
        "xyz-d50" => ("xyz-d50", false),
        "hsl" => ("hsl", true),
        "hwb" => ("hwb", true),
        "lch" => ("lch", true),
        "oklch" => ("oklch", true),
        _ => return None,
    };
    if is_polar
        && let (Some(mode), Some(hue_kw)) = (tokens.get(1), tokens.get(2))
        && hue_kw.eq_ignore_ascii_case("hue")
    {
        return match mode.to_ascii_lowercase().as_str() {
            "shorter" => Some((canon.to_owned(), 3)),
            "longer" => Some((format!("{canon} longer hue"), 3)),
            "increasing" => Some((format!("{canon} increasing hue"), 3)),
            "decreasing" => Some((format!("{canon} decreasing hue"), 3)),
            _ => None,
        };
    }
    if let Some(next) = tokens.get(1)
        && matches!(
            next.to_ascii_lowercase().as_str(),
            "shorter" | "longer" | "increasing" | "decreasing" | "hue"
        )
    {
        return None;
    }
    Some((canon.to_owned(), 1))
}

fn normalize_linear_spec(spec: &str) -> Option<String> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(String::new());
    }
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("to ") {
        let toks = split_top_level_whitespace(rest);
        let valid = !toks.is_empty()
            && toks.len() <= 2
            && toks
                .iter()
                .all(|t| matches!(*t, "top" | "bottom" | "left" | "right"));
        if !valid {
            return None;
        }
        return if toks.as_slice() == ["bottom"] {
            Some(String::new())
        } else {
            Some(format!("to {}", toks.join(" ")))
        };
    }
    is_angle_token(&lower).then_some(lower)
}

fn normalize_radial_spec(spec: &str) -> Option<String> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(String::new());
    }
    let (shape_part, pos_part) = split_at_keyword(s);
    let toks = split_top_level_whitespace(shape_part);
    let mut shape: Option<&str> = None;
    let mut dims = Vec::new();
    let mut size_kw: Option<&str> = None;
    for tok in toks {
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "circle" if shape.is_none() => shape = Some("circle"),
            "ellipse" if shape.is_none() => shape = Some("ellipse"),
            "closest-side" | "farthest-side" | "closest-corner" | "farthest-corner"
                if size_kw.is_none() && dims.is_empty() =>
            {
                size_kw = Some(match lower.as_str() {
                    "closest-side" => "closest-side",
                    "farthest-side" => "farthest-side",
                    "closest-corner" => "closest-corner",
                    _ => "farthest-corner",
                });
            }
            _ if size_kw.is_none() && is_len_pct_token(&lower) => dims.push(lower),
            _ => return None,
        }
    }
    let mut out = Vec::new();
    if dims.len() == 2 {
        if shape == Some("circle") {
            return None;
        }
        out.extend(dims);
    } else if dims.len() == 1 {
        if shape == Some("ellipse") {
            return None;
        }
        out.push(dims[0].clone());
    } else if !dims.is_empty() {
        return None;
    } else {
        if let Some(sh) = shape
            && sh == "circle"
        {
            out.push("circle".to_owned());
        }
        if let Some(kw) = size_kw
            && kw != "farthest-corner"
        {
            out.push(kw.to_owned());
        }
    }
    let mut had_default_pos = false;
    if let Some(pos) = pos_part {
        let p = pos.trim();
        if p.is_empty() {
            return None;
        }
        let toks = split_top_level_whitespace(p);
        super::background_props_parse::parse_strict_position_tokens(&toks)?;
        if toks.iter().all(|t| t.eq_ignore_ascii_case("center")) {
            had_default_pos = true;
        } else {
            out.push(format!("at {p}"));
        }
    }
    if out.is_empty()
        && shape != Some("ellipse")
        && size_kw != Some("farthest-corner")
        && !had_default_pos
    {
        return None;
    }
    Some(out.join(" "))
}

fn normalize_conic_spec(spec: &str) -> Option<String> {
    let s = spec.trim();
    if s.is_empty() {
        return Some(String::new());
    }
    let (from_part, pos_part) = split_at_keyword(s);
    let mut out = Vec::new();
    let ftoks = split_top_level_whitespace(from_part);
    match ftoks.as_slice() {
        [] => {}
        [kw, ang] if kw.eq_ignore_ascii_case("from") && is_angle_token(ang) => {
            out.push(format!("from {}", ang.to_ascii_lowercase()));
        }
        _ => return None,
    }
    let mut had_default_pos = false;
    if let Some(pos) = pos_part {
        let p = pos.trim();
        if p.is_empty() {
            return None;
        }
        let toks = split_top_level_whitespace(p);
        super::background_props_parse::parse_strict_position_tokens(&toks)?;
        if toks.iter().all(|t| t.eq_ignore_ascii_case("center")) {
            had_default_pos = true;
        } else {
            out.push(format!("at {p}"));
        }
    }
    if out.is_empty() && !had_default_pos {
        return None;
    }
    Some(out.join(" "))
}

fn split_at_keyword(s: &str) -> (&str, Option<&str>) {
    let mut offset = 0usize;
    for tok in s.split_ascii_whitespace() {
        if let Some(pos) = s[offset..].find(tok) {
            let start = offset + pos;
            if tok.eq_ignore_ascii_case("at") {
                return (s[..start].trim(), Some(s[start + tok.len()..].trim()));
            }
            offset = start + tok.len();
        }
    }
    (s.trim(), None)
}

fn is_non_legacy_stop(stop: &str) -> bool {
    let first = split_top_level_whitespace(stop)
        .first()
        .copied()
        .unwrap_or("")
        .to_ascii_lowercase();
    first.starts_with("color(")
        || first.starts_with("lab(")
        || first.starts_with("lch(")
        || first.starts_with("oklab(")
        || first.starts_with("oklch(")
        || first.starts_with("color-mix(")
}

fn is_angle_token(tok: &str) -> bool {
    let l = tok.to_ascii_lowercase();
    let num = l
        .strip_suffix("deg")
        .or_else(|| l.strip_suffix("turn"))
        .or_else(|| l.strip_suffix("grad"))
        .or_else(|| l.strip_suffix("rad"));
    num.is_some_and(|n| n.trim().parse::<f64>().is_ok_and(f64::is_finite))
}

fn is_len_pct_token(tok: &str) -> bool {
    let l = tok.to_ascii_lowercase();
    for unit in [
        "px", "em", "rem", "%", "vw", "vh", "vmin", "vmax", "ch", "ex", "pt", "cm", "mm", "in",
        "pc",
    ] {
        if let Some(n) = l.strip_suffix(unit) {
            return n.trim().parse::<f64>().is_ok_and(f64::is_finite);
        }
    }
    l == "0"
}

fn find_closing_paren(src: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (idx, ch) in src.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_gradient_interpolation_methods() {
        assert_eq!(
            canonicalize_gradient("linear-gradient(in srgb, red, blue)").as_deref(),
            Some("linear-gradient(red, blue)")
        );
        assert_eq!(
            canonicalize_gradient("linear-gradient(in oklab, color(srgb 1 0 0), blue)").as_deref(),
            Some("linear-gradient(color(srgb 1 0 0), blue)")
        );
        assert_eq!(
            canonicalize_gradient("linear-gradient(in xyz 30deg, red, blue)").as_deref(),
            Some("linear-gradient(30deg in xyz-d65, red, blue)")
        );
        assert_eq!(
            canonicalize_gradient(
                "linear-gradient(in oklch shorter hue to right bottom, red, 50%, blue)"
            )
            .as_deref(),
            Some("linear-gradient(to right bottom in oklch, red, 50%, blue)")
        );
        assert_eq!(
            canonicalize_gradient("radial-gradient(in lab ellipse 50% 40em, red, blue)").as_deref(),
            Some("radial-gradient(50% 40em in lab, red, blue)")
        );
        assert_eq!(
            canonicalize_gradient("radial-gradient(in srgb at right center, red, blue)").as_deref(),
            Some("radial-gradient(at right center, red, blue)")
        );
        assert_eq!(
            canonicalize_gradient("conic-gradient(in hsl longer hue from 30deg, red, blue)")
                .as_deref(),
            Some("conic-gradient(from 30deg in hsl longer hue, red, blue)")
        );
        assert_eq!(
            canonicalize_gradient("conic-gradient(in srgb at left 10px top 50em, red, blue)")
                .as_deref(),
            Some("conic-gradient(at left 10px top 50em, red, blue)")
        );
        assert_eq!(
            canonicalize_gradient("linear-gradient(in lab invalid, red, blue)"),
            None
        );
    }

    #[test]
    fn rejects_invalid_gradient_positions() {
        let invalid = [
            "radial-gradient(at top 0px, red, blue)",
            "radial-gradient(at 10px 20% circle closest-side, red, blue)",
            "radial-gradient(circle at 10px 20% circle, red, blue)",
            "radial-gradient(at center left 1px, red, blue)",
            "radial-gradient(at center top 2px, red, blue)",
            "radial-gradient(at right 3% center, red, blue)",
            "radial-gradient(at left 4px top, red, blue)",
            "radial-gradient(at right top 5px, red, blue)",
            "radial-gradient(at bottom 6% center, red, blue)",
            "radial-gradient(at bottom 7% left, red, blue)",
            "radial-gradient(at bottom right 8%, red, blue)",
            "conic-gradient(at top 0px, red, blue)",
            "conic-gradient(at right top 5px, red, blue)",
        ];
        for expr in invalid {
            assert_eq!(canonicalize_gradient(expr), None, "must reject: {expr}");
        }
        assert!(canonicalize_gradient("radial-gradient(at top right, red, blue)").is_some());
        assert!(
            canonicalize_gradient("radial-gradient(at left 10px top 20%, red, blue)").is_some()
        );
        assert!(canonicalize_gradient("radial-gradient(at 10px 20%, red, blue)").is_some());
        assert!(canonicalize_gradient("radial-gradient(at top center, red, blue)").is_some());
        assert!(canonicalize_gradient("radial-gradient(at center left, red, blue)").is_some());
    }

    #[test]
    fn canonicalizes_computed_gradients_with_color4_stops() {
        let ctx = super::super::color_spaces::ColorParseContext::default();
        assert_eq!(
            canonicalize_computed_gradient(
                "linear-gradient(in oklab, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("linear-gradient(color(srgb 1 0 0), rgb(0, 0, 255))")
        );
        assert_eq!(
            canonicalize_computed_gradient(
                "linear-gradient(in srgb 30deg, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("linear-gradient(30deg in srgb, color(srgb 1 0 0), rgb(0, 0, 255))")
        );
        assert_eq!(
            canonicalize_computed_gradient(
                "radial-gradient(in lab ellipse 50% 40em, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("radial-gradient(50% 640px in lab, color(srgb 1 0 0), rgb(0, 0, 255))")
        );
        assert_eq!(
            canonicalize_computed_gradient(
                "radial-gradient(in srgb at right center, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("radial-gradient(at 100% 50% in srgb, color(srgb 1 0 0), rgb(0, 0, 255))")
        );
        assert_eq!(
            canonicalize_computed_gradient(
                "conic-gradient(in hsl longer hue from 30deg, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("conic-gradient(from 30deg in hsl longer hue, color(srgb 1 0 0), rgb(0, 0, 255))")
        );
        assert_eq!(
            canonicalize_computed_gradient(
                "conic-gradient(in oklab at left 10px top 50em, color(srgb 1 0 0), blue)",
                ctx,
                16.0
            )
            .as_deref(),
            Some("conic-gradient(at 10px 800px, color(srgb 1 0 0), rgb(0, 0, 255))")
        );
    }

    #[test]
    fn canonicalizes_specified_gradient_colors_and_default_lines() {
        let cases = [
            (
                "linear-gradient(blue, green)",
                "linear-gradient(blue, green)",
            ),
            (
                "linear-gradient(rgb(0 0 255), rgb(0 128 0))",
                "linear-gradient(rgb(0, 0, 255), rgb(0, 128, 0))",
            ),
            (
                "linear-gradient(#0000ff, #008000)",
                "linear-gradient(rgb(0, 0, 255), rgb(0, 128, 0))",
            ),
            (
                "linear-gradient(hsl(240 100% 50%), hsl(120 100% 25%))",
                "linear-gradient(rgb(0, 0, 255), rgb(0, 128, 0))",
            ),
            (
                "linear-gradient(hwb(240 0 0), hwb(120 0 50))",
                "linear-gradient(rgb(0, 0, 255), rgb(0, 128, 0))",
            ),
            (
                "linear-gradient(to bottom, blue, green)",
                "linear-gradient(blue, green)",
            ),
            (
                "radial-gradient(ellipse farthest-corner at center, blue, green)",
                "radial-gradient(blue, green)",
            ),
            (
                "conic-gradient(at center, blue, green)",
                "conic-gradient(blue, green)",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                canonicalize_gradient(input).as_deref(),
                Some(expected),
                "input: {input}"
            );
        }
    }

    #[test]
    fn canonicalizes_conic_gradient_calc_angle_percentage_stops() {
        let cases = [
            (
                "conic-gradient(red, calc(0deg + 100%), blue)",
                "conic-gradient(red, calc(100% + 0deg), blue)",
            ),
            (
                "conic-gradient(red calc(0deg + 100%), blue)",
                "conic-gradient(red calc(100% + 0deg), blue)",
            ),
            (
                "conic-gradient(red calc(90deg + 50%), blue)",
                "conic-gradient(red calc(50% + 90deg), blue)",
            ),
            (
                "conic-gradient(red calc(90deg + 0%), blue)",
                "conic-gradient(red calc(0% + 90deg), blue)",
            ),
            (
                "conic-gradient(red calc(100% - 45deg), blue)",
                "conic-gradient(red calc(100% - 45deg), blue)",
            ),
            (
                "repeating-conic-gradient(red calc(90deg + 50%), blue)",
                "repeating-conic-gradient(red calc(50% + 90deg), blue)",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                canonicalize_gradient(input).as_deref(),
                Some(expected),
                "input: {input}"
            );
        }
    }
}
