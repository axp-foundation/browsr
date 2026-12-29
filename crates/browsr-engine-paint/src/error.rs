//! Typed error definitions for `browsr-engine-paint`.

use thiserror::Error;

/// Errors returned by image decoding, Canvas 2D, SVG rasterization, and software painting.
#[derive(Debug, Error)]
pub enum PaintError {
    /// Image header probing, decoding, or cache limit error.
    #[error("image error: {0}")]
    Image(String),
    /// Software rasterization or paint resource error.
    #[error("paint error: {0}")]
    Paint(String),
    /// Requested canvas or paint operation was rejected (for example, tainted origin).
    #[error("action rejected: {0}")]
    ActionRejected(String),
}
