//! CSS Transforms Level 2 individual `translate` property parsing and validation.

use super::flex_grid::split_top_level_whitespace;
use super::transform_props::{fmt_num, strict_px, tlen};
use super::types::Length;
use super::units::LengthContext;

/// Return `true` when `value` is a valid CSS `translate` property value.
#[must_use]
pub(super) fn is_valid_translate(value: &str, ctx: &LengthContext) -> bool {
    parse_translate_property(value, ctx).is_some()
}

/// Parse and serialize a CSS `translate` property value per CSS Transforms Level 2.
#[must_use]
pub(super) fn parse_translate_property(value: &str, ctx: &LengthContext) -> Option<String> {
    let t = value.trim();
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case("none") {
        return Some("none".to_owned());
    }
    let (x, y, z) = match split_top_level_whitespace(t).as_slice() {
        [xs] => (tlen(xs, ctx)?, None, None),
        [xs, ys] => (tlen(xs, ctx)?, Some(tlen(ys, ctx)?), None),
        [xs, ys, zs] => (
            tlen(xs, ctx)?,
            Some(tlen(ys, ctx)?),
            Some(strict_px(zs, ctx)?),
        ),
        _ => return None,
    };
    if let Some(zv) = z.filter(|&v| v.abs() > 1e-6) {
        let yv = y.unwrap_or(Length::Px(0.0));
        return Some(format!(
            "{} {} {}px",
            format_translate_len(x),
            format_translate_len(yv),
            fmt_num(f64::from(zv))
        ));
    }
    if let Some(yv) = y.filter(|&yv| !matches!(yv, Length::Px(v) if v.abs() <= 1e-6)) {
        return Some(format!(
            "{} {}",
            format_translate_len(x),
            format_translate_len(yv)
        ));
    }
    Some(format_translate_len(x))
}

fn format_translate_len(len: Length) -> String {
    match len {
        Length::Px(px) => format!("{}px", fmt_num(f64::from(px))),
        Length::Percent(pct) => format!("{}%", fmt_num(f64::from(pct))),
        Length::Calc { px, pct } => format!(
            "calc({}% + {}px)",
            fmt_num(f64::from(pct)),
            fmt_num(f64::from(px))
        ),
        _ => "0px".to_owned(),
    }
}
