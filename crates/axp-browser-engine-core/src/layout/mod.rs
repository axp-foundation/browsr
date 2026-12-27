//! Box layout backed by `taffy`, stacking-context hit testing, and RGBA rasterization.

mod block_fast;
#[cfg(test)]
mod box_model_tests;
mod box_tree;
mod float_layout;
mod geometry;
mod inline_cache;
mod inline_flow;
mod inline_line_builder;
mod intrinsic;
mod layout_arena;
mod multicol;
mod table_bridge;
mod table_layout;
mod table_sizing;
mod taffy_bridge;
mod taffy_extract;
mod taffy_measure;
mod taffy_style;
mod taffy_tracks;
mod text_measure;
mod text_wrap_shaped;
mod tree;

pub use box_tree::{
    AvailableSize, BoxId, BoxKind, BoxTree, CachedBoxTree, CachedFragment, ConstraintSpace,
    FloatRect, FloatSide, FloatSpace, FontContext, FormattingContext, Fragment, FragmentCache,
    LayoutBoxNode, PlacedChild, PseudoKind, PseudoStyleMap, SizingMode, StyleDamage,
    build_box_tree, build_box_tree_with_pseudos, compute_style_damage, fragment_to_layout_tree,
    is_relayout_boundary, layout_block_box, layout_block_box_cached, layout_box_tree,
    layout_box_tree_cached, layout_inline_box, mark_box_dirty,
};
pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub use taffy_bridge::{
    LayoutFontResolver, compute_layout, compute_layout_with_fonts, compute_layout_with_images,
    compute_layout_with_resources,
};
pub(crate) use taffy_style::is_collapsed_select;
#[cfg(test)]
pub(crate) use text_measure::measure_text_block_with_axes_identified;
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
