//! Software RGBA8 paint backend powered by `vello_cpu` with `skrifa` glyph outlines.

mod backend;
mod border_paint;
mod control_paint;
mod glyphs;
mod image_filters;
mod image_paint;
mod inline_paint;
mod scaled;
mod text_paint;
mod transform_paint;

#[cfg(test)]
pub(crate) use backend::render_rgba_with_text_font_resolver;
pub use backend::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_rgba_with_resources,
};
pub(crate) use backend::{is_on_screen, render_boxes_rgba};
pub use scaled::render_rgba_with_resources_scaled;
pub(crate) use scaled::render_rgba_with_text_font_resolver_inner;
