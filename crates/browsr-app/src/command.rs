//! Typed application commands, queries, actor contexts, and execution guards.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Actor originating a [`BrowserCommand`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActorContext {
    /// Local human user operating native chrome, keyboard, pointer, or assistive tech.
    Human,
    /// Automated agent operating an authenticated AXP session.
    Agent {
        /// Identifier of the originating AXP session.
        session_id: u64,
    },
    /// Internal host lifecycle action (startup, recovery, teardown).
    System,
}

impl ActorContext {
    /// Return a human actor context.
    #[must_use]
    pub const fn human() -> Self {
        Self::Human
    }

    /// Return an agent actor context for `session_id`.
    #[must_use]
    pub const fn agent(session_id: u64) -> Self {
        Self::Agent { session_id }
    }
}

/// Execution context and concurrency guards applied uniformly to every command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandContext {
    /// Actor executing the command.
    pub actor: ActorContext,
    /// Optional optimistic concurrency check against the target URI revision.
    pub expected_revision: Option<u64>,
    /// Optional client-supplied idempotency key for safe retries.
    pub idempotency_key: Option<String>,
    /// When `true`, validate preconditions without mutating store, memory, or revision.
    pub dry_run: bool,
    /// Correlation identifier propagated into receipts and domain events.
    pub correlation_id: u64,
}

impl Default for CommandContext {
    fn default() -> Self {
        Self {
            actor: ActorContext::Human,
            expected_revision: None,
            idempotency_key: None,
            dry_run: false,
            correlation_id: 0,
        }
    }
}

impl CommandContext {
    /// Construct a default human execution context.
    #[must_use]
    pub fn human() -> Self {
        Self::default()
    }

    /// Construct an agent execution context for `session_id`.
    #[must_use]
    pub fn agent(session_id: u64) -> Self {
        Self {
            actor: ActorContext::Agent { session_id },
            ..Self::default()
        }
    }
}

/// Form resubmission payload carried by [`BrowserCommand::HistoryNav`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormResendPayload {
    /// Target URL of the resubmitted form.
    pub url: String,
    /// Serialized request body bytes encoded as UTF-8.
    pub body: String,
    /// Content-Type header value for the resubmission.
    pub content_type: String,
}

/// Bookmark mutation sub-command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BookmarkCommand {
    /// Add or update a bookmark entry.
    Add {
        /// Bookmark URL.
        url: String,
        /// Optional human-readable title.
        title: Option<String>,
        /// Optional folder identifier or name.
        folder: Option<String>,
    },
    /// Remove a bookmark by identifier or matching URL.
    Remove {
        /// Bookmark identifier or URL.
        id_or_url: String,
    },
}

/// Download mutation sub-command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadCommand {
    /// Pause an active download.
    Pause {
        /// Download identifier.
        id: u64,
    },
    /// Resume a paused download.
    Resume {
        /// Download identifier.
        id: u64,
    },
    /// Cancel an active or pending download.
    Cancel {
        /// Download identifier.
        id: u64,
    },
    /// Retry a failed or cancelled download.
    Retry {
        /// Download identifier.
        id: u64,
    },
    /// Clear finished download records.
    ClearFinished,
}

/// Scope of a [`BrowserCommand::HistoryClear`] mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryClearScope {
    /// Remove all persisted browsing history entries.
    All,
}

/// Site permission mutation sub-command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionCommand {
    /// Clear all persisted site permission decisions for the active profile.
    ClearAll,
    /// Revoke a specific site permission entry.
    Revoke {
        /// Top-level site key.
        top_site: String,
        /// Requesting origin.
        origin: String,
        /// Permission kind name.
        kind: String,
    },
}

/// Agent control arbitration action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentControlAction {
    /// Pause agent control and transfer ownership to the human user.
    Takeover,
    /// Release human control and resume agent control.
    Resume,
    /// Detach the active agent session from the tab.
    Disconnect,
}

