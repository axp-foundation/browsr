//! W3C parsers for CSS background, gradient, replaced-element fit, clip-path, filter, mask,
//! and border-image properties.

use super::background_props::{
    BackgroundBox, BackgroundImage, BackgroundLayer, BackgroundPosition, BackgroundRepeat,
    BackgroundRepeatMode, BackgroundSize, BorderImageRepeat, ConicGradient, MaskSpec, ObjectFit,
    ObjectPosition, RadialGradient, RadialShape, RadialSize, select_image_set_candidate,
};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::types::{Color, GradientStop, Length};
use super::units::{LengthContext, parse_length_percentage, parse_number};
use super::values::{
    extract_color_interpolation, normalize_gradient_interpolation, parse_linear_gradient,
    split_top_level_commas,
};
use super::values_ext::parse_image_set;

const MAX_BG_LAYERS: usize = 16;
const MAX_STOPS: usize = 32;

/// Parse a comma-separated CSS `background-image` list.
#[must_use]
pub fn parse_background_image(value: &str) -> Option<Vec<BackgroundImage>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for item in split_top_level_commas(trimmed)
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        out.push(parse_single_background_image(item)?);
    }
    (!out.is_empty()).then_some(out)
}

/// Parse a single image value (`none`, `url(...)`, gradients, `image-set(...)`).
#[must_use]
pub fn parse_single_background_image(value: &str) -> Option<BackgroundImage> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(BackgroundImage::None);
    }
    if let Some(url) = extract_url_from_css_fn(trimmed) {
        return Some(BackgroundImage::Url(url));
    }
    if let Some(cands) = parse_image_set(trimmed) {
        return Some(BackgroundImage::ImageSet(cands));
    }
    if let Some((name, inner)) = split_css_function(trimmed)
        && name.eq_ignore_ascii_case("light-dark")
    {
        let parts = split_top_level_commas(inner);
        if parts.len() != 2 || parts[0].trim().is_empty() || parts[1].trim().is_empty() {
            return None;
        }
        let light = parse_single_background_image(parts[0])?;
        let dark = parse_single_background_image(parts[1])?;
        return Some(BackgroundImage::LightDark(Box::new(light), Box::new(dark)));
    }
    if let Some(grad) = parse_linear_gradient(trimmed, parse_css_color) {
        return Some(BackgroundImage::LinearGradient(grad));
    }
    if let Some(grad) = parse_radial_gradient(trimmed) {
        return Some(BackgroundImage::RadialGradient(grad));
    }
    parse_conic_gradient(trimmed).map(BackgroundImage::ConicGradient)
}

/// Parse a comma-separated CSS `background-size` list.
#[must_use]
pub fn parse_background_size(value: &str) -> Option<Vec<BackgroundSize>> {
    parse_background_size_with_ctx(value, &LengthContext::default())
}
/// Parse a comma-separated CSS `background-size` list against `ctx`.
pub(super) fn parse_background_size_with_ctx(
    value: &str,
    ctx: &LengthContext,
) -> Option<Vec<BackgroundSize>> {
    let mut out = Vec::new();
    for item in split_top_level_commas(value.trim())
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        let lower = item.to_ascii_lowercase();
        let parsed = match lower.as_str() {
            "cover" => BackgroundSize::Cover,
            "contain" => BackgroundSize::Contain,
            _ => {
                let toks = split_top_level_whitespace(item);
                let w = parse_len_or_auto_ctx(toks.first()?, ctx)?;
                let h = toks
                    .get(1)
                    .map_or(Some(Length::Auto), |t| parse_len_or_auto_ctx(t, ctx))?;
                if toks.len() > 2 {
                    return None;
                }
                if w == Length::Auto && h == Length::Auto {
                    BackgroundSize::Auto
                } else {
                    BackgroundSize::Explicit {
                        width: w,
                        height: h,
                    }
                }
            }
        };
        out.push(parsed);
    }
    (!out.is_empty()).then_some(out)
}

