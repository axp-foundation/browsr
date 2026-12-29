//! Parser and canonical serializer for CSS `calc-size()` expressions.

use cssparser::{ParseError, Parser, Token};

use super::types::{ComputedStyle, Length};
use super::units::{LengthContext, format_finite_css_num, parse_number_with_ctx};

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

/// Keep `style.width` / `style.height` and intrinsic sizing flags synced with a `calc-size()`
/// keyword basis so layout intrinsic measurement does not short-circuit on a stale definite
/// `Length::Px` or lose `stretch` semantics.
pub(super) fn sync_calc_size_axis_len(style: &mut ComputedStyle, phys: &str, raw: &str) {
    let shift = match phys {
        "width" => 0,
        "height" => 3,
        _ => return,
    };
    let Some(basis) = calc_size_basis(raw) else {
        return;
    };
    let (len, kind) = match basis.trim().to_ascii_lowercase().as_str() {
        "min-content" => (Length::MinContent, ComputedStyle::INTRINSIC_MIN_CONTENT),
        "max-content" => (Length::MaxContent, ComputedStyle::INTRINSIC_MAX_CONTENT),
        "fit-content" => (
            Length::FitContent(None),
            ComputedStyle::INTRINSIC_FIT_CONTENT,
        ),
        "auto" | "any" => (Length::Auto, ComputedStyle::INTRINSIC_NONE),
        "stretch" | "-webkit-fill-available" | "-moz-available" => {
            (Length::Auto, ComputedStyle::INTRINSIC_STRETCH)
        }
        _ => return,
    };
    style.set_intrinsic_size_for(shift, kind);
    match phys {
        "width" => style.width = len,
        "height" => style.height = len,
        _ => {}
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
            sync_calc_size_axis_len(style, phys, v);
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

/// Extract the basis argument from a CSS `calc-size(<basis>, <expr>)` value.
pub(crate) fn calc_size_basis(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if !trimmed
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("calc-size("))
    {
        return None;
    }
    let inner = trimmed[10..].strip_suffix(')')?;
    let args = split_top_level_comma(inner);
    (args.len() == 2).then_some(args[0])
}

/// Evaluate a CSS `calc-size(<basis>, <expr>)` expression in pixels against `basis_px`.
///
/// For keyword bases (`auto`, `min-content`, `max-content`, `fit-content`, `stretch`, `any`),
/// `size` resolves to `basis_px`. Nested `calc-size()` bases evaluate recursively.
/// Returns `None` if `raw` is invalid or depends on an unresolved percentage.
pub(crate) fn eval_calc_size(
    raw: &str,
    basis_px: f64,
    font_px: f64,
    root_font_px: f64,
) -> Option<f64> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("calc-size(")
        .and_then(|s| s.strip_suffix(')'))?;
    let args = split_top_level_comma(inner);
    if args.len() != 2 {
        return None;
    }
    let size_px = eval_cs_basis(args[0], basis_px, font_px, root_font_px)?;
    let expr = parse_cs_expr(args[1], font_px, root_font_px)?;
    let result = eval_cs_expr(&expr, size_px)?;
    result.is_finite().then_some(result)
}

fn eval_cs_basis(raw: &str, basis_px: f64, font_px: f64, root_font_px: f64) -> Option<f64> {
    let t = raw.trim();
    if t.starts_with("calc-size(") {
        return eval_calc_size(t, basis_px, font_px, root_font_px);
    }
    if matches!(
        t,
        "auto" | "min-content" | "max-content" | "fit-content" | "stretch" | "any"
    ) {
        return basis_px.is_finite().then_some(basis_px);
    }
    let expr = parse_cs_atom_len(t, font_px, root_font_px)?;
    eval_cs_expr(&expr, basis_px)
}

