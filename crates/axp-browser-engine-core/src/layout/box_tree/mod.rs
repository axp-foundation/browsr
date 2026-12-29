//! Unified layout box tree and common formatting-context interfaces.

mod attr_boxes;
mod block_fc;
mod block_fc_flow;
mod build;
mod build_meta;
mod build_pseudo;
mod cache;
#[cfg(test)]
mod cache_tests;
mod damage;
mod fc;
mod fc_emit;
mod flex_baseline;
mod flex_grid_fc;
#[cfg(test)]
mod flex_grid_tests;
mod float_place;
mod fragment_geom;
mod grid_abspos;
mod grid_baseline;
mod inline_boxes;
mod inline_fc;
mod inline_metrics;
mod inline_text;
mod inline_vertical;
mod intrinsic_sizing;
mod intrinsic_sizing_inline;
#[cfg(test)]
mod intrinsic_sizing_tests;
#[cfg(test)]
mod layout_basics_tests;
mod margin_collapse;
mod memo;
mod multicol_config;
mod multicol_fc;
mod positioned_fc;
mod replaced_fc;
mod replaced_fc_helpers;
mod scroll_area;
#[cfg(test)]
mod site_box_tests;
mod sizing;
mod splice;
mod splice_apply;
mod stacking;
#[cfg(test)]
mod step5_tests;
mod sticky;
mod svg_shapes;
mod table_fc;
mod table_heights;
mod table_widths;
#[cfg(test)]
mod tests;
mod transform_shift;
mod tree;

pub use block_fc::{
    FontContext, layout_block_box, layout_block_box_cached, layout_box_tree,
    layout_box_tree_with_fonts,
};
pub use build::{PseudoStyleMap, build_box_tree, build_box_tree_with_pseudos};
pub(crate) use build::{build_box_tree_with_resources, is_not_rendered};
pub use cache::{
    CachedBoxTree, CachedFragment, FragmentCache, is_relayout_boundary, layout_box_tree_cached,
    mark_box_dirty,
};
pub use damage::{StyleDamage, compute_style_damage};
pub use fc::{
    AvailableSize, ConstraintSpace, FloatRect, FloatSide, FloatSpace, Fragment, PlacedChild,
    SizingMode, fragment_to_layout_tree,
};
pub use fragment_geom::{FragmentBoxGeom, query_fragment_geometry};
pub use inline_fc::layout_inline_box;
pub(in crate::layout) use positioned_fc::OutOfFlowEntry;
#[cfg(test)]
pub use positioned_fc::resolve_sticky_offset_y;
#[cfg(test)]
pub use replaced_fc::compute_object_fit_rect;
pub(crate) use transform_shift::resolve_transform_translation;
#[cfg(test)]
pub use transform_shift::transformed_visual_bounds;
pub use tree::{BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind};
