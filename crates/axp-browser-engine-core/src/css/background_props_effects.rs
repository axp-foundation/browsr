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
        "blur" => match parse_length_percentage(inner, &ctx)? {
            Length::Px(px) if px >= 0.0 => Some(CssFilter::Blur(px)),
            _ => None,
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
        "opacity" => Some(CssFilter::Opacity(parse_non_neg_num_or_pct(inner)?.min(1.0))),
        "saturate" if inner.is_empty() => Some(CssFilter::Saturate(1.0)),
        "saturate" => Some(CssFilter::Saturate(parse_non_neg_num_or_pct(inner)?)),
        "sepia" if inner.is_empty() => Some(CssFilter::Sepia(1.0)),
        "sepia" => Some(CssFilter::Sepia(parse_non_neg_num_or_pct(inner)?.min(1.0))),
        "invert" if inner.is_empty() => Some(CssFilter::Invert(1.0)),
        "invert" => Some(CssFilter::Invert(parse_non_neg_num_or_pct(inner)?.min(1.0))),
        "hue-rotate" if inner.is_empty() => Some(CssFilter::HueRotate(0.0)),
        "hue-rotate" => Some(CssFilter::HueRotate(parse_angle_deg(inner)?)),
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
    } else {
        match parse_length_percentage(trimmed, &LengthContext::default())? {
            Length::Percent(pct) => pct / 100.0,
            Length::Calc { px, pct } if px.abs() < 1e-6 => pct / 100.0,
            _ => return None,
        }
    };
    v.is_finite().then_some(v)
}
