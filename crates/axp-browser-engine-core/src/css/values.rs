//! Modern CSS value parsers: border radii, shadows, gradients, transforms.

use super::types::{Color, GradientStop, Length, LinearGradient, Transform2D};
use super::units::{LengthContext, parse_length_percentage, parse_number};

const MAX_GRADIENT_STOPS: usize = 32;

pub(super) fn split_top_level_commas(src: &str) -> Vec<&str> {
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
            | "skewy" | "perspective",
            [_],
        )
        | ("skew", [_] | [_, _])
        | ("rotate3d", [_, _, _, _])
        | ("matrix", [_, _, _, _, _, _]) => {}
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
        for invalid in [
            "",
            "translate(1)",
            "translate(1px, 2px, 3px)",
            "foo(1px)",
            "scale()",
        ] {
            assert_eq!(parse_transform(invalid, &ctx), None, "{invalid}");
        }
    }
}
