//! Standalone generational slab DOM tree and leaf primitives for `browsr`.

pub mod attachments;
pub mod dom;
pub mod dom_changes;
pub mod dom_index_tracker;
pub mod dom_mutate;
pub mod dom_offsets;
pub mod dom_ops;
pub mod dom_predicates;
pub mod dom_reactions;
pub mod dom_readiness;
pub mod dom_scroll;
pub mod dom_simple_fragment;
pub mod dom_style_dirty;
pub mod dom_top_layer;
pub mod dom_tree_sink;
pub mod dom_user_state;
pub mod field_undo;
pub mod geom;
pub mod hash;

pub use attachments::{
    AttachmentSlot, DomAttachment, NamedMutationHooks, register_forget_animations_hook,
    register_named_mutation_hooks,
};
pub use dom::{
    HTML_CHUNK_BYTES, NO_NODE, NodeKind, NodeSlot, ShadowMode, ShadowRootMeta, SlabDom,
    parse_html_chunked, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use geom::{Rect, Viewport};
