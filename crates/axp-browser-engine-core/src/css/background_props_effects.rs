//! W3C parsers for CSS `clip-path` basic shapes and `filter` function lists.

use super::background_props::{BackgroundPosition, ClipPath, CssFilter, DropShadowSpec};
use super::background_props_parse::{
    expand_quad, find_closing_paren, parse_angle_deg, parse_css_color, parse_len_non_auto,
    parse_position_tokens, split_css_function, split_keyword,
};
use super::flex_grid::split_top_level_whitespace;
use super::types::Length;
use super::units::{LengthContext, parse_length_percentage, parse_number};
use super::values::split_top_level_commas;

const MAX_FILTERS: usize = 16;
const MAX_CLIP_POINTS: usize = 256;

/// Parse CSS `clip-path` basic shape functions (`none`, `inset`, `circle`, `ellipse`, `polygon`).
#[must_use]
pub fn parse_clip_path(value: &str) -> Option<ClipPath> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(ClipPath::None);
    }
    let (name, inner) = split_css_function(trimmed)?;
    match name.to_ascii_lowercase().as_str() {
        "inset" => parse_clip_inset(inner),
        "circle" => parse_clip_circle(inner),
        "ellipse" => parse_clip_ellipse(inner),
        "polygon" => parse_clip_polygon(inner),
        _ => None,
    }
}

/// Parse CSS `filter` function list.
#[must_use]
pub fn parse_filter(value: &str) -> Option<Vec<CssFilter>> {
    let mut rest = value.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    if rest.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    while !rest.is_empty() && out.len() < MAX_FILTERS {
        let open = rest.find('(')?;
        let close = open + find_closing_paren(rest.get(open..)?)?;
        let raw_name = rest.get(..open)?;
        if raw_name.is_empty() || raw_name.chars().any(char::is_whitespace) {
            return None;
        }
        let name = raw_name.to_ascii_lowercase();
        let inner = rest.get(open + 1..close)?.trim();
        out.push(parse_single_filter(&name, inner)?);
        rest = rest.get(close + 1..)?.trim_start();
    }
    rest.is_empty().then_some(out)
}

fn parse_clip_inset(inner: &str) -> Option<ClipPath> {
    let (dims_str, round_str) = split_keyword(inner, "round");
    let ctx = LengthContext::default();
    let dims: Vec<Length> = split_top_level_whitespace(dims_str)
        .into_iter()
        .map(|t| parse_length_percentage(t, &ctx))
        .collect::<Option<Vec<_>>>()?;
    if dims.is_empty() || dims.len() > 4 {
        return None;
    }
    let [top, right, bottom, left] = expand_quad(&dims, Length::Px(0.0));
    let radii = round_str
        .and_then(|r| {
            let px_fn = |t: &str| match parse_length_percentage(t, &ctx) {
                Some(Length::Px(px)) => Some(px),
                _ => None,
            };
            super::border_props::parse_border_radii(r, &px_fn, &px_fn)
        })
        .unwrap_or_default();
    Some(ClipPath::Inset {
        top,
        right,
        bottom,
        left,
        radii,
    })
}

fn parse_clip_circle(inner: &str) -> Option<ClipPath> {
    let (rad_str, pos_str) = split_keyword(inner, "at");
    let radius = if rad_str.is_empty()
        || rad_str.eq_ignore_ascii_case("closest-side")
        || rad_str.eq_ignore_ascii_case("farthest-side")
    {
        Length::Auto
    } else {
        parse_len_non_auto(rad_str)?
    };
    let center = match pos_str {
        Some(p) => parse_position_tokens(&split_top_level_whitespace(p))?,
        None => BackgroundPosition::center(),
    };
    Some(ClipPath::Circle { radius, center })
}

fn parse_clip_ellipse(inner: &str) -> Option<ClipPath> {
    let (rad_str, pos_str) = split_keyword(inner, "at");
    let (rx, ry) = if rad_str.is_empty() {
        (Length::Auto, Length::Auto)
    } else {
        let toks = split_top_level_whitespace(rad_str);
        if toks.len() != 2 {
            return None;
        }
        let r_tok = |t: &str| {
            if t.eq_ignore_ascii_case("closest-side") || t.eq_ignore_ascii_case("farthest-side") {
                Some(Length::Auto)
            } else {
                parse_len_non_auto(t)
            }
        };
        (r_tok(toks[0])?, r_tok(toks[1])?)
    };
    let center = match pos_str {
        Some(p) => parse_position_tokens(&split_top_level_whitespace(p))?,
        None => BackgroundPosition::center(),
    };
    Some(ClipPath::Ellipse { rx, ry, center })
}

