//! Desktop settings normalization, per-tab zoom, and split-pane state.
//!
//! All durable settings live in `browsr-host` (`redb` `SETTINGS_TABLE`).
//! This module contains zero JSON persistence writers.

use std::path::Path;

pub(crate) use browsr_app::{
    HOME_URL, NormalizedSetting, is_allowed_desktop_control_command, next_sidebar_mode,
    normalize_setting_for_host, resolve_default_tab_url,
};
use browsr_host::{ActorContext, BrowserServerState, EngineAdapter, ExecOptions};
use browsr_proto::BrowserSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// Authoritative zoom math and setting normalization policies live in `browsr_app`.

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
        let b = |k, d| snap.extra.get(k).and_then(Value::as_bool).unwrap_or(d);
        let s = |k, d| {
            snap.extra
                .get(k)
                .and_then(Value::as_str)
                .map_or(d, str::to_owned)
        };
        e.bookmarks_bar = b("bookmarks_bar", e.bookmarks_bar);
        e.sidebar_mode = s("sidebar_mode", e.sidebar_mode);
        e.open_on_startup = s("open_on_startup", e.open_on_startup);
        e.confirm_before_closing = b("confirm_before_closing", e.confirm_before_closing);
        e.toolbar_density = s("toolbar_density", e.toolbar_density);
        e.show_tab_previews = b("show_tab_previews", e.show_tab_previews);
        e.restore_pinned_tabs = b("restore_pinned_tabs", e.restore_pinned_tabs);
        e
    }
}

/// Per-session desktop host UI projection state.
///
/// Durable settings, per-tab zoom, and split-pane layout live authoritatively in `browsr-host`.
#[derive(Debug, Clone, Default)]
pub(crate) struct DesktopControlState {
    pub(crate) settings: BrowserSettings,
    pub(crate) extra: DesktopExtraSettings,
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
    let (h, o) = (ActorContext::Human, ExecOptions::default());
    let _ = state.commands().set_tab_muted(&h, tab_id, next, &o).await;
}

/// Apply an authoritative bookmark addition or removal to `BrowserStore`.
pub(crate) fn apply_bookmark_setting<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    add: bool,
    raw: &str,
) {
    let (cmds, h, opts) = (
        state.commands(),
        ActorContext::Human,
        ExecOptions::default(),
    );
    let obj = serde_json::from_str::<Value>(raw).ok();
    let f = |k| {
        obj.as_ref()?
            .get(k)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if add {
        let url = f("url").unwrap_or(raw);
        let folder = f("folder").or_else(|| f("folder_id"));
        if let Err(err) = cmds.add_bookmark(&h, url, f("title"), folder, &opts) {
            eprintln!("browsr desktop: add_bookmark({url}) failed: {err}");
        }
        return;
    }
    let key = f("id").or_else(|| f("url")).unwrap_or(raw);
    if cmds
        .remove_bookmark(&h, key, &opts)
        .is_ok_and(|r| r.removed)
    {
        return;
    }
    for bm in cmds
        .list_bookmarks(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.url == key)
    {
        let _ = cmds.remove_bookmark(&h, &bm.id, &opts);
    }
}

pub(crate) use crate::desktop_tab_titles::{
    PageTitle, enrich_tabs_snapshot_json, resolve_tab_title,
};
