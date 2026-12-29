//! Typed error definitions for `browsr-engine-core`.

use thiserror::Error;

/// Errors returned by the core HTML5/DOM renderer engine.
#[derive(Debug, Error)]
pub enum CoreEngineError {
    /// IPC transport or wire framing error.
    #[error("IPC error: {0}")]
    Ipc(String),
    /// Invalid or unsupported URL supplied for navigation.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },
    /// JSON serialization error for an activation request payload.
    #[error("JSON error: {0}")]
    Json(String),
    /// Target frame identifier does not exist.
    #[error("unknown frame {0}")]
    UnknownFrame(u64),
    /// Action targeted a stale control generation.
    #[error("stale control generation: expected {expected}, got {actual}")]
    StaleControlGeneration {
        /// Live control generation enforced by the renderer.
        expected: u64,
        /// Generation presented by the action request.
        actual: u64,
    },
    /// Requested action cannot be completed for the target DOM node.
    #[error("action rejected: {0}")]
    ActionRejected(String),
    /// Embedded JavaScript execution or runtime limit error.
    #[error("script error: {0}")]
    Script(String),
    /// Image header probing, decoding, or cache limit error.
    #[error("image error: {0}")]
    Image(String),
    /// Software rasterization or paint resource error.
    #[error("paint error: {0}")]
    Paint(String),
}

impl From<browsr_engine_paint::PaintError> for CoreEngineError {
    fn from(err: browsr_engine_paint::PaintError) -> Self {
        match err {
            browsr_engine_paint::PaintError::Image(msg) => Self::Image(msg),
            browsr_engine_paint::PaintError::Paint(msg) => Self::Paint(msg),
            browsr_engine_paint::PaintError::ActionRejected(msg) => Self::ActionRejected(msg),
        }
    }
}

impl From<browsr_engine_paint::PaintError> for crate::js::WebApiError {
    fn from(err: browsr_engine_paint::PaintError) -> Self {
        match err {
            browsr_engine_paint::PaintError::Image(msg) => Self::Paint(msg),
            browsr_engine_paint::PaintError::Paint(msg) => Self::Paint(msg),
            browsr_engine_paint::PaintError::ActionRejected(msg) => Self::ActionRejected(msg),
        }
    }
}

impl From<crate::js::WebApiError> for CoreEngineError {
    fn from(err: crate::js::WebApiError) -> Self {
        match err {
            crate::js::WebApiError::Script(msg) => Self::Script(msg),
            crate::js::WebApiError::ActionRejected(msg) => Self::ActionRejected(msg),
            crate::js::WebApiError::InvalidUrl { url, reason } => Self::InvalidUrl { url, reason },
            crate::js::WebApiError::Json(msg) => Self::Json(msg),
            crate::js::WebApiError::Paint(msg) => Self::Paint(msg),
            crate::js::WebApiError::Ipc(msg) => Self::Ipc(msg),
        }
    }
}