/// Parse a comma-separated CSS `background-position` list (1/2/3/4-value syntax).
#[must_use]
pub fn parse_background_position(value: &str) -> Option<Vec<BackgroundPosition>> {
    parse_background_position_with_ctx(value, &LengthContext::default())
}
/// Parse a comma-separated CSS `background-position` list against `ctx`.
pub(super) fn parse_background_position_with_ctx(
    value: &str,
    ctx: &LengthContext,
) -> Option<Vec<BackgroundPosition>> {
    let mut out = Vec::new();
    for item in split_top_level_commas(value.trim())
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        out.push(parse_position_tokens_ctx(
            &split_top_level_whitespace(item),
            ctx,
        )?);
    }
    (!out.is_empty()).then_some(out)
}

/// Parse a comma-separated `background-position-x` or `background-position-y` list.
#[must_use]
pub fn parse_background_position_axis(value: &str) -> Option<Vec<Length>> {
    parse_background_position_axis_with_ctx(value, &LengthContext::default())
}
/// Parse a comma-separated `background-position-x` or `background-position-y` list against `ctx`.
pub(super) fn parse_background_position_axis_with_ctx(
    value: &str,
    ctx: &LengthContext,
) -> Option<Vec<Length>> {
    let mut out = Vec::new();
    for item in split_top_level_commas(value.trim())
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        let toks = split_top_level_whitespace(item);
        let len = match toks.as_slice() {
            [only] => parse_pos_keyword_or_len_ctx(only, None, ctx)?,
            [kw, off] => parse_edge_offset_ctx(kw, off, ctx)?,
            _ => return None,
        };
        out.push(len);
    }
    (!out.is_empty()).then_some(out)
}

/// Parse a comma-separated CSS `background-repeat` list.
#[must_use]
pub fn parse_background_repeat(value: &str) -> Option<Vec<BackgroundRepeat>> {
    let mut out = Vec::new();
    for item in split_top_level_commas(value.trim())
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        let toks = split_top_level_whitespace(item);
        let rep = match toks.as_slice() {
            [single] if single.eq_ignore_ascii_case("repeat-x") => BackgroundRepeat {
                x: BackgroundRepeatMode::Repeat,
                y: BackgroundRepeatMode::NoRepeat,
            },
            [single] if single.eq_ignore_ascii_case("repeat-y") => BackgroundRepeat {
                x: BackgroundRepeatMode::NoRepeat,
                y: BackgroundRepeatMode::Repeat,
            },
            [single] => {
                let m = parse_repeat_mode(single)?;
                BackgroundRepeat { x: m, y: m }
            }
            [rx, ry] => BackgroundRepeat {
                x: parse_repeat_mode(rx)?,
                y: parse_repeat_mode(ry)?,
            },
            _ => return None,
        };
        out.push(rep);
    }
    (!out.is_empty()).then_some(out)
}

/// Parse a comma-separated CSS `background-origin` or `background-clip` list.
#[must_use]
pub fn parse_background_box(value: &str) -> Option<Vec<BackgroundBox>> {
    let mut out = Vec::new();
    for item in split_top_level_commas(value.trim())
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        let box_kind = match item.to_ascii_lowercase().as_str() {
            "border-box" => BackgroundBox::BorderBox,
            "padding-box" => BackgroundBox::PaddingBox,
            "content-box" => BackgroundBox::ContentBox,
            _ => return None,
        };
        out.push(box_kind);
    }
    (!out.is_empty()).then_some(out)
}

/// Combine independent CSS background longhand lists into layered [`BackgroundLayer`] items.
#[must_use]
pub fn assemble_background_layers(
    images: &[BackgroundImage],
    sizes: &[BackgroundSize],
    positions: &[BackgroundPosition],
    repeats: &[BackgroundRepeat],
    origins: &[BackgroundBox],
    clips: &[BackgroundBox],
) -> Vec<BackgroundLayer> {
    images
        .iter()
        .enumerate()
        .map(|(i, img)| BackgroundLayer {
            image: img.clone(),
            size: sizes
                .get(i % sizes.len().max(1))
                .copied()
                .unwrap_or_default(),
            position: positions
                .get(i % positions.len().max(1))
                .copied()
                .unwrap_or_default(),
            repeat: repeats
                .get(i % repeats.len().max(1))
                .copied()
                .unwrap_or_default(),
            origin: origins
                .get(i % origins.len().max(1))
                .copied()
                .unwrap_or(BackgroundBox::PaddingBox),
            clip: clips
                .get(i % clips.len().max(1))
                .copied()
                .unwrap_or(BackgroundBox::BorderBox),
        })
        .collect()
}

