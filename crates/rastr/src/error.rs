//! Typed errors returned by `rastr` display-list backends and encoders.

use thiserror::Error;

/// Errors produced by `rastr` rasterization backends and PDF encoding.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RastrError {
    /// Target buffer dimensions are zero or exceed backend limits.
    #[error("invalid raster target dimensions: {width}x{height}")]
    InvalidDimensions {
        /// Requested width in pixels.
        width: u32,
        /// Requested height in pixels.
        height: u32,
    },
    /// Pixel buffer byte length overflows or does not match `width * height * 4`.
    #[error("RGBA buffer size mismatch: expected {expected} bytes, got {actual}")]
    BufferSizeMismatch {
        /// Expected byte length.
        expected: usize,
        /// Actual byte length supplied.
        actual: usize,
    },
    /// Arithmetic overflow while computing buffer byte length.
    #[error("buffer byte size overflow")]
    SizeOverflow,
    /// Compression or encoding error from the PDF backend.
    #[error("PDF encode error: {0}")]
    PdfEncode(String),
}
