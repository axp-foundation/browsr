//! Unified layout box tree and common formatting-context interfaces.

mod block_fc;
mod build;
mod fc;
mod flex_grid_fc;
#[cfg(test)]
mod flex_grid_tests;
mod inline_fc;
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
pub use tree::{BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind};
