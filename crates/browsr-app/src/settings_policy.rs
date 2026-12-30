//! Pure desktop control allowlist and setting normalization policies.

use browsr_proto::ShellControlCommand;
use serde_json::Value;

/// Normalized setting update parsed from `ShellControlCommand::SettingsUpdate`.
#[derive(Debug, Clone, PartialEq)]
pub enum NormalizedSetting {
    /// Forward directly to the authoritative host settings command handler.
    HostCommand {
        /// Canonical setting key.
        key: String,
        /// Typed JSON value.
        value: Value,
    },
    /// Toggle a boolean preference stored inside `extra`.
    ToggleExtraBool(&'static str),
    /// Cycle the sidebar layout mode.
    ToggleSidebarMode,
    /// Set or toggle audio mute on the active tab.
    TabMute(Option<bool>),
    /// Add or remove a bookmark entry.
    Bookmark {
        /// `true` to add, `false` to remove.
        add: bool,
        /// Raw URL or JSON descriptor.
        value: String,
    },
}

/// Return `true` if `command` is allowed on the privileged desktop shell control channel.
#[must_use]
pub fn is_allowed_desktop_control_command(command: &ShellControlCommand) -> bool {
    use ShellControlCommand as C;
    // No catch-all arm: a new command must get its explicit decision here.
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
        | C::ToggleSplitPane { .. }
        | C::SetSplitRatio { .. } => true,
        C::GrantAgent { .. } | C::FillCredential { .. } | C::KillRendererSlot { .. } => false,
    }
}

/// Parse and route a `SettingsUpdate` key/value pair sent by `browsr://settings`.
pub fn normalize_setting_for_host(key: &str, value: &str) -> Result<NormalizedSetting, String> {
    use NormalizedSetting as N;
    let host_cmd = |k: &str, v: Value| {
        Ok(N::HostCommand {
            key: k.to_owned(),
            value: v,
        })
    };
    const BOOL_KEYS: &[&str] = &[
        "theme_dark",
        "search_suggestions",
        "show_home_button",
        "check_for_updates",
        "ask_download_location",
        "javascript_enabled",
        "do_not_track",
        "onboarding_completed",
    ];
    const STR_KEYS: &[&str] = &[
        "home_url",
        "search_engine",
        "layout",
        "accent_rgb",
        "shield_mode",
        "autoplay_policy",
        "last_tab_close_behavior",
        "open_on_startup",
        "toolbar_density",
    ];
    if key.starts_with("filter_list.") || BOOL_KEYS.contains(&key) {
        return host_cmd(key, Value::Bool(parse_bool_value(key, value)?));
    }
    if STR_KEYS.contains(&key) {
        return host_cmd(key, Value::String(value.to_owned()));
    }
    let lower = value.trim().to_ascii_lowercase();
    match key {
        "theme" => match lower.as_str() {
            "dark" | "true" => host_cmd("theme_dark", Value::Bool(true)),
            "light" | "false" => host_cmd("theme_dark", Value::Bool(false)),
            _ => host_cmd("theme", Value::String(value.to_owned())),
        },
        "default_zoom_percent"
        | "default_zoom"
        | "default_zoom_milli"
        | "max_concurrent_downloads" => {
            let n: u64 = value
                .parse()
                .map_err(|err| format!("invalid `{key}` value `{value}`: {err}"))?;
            let out_key = if key == "default_zoom_percent" {
                "default_zoom"
            } else {
                key
            };
            host_cmd(out_key, Value::from(n))
        }
        "download_dir" | "crash_report_endpoint" => host_cmd(
            key,
            (!value.trim().is_empty()).then(|| value.to_owned()).into(),
        ),
        "bookmarks_bar" => parse_extra_toggle("bookmarks_bar", value),
        "confirm_before_closing" => parse_extra_toggle("confirm_before_closing", value),
        "show_tab_previews" => parse_extra_toggle("show_tab_previews", value),
        "restore_pinned_tabs" => parse_extra_toggle("restore_pinned_tabs", value),
        "sidebar_mode" if lower == "toggle" => Ok(N::ToggleSidebarMode),
        "sidebar_mode" => host_cmd("sidebar_mode", Value::String(value.to_owned())),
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
