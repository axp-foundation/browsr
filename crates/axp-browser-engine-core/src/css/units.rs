//! CSS length units and typed math functions (CSS Values and Units Level 4).

use cssparser::{ParseError, Parser, Token};

use super::types::Length;

/// Nesting limit for parentheses and math functions in one value.
const MAX_MATH_DEPTH: usize = 32;

/// Width of `0` and height of `x` relative to `font-size` when no font metrics are available.
const FALLBACK_HALF_EM: f32 = 0.5;

/// Cap height relative to `font-size` when no font metrics are available.
const FALLBACK_CAP_RATIO: f32 = 0.7;

/// Used `line-height: normal` relative to `font-size` when no font metrics are available.
const FALLBACK_LINE_HEIGHT_RATIO: f32 = 1.2;

/// Values that relative length units resolve against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LengthContext {
    /// Font size of the element, or of its parent while `font-size` itself resolves.
    pub(super) font_size: f32,
    /// Font size of the root element.
    pub(super) root_font_size: f32,
    /// Viewport width in CSS pixels.
    pub(super) viewport_width: f32,
    /// Viewport height in CSS pixels.
    pub(super) viewport_height: f32,
}

impl Default for LengthContext {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            root_font_size: 16.0,
            viewport_width: 1280.0,
            viewport_height: 720.0,
        }
    }
}

/// Resolve `value` with `unit` to CSS pixels, or return `None` for an unknown unit.
pub(super) fn unit_to_px(value: f32, unit: &str, ctx: &LengthContext) -> Option<f32> {
    let lower = unit.to_ascii_lowercase();
    let (vw, vh) = (ctx.viewport_width / 100.0, ctx.viewport_height / 100.0);
    let factor = match lower.as_str() {
        "px" => 1.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "em" | "ic" => ctx.font_size,
        "rem" | "ric" => ctx.root_font_size,
        "ex" | "ch" => ctx.font_size * FALLBACK_HALF_EM,
        "rex" | "rch" => ctx.root_font_size * FALLBACK_HALF_EM,
        "cap" => ctx.font_size * FALLBACK_CAP_RATIO,
        "rcap" => ctx.root_font_size * FALLBACK_CAP_RATIO,
        "lh" => ctx.font_size * FALLBACK_LINE_HEIGHT_RATIO,
        "rlh" => ctx.root_font_size * FALLBACK_LINE_HEIGHT_RATIO,
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" => vw,
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" => vh,
        "vmin" | "svmin" | "lvmin" | "dvmin" => vw.min(vh),
        "vmax" | "svmax" | "lvmax" | "dvmax" => vw.max(vh),
        _ => return None,
    };
    let px = value * factor;
    px.is_finite().then_some(px)
}

/// Parse a `<length-percentage>` or `auto`. Return `None` when the value is invalid.
pub(super) fn parse_length_percentage(value: &str, ctx: &LengthContext) -> Option<Length> {
    let mut parser = Parser::new(value);
    let length = match parser.next().ok()? {
        Token::Ident(name) if name.eq_ignore_ascii_case("auto") => Length::Auto,
        Token::Percentage { unit_value, .. } => Length::Percent(unit_value * 100.0),
        Token::Dimension { value, unit, .. } => viewport_length(*value, unit)
            .or_else(|| unit_to_px(*value, unit, ctx).map(Length::Px))?,
        Token::Number { value, .. } if *value == 0.0 => Length::Px(0.0),
        Token::Function(name) => {
            let name = name.to_string();
            let node = parse_math_function(&mut parser, &name, ctx, 0)?;
            node.into_length()?
        }
        _ => return None,
    };
    parser.is_exhausted().then_some(length)
}

/// Return `true` when `value` is a syntactically valid `<length-percentage>` math function
/// (including expressions that evaluate to `infinity`, `-infinity`, or `NaN` per CSS Values 4).
pub(super) fn is_valid_calc_length_percentage(value: &str, ctx: &LengthContext) -> bool {
    let mut parser = Parser::new(value);
    let ok = match parser.next() {
        Ok(Token::Function(name)) => {
            let name = name.to_string();
            matches!(
                parse_math_function(&mut parser, &name, ctx, 0),
                Some(MathValue::Linear { .. })
            )
        }
        _ => false,
    };
    ok && parser.is_exhausted()
}

