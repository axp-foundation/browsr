//! CSS length units and typed math functions (CSS Values and Units Level 4).

use cssparser::{ParseError, Parser, Token};

use super::calc_expr::{CalcId, CalcOp, eval_calc, intern_calc};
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
        Token::Ident(name) if name.eq_ignore_ascii_case("min-content") => Length::MinContent,
        Token::Ident(name) if name.eq_ignore_ascii_case("max-content") => Length::MaxContent,
        Token::Ident(name) if name.eq_ignore_ascii_case("fit-content") => Length::FitContent(None),
        Token::Percentage { unit_value, .. } => Length::Percent(unit_value * 100.0),
        Token::Dimension { value, unit, .. } => viewport_length(*value, unit)
            .or_else(|| unit_to_px(*value, unit, ctx).map(Length::Px))?,
        Token::Number { value, .. } if *value == 0.0 => Length::Px(0.0),
        Token::Function(name) if name.eq_ignore_ascii_case("fit-content") => {
            let inner = parser
                .parse_nested_block(|nested| {
                    Ok::<_, ParseError<()>>(
                        parse_sum(nested, ctx, 1).and_then(|v| v.into_calc_id()),
                    )
                })
                .ok()??;
            Length::FitContent(Some(inner))
        }
        Token::Function(name) => {
            let name = name.to_string();
            let node = parse_math_function(&mut parser, &name, ctx, 0)?;
            node.into_length()?
        }
        _ => return None,
    };
    parser.is_exhausted().then_some(length)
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
    let mut parser = Parser::new(value);
    let number = match parser.next().ok()? {
        Token::Number { value, .. } => *value,
        Token::Function(name) => {
            let name = name.to_string();
            match parse_math_function(&mut parser, &name, &LengthContext::default(), 0)? {
                MathValue::Number(n) => n,
                MathValue::Linear { .. } | MathValue::Expr(_) => return None,
            }
        }
        _ => return None,
    };
    (parser.is_exhausted() && number.is_finite()).then_some(number)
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
                MathValue::Linear { .. } | MathValue::Expr(_) => return None,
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
    /// Deferred `<length-percentage>` expression tree (`min`, `max`, `clamp`, mixed `%` + `px`).
    Expr(CalcId),
}

impl MathValue {
    fn into_calc_id(self) -> Option<CalcId> {
        match self {
            Self::Linear { px, pct } if px.is_finite() && pct.is_finite() => {
                Some(intern_calc(CalcOp::Linear { px, pct }))
            }
            Self::Expr(id) => Some(id),
            _ => None,
        }
    }

    fn into_length(self) -> Option<Length> {
        match self {
            Self::Linear { px, pct } if px.is_finite() && pct.is_finite() => Some(if pct == 0.0 {
                Length::Px(px)
            } else if px == 0.0 {
                Length::Percent(pct)
            } else {
                Length::Calc { px, pct }
            }),
            Self::Expr(id) => Some(Length::Math(id)),
            _ => None,
        }
    }

    fn scale(self, factor: f32) -> Self {
        match self {
            Self::Number(n) => Self::Number(n * factor),
            Self::Linear { px, pct } => Self::Linear {
                px: px * factor,
                pct: pct * factor,
            },
            Self::Expr(id) => Self::Expr(intern_calc(CalcOp::Scale(id, factor))),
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
            (a, b) => {
                let (la, lb) = (a.into_calc_id()?, b.into_calc_id()?);
                Some(Self::Expr(intern_calc(CalcOp::Add(la, lb))))
            }
        }
    }

