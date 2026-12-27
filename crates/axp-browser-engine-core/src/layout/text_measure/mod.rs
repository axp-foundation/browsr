//! `skrifa`-backed text measurement, wrapping, Chrome line-height rounding, and feature shaping.

mod core;
mod props;

pub(crate) use core::{ceil_inline_px, line_height_px, measure_line_width, normalize_whitespace};
pub use core::{
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub(crate) use props::{
    TextLayoutProps, line_height_normal_rounded_px, measure_line_width_with_props,
    measure_text_block_with_props, measure_vertical_text_block_with_props, resolve_line_height_px,
    wrap_normalized_lines_with_props,
};