fn parse_clip_polygon(inner: &str) -> Option<ClipPath> {
    let parts = split_top_level_commas(inner);
    let first = parts.first()?;
    let (even_odd, coord_parts) = if first.eq_ignore_ascii_case("evenodd") {
        (true, &parts[1..])
    } else if first.eq_ignore_ascii_case("nonzero") {
        (false, &parts[1..])
    } else {
        (false, &parts[..])
    };
    if coord_parts.len() < 3 {
        return None;
    }
    let mut points = Vec::with_capacity(coord_parts.len().min(MAX_CLIP_POINTS));
    for pair in coord_parts.iter().take(MAX_CLIP_POINTS) {
        let toks = split_top_level_whitespace(pair);
        if toks.len() != 2 {
            return None;
        }
        points.push((parse_len_non_auto(toks[0])?, parse_len_non_auto(toks[1])?));
    }
    Some(ClipPath::Polygon { even_odd, points })
}

fn parse_single_filter(name: &str, inner: &str) -> Option<CssFilter> {
    let ctx = LengthContext::default();
    match name {
        "blur" if inner.is_empty() => Some(CssFilter::Blur(0.0)),
        "blur" => match parse_length_percentage(inner, &ctx) {
            Some(Length::Px(px)) if px >= 0.0 => Some(CssFilter::Blur(px)),
            _ => eval_filter_math(inner, 1.0, false)
                .filter(|v| *v >= 0.0)
                .map(CssFilter::Blur),
        },
        "brightness" if inner.is_empty() => Some(CssFilter::Brightness(1.0)),
        "brightness" => Some(CssFilter::Brightness(parse_non_neg_num_or_pct(inner)?)),
        "contrast" if inner.is_empty() => Some(CssFilter::Contrast(1.0)),
        "contrast" => Some(CssFilter::Contrast(parse_non_neg_num_or_pct(inner)?)),
        "grayscale" if inner.is_empty() => Some(CssFilter::Grayscale(1.0)),
        "grayscale" => Some(CssFilter::Grayscale(
            parse_non_neg_num_or_pct(inner)?.min(1.0),
        )),
        "opacity" if inner.is_empty() => Some(CssFilter::Opacity(1.0)),
        "opacity" => Some(CssFilter::Opacity(
            parse_non_neg_num_or_pct(inner)?.min(1.0),
        )),
        "saturate" if inner.is_empty() => Some(CssFilter::Saturate(1.0)),
        "saturate" => Some(CssFilter::Saturate(parse_non_neg_num_or_pct(inner)?)),
        "sepia" if inner.is_empty() => Some(CssFilter::Sepia(1.0)),
        "sepia" => Some(CssFilter::Sepia(parse_non_neg_num_or_pct(inner)?.min(1.0))),
        "invert" if inner.is_empty() => Some(CssFilter::Invert(1.0)),
        "invert" => Some(CssFilter::Invert(parse_non_neg_num_or_pct(inner)?.min(1.0))),
        "hue-rotate" if inner.is_empty() => Some(CssFilter::HueRotate(0.0)),
        "hue-rotate" => Some(CssFilter::HueRotate(
            parse_angle_deg(inner).or_else(|| eval_filter_math(inner, 1.0, true))?,
        )),
        "drop-shadow" => parse_drop_shadow_filter(inner, &ctx),
        "url" => parse_filter_url(inner),
        _ => None,
    }
}

fn parse_filter_url(inner: &str) -> Option<CssFilter> {
    let trimmed = inner.trim();
    let parsed = if let Some(s) = trimmed.strip_prefix('"') {
        s.strip_suffix('"')
    } else if let Some(s) = trimmed.strip_prefix('\'') {
        s.strip_suffix('\'')
    } else if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        None
    } else {
        Some(trimmed)
    };
    let unquoted = parsed?.trim();
    (!unquoted.is_empty()).then(|| CssFilter::Url(unquoted.to_owned()))
}

fn parse_non_neg_num_or_pct(tok: &str) -> Option<f32> {
    let v = parse_num_or_pct(tok)?;
    (v >= 0.0).then_some(v)
}

fn parse_drop_shadow_filter(inner: &str, ctx: &LengthContext) -> Option<CssFilter> {
    let mut lens = Vec::with_capacity(3);
    let mut color = None;
    let mut saw_color = false;
    for tok in split_top_level_whitespace(inner) {
        if tok.eq_ignore_ascii_case("currentcolor") {
            if saw_color {
                return None;
            }
            saw_color = true;
        } else if let Some(c) = parse_css_color(tok) {
            if saw_color {
                return None;
            }
            saw_color = true;
            color = Some(c);
        } else if let Some(Length::Px(px)) = parse_length_percentage(tok, ctx) {
            lens.push(px);
        } else {
            return None;
        }
    }
    if lens.len() < 2 || lens.len() > 3 {
        return None;
    }
    let blur = lens.get(2).copied().unwrap_or(0.0);
    if blur < 0.0 {
        return None;
    }
    let (offset_x, offset_y) = (lens[0], lens[1]);
    match color {
        Some(c) => Some(CssFilter::DropShadow(DropShadowSpec {
            offset_x,
            offset_y,
            blur,
            color: c,
        })),
        None => Some(CssFilter::DropShadowCurrent {
            offset_x,
            offset_y,
            blur,
        }),
    }
}

