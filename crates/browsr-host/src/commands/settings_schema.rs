//! Unified settings schema validation, categories, extra-key defaults, and hydration.

use std::collections::BTreeMap;

use browsr_proto::{
    AutoplayPolicy, BrowserSettings, FilterListKind, LastTabCloseBehavior, LayoutPreference,
    SearchEngine, ShieldMode, ThemePreference,
};
use serde_json::{Value, json};

use crate::error::HostError;

pub(crate) const KEY_JAVASCRIPT_ENABLED: &str = "javascript_enabled";
pub(crate) const KEY_DO_NOT_TRACK: &str = "do_not_track";
pub(crate) const KEY_DEFAULT_ZOOM_MILLI: &str = "default_zoom_milli";

/// Minimum allowed zoom in milli-scale units (`25%`).
pub(crate) const MIN_ZOOM_MILLI: u64 = 250;
/// Maximum allowed zoom in milli-scale units (`500%`).
pub(crate) const MAX_ZOOM_MILLI: u64 = 5000;

/// Canonical keys for desktop-shell extra preferences persisted in `SETTINGS_TABLE`.
pub(crate) const EXTRA_SETTING_DEFAULTS: &[(&str, &str)] = &[
    ("bookmarks_bar", "false"),
    ("sidebar_mode", "expanded"),
    ("open_on_startup", "new_tab"),
    ("confirm_before_closing", "true"),
    ("toolbar_density", "standard"),
    ("show_tab_previews", "true"),
    ("restore_pinned_tabs", "true"),
];

pub(crate) fn is_store_backed_key(key: &str) -> bool {
    matches!(
        key,
        KEY_JAVASCRIPT_ENABLED
            | KEY_DO_NOT_TRACK
            | KEY_DEFAULT_ZOOM_MILLI
            | "bookmarks_bar"
            | "sidebar_mode"
            | "open_on_startup"
            | "confirm_before_closing"
            | "toolbar_density"
            | "show_tab_previews"
            | "restore_pinned_tabs"
    )
}

pub(crate) fn setting_category(key: &str) -> &'static str {
    if key.starts_with("filter_list.") {
        return "privacy";
    }
    match key {
        "theme"
        | "theme_dark"
        | "default_zoom"
        | "default_zoom_percent"
        | "default_zoom_milli"
        | "show_home_button"
        | "home_url"
        | "layout"
        | "accent_rgb"
        | "bookmarks_bar"
        | "sidebar_mode"
        | "toolbar_density"
        | "show_tab_previews" => "appearance",
        "search_suggestions" | "search_engine" => "search",
        "javascript_enabled"
        | "do_not_track"
        | "check_for_updates"
        | "shield_mode"
        | "autoplay_policy"
        | "crash_report_endpoint" => "privacy",
        "download_dir" | "ask_download_location" | "max_concurrent_downloads" => "downloads",
        "open_on_startup"
        | "confirm_before_closing"
        | "restore_pinned_tabs"
        | "last_tab_close_behavior" => "tabs",
        _ => "general",
    }
}

pub(crate) fn default_extra_settings() -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    for &(key, raw) in EXTRA_SETTING_DEFAULTS {
        let val = match raw {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            other => Value::String(other.to_owned()),
        };
        map.insert(key.to_owned(), val);
    }
    map
}

pub(crate) fn read_bool_extension(
    store: &browsr_store::BrowserStore,
    key: &str,
    default: bool,
) -> bool {
    store
        .get_setting(key)
        .ok()
        .flatten()
        .and_then(|s| s.value.as_bool())
        .unwrap_or(default)
}

pub(crate) fn read_extra_settings(store: &browsr_store::BrowserStore) -> BTreeMap<String, Value> {
    let mut map = default_extra_settings();
    for &(key, _) in EXTRA_SETTING_DEFAULTS {
        if let Ok(Some(stored)) = store.get_setting(key) {
            map.insert(key.to_owned(), stored.value);
        }
    }
    map
}

pub(crate) fn require_bool(key: &str, value: &Value) -> Result<bool, HostError> {
    value
        .as_bool()
        .ok_or_else(|| HostError::InvalidParams(format!("setting `{key}` expects a boolean value")))
}

fn require_u64_range(key: &str, value: &Value, min: u64, max: u64) -> Result<u64, HostError> {
    let raw = value
        .as_u64()
        .ok_or_else(|| HostError::InvalidParams(format!("setting `{key}` expects an integer")))?;
    if raw < min || raw > max {
        return Err(HostError::InvalidParams(format!(
            "setting `{key}` value {raw} out of range {min}..={max}"
        )));
    }
    Ok(raw)
}

fn require_str<'a>(key: &str, value: &'a Value) -> Result<&'a str, HostError> {
    value
        .as_str()
        .map(str::trim)
        .ok_or_else(|| HostError::InvalidParams(format!("setting `{key}` expects a string value")))
}

