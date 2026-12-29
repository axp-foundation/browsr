//! Modern CSS value parsers: border radii, shadows, gradients, transforms.

use super::types::{Color, GradientStop, Length, LinearGradient, Transform2D};
use super::units::{LengthContext, parse_length_percentage, parse_number};

const MAX_GRADIENT_STOPS: usize = 32;

pub(super) fn split_top_level_commas(src: &str) -> Vec<&str> {
    if !src.as_bytes().contains(&b',') {
        return vec![src.trim()];
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(src[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(src[start..].trim());
    out
}

/// Extract `in <color-space> [<hue-interp> hue]` from before or after a gradient specifier.
///
/// Returns `Some((canonical_method, remaining_specifier))`, or `None` if the `in` clause is invalid.
pub(super) fn extract_color_interpolation(prelude: &str) -> Option<(Option<String>, String)> {
    let toks = super::flex_grid::split_top_level_whitespace(prelude);
    let Some(in_idx) = toks.iter().position(|t| t.eq_ignore_ascii_case("in")) else {
        return Some((None, prelude.trim().to_owned()));
    };
    let (method, consumed) = parse_color_interpolation_method(toks.get(in_idx + 1..)?)?;
    let after_idx = in_idx + 1 + consumed;
    if in_idx > 0 && after_idx < toks.len() {
        return None;
    }
    let mut rem = Vec::with_capacity(toks.len().saturating_sub(1 + consumed));
    rem.extend_from_slice(&toks[..in_idx]);
    rem.extend_from_slice(&toks[after_idx..]);
    Some((Some(method), rem.join(" ")))
}

/// Omit the default interpolation space (`oklab` for non-legacy stops, `srgb` for legacy stops).
pub(super) fn normalize_gradient_interpolation(
    interp: Option<String>,
    stop_args: &[&str],
) -> Option<String> {
    let method = interp?;
    let has_non_legacy = stop_args.iter().any(|stop| {
        super::flex_grid::split_top_level_whitespace(stop)
            .first()
            .is_some_and(|tok| is_non_legacy_color(tok))
    });
    let default = if has_non_legacy { "oklab" } else { "srgb" };
    (method != default).then_some(method)
}

fn is_non_legacy_color(tok: &str) -> bool {
    let lower = tok.trim().to_ascii_lowercase();
    lower.starts_with("color(")
        || lower.starts_with("lab(")
        || lower.starts_with("lch(")
        || lower.starts_with("oklab(")
        || lower.starts_with("oklch(")
        || lower.starts_with("color-mix(")
}

fn parse_color_interpolation_method(tokens: &[&str]) -> Option<(String, usize)> {
    let cs_lower = tokens.first()?.to_ascii_lowercase();
    let (canonical_cs, is_polar) = match cs_lower.as_str() {
        "lab" => ("lab", false),
        "oklab" => ("oklab", false),
        "srgb" => ("srgb", false),
        "srgb-linear" => ("srgb-linear", false),
        "display-p3" => ("display-p3", false),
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
        && let (Some(hue_mode), Some(hue_kw)) = (tokens.get(1), tokens.get(2))
        && hue_kw.eq_ignore_ascii_case("hue")
    {
        return match hue_mode.to_ascii_lowercase().as_str() {
            "shorter" => Some((canonical_cs.to_owned(), 3)),
            "longer" => Some((format!("{canonical_cs} longer hue"), 3)),
            "increasing" => Some((format!("{canonical_cs} increasing hue"), 3)),
            "decreasing" => Some((format!("{canonical_cs} decreasing hue"), 3)),
            _ => None,
        };
    }
    Some((canonical_cs.to_owned(), 1))
}

/// Parse a CSS `linear-gradient(...)` expression.
pub(super) fn parse_linear_gradient(
    value: &str,
    parse_color: impl Fn(&str) -> Option<Color>,
) -> Option<LinearGradient> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("linear-gradient(")
        .and_then(|s| s.strip_suffix(')'))?
        .trim();
    let args = split_top_level_commas(inner);
    if args.len() < 2 {
        return None;
    }
    let (angle_deg, direction_keyword, color_interp, stop_args) =
        if let Some((ang, kw, interp)) = parse_linear_prelude(args[0]) {
            (ang, kw, interp, &args[1..])
        } else {
            (180.0, None, None, &args[..])
        };
    if stop_args.len() < 2 {
        return None;
    }
    let mut raw_stops: Vec<(Color, Option<f32>)> = Vec::with_capacity(stop_args.len());
    for stop in stop_args.iter().take(MAX_GRADIENT_STOPS) {
        let parts = super::flex_grid::split_top_level_whitespace(stop);
        let color_tok = parts.first()?;
        let color = parse_color(color_tok)?;
        let pos = parts.get(1).and_then(|p| parse_stop_position(p));
        raw_stops.push((color, pos));
    }
    let last_idx = raw_stops.len().saturating_sub(1);
    let stops = raw_stops
        .into_iter()
        .enumerate()
        .map(|(i, (color, pos))| {
            let default_pos = if last_idx == 0 {
                0.0
            } else {
                i as f32 / last_idx as f32
            };
            GradientStop {
                color,
                position: pos.unwrap_or(default_pos).clamp(0.0, 1.0),
            }
        })
        .collect();
    let color_interpolation = normalize_gradient_interpolation(color_interp, stop_args);
    Some(LinearGradient {
        angle_deg,
        direction_keyword,
        color_interpolation,
        stops,
    })
}

fn parse_linear_prelude(prelude: &str) -> Option<(f32, Option<String>, Option<String>)> {
    let (interp, rest) = extract_color_interpolation(prelude)?;
    if rest.is_empty() {
        return interp.map(|m| (180.0, None, Some(m)));
    }
    let (angle, kw) = parse_gradient_direction(&rest)?;
    Some((angle, kw, interp))
}

fn parse_gradient_direction(dir: &str) -> Option<(f32, Option<String>)> {
    let d = dir.trim();
    if let Some(deg) = d.strip_suffix("deg") {
        let n = deg.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some((n, None));
    }
    let angle = match d {
        "to top" => 0.0,
        "to top right" | "to right top" => 45.0,
        "to right" => 90.0,
        "to bottom right" | "to right bottom" => 135.0,
        "to bottom" => 180.0,
        "to bottom left" | "to left bottom" => 225.0,
        "to left" => 270.0,
        "to top left" | "to left top" => 315.0,
        _ => return None,
    };
    Some((angle, Some(d.to_owned())))
}

fn parse_stop_position(tok: &str) -> Option<f32> {
    let pct = tok.trim().strip_suffix('%')?;
    let n = pct.trim().parse::<f32>().ok()?;
    n.is_finite().then_some(n / 100.0)
}

/// Parse CSS `transform` translate and scale functions. `None` means the value is invalid.
pub(super) fn parse_transform(value: &str, ctx: &LengthContext) -> Option<Transform2D> {
    let mut rest = value.trim();
    let mut tf = Transform2D::default();
    if rest.eq_ignore_ascii_case("none") {
        return Some(tf);
    }
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let close = open + matching_paren(rest.get(open..)?)?;
        let name = rest.get(..open)?.trim().to_ascii_lowercase();
        let args = split_top_level_commas(rest.get(open + 1..close)?);
        apply_transform_fn(&mut tf, &name, &args, ctx)?;
        rest = rest.get(close + 1..)?.trim_start();
    }
    Some(tf)
}

/// Return the index of the `)` that closes the `(` at the start of `src`.
fn matching_paren(src: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, byte) in src.bytes().enumerate() {
        match byte {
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

fn apply_transform_fn(
    tf: &mut Transform2D,
    name: &str,
    args: &[&str],
    ctx: &LengthContext,
) -> Option<()> {
    match (name, args) {
        ("translate" | "translatex", [x]) => translate_x(tf, x, ctx)?,
        ("translate", [x, y]) | ("translate3d", [x, y, _]) => {
            translate_x(tf, x, ctx)?;
            translate_y(tf, y, ctx)?;
        }
        ("translatey", [y]) => translate_y(tf, y, ctx)?,
        ("scale", [both]) => {
            let factor = parse_scale(both)?;
            tf.scale_x *= factor;
            tf.scale_y *= factor;
        }
        ("scale", [x, y]) | ("scale3d", [x, y, _]) => {
            tf.scale_x *= parse_scale(x)?;
            tf.scale_y *= parse_scale(y)?;
        }
        ("scalex", [x]) => tf.scale_x *= parse_scale(x)?,
        ("scaley", [y]) => tf.scale_y *= parse_scale(y)?,
        // These functions are valid. Painting them needs a full matrix per box.
        (
            "translatez" | "scalez" | "rotate" | "rotatex" | "rotatey" | "rotatez" | "skewx"
            | "skewy",
            [_],
        )
        | ("skew", [_] | [_, _])
        | ("rotate3d", [_, _, _, _])
        | ("matrix", [_, _, _, _, _, _]) => {}
        ("perspective", [d]) => {
            if !d.trim().eq_ignore_ascii_case("none") {
                let px = super::transform_props::strict_px(d, ctx)?;
                if px < 0.0 {
                    return None;
                }
            }
        }
        ("matrix3d", args) if args.len() == 16 => {}
        _ => return None,
    }
    (tf.scale_x.is_finite() && tf.scale_y.is_finite()).then_some(())
}

fn translate_x(tf: &mut Transform2D, value: &str, ctx: &LengthContext) -> Option<()> {
    let (px, pct) = translation_parts(value, ctx)?;
    tf.translate_x += px * tf.scale_x;
    tf.translate_pct_x += pct * tf.scale_x;
    Some(())
}

fn translate_y(tf: &mut Transform2D, value: &str, ctx: &LengthContext) -> Option<()> {
    let (px, pct) = translation_parts(value, ctx)?;
    tf.translate_y += px * tf.scale_y;
    tf.translate_pct_y += pct * tf.scale_y;
    Some(())
}

/// Split a `<length-percentage>` into its pixel and percentage parts.
fn translation_parts(value: &str, ctx: &LengthContext) -> Option<(f32, f32)> {
    match parse_length_percentage(value, ctx)? {
        Length::Auto => None,
        Length::Px(px) => Some((px, 0.0)),
        Length::Percent(pct) => Some((0.0, pct)),
        Length::Calc { px, pct } => Some((px, pct)),
        other => other
            .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
            .map(|px| (px, 0.0)),
    }
}

fn parse_scale(value: &str) -> Option<f32> {
    match value.trim().strip_suffix('%') {
        Some(pct) => parse_number(pct).map(|n| n / 100.0),
        None => parse_number(value),
    }
}

/// Evaluate a unitless CSS `<number>` or `<percentage>` math expression (`calc`, `min`, `max`,
/// `clamp`, `abs`, `sign`). Percentages are divided by 100.
pub(super) fn eval_math_number(expr: &str) -> Option<f64> {
    let s = expr.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(inner) = strip_math_fn(s, "calc(") {
        return eval_math_number(inner);
    }
    if let Some(inner) = strip_math_fn(s, "abs(") {
        return eval_math_number(inner).map(f64::abs);
    }
    if let Some(inner) = strip_math_fn(s, "sign(") {
        let v = eval_math_number(inner)?;
        return Some(if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        });
    }
    if let Some(inner) = strip_math_fn(s, "min(") {
        let vals = split_top_level_commas(inner)
            .into_iter()
            .map(eval_math_number)
            .collect::<Option<Vec<_>>>()?;
        return vals.into_iter().reduce(f64::min);
    }
    if let Some(inner) = strip_math_fn(s, "max(") {
        let vals = split_top_level_commas(inner)
            .into_iter()
            .map(eval_math_number)
            .collect::<Option<Vec<_>>>()?;
        return vals.into_iter().reduce(f64::max);
    }
    if let Some(inner) = strip_math_fn(s, "clamp(") {
        let parts = split_top_level_commas(inner);
        if parts.len() != 3 {
            return None;
        }
        let lo = eval_math_number(parts[0])?;
        let val = eval_math_number(parts[1])?;
        let hi = eval_math_number(parts[2])?;
        return Some(lo.max(val.min(hi)));
    }
    if let Some((i, op)) = find_math_split_op(s, b"+-").or_else(|| find_math_split_op(s, b"*/")) {
        let l = eval_math_number(&s[..i])?;
        let r = eval_math_number(&s[i + 1..])?;
        return Some(match op {
            b'+' => l + r,
            b'-' => l - r,
            b'*' => l * r,
            _ => l / r,
        });
    }
    if let Some(inner) = strip_balanced_parens(s) {
        return eval_math_number(inner);
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_math_number(rest).map(|v| -v);
    }
    if let Some(rest) = s.strip_prefix('+') {
        return eval_math_number(rest);
    }
    if s.eq_ignore_ascii_case("nan") {
        return Some(f64::NAN);
    }
    if s.eq_ignore_ascii_case("infinity") {
        return Some(f64::INFINITY);
    }
    if let Some(pct) = s.strip_suffix('%') {
        return pct.trim().parse::<f64>().ok().map(|v| v / 100.0);
    }
    s.parse::<f64>().ok()
}

/// Validate and serialize a CSS `scale` property value (`none | [<number> | <percentage>]{1,3}`).
pub(super) fn canonicalize_scale(value: &str) -> Option<String> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some("none".to_owned());
    }
    let parts = super::flex_grid::split_top_level_whitespace(t);
    if !(1..=3).contains(&parts.len()) {
        return None;
    }
    let nums: Vec<f64> = parts
        .into_iter()
        .map(eval_math_number)
        .collect::<Option<Vec<_>>>()?;
    let mut keep = nums.len();
    while keep > 1 && nums.get(keep - 1).is_some_and(|v| (*v - 1.0).abs() < 1e-9) {
        keep -= 1;
    }
    Some(
        nums[..keep]
            .iter()
            .map(|&v| fmt_math_number(v))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn fmt_math_number(v: f64) -> String {
    if v.is_nan() {
        return "calc(NaN)".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "calc(-infinity)".to_owned()
        } else {
            "calc(infinity)".to_owned()
        };
    }
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        return format!("{}", v.round() as i64);
    }
    format!("{v:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn strip_math_fn<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() > prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        let inner = s.get(prefix.len()..)?;
        let rest = inner.strip_suffix(')')?;
        let mut depth = 0usize;
        for ch in rest.chars() {
            match ch {
                '(' => depth += 1,
                ')' if depth == 0 => return None,
                ')' => depth -= 1,
                _ => {}
            }
        }
        (depth == 0).then_some(rest)
    } else {
        None
    }
}

fn strip_balanced_parens(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('(')?.strip_suffix(')')?;
    let mut depth = 0usize;
    for ch in rest.chars() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return None,
            ')' => depth -= 1,
            _ => {}
        }
    }
    (depth == 0).then_some(rest)
}

