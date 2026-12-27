//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
#[cfg(test)]
mod box_model_tests;
mod cis_cache;
mod float_layout;
mod geometry;
mod inline_flow;
mod intrinsic;
mod layout_arena;
mod multicol;
mod multicol_fragment;
mod sticky;
mod table_bridge;
mod table_helpers;
mod table_layout;
mod table_sizing;
mod taffy_block_align;
mod taffy_bridge;
mod taffy_extract;
mod taffy_grid_align;
mod taffy_grid_baseline;
mod taffy_grid_post;
mod taffy_measure;
mod taffy_style;
mod taffy_tracks;
mod text_measure;
mod text_wrap_shaped;
mod tree;

pub(crate) use cis_cache::flush_cis_for_rendering;
pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub(crate) use multicol_fragment::fragment_inline_rects_in_multicol;
pub use taffy_bridge::{
    LayoutFontResolver, compute_layout, compute_layout_with_fonts, compute_layout_with_images,
    compute_layout_with_resources,
};
pub(crate) use taffy_style::is_collapsed_select;
pub(crate) use text_measure::{
    TextLayoutProps, line_height_normal_rounded_px, line_height_px, measure_line_width,
    measure_line_width_with_props, normalize_whitespace, resolve_line_height_px,
    wrap_normalized_lines_with_props,
};
pub use text_measure::{
    measure_text_block, render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use tree::{
    BoxPaintEffects, HitLayer, HitTestOutcome, InlineRun, LayoutBox, LayoutTree, Rect, Viewport,
};