/// Parse CSS `object-fit`.
#[must_use]
pub fn parse_object_fit(value: &str) -> Option<ObjectFit> {
    match value.trim().to_ascii_lowercase().as_str() {
        "fill" => Some(ObjectFit::Fill),
        "contain" => Some(ObjectFit::Contain),
        "cover" => Some(ObjectFit::Cover),
        "none" => Some(ObjectFit::None),
        "scale-down" => Some(ObjectFit::ScaleDown),
        _ => None,
    }
}

/// Parse CSS `object-position`.
#[must_use]
pub fn parse_object_position(value: &str) -> Option<ObjectPosition> {
    let pos = parse_strict_position_tokens(&split_top_level_whitespace(value.trim()))?;
    Some(ObjectPosition { x: pos.x, y: pos.y })
}

/// Parse CSS `mask-image`.
#[must_use]
pub fn parse_mask_image(value: &str) -> Option<MaskSpec> {
    parse_background_image(value).map(|images| MaskSpec { images })
}

/// Parse CSS `mask` shorthand, extracting the mask image layer(s) and ignoring
/// trailing position / size / repeat / box tokens such as `center/contain no-repeat`.
#[must_use]
pub fn parse_mask_shorthand(value: &str) -> Option<MaskSpec> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut images = Vec::new();
    for layer in split_top_level_commas(trimmed)
        .into_iter()
        .take(MAX_BG_LAYERS)
    {
        let mut found = None;
        let mut after_slash = false;
        for token in split_top_level_whitespace(layer) {
            if token == "/" {
                after_slash = true;
                continue;
            }
            if !after_slash
                && found.is_none()
                && let Some(img) = parse_single_background_image(token)
            {
                found = Some(img);
            }
        }
        images.push(found?);
    }
    (!images.is_empty()).then_some(MaskSpec { images })
}

/// Parse CSS `list-style-image`.
#[must_use]
pub fn parse_list_style_image(value: &str) -> Option<BackgroundImage> {
    parse_single_background_image(value)
}

/// Parse CSS `border-image-source`.
#[must_use]
pub fn parse_border_image_source(value: &str) -> Option<BackgroundImage> {
    parse_single_background_image(value)
}

/// Parse CSS `border-image-slice` (`1..=4` `<number-percentage>` values plus optional `fill`).
#[must_use]
pub fn parse_border_image_slice(value: &str) -> Option<([f32; 4], [bool; 4], bool)> {
    let mut vals = Vec::with_capacity(4);
    let mut pcts = Vec::with_capacity(4);
    let mut fill = false;
    for tok in split_top_level_whitespace(value.trim()) {
        if tok.eq_ignore_ascii_case("fill") {
            fill = true;
            continue;
        }
        let (v, is_pct) = if let Some(p) = tok.strip_suffix('%') {
            (p.trim().parse::<f32>().ok()?, true)
        } else {
            (parse_number(tok)?, false)
        };
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        vals.push(v);
        pcts.push(is_pct);
    }
    if vals.is_empty() || vals.len() > 4 {
        return None;
    }
    Some((expand_quad(&vals, 0.0), expand_quad(&pcts, false), fill))
}

/// Parse CSS `border-image-width` (`1..=4` lengths/percentages/numbers/`auto`).
#[must_use]
pub fn parse_border_image_width(value: &str) -> Option<[Length; 4]> {
    let ctx = LengthContext::default();
    let mut vals = Vec::with_capacity(4);
    for tok in split_top_level_whitespace(value.trim()) {
        let len = if let Some(n) = parse_number(tok) {
            Length::Px(n.max(0.0))
        } else {
            parse_length_percentage(tok, &ctx)?
        };
        vals.push(len);
    }
    if vals.is_empty() || vals.len() > 4 {
        return None;
    }
    Some(expand_quad(&vals, Length::Px(0.0)))
}

