//! Execution receipts and typed domain events emitted after authoritative commits.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::ActorContext;

/// Typed delta event emitted strictly after durable commit succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DomainEvent {
    /// Canonical `state://` URI snapshot advanced to `revision`.
    StateChanged {
        /// Canonical `state://` URI.
        uri: &'static str,
        /// New monotonic host revision.
        revision: u64,
        /// Bounded JSON snapshot string.
        snapshot_json: String,
    },
    /// Effective zoom level changed for `tab_id`.
    TabZoomChanged {
        /// Target tab identifier.
        tab_id: u64,
        /// New zoom in milli-scale units (`1000` = 100%).
        zoom_milli: u32,
    },
    /// Single browser setting key updated authoritatively.
    SettingsUpdated {
        /// Canonical setting key.
        key: String,
        /// Committed JSON value.
        value: Value,
    },
    /// Tab closed and optional replacement active tab selected.
    TabClosed {
        /// Closed tab identifier.
        tab_id: u64,
        /// Replacement active tab identifier, if any.
        next_active_tab_id: Option<u64>,
    },
    /// Control-arbiter generation fence advanced on `tab_id`.
    ControlOwnerChanged {
        /// Target tab identifier.
        tab_id: u64,
        /// New monotonic control generation.
        generation: u64,
    },
}

/// Authoritative receipt returned by [`crate::AppDispatcher::execute`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReceipt {
    /// Stable operation name (from [`crate::BrowserCommand::command_name`]).
    pub command_name: &'static str,
    /// Actor that executed the command.
    pub actor: ActorContext,
    /// Authoritative revision observed prior to execution.
    pub previous_revision: u64,
    /// Authoritative revision after execution (equals `previous_revision` on `dry_run`).
    pub new_revision: u64,
    /// Canonical `state://` URIs modified by this command.
    pub changed_uris: Vec<&'static str>,
    /// Ordered domain events produced by the commit.
    pub events: Vec<DomainEvent>,
    /// Whether this receipt reflects a non-mutating `dry_run` preview.
    pub dry_run: bool,
}