fn validate_home_url(value: &Value) -> Result<String, HostError> {
    let raw = require_str("home_url", value)?;
    if raw.is_empty() {
        return Err(HostError::InvalidParams(
            "setting `home_url` cannot be empty".to_owned(),
        ));
    }
    let parsed = url::Url::parse(raw)
        .map_err(|err| HostError::InvalidParams(format!("invalid `home_url` `{raw}`: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https" | "about" | "browsr") {
        return Err(HostError::InvalidParams(format!(
            "unsupported `home_url` scheme `{}`",
            parsed.scheme()
        )));
    }
    Ok(raw.to_owned())
}

fn parse_search_engine(raw: &str) -> Result<SearchEngine, HostError> {
    match raw.to_ascii_lowercase().as_str() {
        "none" => Ok(SearchEngine::None),
        "duckduckgo" => Ok(SearchEngine::DuckDuckGo),
        "kagi" => Ok(SearchEngine::Kagi),
        "brave" => Ok(SearchEngine::Brave),
        "startpage" => Ok(SearchEngine::Startpage),
        "qwant" => Ok(SearchEngine::Qwant),
        "google" => Ok(SearchEngine::Google),
        "bing" => Ok(SearchEngine::Bing),
        "ecosia" => Ok(SearchEngine::Ecosia),
        _ => Err(HostError::InvalidParams(format!(
            "unsupported `search_engine` value `{raw}`"
        ))),
    }
}

fn parse_accent_rgb(value: &Value) -> Result<[u8; 3], HostError> {
    if let Some(arr) = value.as_array()
        && arr.len() == 3
    {
        let mut out = [0u8; 3];
        for (idx, item) in arr.iter().enumerate() {
            let n = item.as_u64().ok_or_else(|| {
                HostError::InvalidParams("`accent_rgb` array expects u8 integers".to_owned())
            })?;
            out[idx] = u8::try_from(n).map_err(|_| {
                HostError::InvalidParams("`accent_rgb` channel out of range 0..=255".to_owned())
            })?;
        }
        return Ok(out);
    }
    let raw = require_str("accent_rgb", value)?;
    let hex = raw.strip_prefix('#').unwrap_or(raw);
    let err = || HostError::InvalidParams(format!("invalid `accent_rgb` value `{raw}`"));
    if hex.len() == 6 && hex.is_ascii() {
        return Ok([
            u8::from_str_radix(&hex[0..2], 16).map_err(|_| err())?,
            u8::from_str_radix(&hex[2..4], 16).map_err(|_| err())?,
            u8::from_str_radix(&hex[4..6], 16).map_err(|_| err())?,
        ]);
    }
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() == 3 {
        return Ok([
            parts[0].parse().map_err(|_| err())?,
            parts[1].parse().map_err(|_| err())?,
            parts[2].parse().map_err(|_| err())?,
        ]);
    }
    Err(err())
}

fn parse_filter_list_kind(name: &str) -> Result<FilterListKind, HostError> {
    match name.trim().to_ascii_lowercase().as_str() {
        "easylist" | "easy_list" => Ok(FilterListKind::EasyList),
        "easyprivacy" | "easy_privacy" => Ok(FilterListKind::EasyPrivacy),
        "easylistcookie" | "easy_list_cookie" => Ok(FilterListKind::EasyListCookie),
        "fanboyannoyance" | "fanboy_annoyance" => Ok(FilterListKind::FanboyAnnoyance),
        _ => Err(HostError::InvalidParams(format!(
            "unsupported filter list `{name}`"
        ))),
    }
}

fn apply_enum_setting(
    settings: &mut BrowserSettings,
    key: &str,
    value: &Value,
) -> Result<Option<bool>, HostError> {
    let raw = require_str(key, value)?;
    let lower = raw.to_ascii_lowercase();
    match key {
        "theme" => {
            let (pref, dark) = match lower.as_str() {
                "light" | "false" => (ThemePreference::Light, Some(false)),
                "dark" | "true" => (ThemePreference::Dark, Some(true)),
                "system" => (ThemePreference::System, None),
                _ => {
                    return Err(HostError::InvalidParams(format!(
                        "unsupported `theme` value `{raw}`"
                    )));
                }
            };
            settings.theme = pref;
            return Ok(dark);
        }
        "search_engine" => settings.search_engine = parse_search_engine(raw)?,
        "layout" => {
            settings.layout = match lower.as_str() {
                "tabsontop" | "tabs_on_top" => LayoutPreference::TabsOnTop,
                "tabsonside" | "tabs_on_side" => LayoutPreference::TabsOnSide,
                "unifiedsidebar" | "unified_sidebar" => LayoutPreference::UnifiedSidebar,
                _ => {
                    return Err(HostError::InvalidParams(format!(
                        "unsupported `layout` value `{raw}`"
                    )));
                }
            };
        }
        "shield_mode" => {
            settings.content_blocking.shield_mode = match lower.as_str() {
                "standard" => ShieldMode::Standard,
                "strict" => ShieldMode::Strict,
                "off" => ShieldMode::Off,
                _ => {
                    return Err(HostError::InvalidParams(format!(
                        "unsupported `shield_mode` value `{raw}`"
                    )));
                }
            };
        }
        "autoplay_policy" => {
            settings.autoplay_policy = match lower.as_str() {
                "blockaudible" | "block_audible" => AutoplayPolicy::BlockAudible,
                "blockall" | "block_all" => AutoplayPolicy::BlockAll,
                "allowall" | "allow_all" => AutoplayPolicy::AllowAll,
                _ => {
                    return Err(HostError::InvalidParams(format!(
                        "unsupported `autoplay_policy` value `{raw}`"
                    )));
                }
            };
        }
        "last_tab_close_behavior" => {
            settings.last_tab_close_behavior = match lower.as_str() {
                "show_home_page" | "showhomepage" | "show home page" => {
                    LastTabCloseBehavior::ShowHomePage
                }
                "close_window" | "closewindow" | "close window" => {
                    LastTabCloseBehavior::CloseWindow
                }
                _ => {
                    return Err(HostError::InvalidParams(format!(
                        "unsupported `last_tab_close_behavior` value `{raw}`"
                    )));
                }
            };
        }
        _ => {
            return Err(HostError::InvalidParams(format!(
                "unknown setting key `{key}`"
            )));
        }
    }
    Ok(None)
}

fn validate_extra_setting(key: &str, value: &Value) -> Result<(), HostError> {
    match key {
        "bookmarks_bar"
        | "confirm_before_closing"
        | "show_tab_previews"
        | "restore_pinned_tabs" => {
            let _ = require_bool(key, value)?;
            Ok(())
        }
        "sidebar_mode" => {
            let lower = require_str(key, value)?.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "expanded"
                    | "vertical_expanded"
                    | "verticalexpanded"
                    | "compact"
                    | "vertical_compact"
                    | "verticalcompact"
                    | "collapsed"
                    | "top_tab_strip"
                    | "toptabstrip"
                    | "auto_hide"
                    | "autohide"
            ) {
                Ok(())
            } else {
                Err(HostError::InvalidParams(format!(
                    "unsupported `sidebar_mode` value `{lower}`"
                )))
            }
        }
        "open_on_startup" => {
            let lower = require_str(key, value)?.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "new_tab"
                    | "newtab"
                    | "new tab"
                    | "continue_session"
                    | "continuesession"
                    | "continue session"
                    | "home_page"
                    | "homepage"
                    | "home page"
            ) {
                Ok(())
            } else {
                Err(HostError::InvalidParams(format!(
                    "unsupported `open_on_startup` value `{lower}`"
                )))
            }
        }
        "toolbar_density" => {
            let lower = require_str(key, value)?.to_ascii_lowercase();
            if matches!(lower.as_str(), "standard" | "compact" | "comfortable") {
                Ok(())
            } else {
                Err(HostError::InvalidParams(format!(
                    "unsupported `toolbar_density` value `{lower}`"
                )))
            }
        }
        _ => Err(HostError::InvalidParams(format!(
            "unknown setting key `{key}`"
        ))),
    }
}

