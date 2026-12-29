//! Desktop settings normalization, per-tab zoom, and split-pane state.
//!
//! All durable settings live in `browsr-host` (`redb` `SETTINGS_TABLE`).
//! This module contains zero JSON persistence writers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use browsr_host::{ActorContext, BrowserServerState, EngineAdapter, ExecOptions};
use browsr_proto::{BrowserSettings, ShellControlCommand, WELCOME_URL};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default home page URL opened once onboarding has been completed.
pub(crate) const HOME_URL: &str = "browsr://home";

/// Return `true` if `command` is whitelisted for the privileged desktop shell control channel.
pub(crate) fn is_allowed_desktop_control_command(command: &ShellControlCommand) -> bool {
    use ShellControlCommand as C;
    // No catch-all arm: a new command must get its answer here.
    match command {
        C::OpenExternalUrl { .. }
        | C::TakeOver { .. }
        | C::ResumeAgent { .. }
        | C::SwitchWorkspace { .. }
        | C::Navigate { .. }
        | C::Back { .. }
        | C::Forward { .. }
        | C::Reload { .. }
        | C::ResendForm { .. }
        | C::CreateTab { .. }
        | C::CreateBackgroundTab { .. }
        | C::SaveAddress { .. }
        | C::PlaceDownload { .. }
        | C::CloseTab { .. }
        | C::ActivateTab { .. }
        | C::ApprovePermission { .. }
        | C::SetSitePermission { .. }
        | C::RevokePermission { .. }
        | C::ClearPermissions
        | C::PauseDownload { .. }
        | C::ResumeDownload { .. }
        | C::CancelDownload { .. }
        | C::RetryDownload { .. }
        | C::ClearDownloads
        | C::OpenDownloadFolder { .. }
        | C::DeleteCrashReport { .. }
        | C::ClearCrashReports
        | C::ApplyUpdateOnRestart
        | C::SetDevToolsOpen { .. }
        | C::AgentControl { .. }
        | C::SettingsUpdate { .. }
        | C::SyncConfigure { .. }
        | C::SyncTrigger
        | C::ExtensionSetEnabled { .. }
        | C::SetZoom { .. }
        | C::ResetZoom { .. }
        | C::ToggleSplitPane { .. } => true,
        C::GrantAgent { .. } | C::FillCredential { .. } | C::KillRendererSlot { .. } => false,
    }
}

/// Resolve the default URL for startup or `CreateTab { url: None }` from persisted settings.
///
/// Opens [`WELCOME_URL`] only while `settings.onboarding_completed` is `false`; once onboarding
/// is completed, opens `settings.home_url` when set to a non-empty non-welcome URL, or
/// [`HOME_URL`] (`"browsr://home"`).
pub(crate) fn resolve_default_tab_url(settings: &BrowserSettings) -> String {
    if !settings.onboarding_completed {
        return WELCOME_URL.to_owned();
    }
    let home = settings.home_url.trim();
    if !home.is_empty() && home != WELCOME_URL {
        home.to_owned()
    } else {
        HOME_URL.to_owned()
    }
}

/// Minimum allowed per-tab zoom in milli-scale units (`25%`).
pub(crate) const MIN_TAB_ZOOM_MILLI: u32 = 250;
/// Default per-tab zoom in milli-scale units (`100%`).
pub(crate) const DEFAULT_TAB_ZOOM_MILLI: u32 = 1000;
/// Maximum allowed per-tab zoom in milli-scale units (`500%`).
pub(crate) const MAX_TAB_ZOOM_MILLI: u32 = 5000;
/// Maximum absolute zoom delta per `SetZoom` control request.
pub(crate) const MAX_ZOOM_DELTA_MILLI: i32 = 4000;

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
        let mut extra = Self::default();
        let Ok(snap) = state.commands().get_settings() else {
            return extra;
        };
        if let Some(v) = snap.extra.get("bookmarks_bar").and_then(Value::as_bool) {
            extra.bookmarks_bar = v;
        }
        if let Some(v) = snap.extra.get("sidebar_mode").and_then(Value::as_str) {
            extra.sidebar_mode = v.to_owned();
        }
        if let Some(v) = snap.extra.get("open_on_startup").and_then(Value::as_str) {
            extra.open_on_startup = v.to_owned();
        }
        if let Some(v) = snap
            .extra
            .get("confirm_before_closing")
            .and_then(Value::as_bool)
        {
            extra.confirm_before_closing = v;
        }
        if let Some(v) = snap.extra.get("toolbar_density").and_then(Value::as_str) {
            extra.toolbar_density = v.to_owned();
        }
        if let Some(v) = snap.extra.get("show_tab_previews").and_then(Value::as_bool) {
            extra.show_tab_previews = v;
        }
        if let Some(v) = snap
            .extra
            .get("restore_pinned_tabs")
            .and_then(Value::as_bool)
        {
            extra.restore_pinned_tabs = v;
        }
        extra
    }
}