/// Canonicalize a `calc()` `<length-percentage>` value with non-finite or division arithmetic
/// into CSS Values 4 serialization form (e.g. `calc(infinity * 1px)`, `calc(NaN * 1px)`),
/// or exponential math functions (`exp`, `log`, `sqrt`, `pow`, `hypot`) into `calc(...)`.
pub(crate) fn canonicalize_calc_length(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if !trimmed.ends_with(')') {
        return None;
    }
    let ctx = LengthContext::default();
    let mut parser = Parser::new(trimmed);
    let Token::Function(name) = parser.next().ok()? else {
        return None;
    };
    let name_str = name.to_string();
    let lower_name = name_str.to_ascii_lowercase();
    let is_calc = lower_name == "calc";
    let is_exp_fn = matches!(
        lower_name.as_str(),
        "exp" | "log" | "sqrt" | "pow" | "hypot"
    );
    if !is_calc && !is_exp_fn {
        return None;
    }
    let math_val = parse_math_function(&mut parser, &name_str, &ctx, 0)?;
    if !parser.is_exhausted() {
        return None;
    }
    match math_val {
        MathValue::Linear { px, pct } => canonicalize_linear_math(trimmed, px, pct, is_exp_fn),
        MathValue::Number(n) => {
            if is_exp_fn || !n.is_finite() || contains_exp_math_fn(trimmed) {
                Some(format_calc_number(n))
            } else {
                None
            }
        }
    }
}

fn canonicalize_linear_math(trimmed: &str, px: f32, pct: f32, is_exp_fn: bool) -> Option<String> {
    if px.is_nan() || pct.is_nan() {
        return Some("calc(NaN * 1px)".to_owned());
    }
    if px == f32::INFINITY && pct == 0.0 {
        return Some("calc(infinity * 1px)".to_owned());
    }
    if px == f32::NEG_INFINITY && pct == 0.0 {
        return Some("calc(-infinity * 1px)".to_owned());
    }
    if (is_exp_fn || trimmed.contains('/')) && px.is_finite() && pct == 0.0 {
        let s = format_finite_css_num(px);
        return Some(format!("calc({s}px)"));
    }
    None
}

fn format_calc_number(n: f32) -> String {
    if n.is_nan() {
        "calc(NaN)".to_owned()
    } else if n == f32::INFINITY {
        "calc(infinity)".to_owned()
    } else if n == f32::NEG_INFINITY {
        "calc(-infinity)".to_owned()
    } else {
        format!("calc({})", format_finite_css_num(n))
    }
}

