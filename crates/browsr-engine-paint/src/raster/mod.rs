//! Software RGBA8 paint backend powered by `vello_cpu` with `skrifa` glyph outlines.

mod backend;
mod border_paint;
mod control_paint;
mod embedded_frame;
mod field_layout;
mod filtered_box;
mod glyphs;
mod image_filters;
mod image_paint;
mod inline_paint;
mod mask_paint;
mod projection;
mod scaled;
mod scroll_bar_paint;
mod selection_paint;
mod text_paint;
mod transform_paint;

pub use backend::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_layout_rgba,
    render_rgba_with_resources,
};
pub use embedded_frame::{EmbeddedContent, EmbeddedFrame, EmbeddedFrames};
pub(crate) use field_layout::is_text_field_slot;
pub use field_layout::{
    FieldBox, LineMove, field_caret_view, field_offset_by_line, field_offset_from_point,
};
pub use projection::is_on_screen;
pub use scaled::render_rgba_with_resources_scaled;
pub use scaled::render_rgba_with_text_font_resolver_inner;
pub use scroll_bar_paint::ShownScrollBars;
pub use scroll_bar_paint::paint_page_bars;
