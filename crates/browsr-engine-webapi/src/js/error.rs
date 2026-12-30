//! Typed error definitions for the WebAPI / JavaScript runtime layer.

use thiserror::Error;

/// Errors returned by WebAPI bindings, ECMAScript execution, and realm scheduling.
#[derive(Debug, Error)]
pub enum WebApiError {
    /// Embedded JavaScript execution or runtime limit error.
    #[error("script error: {0}")]
    Script(String),
    /// Requested action cannot be completed for the target DOM node.
    #[error("action rejected: {0}")]
    ActionRejected(String),
    /// Invalid or unsupported URL supplied for navigation or fetch.
    #[error("invalid URL `{url}`: {reason}")]
    InvalidUrl {
        /// Original URL string.
        url: String,
        /// Reason the URL was rejected.
        reason: String,
    },
    /// JSON serialization or deserialization error.
    #[error("JSON error: {0}")]
    Json(String),
    /// Software rasterization or canvas resource error.
    #[error("paint error: {0}")]
    Paint(String),
    /// IPC transport or wire framing error.
    #[error("IPC error: {0}")]
    Ipc(String),
}