/// Normalized setting update parsed from `ShellControlCommand::SettingsUpdate`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NormalizedSetting {
    HostCommand { key: String, value: Value },
    ToggleExtraBool(&'static str),
    ToggleSidebarMode,
    TabMute(Option<bool>),
    Bookmark { add: bool, value: String },
}

/// Per-session desktop host UI projection state for zoom and split panes.
///
/// Durable settings are read from `browsr-host` (no local JSON persistence).
#[derive(Debug, Clone, Default)]
pub(crate) struct DesktopControlState {
    pub(crate) settings: BrowserSettings,
    pub(crate) extra: DesktopExtraSettings,
    pub(crate) tab_zoom_milli: BTreeMap<u64, u32>,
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

    /// Apply a signed milli-scale zoom delta to `tab_id` and return the clamped zoom.
    pub(crate) fn apply_zoom(&mut self, tab_id: u64, delta_milli: i32) -> Result<u32, String> {
        if tab_id == 0 {
            return Err("SetZoom requires non-zero tab_id".to_owned());
        }
        if delta_milli == 0 || delta_milli.abs() > MAX_ZOOM_DELTA_MILLI {
            return Err(format!("SetZoom delta_milli {delta_milli} out of bounds"));
        }
        let cur = self
            .tab_zoom_milli
            .get(&tab_id)
            .copied()
            .unwrap_or(DEFAULT_TAB_ZOOM_MILLI);
        let next = cur
            .saturating_add_signed(delta_milli)
            .clamp(MIN_TAB_ZOOM_MILLI, MAX_TAB_ZOOM_MILLI);
        self.tab_zoom_milli.insert(tab_id, next);
        Ok(next)
    }

