//! Typed error enum returned by [`crate::AppDispatcher`] and [`crate::PersistencePort`].

use thiserror::Error;

/// Unified application-layer error returned across GUI, AXP, and CLI adapters.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AppError {
    /// Input parameters failed schema or domain validation before state mutation.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Optimistic concurrency check failed on `uri`.
    #[error("revision conflict on {uri}: expected {expected}, actual {actual}")]
    RevisionConflict {
        /// Canonical `state://` URI that conflicted.
        uri: &'static str,
        /// Revision expected by the caller.
        expected: u64,
        /// Authoritative revision held by the host.
        actual: u64,
    },
    /// An agent command was refused because a human holds control of `tab_id`.
    #[error("human control active on tab {tab_id} (generation {generation})")]
    HumanControlActive {
        /// Target tab identifier.
        tab_id: u64,
        /// Active control-arbiter generation fence.
        generation: u64,
    },
    /// Referenced resource (`tab`, `bookmark`, `extension`, `workspace`) does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Durable persistence commit failed; live state was left unchanged.
    #[error("storage error: {0}")]
    Storage(String),
    /// Operation was cancelled by a superseding command or tab close.
    #[error("cancelled: {0}")]
    Cancelled(String),
    /// Underlying engine or transport error.
    #[error("engine error: {0}")]
    Engine(String),
}