/// Parse CSS `border-image-outset` (`1..=4` lengths or multipliers).
#[must_use]
pub fn parse_border_image_outset(value: &str) -> Option<[f32; 4]> {
    let ctx = LengthContext::default();
    let mut vals = Vec::with_capacity(4);
    for tok in split_top_level_whitespace(value.trim()) {
        let v = if let Some(n) = parse_number(tok) {
            n
        } else if let Some(Length::Px(px)) = parse_length_percentage(tok, &ctx) {
            px
        } else {
            return None;
        };
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        vals.push(v);
    }
    if vals.is_empty() || vals.len() > 4 {
        return None;
    }
    Some(expand_quad(&vals, 0.0))
}

/// Parse CSS `border-image-repeat` (`1..=2` keywords).
#[must_use]
pub fn parse_border_image_repeat(value: &str) -> Option<(BorderImageRepeat, BorderImageRepeat)> {
    let toks = split_top_level_whitespace(value.trim());
    let parse_one = |t: &str| match t.to_ascii_lowercase().as_str() {
        "stretch" => Some(BorderImageRepeat::Stretch),
        "repeat" => Some(BorderImageRepeat::Repeat),
        "round" => Some(BorderImageRepeat::Round),
        "space" => Some(BorderImageRepeat::Space),
        _ => None,
    };
    match toks.as_slice() {
        [one] => {
            let r = parse_one(one)?;
            Some((r, r))
        }
        [rx, ry] => Some((parse_one(rx)?, parse_one(ry)?)),
        _ => None,
    }
}

/// Extract all URL strings referenced by `url(...)` or `image-set(...)` inside a CSS value.
#[must_use]
pub fn extract_css_url_refs(value: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let is_url = bytes[i].eq_ignore_ascii_case(&b'u')
            && bytes[i + 1].eq_ignore_ascii_case(&b'r')
            && bytes[i + 2].eq_ignore_ascii_case(&b'l')
            && bytes[i + 3] == b'('
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'-'));
        if is_url && let Some(close) = find_closing_paren(&value[i + 3..]) {
            let unquoted = strip_quotes(value[i + 4..i + 3 + close].trim());
            if !unquoted.is_empty() {
                urls.push(unquoted.to_owned());
            }
            i += 4 + close;
            continue;
        }
        i += 1;
    }
    for part in split_top_level_commas(value) {
        if let Some(cands) = parse_image_set(part.trim())
            && let Some(best) = select_image_set_candidate(&cands, 1.0)
            && !urls.iter().any(|u| u == best)
        {
            urls.push(best.to_owned());
        }
    }
    urls
}

/// Extract the unquoted URL from a standalone `url(...)` CSS function string.
#[must_use]
pub fn extract_url_from_css_fn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 5
        || !trimmed
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("url("))
        || !trimmed.ends_with(')')
    {
        return None;
    }
    let unquoted = strip_quotes(trimmed.get(4..trimmed.len() - 1)?.trim());
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

// --- Internal helpers ---

pub(super) fn parse_css_color(tok: &str) -> Option<Color> {
    parse_color_with_current(tok, None)
}

fn parse_radial_gradient(value: &str) -> Option<RadialGradient> {
    let (name, inner) = split_css_function(value)?;
    if !name.eq_ignore_ascii_case("radial-gradient")
        && !name.eq_ignore_ascii_case("repeating-radial-gradient")
    {
        return None;
    }
    let args = split_top_level_commas(inner);
    let (shape, size, center, raw_interp, stop_args) =
        if let Some(p) = parse_radial_prelude(args.first()?) {
            (p.0, p.1, p.2, p.3, &args[1..])
        } else {
            (
                RadialShape::Ellipse,
                RadialSize::FarthestCorner,
                BackgroundPosition::center(),
                None,
                &args[..],
            )
        };
    Some(RadialGradient {
        shape,
        size,
        center,
        color_interpolation: normalize_gradient_interpolation(raw_interp, stop_args),
        stops: parse_stops_ext(stop_args, false)?,
    })
}