pub(super) fn format_finite_css_num(n: f32) -> String {
    let norm = if n == 0.0 { 0.0 } else { n };
    let s = format!("{norm:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn contains_exp_math_fn(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    ["exp(", "log(", "sqrt(", "pow(", "hypot("]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// Parse a `<number>` including math functions that may evaluate to `infinity`, `-infinity`, or `NaN`.
pub(super) fn parse_number_allow_nonfinite(value: &str) -> Option<f32> {
    let mut parser = Parser::new(value);
    let number = match parser.next().ok()? {
        Token::Number { value, .. } => *value,
        Token::Function(name) => {
            let name = name.to_string();
            match parse_math_function(&mut parser, &name, &LengthContext::default(), 0)? {
                MathValue::Number(n) => n,
                MathValue::Linear { .. } => return None,
            }
        }
        _ => return None,
    };
    parser.is_exhausted().then_some(number)
}

/// Parse a `<length>` that must not contain a percentage, in CSS pixels.
pub(super) fn parse_px_length(value: &str, ctx: &LengthContext) -> Option<f32> {
    match parse_length_percentage(value, ctx)? {
        Length::Px(px) => Some(px),
        other => other.resolve_viewport_px(ctx.viewport_width, ctx.viewport_height),
    }
}

/// Parse a `<number>`, including math functions that resolve to a number.
pub(super) fn parse_number(value: &str) -> Option<f32> {
    parse_number_with_ctx(value, &LengthContext::default())
}

/// Parse a `<number>`, evaluating relative units inside math functions against `ctx`.
pub(super) fn parse_number_with_ctx(value: &str, ctx: &LengthContext) -> Option<f32> {
    let mut parser = Parser::new(value);
    let number = match parser.next().ok()? {
        Token::Number { value, .. } => *value,
        Token::Function(name) => {
            let name = name.to_string();
            match parse_math_function(&mut parser, &name, ctx, 0)? {
                MathValue::Number(n) => n,
                MathValue::Linear { .. } => return None,
            }
        }
        _ => return None,
    };
    (parser.is_exhausted() && number.is_finite()).then_some(number)
}

/// Parse an `<integer>`, including math functions that resolve to a finite number
/// rounded to the nearest integer with ties rounded toward `+∞` (CSS Values 4).
pub(super) fn parse_integer(value: &str) -> Option<i32> {
    let mut parser = Parser::new(value);
    let result = match parser.next().ok()? {
        Token::Number {
            int_value: Some(i), ..
        } => *i,
        Token::Function(name) => {
            let name = name.to_string();
            let MathValue::Number(n) =
                parse_math_function(&mut parser, &name, &LengthContext::default(), 0)?
            else {
                return None;
            };
            if !n.is_finite() {
                return None;
            }
            (f64::from(n) + 0.5)
                .floor()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        }
        _ => return None,
    };
    parser.is_exhausted().then_some(result)
}

/// Parse a `<number-percentage>` (including math functions like `calc(sign(...) * 180%)`).
///
/// Returns `(value, is_percentage)` where percentage values are scaled `0.0..=100.0`.
pub(super) fn parse_number_or_percentage(value: &str, ctx: &LengthContext) -> Option<(f32, bool)> {
    let mut parser = Parser::new(value);
    let pair = match parser.next().ok()? {
        Token::Number { value, .. } => (*value, false),
        Token::Percentage { unit_value, .. } => (*unit_value * 100.0, true),
        Token::Function(name) => {
            let name = name.to_string();
            match parse_math_function(&mut parser, &name, ctx, 0)? {
                MathValue::Number(n) => (n, false),
                MathValue::Linear { px: 0.0, pct } => (pct, true),
                MathValue::Linear { .. } => return None,
            }
        }
        _ => return None,
    };
    (parser.is_exhausted() && pair.0.is_finite()).then_some(pair)
}

/// Return `true` when `value` contains no invalid trig function call inside `rotate*()`.
pub(super) fn has_valid_transform_angles(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = lower[i..].find("rotate") else {
            break;
        };
        let pos = i + rel;
        let prev_is_ident = pos > 0
            && (bytes[pos - 1].is_ascii_alphanumeric() || matches!(bytes[pos - 1], b'-' | b'_'));
        let after = pos + 6;
        let open = match bytes.get(after) {
            Some(b'(') => after,
            Some(b'x' | b'y' | b'z') if bytes.get(after + 1) == Some(&b'(') => after + 1,
            _ => {
                i = after;
                continue;
            }
        };
        if prev_is_ident {
            i = open + 1;
            continue;
        }
        let Some(close) = find_matching_close_paren(&lower[open..]) else {
            return false;
        };
        let arg = lower[open + 1..open + close].trim();
        if contains_number_trig_fn(arg) {
            return false;
        }
        i = open + close + 1;
    }
    true
}

fn find_matching_close_paren(src: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, b) in src.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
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

fn contains_number_trig_fn(arg: &str) -> bool {
    for kw in ["sin(", "cos(", "tan("] {
        let mut from = 0usize;
        while let Some(rel) = arg[from..].find(kw) {
            let pos = from + rel;
            let prev = pos.checked_sub(1).map(|p| arg.as_bytes()[p]);
            let is_standalone =
                !prev.is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
            if is_standalone {
                return true;
            }
            from = pos + kw.len();
        }
    }
    false
}

/// Keep plain viewport units symbolic, so a resize resolves them again at layout time.
fn viewport_length(value: f32, unit: &str) -> Option<Length> {
    match unit.to_ascii_lowercase().as_str() {
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" => Some(Length::Vw(value)),
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" => Some(Length::Vh(value)),
        "vmin" | "svmin" | "lvmin" | "dvmin" => Some(Length::Vmin(value)),
        "vmax" | "svmax" | "lvmax" | "dvmax" => Some(Length::Vmax(value)),
        _ => None,
    }
}

/// Typed intermediate result of a math function.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MathValue {
    /// Plain `<number>`.
    Number(f32),
    /// `<length-percentage>` equal to `px + pct%`.
    Linear { px: f32, pct: f32 },
}

impl MathValue {
    fn into_length(self) -> Option<Length> {
        match self {
            Self::Linear { px, pct } if px.is_finite() && pct.is_finite() => Some(if pct == 0.0 {
                Length::Px(px)
            } else if px == 0.0 {
                Length::Percent(pct)
            } else {
                Length::Calc { px, pct }
            }),
            _ => None,
        }
    }

    fn scale(self, factor: f32) -> Self {
        match self {
            Self::Number(n) => Self::Number(n * factor),
            Self::Linear { px, pct } => Self::Linear {
                px: if pct != 0.0 && px == 0.0 && !factor.is_nan() {
                    0.0
                } else {
                    px * factor
                },
                pct: if px != 0.0 && pct == 0.0 && !factor.is_nan() {
                    0.0
                } else {
                    pct * factor
                },
            },
        }
    }

    fn add(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (Self::Number(a), Self::Number(b)) => Some(Self::Number(a + b)),
            (Self::Linear { px: ap, pct: ac }, Self::Linear { px: bp, pct: bc }) => {
                Some(Self::Linear {
                    px: ap + bp,
                    pct: ac + bc,
                })
            }
            _ => None,
        }
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (value, Self::Number(n)) | (Self::Number(n), value) => Some(value.scale(n)),
            _ => None,
        }
    }

    fn div(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (lhs, Self::Number(n)) => Some(match lhs {
                Self::Number(v) => Self::Number(v / n),
                Self::Linear { px, pct } => Self::Linear {
                    px: if pct != 0.0 && px == 0.0 && !n.is_nan() {
                        0.0
                    } else {
                        px / n
                    },
                    pct: if px != 0.0 && pct == 0.0 && !n.is_nan() {
                        0.0
                    } else {
                        pct / n
                    },
                },
            }),
            (Self::Linear { px: a, pct: 0.0 }, Self::Linear { px: b, pct: 0.0 }) if b != 0.0 => {
                Some(Self::Number(a / b))
            }
            _ => None,
        }
    }

    /// Magnitude used to order two values of the same type.
    ///
    /// A mixed pixel and percentage comparison depends on the containing block. The viewport
    /// width stands in for it here.
    fn magnitude(self, ctx: &LengthContext) -> f32 {
        match self {
            Self::Number(n) => n,
            Self::Linear { px, pct } => px + pct * ctx.viewport_width / 100.0,
        }
    }

    fn same_type(self, rhs: Self) -> bool {
        matches!(
            (self, rhs),
            (Self::Number(_), Self::Number(_)) | (Self::Linear { .. }, Self::Linear { .. })
        )
    }
}

fn parse_math_function(
    parser: &mut Parser<'_>,
    name: &str,
    ctx: &LengthContext,
    depth: usize,
) -> Option<MathValue> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    let args = parser
        .parse_nested_block(|nested| {
            let mut args = Vec::new();
            loop {
                let Some(value) = parse_sum(nested, ctx, depth + 1) else {
                    return Ok::<_, ParseError<()>>(None);
                };
                args.push(value);
                match nested.next() {
                    Ok(Token::Comma) => {}
                    Ok(_) => return Ok(None),
                    Err(_) => return Ok(Some(args)),
                }
            }
        })
        .ok()??;
    let first = *args.first()?;
    if !args.iter().all(|arg| arg.same_type(first)) {
        return None;
    }
    let pick = |a: MathValue, b: MathValue, want_min: bool| {
        let ma = a.magnitude(ctx);
        let mb = b.magnitude(ctx);
        if ma.is_nan() {
            return a;
        }
        if mb.is_nan() {
            return b;
        }
        if (ma <= mb) == want_min { a } else { b }
    };
    match (name.to_ascii_lowercase().as_str(), args.as_slice()) {
        ("calc" | "-webkit-calc" | "-moz-calc", [value]) => Some(*value),
        ("min", values) => values.iter().copied().reduce(|a, b| pick(a, b, true)),
        ("max", values) => values.iter().copied().reduce(|a, b| pick(a, b, false)),
        ("clamp", [low, value, high]) => Some(pick(*low, pick(*value, *high, true), false)),
        ("abs", [value]) => Some(if value.magnitude(ctx) < 0.0 {
            value.scale(-1.0)
        } else {
            *value
        }),
        ("sign", [value]) => {
            let m = value.magnitude(ctx);
            Some(MathValue::Number(if m > 0.0 {
                1.0
            } else if m < 0.0 {
                -1.0
            } else {
                0.0
            }))
        }
        ("progress", [value, start, end]) => {
            let denom = end.magnitude(ctx) - start.magnitude(ctx);
            if denom == 0.0 || !denom.is_finite() {
                None
            } else {
                let p = (value.magnitude(ctx) - start.magnitude(ctx)) / denom;
                p.is_finite().then_some(MathValue::Number(p))
            }
        }
        ("exp", [MathValue::Number(v)]) => Some(MathValue::Number(v.exp())),
        ("log", [MathValue::Number(v)]) => Some(MathValue::Number(v.ln())),
        ("log", [MathValue::Number(v), MathValue::Number(b)]) => Some(MathValue::Number(v.log(*b))),
        ("sqrt", [MathValue::Number(v)]) => Some(MathValue::Number(v.sqrt())),
        ("pow", [MathValue::Number(b), MathValue::Number(e)]) => {
            Some(MathValue::Number(b.powf(*e)))
        }
        ("hypot", values) => eval_hypot(values),
        _ => None,
    }
}

fn eval_hypot(values: &[MathValue]) -> Option<MathValue> {
    let first = *values.first()?;
    match first {
        MathValue::Number(_) => {
            let mut sum = 0.0_f64;
            for v in values {
                let MathValue::Number(n) = *v else {
                    return None;
                };
                let f = f64::from(n);
                if f.is_nan() {
                    return Some(MathValue::Number(f32::NAN));
                }
                if f.is_infinite() {
                    return Some(MathValue::Number(f32::INFINITY));
                }
                sum += f * f;
            }
            Some(MathValue::Number(sum.sqrt() as f32))
        }
        MathValue::Linear { .. } => {
            let mut sum = 0.0_f64;
            for v in values {
                let MathValue::Linear { px, pct } = *v else {
                    return None;
                };
                if pct != 0.0 {
                    return None;
                }
                let f = f64::from(px);
                if f.is_nan() {
                    return Some(MathValue::Linear {
                        px: f32::NAN,
                        pct: 0.0,
                    });
                }
                if f.is_infinite() {
                    return Some(MathValue::Linear {
                        px: f32::INFINITY,
                        pct: 0.0,
                    });
                }
                sum += f * f;
            }
            Some(MathValue::Linear {
                px: sum.sqrt() as f32,
                pct: 0.0,
            })
        }
    }
}

fn parse_sum(parser: &mut Parser<'_>, ctx: &LengthContext, depth: usize) -> Option<MathValue> {
    let mut acc = parse_product(parser, ctx, depth)?;
    loop {
        let start = parser.state();
        let sign = match parser.next_including_whitespace() {
            Ok(Token::WhiteSpace(_)) => match parser.next() {
                Ok(Token::Delim('+')) => 1.0,
                Ok(Token::Delim('-')) => -1.0,
                _ => {
                    parser.reset(&start);
                    return Some(acc);
                }
            },
            _ => {
                parser.reset(&start);
                return Some(acc);
            }
        };
        // `+` and `-` require whitespace on both sides.
        if !matches!(parser.next_including_whitespace(), Ok(Token::WhiteSpace(_))) {
            return None;
        }
        acc = acc.add(parse_product(parser, ctx, depth)?.scale(sign))?;
    }
}

fn parse_product(parser: &mut Parser<'_>, ctx: &LengthContext, depth: usize) -> Option<MathValue> {
    let mut acc = parse_operand(parser, ctx, depth)?;
    loop {
        let start = parser.state();
        match parser.next() {
            Ok(Token::Delim('*')) => acc = acc.mul(parse_operand(parser, ctx, depth)?)?,
            Ok(Token::Delim('/')) => acc = acc.div(parse_operand(parser, ctx, depth)?)?,
            _ => {
                parser.reset(&start);
                return Some(acc);
            }
        }
    }
}

fn parse_operand(parser: &mut Parser<'_>, ctx: &LengthContext, depth: usize) -> Option<MathValue> {
    if depth > MAX_MATH_DEPTH {
        return None;
    }
    match parser.next().ok()?.clone() {
        Token::Number { value, .. } => Some(MathValue::Number(value)),
        Token::Percentage { unit_value, .. } => Some(MathValue::Linear {
            px: 0.0,
            pct: unit_value * 100.0,
        }),
        Token::Dimension { value, unit, .. } => Some(MathValue::Linear {
            px: unit_to_px(value, &unit, ctx)?,
            pct: 0.0,
        }),
        Token::Ident(name) => match name.to_ascii_lowercase().as_str() {
            "pi" => Some(MathValue::Number(std::f32::consts::PI)),
            "e" => Some(MathValue::Number(std::f32::consts::E)),
            "infinity" => Some(MathValue::Number(f32::INFINITY)),
            "-infinity" => Some(MathValue::Number(f32::NEG_INFINITY)),
            "nan" => Some(MathValue::Number(f32::NAN)),
            _ => None,
        },
        Token::ParenthesisBlock => parser
            .parse_nested_block(|nested| Ok::<_, ParseError<()>>(parse_sum(nested, ctx, depth + 1)))
            .ok()?,
        Token::Function(name) => parse_math_function(parser, &name, ctx, depth + 1),
        _ => None,
    }
}

/// Parse `calc(<expr> * 1<unit_suffix>)` evaluating relative lengths against `ctx`.
pub(super) fn parse_scaled_calc_value(
    expr: &str,
    unit_suffix: &str,
    ctx: &LengthContext,
) -> Option<f32> {
    let inner = expr
        .trim()
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))?
        .trim();
    let lhs = inner.strip_suffix(&format!("* 1{unit_suffix}"))?;
    parse_number_with_ctx(&format!("calc({})", lhs.trim()), ctx)
}

