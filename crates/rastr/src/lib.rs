//! Standalone 2D `DisplayList` IR, unified `OutlinePen`, and CPU/PDF rasterization backends.

#[cfg(feature = "cpu")]
mod cpu_backend;
mod display_list;
mod error;
#[cfg(feature = "cpu")]
mod outline;
#[cfg(feature = "pdf")]
mod pdf_backend;

#[cfg(feature = "cpu")]
pub use cpu_backend::VelloCpuBackend;
pub use display_list::{
    Affine2D, BlendMode, Color, CornerRadii, DisplayList, DisplayOp, ExtendMode, FillRule,
    GradientStop, Paint, PositionedGlyph, RasterBackend, Rect, StrokeStyle,
};
pub use error::RastrError;
#[cfg(feature = "cpu")]
pub use outline::OffsetFlipPen;
#[cfg(all(feature = "cpu", feature = "pdf"))]
pub use pdf_backend::PdfBackend;
#[cfg(feature = "pdf")]
pub use pdf_backend::encode_rgb_pdf_page;
