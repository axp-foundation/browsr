//! Unified layout box tree and common formatting-context interfaces.

mod block_fc;
mod build;
mod build_meta;
mod fc;
mod flex_grid_fc;
#[cfg(test)]
mod flex_grid_tests;
mod inline_fc;
mod multicol_fc;
mod positioned_fc;
mod replaced_fc;
mod sizing;
#[cfg(test)]
mod step5_tests;
mod table_fc;
mod table_widths;
#[cfg(test)]
mod tests;
mod tree;

pub use block_fc::{FontContext, layout_block_box, layout_box_tree};
pub use build::{PseudoStyleMap, build_box_tree, build_box_tree_with_pseudos};
pub use fc::{
    AvailableSize, ConstraintSpace, FloatRect, FloatSide, FloatSpace, Fragment, PlacedChild,
    SizingMode, fragment_to_layout_tree,
};
pub use inline_fc::layout_inline_box;
#[cfg(test)]
pub use positioned_fc::{resolve_sticky_offset_y, transformed_visual_bounds};
#[cfg(test)]
pub use replaced_fc::compute_object_fit_rect;
pub use tree::{BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind};