pub(crate) fn normalize_extra_value(key: &str, value: &Value) -> Result<Value, HostError> {
    validate_extra_setting(key, value)?;
    let Some(raw) = value.as_str() else {
        return Ok(value.clone());
    };
    let lower = raw.trim().to_ascii_lowercase();
    let canonical = match (key, lower.as_str()) {
        ("sidebar_mode", "expanded" | "vertical_expanded" | "verticalexpanded") => "expanded",
        ("sidebar_mode", "compact" | "vertical_compact" | "verticalcompact") => "compact",
        ("sidebar_mode", "collapsed" | "top_tab_strip" | "toptabstrip") => "collapsed",
        ("sidebar_mode", "auto_hide" | "autohide") => "auto_hide",
        ("open_on_startup", "new_tab" | "newtab" | "new tab") => "new_tab",
        ("open_on_startup", "continue_session" | "continuesession" | "continue session") => {
            "continue_session"
        }
        ("open_on_startup", "home_page" | "homepage" | "home page") => "home_page",
        ("toolbar_density", other) => other,
        _ => return Ok(value.clone()),
    };
    Ok(Value::String(canonical.to_owned()))
}

/// Validate `key`/`value` against a clone of [`BrowserSettings`].
///
/// Returns `(theme_dark_update, home_url_update)` for syncing `HostUiState`.
pub(crate) fn apply_validated_setting(
    settings: &mut BrowserSettings,
    key: &str,
    value: &Value,
) -> Result<(Option<bool>, Option<String>), HostError> {
    if let Some(name) = key.strip_prefix("filter_list.") {
        let kind = parse_filter_list_kind(name)?;
        let enabled = require_bool(key, value)?;
        let lists = &mut settings.content_blocking.enabled_lists;
        if enabled && !lists.contains(&kind) {
            lists.push(kind);
        } else if !enabled {
            lists.retain(|entry| entry != &kind);
        }
        return Ok((None, None));
    }
    let mut theme_dark_update = None;
    let mut home_url_update = None;
    match key {
        "theme_dark" => {
            let dark = require_bool(key, value)?;
            settings.theme = if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            theme_dark_update = Some(dark);
        }
        "home_url" => {
            let home_url = validate_home_url(value)?;
            settings.home_url = home_url.clone();
            home_url_update = Some(home_url);
        }
        "default_zoom" | "default_zoom_percent" => {
            let zoom = require_u64_range(key, value, 80, 150)?;
            settings.default_zoom_percent = u16::try_from(zoom)
                .map_err(|_| HostError::InvalidParams("`default_zoom` overflow".to_owned()))?;
        }
        KEY_DEFAULT_ZOOM_MILLI => {
            let milli = require_u64_range(key, value, MIN_ZOOM_MILLI, MAX_ZOOM_MILLI)?;
            let pct = ((milli + 5) / 10).clamp(80, 150);
            settings.default_zoom_percent = u16::try_from(pct).map_err(|_| {
                HostError::InvalidParams("`default_zoom_milli` overflow".to_owned())
            })?;
        }
        KEY_JAVASCRIPT_ENABLED | KEY_DO_NOT_TRACK => {
            let _ = require_bool(key, value)?;
        }
        "search_suggestions" => settings.search_suggestions = require_bool(key, value)?,
        "show_home_button" => settings.show_home_button = require_bool(key, value)?,
        "check_for_updates" => settings.check_for_updates = require_bool(key, value)?,
        "ask_download_location" => settings.ask_download_location = require_bool(key, value)?,
        "onboarding_completed" => settings.onboarding_completed = require_bool(key, value)?,
        "max_concurrent_downloads" => {
            let max = require_u64_range(key, value, 1, 8)?;
            settings.max_concurrent_downloads = u8::try_from(max).map_err(|_| {
                HostError::InvalidParams("`max_concurrent_downloads` overflow".to_owned())
            })?;
        }
        "download_dir" => {
            if value.is_null() {
                settings.download_dir = None;
            } else if let Some(path) = value.as_str() {
                if !std::path::Path::new(path.trim()).is_absolute() {
                    return Err(HostError::InvalidParams(format!(
                        "setting `download_dir` expects an absolute path, got `{path}`"
                    )));
                }
                settings.download_dir = Some(path.trim().to_owned());
            } else {
                return Err(HostError::InvalidParams(
                    "setting `download_dir` expects a string or null".to_owned(),
                ));
            }
        }
        "accent_rgb" => settings.accent_rgb = parse_accent_rgb(value)?,
        "crash_report_endpoint" => {
            if value.is_null() {
                settings.crash_report_endpoint = None;
            } else {
                let raw = require_str(key, value)?;
                settings.crash_report_endpoint = (!raw.is_empty()).then(|| raw.to_owned());
            }
        }
        "theme"
        | "search_engine"
        | "layout"
        | "shield_mode"
        | "autoplay_policy"
        | "last_tab_close_behavior" => {
            theme_dark_update = apply_enum_setting(settings, key, value)?;
        }
        other => {
            validate_extra_setting(other, value)?;
        }
    }
    Ok((theme_dark_update, home_url_update))
}

/// Build the unified `state://browser/settings` JSON payload matching shell projection fields.
pub(crate) fn settings_payload_value(
    settings: &BrowserSettings,
    theme_dark: bool,
    javascript_enabled: bool,
    do_not_track: bool,
    extra: &BTreeMap<String, Value>,
) -> Value {
    let mut settings_obj = serde_json::to_value(settings).unwrap_or_else(|_| json!({}));
    let mut payload = json!({
        "settings": {},
        "theme_dark": theme_dark,
        "javascript_enabled": javascript_enabled,
        "do_not_track": do_not_track,
        "last_tab_close_behavior": settings.last_tab_close_behavior,
    });
    if let Some(dst) = settings_obj.as_object_mut() {
        for (k, v) in extra {
            dst.insert(k.clone(), v.clone());
        }
    }
    if let Some(dst) = payload.as_object_mut() {
        for (k, v) in extra {
            dst.insert(k.clone(), v.clone());
        }
    }
    payload["settings"] = settings_obj;
    payload
}
