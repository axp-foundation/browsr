//! Multi-column config and CSS break-property helpers.

use crate::css::{ColumnFill, ComputedStyle};
use crate::layout::multicol::MulticolConfig;

fn rare_kw_matches(style: &ComputedStyle, prop: &str, kws: &[&str]) -> bool {
    let Some(val) = style.rare.as_deref().and_then(|r| r.get(prop)) else {
        return false;
    };
    let kw = val.trim();
    kws.iter().any(|k| kw.eq_ignore_ascii_case(k))
}

pub(super) fn has_forced_break(style: &ComputedStyle, prop: &str, legacy_prop: &str) -> bool {
    let main = ["column", "page", "left", "right", "recto", "verso"];
    rare_kw_matches(style, prop, &main)
        || rare_kw_matches(style, legacy_prop, &["always", "left", "right"])
}

pub(super) fn has_break_inside_avoid(style: &ComputedStyle) -> bool {
    rare_kw_matches(
        style,
        "break-inside",
        &["avoid", "avoid-column", "avoid-page"],
    ) || rare_kw_matches(style, "page-break-inside", &["avoid"])
}

pub(super) fn build_multicol_config(
    style: &ComputedStyle,
    explicit_h: Option<f32>,
) -> MulticolConfig {
    let default_gap = if style.font_size.is_finite() && style.font_size > 0.0 {
        style.font_size
    } else {
        16.0
    };
    let column_gap = if !style.column_gap_is_normal {
        style.column_gap
    } else {
        let mc_gap = style.multicol.as_deref().and_then(|s| s.column_gap);
        mc_gap.unwrap_or(default_gap)
    };
    match style.multicol.as_deref() {
        Some(s) => MulticolConfig {
            column_count: s.column_count,
            column_width: s.column_width,
            column_gap,
            rule_width: s.column_rule.used_width(),
            rule_visible: s.column_rule.style.is_visible(),
            balance: s.column_fill == ColumnFill::Balance,
            max_height: explicit_h,
        },
        None => MulticolConfig {
            column_gap,
            max_height: explicit_h,
            ..MulticolConfig::default()
        },
    }
}
