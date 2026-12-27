//! Parser and canonical serializer for CSS `calc-size()` expressions.

use super::types::ComputedStyle;
use super::units::LengthContext;

fn physical_sizing_prop(property: &str, vertical: bool) -> Option<&'static str> {
    match property {
        "width" => Some("width"),
        "height" => Some("height"),
        "min-width" => Some("min-width"),
        "min-height" => Some("min-height"),
        "max-width" => Some("max-width"),
        "max-height" => Some("max-height"),
        "inline-size" => Some(if vertical { "height" } else { "width" }),
        "block-size" => Some(if vertical { "width" } else { "height" }),
        "min-inline-size" => Some(if vertical { "min-height" } else { "min-width" }),
        "min-block-size" => Some(if vertical { "min-width" } else { "min-height" }),
        "max-inline-size" => Some(if vertical { "max-height" } else { "max-width" }),
        "max-block-size" => Some(if vertical { "max-width" } else { "max-height" }),
        _ => None,
    }
}

/// Store a valid `calc-size()` declaration under its physical sizing key, or clear it on overwrite.
pub(super) fn apply_calc_size_declaration(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    let Some(phys) = physical_sizing_prop(property, style.writing_mode.is_vertical()) else {
        return false;
    };
    if v.starts_with("calc-size(") {
        let font_px = if ctx.font_size.is_finite() && ctx.font_size > 0.0 {
            f64::from(ctx.font_size)
        } else {
            16.0
        };
        let root_px = if ctx.root_font_size.is_finite() && ctx.root_font_size > 0.0 {
            f64::from(ctx.root_font_size)
        } else {
            16.0
        };
        if canonicalize_calc_size(v, font_px, root_px).is_some() {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(phys.to_owned(), v.to_owned());
        }
        return true;
    }
    if let Some(map) = &mut style.computed_colors {
        map.remove(phys);
    }
    false
}

#[derive(Clone)]
enum CsExpr {
    Num(f64),
    Px(f64),
    Pct(f64),
    Size,
    Add(Vec<CsExpr>),
    Mul(Vec<CsExpr>),
    Scaled { factor: f64, inner: Box<CsExpr> },
    Div(Box<CsExpr>, Box<CsExpr>),
    Call(String, Vec<CsExpr>),
}

/// Parse and canonicalize a CSS `calc-size(<basis>, <expr>)` value.
///
/// Returns `None` if `raw` is not a valid `calc-size()` expression.
pub(crate) fn canonicalize_calc_size(raw: &str, font_px: f64, root_font_px: f64) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("calc-size(")
        .and_then(|s| s.strip_suffix(')'))?;
    let args = split_top_level_comma(inner);
    if args.len() != 2 {
        return None;
    }
    let basis = canonicalize_cs_basis(args[0], font_px, root_font_px)?;
    let expr = parse_cs_expr(args[1], font_px, root_font_px)?;
    Some(format!("calc-size({basis}, {})", fmt_cs_expr(&expr, false)))
}

fn fmt_cs_num(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let rounded = (n * 1e6).round() / 1e6;
    if rounded == 0.0 {
        return "0".to_owned();
    }
    if (rounded - rounded.trunc()).abs() < 1e-9 {
        return format!("{}", rounded as i64);
    }
    let s = format!("{rounded:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn split_top_level_comma(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(s[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(s[start..].trim());
    parts
}

fn canonicalize_cs_basis(raw: &str, font_px: f64, root_font_px: f64) -> Option<String> {
    let t = raw.trim();
    if t.starts_with("calc-size(") {
        return canonicalize_calc_size(t, font_px, root_font_px);
    }
    if matches!(
        t,
        "auto" | "min-content" | "max-content" | "fit-content" | "any"
    ) {
        return Some(t.to_owned());
    }
    let expr = parse_cs_atom_len(t, font_px, root_font_px)?;
    Some(fmt_cs_expr(&expr, false))
}

fn parse_cs_atom_len(tok: &str, font_px: f64, root_font_px: f64) -> Option<CsExpr> {
    let t = tok.trim();
    if let Some(s) = t.strip_suffix('%') {
        return s.trim().parse::<f64>().ok().map(CsExpr::Pct);
    }
    let unit_idx = t.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(t.len());
    let num = t[..unit_idx].trim().parse::<f64>().ok()?;
    let unit = &t[unit_idx..];
    let px = match unit {
        "" => return Some(CsExpr::Num(num)),
        "px" => num,
        "em" => num * font_px,
        "rem" => num * root_font_px,
        "in" => num * 96.0,
        "cm" => num * (96.0 / 2.54),
        "mm" => num * (96.0 / 25.4),
        "pt" => num * (96.0 / 72.0),
        "pc" => num * 16.0,
        _ => return None,
    };
    Some(CsExpr::Px(px))
}

fn parse_cs_expr(raw: &str, font_px: f64, root_font_px: f64) -> Option<CsExpr> {
    let mut terms = Vec::new();
    let mut rest = raw.trim();
    let mut neg = false;
    while !rest.is_empty() {
        let split = find_cs_add_sub(rest);
        let piece = match split {
            Some((idx, _)) => &rest[..idx],
            None => rest,
        }
        .trim();
        let mut expr = parse_cs_prod(piece, font_px, root_font_px)?;
        if neg {
            expr = negate_cs_expr(expr);
        }
        if let CsExpr::Add(inner) = expr {
            terms.extend(inner);
        } else {
            terms.push(expr);
        }
        match split {
            Some((idx, next_neg)) => {
                neg = next_neg;
                rest = rest[idx + 1..].trim();
            }
            None => break,
        }
    }
    match terms.len() {
        0 => None,
        1 => terms.pop(),
        _ => {
            terms.sort_by_key(cs_term_order);
            Some(CsExpr::Add(terms))
        }
    }
}

fn cs_term_order(expr: &CsExpr) -> u8 {
    match expr {
        CsExpr::Pct(_) => 0,
        CsExpr::Px(_) => 1,
        CsExpr::Num(_) => 2,
        _ => 3,
    }
}

fn negate_cs_expr(expr: CsExpr) -> CsExpr {
    match expr {
        CsExpr::Num(n) => CsExpr::Num(-n),
        CsExpr::Px(n) => CsExpr::Px(-n),
        CsExpr::Pct(n) => CsExpr::Pct(-n),
        other => CsExpr::Scaled {
            factor: -1.0,
            inner: Box::new(other),
        },
    }
}

fn find_cs_add_sub(s: &str) -> Option<(usize, bool)> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            b'+' | b'-'
                if depth == 0
                    && i > 0
                    && i + 1 < bytes.len()
                    && bytes[i - 1].is_ascii_whitespace()
                    && bytes[i + 1].is_ascii_whitespace() =>
            {
                return Some((i, bytes[i] == b'-'));
            }
            _ => {}
        }
    }
    None
}

