//! Margin side parsing helper.

use super::units::{LengthContext, parse_px_length};

/// Parse one margin side into its pixel length and `auto` flag.
pub(super) fn parse_margin_side(value: &str, ctx: &LengthContext) -> Option<(f32, bool)> {
    if value.trim() == "auto" {
        Some((0.0, true))
    } else {
        parse_px_length(value, ctx).map(|px| (px, false))
    }
}