fn parse_radial_prelude(
    prelude: &str,
) -> Option<(RadialShape, RadialSize, BackgroundPosition, Option<String>)> {
    let (in_part, rest) = extract_color_interpolation(prelude)?;
    let (spec_part, pos_part) = split_keyword(&rest, "at");
    let center = match pos_part {
        Some(p) => parse_strict_position_tokens(&split_top_level_whitespace(p))?,
        None => BackgroundPosition::center(),
    };
    let (mut shape, mut size) = (None, None);
    let mut explicit_lens = Vec::new();
    let ctx = LengthContext::default();
    for tok in split_top_level_whitespace(spec_part) {
        match tok.to_ascii_lowercase().as_str() {
            "circle" => shape = Some(RadialShape::Circle),
            "ellipse" => shape = Some(RadialShape::Ellipse),
            "closest-side" => size = Some(RadialSize::ClosestSide),
            "farthest-side" => size = Some(RadialSize::FarthestSide),
            "closest-corner" => size = Some(RadialSize::ClosestCorner),
            "farthest-corner" => size = Some(RadialSize::FarthestCorner),
            _ => explicit_lens.push(parse_length_percentage(tok, &ctx)?),
        }
    }
    if shape.is_none()
        && size.is_none()
        && explicit_lens.is_empty()
        && pos_part.is_none()
        && in_part.is_none()
    {
        return None;
    }
    if !explicit_lens.is_empty() {
        if explicit_lens.len() > 2 {
            return None;
        }
        size = Some(RadialSize::Explicit(
            explicit_lens[0],
            explicit_lens.get(1).copied(),
        ));
    }
    let resolved_shape = shape.unwrap_or(match size {
        Some(RadialSize::Explicit(_, None)) => RadialShape::Circle,
        _ => RadialShape::Ellipse,
    });
    Some((
        resolved_shape,
        size.unwrap_or(RadialSize::FarthestCorner),
        center,
        in_part,
    ))
}

fn parse_conic_gradient(value: &str) -> Option<ConicGradient> {
    let (name, inner) = split_css_function(value)?;
    if !name.eq_ignore_ascii_case("conic-gradient")
        && !name.eq_ignore_ascii_case("repeating-conic-gradient")
    {
        return None;
    }
    let args = split_top_level_commas(inner);
    let (angle_deg, center, raw_interp, stop_args) =
        if let Some((a, c, interp)) = parse_conic_prelude(args.first()?) {
            (a, c, interp, &args[1..])
        } else {
            (0.0, BackgroundPosition::center(), None, &args[..])
        };
    Some(ConicGradient {
        angle_deg,
        center,
        color_interpolation: normalize_gradient_interpolation(raw_interp, stop_args),
        stops: parse_stops_ext(stop_args, true)?,
    })
}

fn parse_conic_prelude(prelude: &str) -> Option<(f32, BackgroundPosition, Option<String>)> {
    let (in_part, rest) = extract_color_interpolation(prelude)?;
    let (spec, pos_part) = split_keyword(&rest, "at");
    let center = match pos_part {
        Some(p) => parse_strict_position_tokens(&split_top_level_whitespace(p))?,
        None => BackgroundPosition::center(),
    };
    let toks = split_top_level_whitespace(spec);
    let angle = match toks.as_slice() {
        [] => 0.0,
        [kw, ang] if kw.eq_ignore_ascii_case("from") => parse_angle_deg(ang)?,
        _ => return None,
    };
    if toks.is_empty() && pos_part.is_none() && in_part.is_none() {
        return None;
    }
    Some((angle, center, in_part))
}

fn parse_stops_ext(stop_args: &[&str], conic: bool) -> Option<Vec<GradientStop>> {
    if stop_args.len() < 2 {
        return None;
    }
    let mut raw: Vec<(Color, Option<f32>)> = Vec::with_capacity(stop_args.len().min(MAX_STOPS));
    for stop in stop_args.iter().take(MAX_STOPS) {
        let parts = split_top_level_whitespace(stop);
        let color = parse_css_color(parts.first()?)?;
        let pos = parts.get(1).and_then(|p| {
            if let Some(pct) = p.strip_suffix('%') {
                pct.trim().parse::<f32>().ok().map(|v| v / 100.0)
            } else if conic {
                parse_angle_deg(p).map(|deg| deg / 360.0)
            } else {
                None
            }
        });
        raw.push((color, pos.filter(|v| v.is_finite())));
    }
    let last = raw.len().saturating_sub(1);
    Some(
        raw.into_iter()
            .enumerate()
            .map(|(i, (color, pos))| {
                let def = if last == 0 {
                    0.0
                } else {
                    i as f32 / last as f32
                };
                GradientStop {
                    color,
                    position: pos.unwrap_or(def).clamp(0.0, 1.0),
                }
            })
            .collect(),
    )
}

