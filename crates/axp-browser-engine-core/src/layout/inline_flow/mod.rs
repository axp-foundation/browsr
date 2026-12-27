//! Inline formatting context (IFC) for text, replaced elements, form controls, and inline-blocks.

mod builder;
mod flow;
mod metrics;

pub(in crate::layout) use builder::{layout_inline_group, layout_inline_group_with_floats};
pub(in crate::layout) use flow::{
    FlatText as FlatTextPiece, can_host_inline_flow, commit_inline_group_boxes,
    measure_inline_group_node_with_resources,
};