fn parse_cs_prod(raw: &str, font_px: f64, root_font_px: f64) -> Option<CsExpr> {
    let mut factors: Vec<(char, CsExpr)> = Vec::new();
    let mut rest = raw.trim();
    let mut op = '*';
    while !rest.is_empty() {
        let split = find_cs_mul_div(rest);
        let piece = match split {
            Some((idx, _)) => &rest[..idx],
            None => rest,
        }
        .trim();
        let atom = parse_cs_atom(piece, font_px, root_font_px)?;
        factors.push((op, atom));
        match split {
            Some((idx, next_op)) => {
                op = next_op;
                rest = rest[idx + 1..].trim();
            }
            None => break,
        }
    }
    let mut iter = factors.into_iter();
    let (_, first) = iter.next()?;
    let mut acc = first;
    for (op, rhs) in iter {
        if op == '/' {
            if let CsExpr::Num(d) = rhs
                && d != 0.0
            {
                acc = CsExpr::Scaled {
                    factor: 1.0 / d,
                    inner: Box::new(acc),
                };
            } else {
                acc = CsExpr::Div(Box::new(acc), Box::new(rhs));
            }
        } else {
            let mut items = match acc {
                CsExpr::Mul(v) => v,
                other => vec![other],
            };
            items.push(rhs);
            acc = CsExpr::Mul(items);
        }
    }
    if let CsExpr::Mul(ref mut items) = acc {
        items.sort_by_key(|e| if matches!(e, CsExpr::Num(_)) { 0 } else { 1 });
    }
    Some(acc)
}

fn find_cs_mul_div(s: &str) -> Option<(usize, char)> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            b'*' | b'/' if depth == 0 => {
                return Some((i, b as char));
            }
            _ => {}
        }
    }
    None
}

fn parse_cs_atom(raw: &str, font_px: f64, root_font_px: f64) -> Option<CsExpr> {
    let t = raw.trim();
    if t == "size" {
        return Some(CsExpr::Size);
    }
    if let Some(inner) = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return parse_cs_expr(inner, font_px, root_font_px);
    }
    if let Some(open) = t.find('(')
        && t.ends_with(')')
    {
        let fn_name = t[..open].trim();
        let inner = &t[open + 1..t.len() - 1];
        let args: Option<Vec<CsExpr>> = split_top_level_comma(inner)
            .into_iter()
            .map(|a| parse_cs_expr(a, font_px, root_font_px))
            .collect();
        let args = args?;
        if fn_name == "min" && args.iter().all(|a| matches!(a, CsExpr::Px(_))) {
            let m = args.iter().fold(f64::INFINITY, |acc, a| match a {
                CsExpr::Px(v) => acc.min(*v),
                _ => acc,
            });
            return Some(CsExpr::Px(m));
        }
        if fn_name == "max" && args.iter().all(|a| matches!(a, CsExpr::Px(_))) {
            let m = args.iter().fold(f64::NEG_INFINITY, |acc, a| match a {
                CsExpr::Px(v) => acc.max(*v),
                _ => acc,
            });
            return Some(CsExpr::Px(m));
        }
        return Some(CsExpr::Call(fn_name.to_owned(), args));
    }
    parse_cs_atom_len(t, font_px, root_font_px)
}

fn fmt_cs_expr(expr: &CsExpr, in_add: bool) -> String {
    match expr {
        CsExpr::Num(n) => fmt_cs_num(*n),
        CsExpr::Px(n) => format!("{}px", fmt_cs_num(*n)),
        CsExpr::Pct(n) => format!("{}%", fmt_cs_num(*n)),
        CsExpr::Size => "size".to_owned(),
        CsExpr::Scaled { factor, inner } => {
            format!("({} * {})", fmt_cs_num(*factor), fmt_cs_expr(inner, false))
        }
        CsExpr::Mul(items) => items
            .iter()
            .map(|i| fmt_cs_expr(i, false))
            .collect::<Vec<_>>()
            .join(" * "),
        CsExpr::Div(a, b) => format!("{} / {}", fmt_cs_expr(a, false), fmt_cs_expr(b, false)),
        CsExpr::Call(name, args) => {
            let inner = args
                .iter()
                .map(|a| fmt_cs_expr(a, false))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name}({inner})")
        }
        CsExpr::Add(terms) => {
            let s = terms
                .iter()
                .map(|t| fmt_cs_expr(t, true))
                .collect::<Vec<_>>()
                .join(" + ");
            if in_add { format!("({s})") } else { s }
        }
    }
}