/// Format comma-separated `"<tag>" calc(...)` font feature/variation pairs using `ctx`.
pub(super) fn format_font_tag_calc_list(raw: &str, ctx: &LengthContext) -> Option<String> {
    let mut parts = Vec::new();
    for entry in super::values::split_top_level_commas(raw) {
        let (tag_raw, val_raw) = entry.trim().split_once(char::is_whitespace)?;
        let tag = tag_raw.trim();
        let quoted = (tag.starts_with('"') && tag.ends_with('"'))
            || (tag.starts_with('\'') && tag.ends_with('\''));
        if tag.len() != 6 || !quoted {
            return None;
        }
        let n = parse_number_with_ctx(val_raw.trim(), ctx)?;
        let inner_tag = &tag[1..tag.len() - 1];
        parts.push(format!("\"{inner_tag}\" {}", format_finite_css_num(n)));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Apply `font-*` properties containing `calc()` using the parent's `font-size`.
pub(super) fn try_apply_font_relative_prop(
    style: &mut super::types::ComputedStyle,
    flags: &mut super::types::InheritedFlags,
    parent_font_size: f32,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) -> bool {
    let parent_ctx = LengthContext {
        font_size: parent_font_size,
        ..flags.lengths
    };
    if property == "font-size" {
        if let Some(px) = super::ua_defaults::parse_font_size(normalized_value, &parent_ctx) {
            style.font_size = px;
            flags.font_size_set = true;
            return true;
        }
        return false;
    }
    if !normalized_value.contains("calc(") {
        if matches!(
            property,
            "font-style" | "font-feature-settings" | "font-variation-settings" | "font-width"
        ) && let Some(map) = &mut style.computed_colors
        {
            map.remove(property);
        }
        return false;
    }
    let set = |s: &mut super::types::ComputedStyle, k: &str, v: String| {
        s.computed_colors
            .get_or_insert_with(Box::default)
            .insert(k.to_owned(), v);
    };
    match property {
        "font-weight" => {
            if let Some(n) = parse_number_with_ctx(normalized_value, &parent_ctx) {
                style.font_weight = n.clamp(1.0, 1000.0).round() as u16;
                return true;
            }
        }
        "font-size-adjust" => {
            if let Some(n) = parse_number_with_ctx(normalized_value, &parent_ctx) {
                set(style, "font-size-adjust", format_finite_css_num(n));
                return true;
            }
        }
        "font-style" => {
            if let Some(rest) = normalized_value.strip_prefix("oblique ")
                && let Some(deg) = parse_scaled_calc_value(rest, "deg", &parent_ctx)
            {
                style.font_italic = true;
                set(
                    style,
                    "font-style",
                    format!("oblique {}deg", format_finite_css_num(deg)),
                );
                return true;
            }
        }
        "font-width" => {
            if let Some(pct) = parse_scaled_calc_value(normalized_value, "%", &parent_ctx) {
                style.font_stretch = pct.clamp(50.0, 200.0);
                set(
                    style,
                    "font-width",
                    format!("{}%", format_finite_css_num(pct)),
                );
                return true;
            }
        }
        "font-feature-settings" | "font-variation-settings" => {
            if let Some(fmt) = format_font_tag_calc_list(raw_value, &parent_ctx) {
                set(style, property, fmt);
                return true;
            }
        }
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: LengthContext = LengthContext {
        font_size: 20.0,
        root_font_size: 10.0,
        viewport_width: 1280.0,
        viewport_height: 720.0,
    };

    fn parse(value: &str) -> Option<Length> {
        parse_length_percentage(value, &CTX)
    }

    #[test]
    fn font_relative_units_use_the_element_and_root_font_size() {
        assert_eq!(parse("2em"), Some(Length::Px(40.0)));
        assert_eq!(parse("2rem"), Some(Length::Px(20.0)));
        assert_eq!(parse("2EM"), Some(Length::Px(40.0)));
        assert_eq!(parse("1in"), Some(Length::Px(96.0)));
        assert_eq!(parse("3pt"), Some(Length::Px(4.0)));
        assert_eq!(parse("1pc"), Some(Length::Px(16.0)));
    }

    #[test]
    fn viewport_units_work_alone_and_inside_math() {
        assert_eq!(parse("50vw"), Some(Length::Vw(50.0)));
        assert_eq!(parse("clamp(32rem, 70vw, 120rem)"), Some(Length::Px(896.0)));
        assert_eq!(parse("clamp(10px, 70vw, 75px)"), Some(Length::Px(75.0)));
        assert_eq!(parse("calc(100vh - 20px)"), Some(Length::Px(700.0)));
        assert_eq!(parse("min(100%, 50%)"), Some(Length::Percent(50.0)));
    }

    #[test]
    fn math_keeps_percentages_and_precedence() {
        assert_eq!(
            parse("calc(100% - 2 * (4px + 1em))"),
            Some(Length::Calc {
                px: -48.0,
                pct: 100.0
            })
        );
        assert_eq!(parse("calc(12px / 4 + 1px)"), Some(Length::Px(4.0)));
        assert_eq!(parse("max(1px, calc(2px * 3), 5px)"), Some(Length::Px(6.0)));
        assert_eq!(parse_number("calc(1 / 4)"), Some(0.25));
    }

    #[test]
    fn invalid_lengths_are_rejected() {
        for value in [
            "5",
            "5foo",
            "calc(1px + 2)",
            "calc(1px+2px)",
            "calc(1px * 2px)",
            "calc(2 / 1px)",
            "calc(1px / 0)",
            "calc()",
            "clamp(1px, 2px)",
            "1px 2px",
            "none",
            "",
        ] {
            assert_eq!(parse(value), None, "{value}");
        }
        assert_eq!(parse("0"), Some(Length::Px(0.0)));
        assert_eq!(parse_px_length("10%", &CTX), None);
        assert_eq!(parse_number("1px"), None);
    }

    #[test]
    fn deep_nesting_is_rejected_without_overflow() {
        let value = format!("{}1px{}", "calc(".repeat(500), ")".repeat(500));
        assert_eq!(parse(&value), None);
    }

    #[test]
    fn calc_divide_by_zero_and_non_finite_round_trip() {
        let cases = [
            ("calc(100px * 0 / 0)", "calc(NaN * 1px)"),
            ("calc(100px / 0)", "calc(infinity * 1px)"),
            ("calc(100px / (0))", "calc(infinity * 1px)"),
            ("calc(100px / (2 - 2))", "calc(infinity * 1px)"),
            ("calc(100px / (2 - (-62 + 64)))", "calc(infinity * 1px)"),
            ("calc(100px * (1 / 0))", "calc(infinity * 1px)"),
            ("calc(100px * (1 / (0)))", "calc(infinity * 1px)"),
            ("calc(100px * (1 / (2 - 2)))", "calc(infinity * 1px)"),
            (
                "calc(100px * (1 / (2 - (-62 + 64))))",
                "calc(infinity * 1px)",
            ),
            ("calc(1px * max(1/0, 0))", "calc(infinity * 1px)"),
            ("calc(1px * min(1/0, 0))", "calc(0px)"),
            ("calc(1px * max(0/0, 0))", "calc(NaN * 1px)"),
            ("calc(1px * min(0/0, 0))", "calc(NaN * 1px)"),
            ("calc(1px * max(0/0, min(0,10)))", "calc(NaN * 1px)"),
            ("calc(1px * clamp(0/0, 0, 10))", "calc(NaN * 1px)"),
            ("calc(1px * max(0, min(10, 0/0)))", "calc(NaN * 1px)"),
            ("calc(1px * clamp(0, 10, 0/0))", "calc(NaN * 1px)"),
            ("calc(1px * max(0, min(0/0, 10)))", "calc(NaN * 1px)"),
            ("calc(1px * clamp(0, 0/0, 10))", "calc(NaN * 1px)"),
            ("calc(1px * clamp(-1/0, 0, 1/0))", "calc(0px)"),
            ("calc(1px * clamp(-1/0, 1/0, 10))", "calc(10px)"),
            ("calc(infinity * 1px)", "calc(infinity * 1px)"),
            ("calc(-infinity * 1px)", "calc(-infinity * 1px)"),
            ("calc(NaN * 1px)", "calc(NaN * 1px)"),
        ];
        for (input, expected) in cases {
            assert!(is_valid_calc_length_percentage(input, &CTX), "{input}");
            assert_eq!(
                canonicalize_calc_length(input).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn parses_calc_integers_with_positive_infinity_half_rounding() {
        assert_eq!(parse_integer("42"), Some(42));
        assert_eq!(parse_integer("-7"), Some(-7));
        assert_eq!(parse_integer("1.5"), None);
        assert_eq!(parse_integer("2.0"), None);
        assert_eq!(parse_integer("auto"), None);
        assert_eq!(parse_integer("calc(2)"), Some(2));
        assert_eq!(parse_integer("calc(4 / 2)"), Some(2));
        assert_eq!(parse_integer("calc(1 / 2)"), Some(1));
        assert_eq!(parse_integer("calc(0.5)"), Some(1));
        assert_eq!(parse_integer("calc(-0.5)"), Some(0));
        assert_eq!(parse_integer("calc(6 / 2.0)"), Some(3));
        assert_eq!(parse_integer("calc(1 / 3)"), Some(0));
        assert_eq!(parse_integer("calc(calc(1 / 3) * 3)"), Some(1));
        assert_eq!(parse_integer("calc(1px)"), None);
        assert_eq!(parse_integer("calc(1 / 0)"), None);
    }

    #[test]
    fn length_division_and_scaled_font_calc_resolve_against_ctx() {
        assert_eq!(parse_number_with_ctx("calc(1em / 1px)", &CTX), Some(20.0));
        assert_eq!(parse_px_length("calc(1em / 1)", &CTX), Some(20.0));
        assert_eq!(
            parse_scaled_calc_value("calc(1em / 1px * 1deg)", "deg", &CTX),
            Some(20.0)
        );
        assert_eq!(
            parse_scaled_calc_value("calc(1em / 1px * 1%)", "%", &CTX),
            Some(20.0)
        );
        assert_eq!(
            format_font_tag_calc_list("\"swsh\" calc(1em / 1px)", &CTX).as_deref(),
            Some("\"swsh\" 20")
        );
        assert_eq!(parse("calc(1px / 0)"), None);
    }
}
