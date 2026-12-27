//! Margin side parsing, border field sync, overscroll, and multicol declaration helpers.

use super::color::parse_color_with_current;
use super::types::ComputedStyle;
use super::units::{LengthContext, parse_px_length};

/// Parse one margin side into its pixel length and `auto` flag.
pub(super) fn parse_margin_side(value: &str, ctx: &LengthContext) -> Option<(f32, bool)> {
    if value.trim() == "auto" {
        Some((0.0, true))
    } else {
        parse_px_length(value, ctx).map(|px| (px, false))
    }
}

pub(super) fn sync_legacy_border_fields(style: &mut ComputedStyle) {
    let widths = style.border_sides.used_widths();
    let max_w = widths.into_iter().fold(0.0_f32, f32::max);
    style.border_width = max_w;
    style.border_color = if max_w > 0.0 {
        [
            style.border_sides.top,
            style.border_sides.right,
            style.border_sides.bottom,
            style.border_sides.left,
        ]
        .into_iter()
        .find(|s| s.used_width() > 0.0)
        .and_then(|s| s.color)
        .or(style.color)
    } else {
        None
    };
}

pub(super) fn apply_overscroll_decl(style: &mut ComputedStyle, property: &str, v: &str) {
    use super::transform_props::{OverscrollBehavior, OverscrollBehaviorPair};
    match property {
        "overscroll-behavior" => {
            if let Some(pair) = OverscrollBehaviorPair::parse(v) {
                style.overscroll_behavior = pair;
            }
        }
        "overscroll-behavior-x" => {
            if let Some(x) = OverscrollBehavior::parse(v) {
                style.overscroll_behavior.x = x;
            }
        }
        _ => {
            if let Some(y) = OverscrollBehavior::parse(v) {
                style.overscroll_behavior.y = y;
            }
        }
    }
}

pub(super) fn apply_multicol_decl(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) {
    use super::border_props::BorderSideStyle;
    use super::writing_bidi::{ColumnFill, ColumnRule, ColumnSpan, MulticolSpec};
    let mc = style
        .multicol
        .get_or_insert_with(|| Box::new(MulticolSpec::default()));
    match property {
        "column-count" => {
            if let Some(c) = MulticolSpec::parse_column_count(v) {
                mc.column_count = c;
            }
        }
        "column-width" => {
            if let Some(w) = MulticolSpec::parse_column_width(v, ctx) {
                mc.column_width = w;
            }
        }
        "columns" => {
            if let Some((w, c)) = MulticolSpec::parse_columns_shorthand(v, ctx) {
                mc.column_width = w;
                mc.column_count = c;
            }
        }
        "column-rule" => {
            if let Some(rule) = ColumnRule::parse(v, style.color, ctx) {
                mc.column_rule = rule;
            }
        }
        "column-rule-width" => {
            if let Some(rule) = ColumnRule::parse(v, style.color, ctx) {
                mc.column_rule.width = rule.width;
            }
        }
        "column-rule-style" => {
            if let Some(s) = BorderSideStyle::parse(v) {
                mc.column_rule.style = s;
            }
        }
        "column-rule-color" => {
            if let Some(c) = parse_color_with_current(v, style.color) {
                mc.column_rule.color = Some(c);
            }
        }
        "column-span" => {
            if let Some(s) = ColumnSpan::parse(v) {
                mc.column_span = s;
            }
        }
        "column-fill" => {
            if let Some(f) = ColumnFill::parse(v) {
                mc.column_fill = f;
            }
        }
        _ => {}
    }
}