/// Authoritative application command shared by GUI, AXP, and CLI adapters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BrowserCommand {
    /// Validate, persist, and apply a single browser setting key.
    SetSetting {
        /// Canonical setting key.
        key: String,
        /// JSON value for the setting.
        value: Value,
    },
    /// Reset all settings to defaults, clearing persisted overrides.
    ResetSettings,
    /// Apply a signed milli-scale zoom delta to `tab_id`.
    SetTabZoom {
        /// Target tab identifier.
        tab_id: u64,
        /// Signed zoom delta in milli-scale units.
        delta_milli: i32,
    },
    /// Reset `tab_id` zoom back to default (`1000` milli-scale).
    ResetTabZoom {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Create a new tab in `window_id`.
    CreateTab {
        /// Target window identifier.
        window_id: u64,
        /// Optional initial URL.
        url: Option<String>,
        /// Whether to open the tab without stealing focus.
        background: bool,
    },
    /// Close `tab_id`.
    CloseTab {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Activate `tab_id` inside `window_id`.
    ActivateTab {
        /// Target window identifier.
        window_id: u64,
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Set or toggle audio mute on `tab_id`.
    SetTabMuted {
        /// Target tab identifier.
        tab_id: u64,
        /// Explicit mute state, or `None` to toggle.
        muted: Option<bool>,
    },
    /// Navigate `tab_id` to `url`.
    Navigate {
        /// Target tab identifier.
        tab_id: u64,
        /// Target URL string.
        url: String,
    },
    /// Step backward/forward/reload in `tab_id` history.
    HistoryNav {
        /// Target tab identifier.
        tab_id: u64,
        /// Signed history delta (`-1` back, `0` reload, `+1` forward).
        delta: i32,
        /// Optional form resubmission payload.
        resend: Option<FormResendPayload>,
    },
    /// Switch active workspace and optionally activate `tab_id`.
    SwitchWorkspace {
        /// Target workspace identifier.
        workspace_id: String,
        /// Optional tab to focus after switching.
        tab_id: Option<u64>,
    },
    /// Toggle split-pane mode on `window_id`.
    ToggleSplitPane {
        /// Target window identifier.
        window_id: u64,
    },
    /// Update the root split-pane divider ratio on `window_id`.
    SetSplitRatio {
        /// Target window identifier.
        window_id: u64,
        /// Divider ratio in milli-units (`100..=900`).
        ratio_milli: u16,
    },
    /// Execute a bookmark mutation.
    BookmarkMutate(BookmarkCommand),
    /// Execute a download mutation.
    DownloadMutate(DownloadCommand),
    /// Clear browsing history for the given scope.
    HistoryClear {
        /// Clear scope.
        scope: HistoryClearScope,
    },
    /// Execute a site permission mutation.
    PermissionMutate(PermissionCommand),
    /// Enable or disable an installed extension.
    ExtensionSetEnabled {
        /// Extension identifier.
        id: String,
        /// Desired enabled state.
        enabled: bool,
    },
    /// Change agent control ownership on `tab_id`.
    AgentControl {
        /// Target tab identifier.
        tab_id: u64,
        /// Arbitration action.
        action: AgentControlAction,
    },
    /// Open or close DevTools for `window_id`.
    SetDevToolsOpen {
        /// Target window identifier.
        window_id: u64,
        /// Desired DevTools open state.
        open: bool,
    },
}

impl BrowserCommand {
    /// Return a stable static operation name for receipts and audit logs.
    #[must_use]
    pub const fn command_name(&self) -> &'static str {
        match self {
            Self::SetSetting { .. } => "settings.set",
            Self::ResetSettings => "settings.reset",
            Self::SetTabZoom { .. } => "ui.set_zoom",
            Self::ResetTabZoom { .. } => "ui.reset_zoom",
            Self::CreateTab { .. } => "tabs.create",
            Self::CloseTab { .. } => "tabs.close",
            Self::ActivateTab { .. } => "tabs.activate",
            Self::SetTabMuted { .. } => "tabs.set_muted",
            Self::Navigate { .. } => "nav.navigate",
            Self::HistoryNav { .. } => "nav.history",
            Self::SwitchWorkspace { .. } => "workspaces.switch",
            Self::ToggleSplitPane { .. } => "ui.toggle_split_pane",
            Self::SetSplitRatio { .. } => "ui.set_split_ratio",
            Self::BookmarkMutate(_) => "bookmarks.mutate",
            Self::DownloadMutate(_) => "downloads.mutate",
            Self::HistoryClear { .. } => "history.clear",
            Self::PermissionMutate(_) => "permissions.mutate",
            Self::ExtensionSetEnabled { .. } => "extensions.set_enabled",
            Self::AgentControl { .. } => "agent.control",
            Self::SetDevToolsOpen { .. } => "devtools.set_open",
        }
    }
}

/// Side-effect-free application queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserQuery {
    /// Read the authoritative settings snapshot.
    GetSettings,
    /// Read the authoritative state snapshot JSON for a `state://` URI.
    ReadStateSnapshot {
        /// Canonical `state://` URI.
        uri: String,
    },
    /// Read current milli-scale zoom level for `tab_id`.
    GetTabZoom {
        /// Target tab identifier.
        tab_id: u64,
    },
    /// Read a typed zero-raster engine inspection stage snapshot.
    Inspect(browsr_proto::InspectRequest),
}

/// Typed response returned by [`crate::AppDispatcher::query`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum QueryResponse {
    /// Serialized JSON snapshot payload and authoritative revision.
    JsonSnapshot {
        /// Canonical `state://` URI.
        uri: String,
        /// Authoritative revision of the snapshot.
        revision: u64,
        /// Bounded JSON payload string.
        payload: Value,
    },
    /// Effective milli-scale zoom level for a tab.
    TabZoom {
        /// Target tab identifier.
        tab_id: u64,
        /// Effective zoom in milli-scale units (`1000` = 100%).
        zoom_milli: u32,
    },
    /// Typed zero-raster engine inspection stage response.
    Inspect(Box<browsr_proto::InspectResponse>),
}
