//! Desktop settings normalization, per-tab zoom, and split-pane state.
//!
//! All durable settings live in `browsr-host` (`redb` `SETTINGS_TABLE`).
//! This module contains zero JSON persistence writers.

use std::collections::BTreeSet;
use std::path::Path;

pub(crate) use browsr_app::{
    HOME_URL, NormalizedSetting, is_allowed_desktop_control_command, next_sidebar_mode,
    normalize_setting_for_host, resolve_default_tab_url,
};
use browsr_host::{ActorContext, BrowserServerState, EngineAdapter, ExecOptions};
use browsr_proto::BrowserSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Authoritative zoom math and setting normalization policies live in [`browsr_app`].

/// Extended desktop-shell settings hydrated from `browsr-host` `SETTINGS_TABLE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DesktopExtraSettings {
    pub(crate) bookmarks_bar: bool,
    pub(crate) sidebar_mode: String,
    pub(crate) open_on_startup: String,
    pub(crate) confirm_before_closing: bool,
    pub(crate) toolbar_density: String,
    pub(crate) show_tab_previews: bool,
    pub(crate) restore_pinned_tabs: bool,
}

impl Default for DesktopExtraSettings {
    fn default() -> Self {
        Self {
            bookmarks_bar: false,
            sidebar_mode: "expanded".to_owned(),
            open_on_startup: "new_tab".to_owned(),
            confirm_before_closing: true,
            toolbar_density: "standard".to_owned(),
            show_tab_previews: true,
            restore_pinned_tabs: true,
        }
    }
}

impl DesktopExtraSettings {
    /// Read authoritative extra preferences from `browsr-host`.
    pub(crate) fn from_host_state<A: EngineAdapter + 'static>(
        state: &BrowserServerState<A>,
    ) -> Self {
        let mut e = Self::default();
        let Ok(snap) = state.commands().get_settings() else {
            return e;
        };
        let b = |k| snap.extra.get(k).and_then(Value::as_bool);
        let s = |k| snap.extra.get(k).and_then(Value::as_str).map(str::to_owned);
        if let Some(v) = b("bookmarks_bar") {
            e.bookmarks_bar = v;
        }
        if let Some(v) = s("sidebar_mode") {
            e.sidebar_mode = v;
        }
        if let Some(v) = s("open_on_startup") {
            e.open_on_startup = v;
        }
        if let Some(v) = b("confirm_before_closing") {
            e.confirm_before_closing = v;
        }
        if let Some(v) = s("toolbar_density") {
            e.toolbar_density = v;
        }
        if let Some(v) = b("show_tab_previews") {
            e.show_tab_previews = v;
        }
        if let Some(v) = b("restore_pinned_tabs") {
            e.restore_pinned_tabs = v;
        }
        e
    }
}

/// Per-session desktop host UI projection state for split panes.
///
/// Durable settings and per-tab zoom live authoritatively in `browsr-host`.
#[derive(Debug, Clone, Default)]
pub(crate) struct DesktopControlState {
    pub(crate) settings: BrowserSettings,
    pub(crate) extra: DesktopExtraSettings,
    pub(crate) split_pane_windows: BTreeSet<u64>,
}

impl DesktopControlState {
    /// Initialize projection state from the host's live [`BrowserServerState`].
    pub(crate) fn from_host_state<A: EngineAdapter + 'static>(
        state: &BrowserServerState<A>,
        _profile_dir: Option<&Path>,
    ) -> Self {
        let mut out = Self::default();
        out.refresh_from_host(state);
        out
    }

    /// Refresh read-only settings projections from authoritative host state.
    pub(crate) fn refresh_from_host<A: EngineAdapter + 'static>(
        &mut self,
        state: &BrowserServerState<A>,
    ) {
        if let Ok(snap) = state.commands().get_settings() {
            self.settings = snap.settings;
        }
        self.extra = DesktopExtraSettings::from_host_state(state);
    }

    /// Toggle split-pane mode for `window_id` and return the new enabled state.
    pub(crate) fn toggle_split_pane(&mut self, window_id: u64) -> Result<bool, String> {
        if window_id == 0 {
            return Err("ToggleSplitPane requires non-zero window_id".to_owned());
        }
        Ok(if self.split_pane_windows.remove(&window_id) {
            false
        } else {
            self.split_pane_windows.insert(window_id);
            true
        })
    }

    /// Build a bounded `state://browser/ui` snapshot JSON payload for split-pane state.
    pub(crate) fn ui_snapshot_json(&self, tab_id: Option<u64>, window_id: Option<u64>) -> String {
        let split_pane_enabled = window_id.map(|id| self.split_pane_windows.contains(&id));
        let payload = serde_json::json!({
            "tab_id": tab_id,
            "window_id": window_id,
            "split_pane_enabled": split_pane_enabled,
            "split_pane_windows": self.split_pane_windows,
        });
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// Apply an authoritative `tab.mute` update to the active desktop tab.
pub(crate) async fn apply_tab_mute<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    window_id: u64,
    value: Option<bool>,
) {
    let Some(tab_id) = state.active_tab_id(window_id) else {
        return;
    };
    let next = match value {
        Some(b) => b,
        None => !state.get_tab(tab_id).await.is_ok_and(|t| t.muted),
    };
    let _ = state
        .commands()
        .set_tab_muted(&ActorContext::Human, tab_id, next, &ExecOptions::default())
        .await;
}

/// Apply an authoritative bookmark addition or removal to `BrowserStore`.
pub(crate) fn apply_bookmark_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    add: bool,
    raw: &str,
) {
    let (cmds, opts) = (state.commands(), ExecOptions::default());
    let obj = serde_json::from_str::<Value>(raw).ok();
    let field = |k: &str| {
        obj.as_ref()
            .and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if add {
        let url = field("url").unwrap_or(raw);
        let folder = field("folder").or_else(|| field("folder_id"));
        if let Err(err) =
            cmds.add_bookmark(&ActorContext::Human, url, field("title"), folder, &opts)
        {
            eprintln!("browsr desktop: add_bookmark({url}) failed: {err}");
        }
        return;
    }
    let key = field("id").or_else(|| field("url")).unwrap_or(raw);
    if cmds
        .remove_bookmark(&ActorContext::Human, key, &opts)
        .is_ok_and(|r| r.removed)
    {
        return;
    }
    if let Ok(list) = cmds.list_bookmarks(None) {
        for bm in list.into_iter().filter(|b| b.url == key) {
            let _ = cmds.remove_bookmark(&ActorContext::Human, &bm.id, &opts);
        }
    }
}

pub(crate) use crate::desktop_tab_titles::{
    PageTitle, enrich_tabs_snapshot_json, resolve_tab_title,
};