fn parse_num_or_pct(tok: &str) -> Option<f32> {
    let trimmed = tok.trim();
    let v = if let Some(p) = trimmed.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else if let Some(n) = parse_number(trimmed) {
        n
    } else if let Some(math) = eval_filter_math(trimmed, 0.01, false) {
        math
    } else {
        match parse_length_percentage(trimmed, &LengthContext::default())? {
            Length::Percent(pct) => pct / 100.0,
            Length::Calc { px, pct } if px.abs() < 1e-6 => pct / 100.0,
            _ => return None,
        }
    };
    v.is_finite().then_some(v)
}

fn eval_filter_math(raw: &str, pct_scale: f32, is_angle: bool) -> Option<f32> {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(inner) = strip_math_fn(t, &lower, "calc(") {
        return eval_filter_expr(inner, pct_scale, is_angle);
    }
    if lower.starts_with("sign(")
        || lower.starts_with("abs(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
        || lower.starts_with("clamp(")
    {
        return eval_filter_expr(t, pct_scale, is_angle);
    }
    None
}

fn strip_math_fn<'a>(raw: &'a str, lower: &str, prefix: &str) -> Option<&'a str> {
    if lower.starts_with(prefix) && raw.ends_with(')') {
        raw.get(prefix.len()..raw.len() - 1)
    } else {
        None
    }
}

fn eval_filter_expr(expr: &str, pct_scale: f32, is_angle: bool) -> Option<f32> {
    let s = expr.trim();
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = strip_math_fn(s, &lower, "sign(") {
        let v = eval_filter_expr(inner, 1.0, false)?;
        return Some(if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        });
    }
    if let Some(inner) = strip_math_fn(s, &lower, "abs(") {
        return eval_filter_expr(inner, pct_scale, is_angle).map(f32::abs);
    }
    if let Some(inner) = strip_math_fn(s, &lower, "min(") {
        return split_top_level_commas(inner)
            .into_iter()
            .map(|p| eval_filter_expr(p, pct_scale, is_angle))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .reduce(f32::min);
    }
    if let Some(inner) = strip_math_fn(s, &lower, "max(") {
        return split_top_level_commas(inner)
            .into_iter()
            .map(|p| eval_filter_expr(p, pct_scale, is_angle))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .reduce(f32::max);
    }
    if let Some(inner) = strip_math_fn(s, &lower, "clamp(") {
        let parts = split_top_level_commas(inner);
        if parts.len() != 3 {
            return None;
        }
        let lo = eval_filter_expr(parts[0], pct_scale, is_angle)?;
        let val = eval_filter_expr(parts[1], pct_scale, is_angle)?;
        let hi = eval_filter_expr(parts[2], pct_scale, is_angle)?;
        return Some(lo.max(val.min(hi)));
    }
    if let Some((i, op)) = find_filter_op(s, b"+-").or_else(|| find_filter_op(s, b"*/")) {
        let l = eval_filter_expr(&s[..i], pct_scale, is_angle)?;
        let r = eval_filter_expr(&s[i + 1..], pct_scale, is_angle)?;
        let v = match op {
            b'+' => l + r,
            b'-' => l - r,
            b'*' => l * r,
            _ if r.abs() > 1e-12 => l / r,
            _ => return None,
        };
        return v.is_finite().then_some(v);
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        return eval_filter_expr(inner, pct_scale, is_angle);
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_filter_expr(rest, pct_scale, is_angle).map(|v| -v);
    }
    if let Some(rest) = s.strip_prefix('+') {
        return eval_filter_expr(rest, pct_scale, is_angle);
    }
    if is_angle && let Some(deg) = parse_angle_deg(s) {
        return Some(deg);
    }
    if let Some(px) = lower.strip_suffix("px") {
        return px.trim().parse::<f32>().ok();
    }
    if let Some(rem) = lower.strip_suffix("rem") {
        return rem.trim().parse::<f32>().ok().map(|v| v * 16.0);
    }
    if let Some(em) = lower.strip_suffix("em") {
        return em.trim().parse::<f32>().ok().map(|v| v * 16.0);
    }
    if let Some(pct) = lower.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(|v| v * pct_scale);
    }
    s.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn find_filter_op(src: &str, ops: &[u8]) -> Option<(usize, u8)> {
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
