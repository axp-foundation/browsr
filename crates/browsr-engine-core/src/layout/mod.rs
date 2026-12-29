//! Unified layout box tree, formatting contexts, hit testing, and RGBA rasterization.

#[cfg(test)]
mod box_model_tests;
mod box_tree;
mod cis_cache;
mod entry;
mod field_text;
mod geometry;
mod intrinsic;
mod layout_arena;
mod multicol;
mod multicol_fragment;
mod reveal;
mod scroll_bars;
mod taffy_style;
mod taffy_tracks;
mod text_measure;
mod text_wrap_shaped;
mod tree;

pub use crate::geom::{Rect, Viewport};
pub(crate) use box_tree::is_not_rendered;
pub(crate) use box_tree::resolve_transform_translation;
pub use box_tree::{
    AvailableSize, BoxId, BoxKind, BoxTree, CachedBoxTree, CachedFragment, ConstraintSpace,
    FloatRect, FloatSide, FloatSpace, FontContext, FormattingContext, Fragment, FragmentBoxGeom,
    FragmentCache, LayoutBoxNode, PlacedChild, PseudoKind, PseudoStyleMap, SizingMode, StyleDamage,
    build_box_tree, build_box_tree_with_pseudos, compute_style_damage, fragment_to_layout_tree,
    is_relayout_boundary, layout_block_box, layout_block_box_cached, layout_box_tree,
    layout_box_tree_cached, layout_inline_box, mark_box_dirty, query_fragment_geometry,
};
pub(crate) use cis_cache::{
    css_has_cis_auto_declaration, dom_has_cis_declaration, flush_cis_for_rendering,
    has_cis_entries, prepare_cis_styles, record_cis_from_layout,
};
pub use entry::{
    LayoutFontResolver, compute_layout, compute_layout_with_fonts, compute_layout_with_images,
    compute_layout_with_resources,
};
pub(crate) use field_text::{FieldFont, has_wrap_off};
pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub(crate) use multicol_fragment::fragment_inline_rects_in_multicol;
pub(crate) use reveal::Align;
pub(crate) use scroll_bars::{ScrollBar, Scrolled};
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
pub(crate) use tree::ScrollArea;
pub use tree::{BoxPaintEffects, HitLayer, HitTestOutcome, InlineRun, LayoutBox, LayoutTree};
