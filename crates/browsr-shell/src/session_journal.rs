//! In-memory session snapshot projection for `ShellState`.
//!
//! Durable session persistence is owned solely by `browsr-host` (via `browsr-store`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::ShellError;
use crate::model::{ShellState, TabItem, Workspace};

const JOURNAL_SCHEMA_VERSION: u32 = 1;
const MAX_SCROLL_OFFSET: f32 = 1_000_000.0;

/// Persisted tab entry inside a [`JournalWorkspace`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalTab {
    /// Host-assigned tab identifier at snapshot time.
    #[serde(default)]
    pub tab_id: u64,
    /// Tab title at snapshot time.
    pub title: String,
    /// Tab URL at snapshot time.
    pub url: String,
    /// Whether the tab was pinned.
    pub is_pinned: bool,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
}

/// Persisted workspace entry inside a [`JournalSnapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalWorkspace {
    /// Workspace identifier.
    pub id: String,
    /// Workspace display name.
    pub name: String,
    /// Tabs in workspace order.
    pub tabs: Vec<JournalTab>,
    /// Index of the active tab inside `tabs`.
    pub active_tab_index: Option<usize>,
}

/// Versioned snapshot of open workspaces, tabs, and scroll offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalSnapshot {
    /// Schema version (must match `1`).
    pub version: u32,
    /// Active profile identifier.
    pub active_profile_id: String,
    /// Active workspace identifier.
    pub active_workspace_id: String,
    /// Saved workspaces in order.
    pub workspaces: Vec<JournalWorkspace>,
}

/// In-memory session journal projection handle (durable writes belong to `browsr-host`).
#[derive(Debug, Clone)]
pub struct SessionJournal {
    path: PathBuf,
}

impl SessionJournal {
    /// Create a journal bound to `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Return the underlying journal file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Capture a [`JournalSnapshot`] from the active profile in `state`.
    #[must_use]
    pub fn snapshot_from_state(state: &ShellState) -> JournalSnapshot {
        let mut workspaces = Vec::new();
        let mut active_workspace_id = String::new();
        if let Some(profile) = state.active_profile() {
            active_workspace_id = profile.active_workspace_id.clone();
            for ws in &profile.workspaces {
                let active_tab_index = ws
                    .active_tab_id
                    .and_then(|active_id| ws.tabs.iter().position(|t| t.tab_id == active_id));
                let tabs = ws
                    .tabs
                    .iter()
                    .map(|t| {
                        let (scroll_x, scroll_y) = state
                            .scroll_offsets
                            .get(&t.tab_id)
                            .copied()
                            .unwrap_or((0.0, 0.0));
                        JournalTab {
                            tab_id: t.tab_id,
                            title: t.title.clone(),
                            url: t.url.clone(),
                            is_pinned: t.is_pinned,
                            scroll_x,
                            scroll_y,
                        }
                    })
                    .collect();
                workspaces.push(JournalWorkspace {
                    id: ws.id.clone(),
                    name: ws.name.clone(),
                    tabs,
                    active_tab_index,
                });
            }
        }
        JournalSnapshot {
            version: JOURNAL_SCHEMA_VERSION,
            active_profile_id: state.active_profile_id.clone(),
            active_workspace_id,
            workspaces,
        }
    }

    /// Rejected because durable session persistence is owned solely by `browsr-host`.
    pub fn save_snapshot(&self, _snapshot: &JournalSnapshot) -> Result<(), ShellError> {
        Err(ShellError::InvalidState(
            "session journal disk writes are disabled; browsr-host owns durable session state"
                .to_owned(),
        ))
    }

    /// Rejected because durable session persistence is owned solely by `browsr-host`.
    pub fn save_state(&self, state: &ShellState) -> Result<(), ShellError> {
        let snapshot = Self::snapshot_from_state(state);
        self.save_snapshot(&snapshot)
    }

    /// Always returns `None` because durable session reads/writes belong to `browsr-host`.
    #[must_use]
    pub fn load_resilient(&self) -> Option<JournalSnapshot> {
        None
    }

    /// Restore `snapshot` into `state`, replacing the active profile's workspaces
    /// and scroll offsets while preserving valid non-empty invariants.
    pub fn restore_into_state(snapshot: &JournalSnapshot, state: &mut ShellState) {
        if snapshot.version != JOURNAL_SCHEMA_VERSION || snapshot.workspaces.is_empty() {
            return;
        }
        let mut restored_workspaces = Vec::with_capacity(snapshot.workspaces.len());
        state.scroll_offsets.clear();

        for jws in &snapshot.workspaces {
            let mut tabs = Vec::with_capacity(jws.tabs.len());
            for jtab in &jws.tabs {
                let tab_id = jtab.tab_id;
                let tls_secure = jtab.url.starts_with("https://");
                tabs.push(TabItem {
                    tab_id,
                    title: jtab.title.clone(),
                    url: jtab.url.clone(),
                    is_pinned: jtab.is_pinned,
                    tls_secure,
                    agent_active: false,
                    can_go_back: false,
                    can_go_forward: false,
                    load_error: None,
                });
                let sx = if jtab.scroll_x.is_finite() {
                    jtab.scroll_x.clamp(0.0, MAX_SCROLL_OFFSET)
                } else {
                    0.0
                };
                let sy = if jtab.scroll_y.is_finite() {
                    jtab.scroll_y.clamp(0.0, MAX_SCROLL_OFFSET)
                } else {
                    0.0
                };
                if sx > 0.0 || sy > 0.0 {
                    state.scroll_offsets.insert(tab_id, (sx, sy));
                }
            }
            let active_tab_id = jws
                .active_tab_index
                .and_then(|idx| tabs.get(idx))
                .or_else(|| tabs.first())
                .map(|t| t.tab_id);
            restored_workspaces.push(Workspace {
                id: jws.id.clone(),
                name: jws.name.clone(),
                tabs,
                active_tab_id,
                split_layout: None,
            });
        }

        let active_ws_id = restored_workspaces
            .iter()
            .find(|w| w.id == snapshot.active_workspace_id)
            .or_else(|| restored_workspaces.first())
            .map(|w| w.id.clone())
            .unwrap_or_default();

        if let Some(profile) = state.active_profile_mut() {
            profile.workspaces = restored_workspaces;
            profile.active_workspace_id = active_ws_id;
        }
    }
}
