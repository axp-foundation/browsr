//! Deferred CSS math formatting helpers for `hsl()` / `hsla()` color expressions.

use super::color_value::parse_angle_f64;
use super::color_value_parse::{normalize_hue, split_lossless_color_args};

/// Return `true` when `value` contains a deferred CSS math expression inside a color function.
pub fn has_deferred_color_calc(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if !lower.contains("calc(") {
        return false;
    }
    lower.contains("em")
        || lower.contains("rem")
        || lower.contains("ex")
        || lower.contains("ch")
        || lower.contains("cap")
        || lower.contains("ic")
        || lower.contains("lh")
        || lower.contains("vw")
        || lower.contains("vh")
        || lower.contains("vmin")
        || lower.contains("vmax")
        || lower.contains("cqw")
        || lower.contains("cqh")
        || lower.contains("cqi")
        || lower.contains("cqb")
        || lower.contains("sign(")
        || lower.contains("abs(")
}

/// Format a deferred `hsl()` / `hsla()` expression containing math terms without losing precision.
pub fn format_deferred_hsl(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let (_, rest) = trimmed.split_once('(')?;
    let inner = rest.strip_suffix(')')?;
    let (ch, a_tok, has_comma) = split_lossless_color_args(inner.trim())?;
    if has_comma
        && ch
            .iter()
            .chain(&a_tok)
            .any(|t| t.eq_ignore_ascii_case("none"))
    {
        return None;
    }
    let h = fmt_deferred_hue(ch[0]);
    let s = fmt_deferred_hsl_comp(ch[1], true);
    let l = fmt_deferred_hsl_comp(ch[2], false);
    let alpha = match a_tok {
        None => String::new(),
        Some(a) => format!(" / {}", fmt_deferred_alpha(a)),
    };
    Some(format!("hsl({h} {s} {l}{alpha})"))
}

fn fmt_deferred_num(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn fmt_deferred_hue(tok: &str) -> String {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return "none".to_owned();
    }
    if t.to_ascii_lowercase().contains("calc(") {
        return reorder_sign_mul(t);
    }
    parse_angle_f64(t).map_or_else(|| t.to_owned(), |d| fmt_deferred_num(normalize_hue(d)))
}

fn reorder_sign_mul(src: &str) -> String {
    let Some(pos) = src.to_ascii_lowercase().find("(sign(") else {
        return src.to_owned();
    };
    let sign_start = pos + 1;
    let Some(sign_close) = find_matching_paren_at(src, sign_start + 5) else {
        return src.to_owned();
    };
    let after = &src[sign_close + 1..];
    let Some(after_star) = after.trim_start().strip_prefix('*') else {
        return src.to_owned();
    };
    let rhs_start = sign_close + 1 + after.len() - after_star.trim_start().len();
    let Some(outer_close) = find_matching_paren_at(src, sign_start) else {
        return src.to_owned();
    };
    if outer_close <= rhs_start {
        return src.to_owned();
    }
    format!(
        "{}({} * {}){}",
        &src[..pos],
        src[rhs_start..outer_close].trim(),
        &src[sign_start..=sign_close],
        &src[outer_close + 1..]
    )
}

fn find_matching_paren_at(src: &str, open_end: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (rel, ch) in src.get(open_end..)?.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(open_end + rel),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn fmt_deferred_hsl_comp(tok: &str, clamp_neg_to_zero: bool) -> String {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return "none".to_owned();
    }
    if t.to_ascii_lowercase().contains("calc(") {
        return reorder_sign_mul(t);
    }
    let raw = t.strip_suffix('%').map_or(t, str::trim);
    match raw.parse::<f64>() {
        Ok(n) if n.is_finite() => fmt_deferred_num(if clamp_neg_to_zero { n.max(0.0) } else { n }),
        _ => t.to_owned(),
    }
}

fn fmt_deferred_alpha(tok: &str) -> String {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return "none".to_owned();
    }
    if t.to_ascii_lowercase().contains("calc(") {
        return reorder_sign_mul(t);
    }
    let (num, div) = t.strip_suffix('%').map_or((t, 1.0), |p| (p.trim(), 100.0));
    match num.parse::<f64>() {
        Ok(n) if n.is_finite() => fmt_deferred_num((n / div).clamp(0.0, 1.0)),
        _ => t.to_owned(),
    }
}