    fn mul(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (value, Self::Number(n)) | (Self::Number(n), value) => Some(value.scale(n)),
            _ => None,
        }
    }

    fn div(self, rhs: Self) -> Option<Self> {
        match rhs {
            Self::Number(n) if n != 0.0 => Some(self.scale(1.0 / n)),
            _ => None,
        }
    }

    /// Return `true` when both values are guaranteed comparable without a containing block base.
    fn comparable_static(self, rhs: Self) -> bool {
        matches!(
            (self, rhs),
            (Self::Number(_), Self::Number(_))
                | (
                    Self::Linear { px: _, pct: 0.0 },
                    Self::Linear { px: _, pct: 0.0 }
                )
                | (
                    Self::Linear { px: 0.0, pct: _ },
                    Self::Linear { px: 0.0, pct: _ }
                )
        )
    }

    /// Magnitude used to order two values of the same type.
    fn magnitude(self, ctx: &LengthContext) -> f32 {
        match self {
            Self::Number(n) => n,
            Self::Linear { px, pct } => px + pct * ctx.viewport_width / 100.0,
            Self::Expr(id) => eval_calc(id, ctx.viewport_width),
        }
    }

    fn same_type(self, rhs: Self) -> bool {
        matches!(
            (self, rhs),
            (Self::Number(_), Self::Number(_))
                | (
                    Self::Linear { .. } | Self::Expr(_),
                    Self::Linear { .. } | Self::Expr(_)
                )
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
        if a.comparable_static(b) {
            if (a.magnitude(ctx) <= b.magnitude(ctx)) == want_min {
                a
            } else {
                b
            }
        } else if let (Some(la), Some(lb)) = (a.into_calc_id(), b.into_calc_id()) {
            let op = if want_min {
                CalcOp::Min(la, lb)
            } else {
                CalcOp::Max(la, lb)
            };
            MathValue::Expr(intern_calc(op))
        } else {
            a
        }
    };
    match (name.to_ascii_lowercase().as_str(), args.as_slice()) {
        ("calc" | "-webkit-calc" | "-moz-calc", [value]) => Some(*value),
        ("min", values) => values.iter().copied().reduce(|a, b| pick(a, b, true)),
        ("max", values) => values.iter().copied().reduce(|a, b| pick(a, b, false)),
        ("clamp", [low, value, high]) => {
            if low.comparable_static(*value) && value.comparable_static(*high) {
                Some(pick(*low, pick(*value, *high, true), false))
            } else {
                let (l, v, h) = (
                    low.into_calc_id()?,
                    value.into_calc_id()?,
                    high.into_calc_id()?,
                );
                Some(MathValue::Expr(intern_calc(CalcOp::Clamp {
                    low: l,
                    value: v,
                    high: h,
                })))
            }
        }
        ("abs", [value]) => match *value {
            MathValue::Number(n) => Some(MathValue::Number(n.abs())),
            MathValue::Linear { px, pct: 0.0 } => Some(MathValue::Linear {
                px: px.abs(),
                pct: 0.0,
            }),
            other => Some(MathValue::Expr(intern_calc(CalcOp::Abs(
                other.into_calc_id()?,
            )))),
        },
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
        _ => None,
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
            _ => None,
        },
        Token::ParenthesisBlock => parser
            .parse_nested_block(|nested| Ok::<_, ParseError<()>>(parse_sum(nested, ctx, depth + 1)))
            .ok()?,
        Token::Function(name) => parse_math_function(parser, &name, ctx, depth + 1),
        _ => None,
    }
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
    fn mixed_min_max_clamp_and_intrinsic_keywords_preserve_base_resolution() {
        let min_len = parse("min(100%, 250px)").unwrap();
        assert_eq!(min_len.resolve(400.0), 250.0);
        assert_eq!(min_len.resolve(200.0), 200.0);

        let max_len = parse("max(10%, 50px)").unwrap();
        assert_eq!(max_len.resolve(400.0), 50.0);
        assert_eq!(max_len.resolve(800.0), 80.0);

        let clamp_len = parse("clamp(10px, 50%, 120px)").unwrap();
        assert_eq!(clamp_len.resolve(400.0), 120.0);
        assert_eq!(clamp_len.resolve(100.0), 50.0);
        assert_eq!(clamp_len.resolve(10.0), 10.0);

        assert_eq!(parse("min-content"), Some(Length::MinContent));
        assert_eq!(parse("max-content"), Some(Length::MaxContent));
        assert_eq!(parse("fit-content"), Some(Length::FitContent(None)));
        assert!(matches!(
            parse("fit-content(200px)"),
            Some(Length::FitContent(Some(_)))
        ));
        assert!(Length::MinContent.is_intrinsic_keyword());
        assert!(Length::FitContent(None).is_intrinsic_keyword());
        assert!(!Length::Auto.is_intrinsic_keyword());
    }
}