fn find_math_split_op(src: &str, ops: &[u8]) -> Option<(usize, u8)> {
    let mut depth = 0usize;
    let bytes = src.as_bytes();
    for (i, &b) in bytes.iter().enumerate().rev() {
        match b {
            b')' => depth += 1,
            b'(' => depth = depth.saturating_sub(1),
            c if depth == 0 && ops.contains(&c) => {
                let prev = src[..i].trim_end();
                if prev.ends_with(|x: char| x.is_ascii_alphanumeric() || matches!(x, ')' | '%'))
                    && (c != b'+' && c != b'-' || i > 0 && bytes[i - 1].is_ascii_whitespace())
                {
                    return Some((i, c));
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn try_interp_object_view_box(from: &str, to: &str, t: f32) -> Option<String> {
    let (fn_a, args_a) = parse_view_box_fn(from)?;
    let (fn_b, args_b) = parse_view_box_fn(to)?;
    if fn_a != fn_b || args_a.len() != args_b.len() {
        return None;
    }
    let mut out = Vec::with_capacity(args_a.len());
    for ((va, ua), (vb, ub)) in args_a.into_iter().zip(args_b) {
        if ua != ub {
            return None;
        }
        let v = va + (vb - va) * t;
        let rounded = (f64::from(v) * 1000.0).round() / 1000.0;
        let s = if (rounded - rounded.trunc()).abs() < 1e-6 {
            format!("{}", rounded as i64)
        } else {
            format!("{rounded:.3}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        out.push(format!("{s}{ua}"));
    }
    Some(format!("{fn_a}({})", out.join(" ")))
}

fn parse_view_box_fn(raw: &str) -> Option<(&str, Vec<(f32, &str)>)> {
    let trimmed = raw.trim();
    let open = trimmed.find('(')?;
    let inner = trimmed.get(open + 1..)?.strip_suffix(')')?.trim();
    let name = trimmed.get(..open)?.trim();
    if !matches!(name, "inset" | "rect" | "xywh") {
        return None;
    }
    let mut args = Vec::new();
    for tok in inner.split_ascii_whitespace() {
        let split = tok
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
            .unwrap_or(tok.len());
        let num = tok.get(..split)?.parse::<f32>().ok()?;
        let unit = tok.get(split..)?;
        if !num.is_finite() {
            return None;
        }
        args.push((num, unit));
    }
    (!args.is_empty()).then_some((name, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_keeps_percentages_and_applies_functions_in_order() {
        let ctx = LengthContext::default();
        let tf = parse_transform("translateX(-50%) translate(4px, calc(10% + 1em))", &ctx)
            .expect("valid transform");
        assert_eq!(tf.translation(200.0, 100.0), (-96.0, 26.0));
        let scaled = parse_transform("scale(2) translateX(5px)", &ctx).expect("valid transform");
        assert_eq!((scaled.translate_x, scaled.scale_y), (10.0, 2.0));
        for valid in ["perspective(10px)", "perspective(0)", "perspective(none)"] {
            assert!(parse_transform(valid, &ctx).is_some(), "{valid}");
        }
        for invalid in [
            "",
            "translate(1)",
            "translate(1px, 2px, 3px)",
            "foo(1px)",
            "scale()",
            "perspective(1000)",
            "perspective(-10px)",
            "perspective(50%)",
        ] {
            assert_eq!(parse_transform(invalid, &ctx), None, "{invalid}");
        }
    }

    #[test]
    fn minmax_number_scale_canonicalization() {
        let cases = [
            ("min(1)", "1"),
            ("max(1)", "1"),
            ("min(0.2, max(0.1, 0.15))", "0.15"),
            ("max(0.1, min(0.2, 0.15))", "0.15"),
            ("calc(min(0.1, 0.2) + 0.05)", "0.15"),
            ("calc(min(0.1, 0.2) - 0.05)", "0.05"),
            ("calc(min(0.1, 0.2) * 2)", "0.2"),
            ("calc(min(0.1, 0.2) / 2)", "0.05"),
            ("calc(max(0.1, 0.2) + 0.05)", "0.25"),
            ("calc(max(0.1, 0.2) - 0.05)", "0.15"),
            ("calc(max(0.1, 0.2) * 2)", "0.4"),
            ("calc(max(0.1, 0.2) / 2)", "0.1"),
            ("calc(min(0.1, 0.2) + max(0.1, 0.05))", "0.2"),
            ("calc(min(0.1, 0.2) - max(0.1, 0.05))", "0"),
            ("2 1", "2"),
            ("2 3 1", "2 3"),
            ("200% 50%", "2 0.5"),
            ("none", "none"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                canonicalize_scale(input).as_deref(),
                Some(expected),
                "input: {input}"
            );
        }
    }
}
