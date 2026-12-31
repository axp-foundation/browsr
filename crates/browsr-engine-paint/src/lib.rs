//! Software rasterization, SVG display-list/CPU raster, Canvas 2D, and image decoding.

pub use browsr_engine_dom::{attachments, dom, dom_predicates, geom, hash};
pub use browsr_engine_layout as layout;
pub use browsr_engine_layout::{inner_text, selection};
pub use browsr_engine_style as css;
pub use shapr::{
    font_decode, font_face, font_fallback, font_weight, fonts, line_break, opentype_cache,
    opentype_font_meta, opentype_shaper, shaping_metrics, text_shaping,
};

pub mod canvas2d;
mod display_list_emit;
mod display_plan;
mod error;
pub mod images;
pub mod raster;
pub mod svg;

pub use display_list_emit::{
    build_rastr_display_list, build_rastr_display_list_into, render_display_list_rgba,
};
pub use display_plan::{
    DisplayPlan, PlannedLayer, PlannedPaintOp, build_display_plan, raster_alloc_count,
};
pub use error::PaintError;
pub use rastr;
