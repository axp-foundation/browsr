//! ECMAScript host bindings, Web APIs, DOM/CSSOM bridges, and storage engines for `browsr`.

pub use browsr_engine_dom::{
    SlabDom, attachments, dom, dom_changes, dom_offsets, dom_ops, dom_predicates, dom_reactions,
    dom_readiness, dom_top_layer, field_undo, hash, parse_html_chunked,
};
pub use browsr_engine_style as css;
pub use shapr::{
    font_decode, font_face, font_fallback, fonts, line_break, opentype_cache, opentype_gpos,
    opentype_gsub, opentype_shaper, shaping_metrics, text_bidi, text_shaping,
};

/// JavaScript runtime, DOM/CSSOM bindings, Web APIs, and pure bridge traits.
pub mod js;

pub use js::*;