pub(super) fn parse_position_tokens(toks: &[&str]) -> Option<BackgroundPosition> {
    parse_position_tokens_ctx(toks, &LengthContext::default())
}

/// Parse a CSS Values 4 `<position>` token slice (1-, 2-, or 4-value form only; rejects
/// deprecated 3-value forms and `top|bottom <length-percentage>` / `<length-percentage> left|right`).
pub(super) fn parse_strict_position_tokens(toks: &[&str]) -> Option<BackgroundPosition> {
    let ctx = LengthContext::default();
    let pos = |x, y| Some(BackgroundPosition { x, y });
    let kw = |t, ex| parse_pos_keyword_or_len_ctx(t, ex, &ctx);
    let eo = |k, o| parse_edge_offset_ctx(k, o, &ctx);
    let is_center = |t: &str| t.eq_ignore_ascii_case("center");
    match toks {
        [only] if is_y_keyword(only) => pos(Length::Percent(50.0), kw(only, Some(false))?),
        [only] => pos(kw(only, Some(true))?, Length::Percent(50.0)),
        [a, b] if is_y_keyword(a) && (is_x_keyword(b) || is_center(b)) => {
            pos(kw(b, Some(true))?, kw(a, Some(false))?)
        }
        [a, b] if is_x_keyword(b) && (is_y_keyword(a) || is_center(a)) => {
            pos(kw(b, Some(true))?, kw(a, Some(false))?)
        }
        [a, b] if !is_y_keyword(a) && !is_x_keyword(b) => {
            pos(kw(a, Some(true))?, kw(b, Some(false))?)
        }
        [k1, o1, k2, o2] if is_x_keyword(k1) && is_y_keyword(k2) => pos(eo(k1, o1)?, eo(k2, o2)?),
        [k1, o1, k2, o2] if is_y_keyword(k1) && is_x_keyword(k2) => pos(eo(k2, o2)?, eo(k1, o1)?),
        _ => None,
    }
}
pub(super) fn parse_position_tokens_ctx(
    toks: &[&str],
    ctx: &LengthContext,
) -> Option<BackgroundPosition> {
    let pos = |x, y| Some(BackgroundPosition { x, y });
    let kw = |t, ex| parse_pos_keyword_or_len_ctx(t, ex, ctx);
    let eo = |k, o| parse_edge_offset_ctx(k, o, ctx);
    match toks {
        [only] if is_y_keyword(only) => pos(Length::Percent(50.0), kw(only, Some(false))?),
        [only] => pos(kw(only, Some(true))?, Length::Percent(50.0)),
        [a, b] if is_y_keyword(a) || is_x_keyword(b) => {
            pos(kw(b, Some(true))?, kw(a, Some(false))?)
        }
        [a, b] => pos(kw(a, Some(true))?, kw(b, Some(false))?),
        [c, k, o] if c.eq_ignore_ascii_case("center") && is_x_keyword(k) => {
            pos(eo(k, o)?, Length::Percent(50.0))
        }
        [c, k, o] if c.eq_ignore_ascii_case("center") && is_y_keyword(k) => {
            pos(Length::Percent(50.0), eo(k, o)?)
        }
        [k, o, c] if c.eq_ignore_ascii_case("center") && is_x_keyword(k) => {
            pos(eo(k, o)?, Length::Percent(50.0))
        }
        [k, o, c] if c.eq_ignore_ascii_case("center") && is_y_keyword(k) => {
            pos(Length::Percent(50.0), eo(k, o)?)
        }
        [xk, yk, yo] if is_x_keyword(xk) && is_y_keyword(yk) => {
            pos(kw(xk, Some(true))?, eo(yk, yo)?)
        }
        [yk, xk, xo] if is_y_keyword(yk) && is_x_keyword(xk) => {
            pos(eo(xk, xo)?, kw(yk, Some(false))?)
        }
        [xk, xo, yk] if is_x_keyword(xk) && is_y_keyword(yk) => {
            pos(eo(xk, xo)?, kw(yk, Some(false))?)
        }
        [yk, yo, xk] if is_y_keyword(yk) && is_x_keyword(xk) => {
            pos(kw(xk, Some(true))?, eo(yk, yo)?)
        }
        [k1, o1, k2, o2] if is_x_keyword(k1) && is_y_keyword(k2) => pos(eo(k1, o1)?, eo(k2, o2)?),
        [k1, o1, k2, o2] if is_y_keyword(k1) && is_x_keyword(k2) => pos(eo(k2, o2)?, eo(k1, o1)?),
        _ => None,
    }
}

