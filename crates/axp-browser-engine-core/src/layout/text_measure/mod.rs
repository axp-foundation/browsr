//! `skrifa`-backed text measurement, wrapping, Chrome line-height rounding, and feature shaping.

mod core;
mod props;

#[cfg(test)]
pub(crate) use core::measure_text_block_with_axes_identified;
pub(crate) use core::{
    line_height_px, measure_line_width, measure_line_width_identified, normalize_whitespace,
};
pub use core::{
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub(crate) use props::{
    TextLayoutProps, line_height_normal_rounded_px, measure_line_width_with_props,
    measure_text_block_with_props, resolve_line_height_px, wrap_normalized_lines_with_props,
};