fn eval_cs_expr(expr: &CsExpr, size_px: f64) -> Option<f64> {
    let val = match expr {
        CsExpr::Num(n) | CsExpr::Px(n) => *n,
        CsExpr::Pct(_) => return None,
        CsExpr::Size => size_px,
        CsExpr::Add(terms) => {
            let mut sum = 0.0;
            for term in terms {
                sum += eval_cs_expr(term, size_px)?;
            }
            sum
        }
        CsExpr::Mul(items) => {
            let mut prod = 1.0;
            for item in items {
                prod *= eval_cs_expr(item, size_px)?;
            }
            prod
        }
        CsExpr::Scaled { factor, inner } => factor * eval_cs_expr(inner, size_px)?,
        CsExpr::Div(a, b) => {
            let denom = eval_cs_expr(b, size_px)?;
            if denom == 0.0 {
                return None;
            }
            eval_cs_expr(a, size_px)? / denom
        }
        CsExpr::Call(name, args) => match name.as_str() {
            "calc" if args.len() == 1 => eval_cs_expr(&args[0], size_px)?,
            "min" if !args.is_empty() => {
                let mut m = f64::INFINITY;
                for arg in args {
                    m = m.min(eval_cs_expr(arg, size_px)?);
                }
                m
            }
            "max" if !args.is_empty() => {
                let mut m = f64::NEG_INFINITY;
                for arg in args {
                    m = m.max(eval_cs_expr(arg, size_px)?);
                }
                m
            }
            "clamp" if args.len() == 3 => {
                let lo = eval_cs_expr(&args[0], size_px)?;
                let mid = eval_cs_expr(&args[1], size_px)?;
                let hi = eval_cs_expr(&args[2], size_px)?;
                mid.min(hi).max(lo)
            }
            _ => return None,
        },
    };
    val.is_finite().then_some(val)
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
        "auto" | "min-content" | "max-content" | "fit-content" | "stretch" | "any"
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
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            b'+' | b'-'
                if depth == 0
                    && i > 0
                    && bytes[i - 1].is_ascii_whitespace()
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_whitespace) =>
            {
                return Some((i, byte == b'-'));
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
    let mut depth = 0usize;
    for (i, byte) in s.bytes().enumerate() {
        match byte {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            b'*' | b'/' if depth == 0 => {
                return Some((i, char::from(byte)));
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

/// Return `true` when `value` contains a CSS Values 4 font-relative length unit.
pub(super) fn contains_font_relative_unit(value: &str) -> bool {
    fn scan(p: &mut Parser<'_>) -> bool {
        let mut found = false;
        while let Ok(tok) = p.next() {
            match tok {
                Token::Dimension { unit, .. } => {
                    let u = unit.to_ascii_lowercase();
                    if matches!(
                        u.as_str(),
                        "em" | "rem"
                            | "ex"
                            | "rex"
                            | "cap"
                            | "rcap"
                            | "ch"
                            | "rch"
                            | "ic"
                            | "ric"
                            | "lh"
                            | "rlh"
                    ) {
                        found = true;
                    }
                }
                Token::Function(_) | Token::ParenthesisBlock => {
                    found |= p
                        .parse_nested_block(|nested| Ok::<_, ParseError<()>>(scan(nested)))
                        .unwrap_or(false);
                }
                _ => {}
            }
        }
        found
    }
    let mut parser = Parser::new(value);
    scan(&mut parser)
}

/// Resolve a CSS Values 5 `ident(...)` function (string literals and numeric `calc()` args)
/// using `ctx` for relative length evaluation.
pub(super) fn resolve_css_ident_fn(raw: &str, ctx: &LengthContext) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.ends_with(')')
        || !trimmed
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("ident("))
    {
        return None;
    }
    let inner = trimmed.get(6..trimmed.len() - 1)?.trim();
    let mut out = String::new();
    let mut parser = Parser::new(inner);
    while !parser.is_exhausted() {
        let start = parser.position();
        let tok = parser.next().ok()?.clone();
        match tok {
            Token::QuotedString(s) => out.push_str(s.as_ref()),
            Token::Number { value, .. } if value.is_finite() => {
                out.push_str(&format_finite_css_num(value));
            }
            Token::Function(_) => {
                let _ = parser.parse_nested_block(|n| {
                    while n.next().is_ok() {}
                    Ok::<_, ParseError<()>>(())
                });
                let slice = parser.slice_from(start);
                let n = parse_number_with_ctx(slice, ctx)?;
                out.push_str(&format_finite_css_num(n));
            }
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Resolve `font-variant-alternates` functional forms containing `ident(...)` (e.g. `stylistic(ident(...))`).
pub(super) fn resolve_font_variant_alternates_ident(
    raw: &str,
    ctx: &LengthContext,
) -> Option<String> {
    let trimmed = raw.trim();
    let open = trimmed.find('(')?;
    let fn_name = trimmed[..open].trim().to_ascii_lowercase();
    if !matches!(
        fn_name.as_str(),
        "stylistic" | "styleset" | "character-variant" | "swash" | "ornaments" | "annotation"
    ) || !trimmed.ends_with(')')
    {
        return None;
    }
    let inner = trimmed.get(open + 1..trimmed.len() - 1)?.trim();
    let ident = resolve_css_ident_fn(inner, ctx)?;
    Some(format!("{fn_name}({ident})"))
}

/// Resolve `font-palette` or `font-variant-alternates` values containing `ident(...)` + `calc()`.
pub(super) fn try_apply_font_ident_prop(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    ctx: &LengthContext,
) -> bool {
    let resolved = match property {
        "font-palette" => resolve_css_ident_fn(raw_value, ctx),
        "font-variant-alternates" => resolve_font_variant_alternates_ident(raw_value, ctx),
        _ => None,
    };
    if let Some(val) = resolved {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), val);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_font_relative_ident_and_unit_detection() {
        let ctx = LengthContext {
            font_size: 10.0,
            ..LengthContext::default()
        };
        assert!(contains_font_relative_unit("calc(1em / 1)"));
        assert!(contains_font_relative_unit("calc(2rem + 1px)"));
        assert!(!contains_font_relative_unit("calc(10px / 2)"));
        assert_eq!(
            resolve_css_ident_fn("ident(\"--test-\" calc(1em / 1px))", &ctx).as_deref(),
            Some("--test-10")
        );
        assert_eq!(
            resolve_font_variant_alternates_ident(
                "stylistic(ident(\"test-\" calc(1em / 1px)))",
                &ctx
            )
            .as_deref(),
            Some("stylistic(test-10)")
        );
    }

    #[test]
    fn calc_size_basis_and_eval_resolve_linear_interpolation() {
        assert_eq!(
            calc_size_basis("calc-size(max-content, 7.5px + size * 0.7)"),
            Some("max-content")
        );
        let approx = |raw: &str, basis: f64, expected: f64| {
            let got = eval_calc_size(raw, basis, 16.0, 16.0).expect("eval");
            assert!(
                (got - expected).abs() < 1e-4,
                "{raw}: got {got}, want {expected}"
            );
        };
        approx("calc-size(max-content, -7.5px + size * 1.3)", 75.0, 90.0);
        approx("calc-size(max-content, 0px + size * 1)", 75.0, 75.0);
        approx("calc-size(max-content, 7.5px + size * 0.7)", 75.0, 60.0);
        approx("calc-size(max-content, 15px + size * 0.4)", 75.0, 45.0);
        approx("calc-size(max-content, 25px + size * 0)", 75.0, 25.0);
        approx("calc-size(max-content, 37.5px + size * -0.5)", 75.0, 0.0);
        approx("calc-size(max-content, -30px + size * 1.3)", 125.0, 132.5);
        approx("calc-size(max-content, 30px + size * 0.7)", 125.0, 117.5);
        approx("calc-size(max-content, 60px + size * 0.4)", 125.0, 110.0);
        approx("calc-size(max-content, 150px + size * -0.5)", 125.0, 87.5);
        approx("calc-size(100px, size * 0.5 + 10px)", 999.0, 60.0);
    }

    #[test]
    fn calc_size_declaration_syncs_keyword_basis_axis_length() {
        let mut style = ComputedStyle {
            width: Length::Px(100.0),
            ..ComputedStyle::default()
        };
        let ctx = LengthContext::default();
        assert!(apply_calc_size_declaration(
            &mut style,
            "inline-size",
            "calc-size(max-content, -30px + size * 1.3)",
            &ctx,
        ));
        assert_eq!(style.width, Length::MaxContent);
        assert_eq!(
            style.intrinsic_size_for(0),
            ComputedStyle::INTRINSIC_MAX_CONTENT
        );
        assert_eq!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("width"))
                .map(String::as_str),
            Some("calc-size(max-content, -30px + size * 1.3)")
        );

        let mut hstyle = ComputedStyle {
            height: Length::MaxContent,
            ..ComputedStyle::default()
        };
        hstyle.set_intrinsic_size_for(3, ComputedStyle::INTRINSIC_MAX_CONTENT);
        sync_calc_size_axis_len(&mut hstyle, "height", "calc-size(stretch, size)");
        assert_eq!(hstyle.height, Length::Auto);
        assert_eq!(
            hstyle.intrinsic_size_for(3),
            ComputedStyle::INTRINSIC_STRETCH
        );
        sync_calc_size_axis_len(&mut hstyle, "height", "calc-size(max-content, size)");
        assert_eq!(hstyle.height, Length::MaxContent);
        assert_eq!(
            hstyle.intrinsic_size_for(3),
            ComputedStyle::INTRINSIC_MAX_CONTENT
        );
    }
}
