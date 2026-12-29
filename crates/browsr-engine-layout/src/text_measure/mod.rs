//! `skrifa`-backed text measurement, wrapping, Chrome line-height rounding, and feature shaping.

mod core;
mod props;

pub(crate) use core::measure_line_width_identified;
pub use core::{
    line_height_px, measure_line_width, measure_text_block,
    measure_text_block_with_axes_identified, normalize_whitespace, render_wrapped_line,
    wrap_text_lines, wrap_text_lines_with_mode,
};
pub use props::{
    TextLayoutProps, line_height_normal_rounded_px, measure_line_width_with_props,
    resolve_line_height_px, wrap_normalized_lines_with_props,
};
#[allow(unused_imports)]
pub(crate) use props::{
    measure_text_block_with_props, measure_vertical_text_block_with_props, normalize_whitespace_cow,
};