fn parse_pos_keyword_or_len_ctx(
    tok: &str,
    expect_x: Option<bool>,
    ctx: &LengthContext,
) -> Option<Length> {
    match tok.to_ascii_lowercase().as_str() {
        "center" => Some(Length::Percent(50.0)),
        "left" | "x-start" if expect_x != Some(false) => Some(Length::Percent(0.0)),
        "right" | "x-end" if expect_x != Some(false) => Some(Length::Percent(100.0)),
        "top" | "y-start" if expect_x != Some(true) => Some(Length::Percent(0.0)),
        "bottom" | "y-end" if expect_x != Some(true) => Some(Length::Percent(100.0)),
        _ => parse_len_non_auto_ctx(tok, ctx),
    }
}

fn parse_edge_offset_ctx(kw: &str, off: &str, ctx: &LengthContext) -> Option<Length> {
    let val = parse_len_non_auto_ctx(off, ctx)?;
    match kw.to_ascii_lowercase().as_str() {
        "left" | "top" | "x-start" | "y-start" => Some(val),
        "right" | "bottom" | "x-end" | "y-end" => Some(match val {
            Length::Px(px) => Length::Calc {
                px: -px,
                pct: 100.0,
            },
            Length::Percent(pct) => Length::Percent(100.0 - pct),
            other => other,
        }),
        _ => None,
    }
}

fn parse_repeat_mode(tok: &str) -> Option<BackgroundRepeatMode> {
    match tok.to_ascii_lowercase().as_str() {
        "repeat" => Some(BackgroundRepeatMode::Repeat),
        "space" => Some(BackgroundRepeatMode::Space),
        "round" => Some(BackgroundRepeatMode::Round),
        "no-repeat" => Some(BackgroundRepeatMode::NoRepeat),
        _ => None,
    }
}

fn parse_len_or_auto_ctx(tok: &str, ctx: &LengthContext) -> Option<Length> {
    parse_length_percentage(tok, ctx)
}

pub(super) fn parse_len_non_auto(tok: &str) -> Option<Length> {
    parse_len_non_auto_ctx(tok, &LengthContext::default())
}

fn parse_len_non_auto_ctx(tok: &str, ctx: &LengthContext) -> Option<Length> {
    let len = parse_len_or_auto_ctx(tok, ctx)?;
    (!matches!(len, Length::Auto)).then_some(len)
}

pub(super) fn parse_angle_deg(tok: &str) -> Option<f32> {
    let lower = tok.trim().to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))
    {
        return parse_angle_deg(inner);
    }
    let deg = if let Some(v) = lower.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()?
    } else if let Some(v) = lower.strip_suffix("turn") {
        v.trim().parse::<f32>().ok()? * 360.0
    } else if let Some(v) = lower.strip_suffix("grad") {
        v.trim().parse::<f32>().ok()? * 0.9
    } else if let Some(v) = lower.strip_suffix("rad") {
        v.trim().parse::<f32>().ok()?.to_degrees()
    } else if let Ok(v) = lower.parse::<f32>()
        && v == 0.0
    {
        0.0
    } else {
        return None;
    };
    deg.is_finite().then_some(deg)
}

pub(super) fn split_css_function(src: &str) -> Option<(&str, &str)> {
    let open = src.find('(')?;
    let close = open + find_closing_paren(src.get(open..)?)?;
    if !src.get(close + 1..)?.trim().is_empty() {
        return None;
    }
    Some((src.get(..open)?.trim(), src.get(open + 1..close)?.trim()))
}

pub(super) use super::background_props_effects::{expand_quad, find_closing_paren, split_keyword};

pub(super) use super::background_props_effects::{is_x_keyword, is_y_keyword, strip_quotes};