    /// Reset the zoom level for `tab_id` back to `1000` (100%).
    pub(crate) fn reset_zoom(&mut self, tab_id: u64) -> Result<u32, String> {
        if tab_id == 0 {
            return Err("ResetZoom requires non-zero tab_id".to_owned());
        }
        self.tab_zoom_milli.insert(tab_id, DEFAULT_TAB_ZOOM_MILLI);
        Ok(DEFAULT_TAB_ZOOM_MILLI)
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

    /// Build a bounded `state://browser/ui` snapshot JSON payload for zoom and split-pane state.
    pub(crate) fn ui_snapshot_json(&self, tab_id: Option<u64>, window_id: Option<u64>) -> String {
        let zoom_milli = tab_id.map(|id| {
            self.tab_zoom_milli
                .get(&id)
                .copied()
                .unwrap_or(DEFAULT_TAB_ZOOM_MILLI)
        });
        let split_pane_enabled = window_id.map(|id| self.split_pane_windows.contains(&id));
        let payload = serde_json::json!({
            "tab_id": tab_id,
            "zoom_milli": zoom_milli,
            "window_id": window_id,
            "split_pane_enabled": split_pane_enabled,
            "tab_zoom_milli": self.tab_zoom_milli,
            "split_pane_windows": self.split_pane_windows,
        });
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// Resolve the next sidebar mode when toggling.
pub(crate) fn next_sidebar_mode(current: &str) -> &'static str {
    match current {
        "expanded" => "compact",
        "compact" => "auto_hide",
        "auto_hide" => "collapsed",
        _ => "expanded",
    }
}

/// Parse and route any `SettingsUpdate` key/value sent by `browsr://settings`.
pub(crate) fn normalize_setting_for_host(
    key: &str,
    value: &str,
) -> Result<NormalizedSetting, String> {
    use NormalizedSetting as N;
    if key.starts_with("filter_list.") {
        return Ok(N::HostCommand {
            key: key.to_owned(),
            value: Value::Bool(parse_bool_value(key, value)?),
        });
    }
    if matches!(
        key,
        "theme_dark"
            | "search_suggestions"
            | "show_home_button"
            | "check_for_updates"
            | "ask_download_location"
            | "javascript_enabled"
            | "do_not_track"
            | "onboarding_completed"
    ) {
        return Ok(N::HostCommand {
            key: key.to_owned(),
            value: Value::Bool(parse_bool_value(key, value)?),
        });
    }
    let lower = value.trim().to_ascii_lowercase();
    match key {
        "theme" => Ok(match lower.as_str() {
            "dark" | "true" => N::HostCommand {
                key: "theme_dark".to_owned(),
                value: Value::Bool(true),
            },
            "light" | "false" => N::HostCommand {
                key: "theme_dark".to_owned(),
                value: Value::Bool(false),
            },
            _ => N::HostCommand {
                key: "theme".to_owned(),
                value: Value::String(value.to_owned()),
            },
        }),
        "default_zoom_percent" | "default_zoom" => {
            let n: u64 = value
                .parse()
                .map_err(|err| format!("invalid `{key}` value `{value}`: {err}"))?;
            Ok(N::HostCommand {
                key: "default_zoom".to_owned(),
                value: Value::from(n),
            })
        }
        "default_zoom_milli" | "max_concurrent_downloads" => {
            let n: u64 = value
                .parse()
                .map_err(|err| format!("invalid `{key}` value `{value}`: {err}"))?;
            Ok(N::HostCommand {
                key: key.to_owned(),
                value: Value::from(n),
            })
        }
        "download_dir" | "crash_report_endpoint" => Ok(N::HostCommand {
            key: key.to_owned(),
            value: (!value.trim().is_empty()).then(|| value.to_owned()).into(),
        }),
        "home_url"
        | "search_engine"
        | "layout"
        | "accent_rgb"
        | "shield_mode"
        | "autoplay_policy"
        | "last_tab_close_behavior"
        | "open_on_startup"
        | "toolbar_density" => Ok(N::HostCommand {
            key: key.to_owned(),
            value: Value::String(value.to_owned()),
        }),
        "bookmarks_bar" => parse_extra_toggle("bookmarks_bar", value),
        "confirm_before_closing" => parse_extra_toggle("confirm_before_closing", value),
        "show_tab_previews" => parse_extra_toggle("show_tab_previews", value),
        "restore_pinned_tabs" => parse_extra_toggle("restore_pinned_tabs", value),
        "sidebar_mode" => {
            if lower == "toggle" {
                Ok(N::ToggleSidebarMode)
            } else {
                Ok(N::HostCommand {
                    key: "sidebar_mode".to_owned(),
                    value: Value::String(value.to_owned()),
                })
            }
        }
        "tab.mute" => Ok(N::TabMute(parse_bool_or_toggle(key, value)?)),
        "bookmark.add" | "bookmark.remove" => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(format!("{key} requires a non-empty value"));
            }
            Ok(N::Bookmark {
                add: key == "bookmark.add",
                value: trimmed.to_owned(),
            })
        }
        _ => Err(format!("unsupported setting key `{key}`")),
    }
}

fn parse_extra_toggle(key: &'static str, value: &str) -> Result<NormalizedSetting, String> {
    match parse_bool_or_toggle(key, value)? {
        Some(b) => Ok(NormalizedSetting::HostCommand {
            key: key.to_owned(),
            value: Value::Bool(b),
        }),
        None => Ok(NormalizedSetting::ToggleExtraBool(key)),
    }
}

fn parse_bool_value(key: &str, value: &str) -> Result<bool, String> {
    value
        .trim()
        .parse::<bool>()
        .map_err(|err| format!("invalid boolean value `{value}` for `{key}`: {err}"))
}

fn parse_bool_or_toggle(key: &str, value: &str) -> Result<Option<bool>, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(Some(true)),
        "false" => Ok(Some(false)),
        "toggle" => Ok(None),
        _ => Err(format!("invalid boolean/toggle `{value}` for `{key}`")),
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
