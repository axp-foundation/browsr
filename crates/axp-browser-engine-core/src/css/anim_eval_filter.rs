//! Parsing and adding `filter` values of animations.

use super::background_props::{CssFilter, DropShadowSpec};
use super::background_props_fmt::format_filter;
use super::keyframes_interp::filter_identity;
use super::types::Color;

/// Accumulate two CSS filter lists component-wise using filter identity defaults.
///
/// Amounts are kept unclamped so subsequent interpolation clamps only the final value.
pub(super) fn try_accumulate_filter(base: &str, val: &str) -> Option<String> {
    use CssFilter as F;
    let (b, v) = (parse_filter_unclamped(base)?, parse_filter_unclamped(val)?);
    if b.is_empty() {
        return Some(format_filter(&v));
    }
    if v.is_empty() {
        return Some(format_filter(&b));
    }
    let max_len = b.len().max(v.len());
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let (x, y) = match (b.get(i), v.get(i)) {
            (Some(x), Some(y)) => (x.clone(), y.clone()),
            (Some(x), None) => (x.clone(), filter_identity(x)),
            (None, Some(y)) => (filter_identity(y), y.clone()),
            (None, None) => continue,
        };
        out.push(match (x, y) {
            (F::Blur(a), F::Blur(b)) => F::Blur(a + b),
            (F::Brightness(a), F::Brightness(b)) => F::Brightness(a + b - 1.0),
            (F::Contrast(a), F::Contrast(b)) => F::Contrast(a + b - 1.0),
            (F::Opacity(a), F::Opacity(b)) => F::Opacity(a + b - 1.0),
            (F::Saturate(a), F::Saturate(b)) => F::Saturate(a + b - 1.0),
            (F::Grayscale(a), F::Grayscale(b)) => F::Grayscale(a + b),
            (F::Invert(a), F::Invert(b)) => F::Invert(a + b),
            (F::Sepia(a), F::Sepia(b)) => F::Sepia(a + b),
            (F::HueRotate(a), F::HueRotate(b)) => F::HueRotate(a + b),
            (F::DropShadow(a), F::DropShadow(b)) => F::DropShadow(DropShadowSpec {
                offset_x: a.offset_x + b.offset_x,
                offset_y: a.offset_y + b.offset_y,
                blur: (a.blur + b.blur).max(0.0),
                color: Color {
                    r: a.color.r.saturating_add(b.color.r),
                    g: a.color.g.saturating_add(b.color.g),
                    b: a.color.b.saturating_add(b.color.b),
                    a: a.color.a.saturating_add(b.color.a),
                },
            }),
            _ => return None,
        });
    }
    Some(format_filter(&out))
}

/// Parse a CSS filter list without clamping amounts (preserves negative/over-1 intermediates).
pub(super) fn parse_filter_unclamped(value: &str) -> Option<Vec<CssFilter>> {
    let mut rest = value.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    if rest.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let close = open + super::background_props_parse::find_closing_paren(rest.get(open..)?)?;
        let raw_name = rest.get(..open)?;
        if raw_name.is_empty() || raw_name.chars().any(char::is_whitespace) {
            return None;
        }
        let name = raw_name.to_ascii_lowercase();
        let inner = rest.get(open + 1..close)?.trim();
        let num_or_pct = |s: &str| {
            let t = s.trim();
            if let Some(p) = t.strip_suffix('%') {
                p.trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .map(|v| v / 100.0)
            } else {
                t.parse::<f32>().ok().filter(|v| v.is_finite())
            }
        };
        let fallback = || {
            super::background_props_effects::parse_filter(rest.get(..=close)?)
                .and_then(|v| v.into_iter().next())
        };
        let item = if !inner.is_empty()
            && let Some(ctor) = filter_amount_ctor(&name)
        {
            num_or_pct(inner).map(ctor).or_else(fallback)?
        } else if name == "blur" && !inner.is_empty() {
            inner
                .strip_suffix("px")
                .and_then(|s| s.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .map(CssFilter::Blur)
                .or_else(fallback)?
        } else {
            fallback()?
        };
        out.push(item);
        rest = rest.get(close + 1..)?.trim_start();
    }
    Some(out)
}

fn filter_amount_ctor(name: &str) -> Option<fn(f32) -> CssFilter> {
    Some(match name {
        "brightness" => CssFilter::Brightness,
        "contrast" => CssFilter::Contrast,
        "opacity" => CssFilter::Opacity,
        "saturate" => CssFilter::Saturate,
        "grayscale" => CssFilter::Grayscale,
        "invert" => CssFilter::Invert,
        "sepia" => CssFilter::Sepia,
        _ => return None,
    })
}
