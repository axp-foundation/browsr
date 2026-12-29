//! Unified layout box tree, formatting contexts, hit testing, selection, `innerText`, and SVG geometry.

pub use browsr_engine_dom::{attachments, dom, dom_predicates, geom, hash};
pub use browsr_engine_style as css;
pub use shapr::{
    font_face, font_weight, fonts, line_break, opentype_cache, opentype_font_meta, opentype_shaper,
    shaping_metrics, text_shaping,
};

#[cfg(test)]
mod box_model_tests;
mod box_tree;
mod cis_cache;
mod entry;
mod field_text;
mod geometry;
mod hooks;
mod image_dims;
pub mod inner_text;
mod intrinsic;
mod layout_arena;
mod multicol;
mod multicol_fragment;
mod reveal;
mod scroll_bars;
pub mod selection;
pub mod svg_geom;
mod taffy_style;
mod taffy_tracks;
mod text_measure;
mod text_wrap_shaped;
mod tree;

pub use crate::geom::{Rect, Viewport};
pub use box_tree::is_not_rendered;
pub use box_tree::resolve_transform_translation;
pub use box_tree::{
    AvailableSize, BoxId, BoxKind, BoxTree, CachedBoxTree, CachedFragment, ConstraintSpace,
    FloatRect, FloatSide, FloatSpace, FontContext, FormattingContext, Fragment, FragmentBoxGeom,
    FragmentCache, LayoutBoxNode, PlacedChild, PseudoKind, PseudoStyleMap, SizingMode, StyleDamage,
    build_box_tree, build_box_tree_with_pseudos, compute_style_damage, fragment_to_layout_tree,
    is_relayout_boundary, layout_block_box, layout_block_box_cached, layout_box_tree,
    layout_box_tree_cached, layout_inline_box, mark_box_dirty, query_fragment_geometry,
};
pub use cis_cache::{
    css_has_cis_auto_declaration, dom_has_cis_declaration, flush_cis_for_rendering,
    has_cis_entries, prepare_cis_styles, record_cis_from_layout,
};
pub use entry::{
    LayoutFontResolver, compute_layout, compute_layout_with_fonts, compute_layout_with_images,
    compute_layout_with_resources,
};
pub use field_text::{FieldFont, has_wrap_off};
pub use geometry::{ClientMetrics, OffsetMetrics, ScrollMetrics};
pub use hooks::{
    ImageDimensionProbeHook, SystemFallbackHook, register_image_dimension_probe_hook,
    register_system_fallback_hook, resolve_system_fallback,
};
pub use image_dims::ImageDimensions;
pub use multicol_fragment::fragment_inline_rects_in_multicol;
pub use reveal::Align;
pub use scroll_bars::{ScrollBar, Scrolled};
pub use taffy_style::is_collapsed_select;
pub use text_measure::{
    TextLayoutProps, line_height_normal_rounded_px, line_height_px, measure_line_width,
    measure_line_width_with_props, measure_text_block, measure_text_block_with_axes_identified,
    normalize_whitespace, render_wrapped_line, resolve_line_height_px,
    wrap_normalized_lines_with_props, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use tree::ScrollArea;
pub use tree::{BoxPaintEffects, HitLayer, HitTestOutcome, InlineRun, LayoutBox, LayoutTree};

// Re-export module root alias for internal `crate::layout::*` paths.
pub use self as layout;
