//! One-time legacy `settings.json` / `desktop_settings.json` import into `SETTINGS_TABLE`.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use browsr_proto::{BrowserSettings, check_path_not_symlink, load_settings};
use browsr_store::{BrowserStore, StoredSetting};
use serde_json::{Value, json};

use crate::commands::settings_schema::{
    EXTRA_SETTING_DEFAULTS, normalize_extra_value, setting_category,
};
use crate::error::HostError;

const LEGACY_SETTINGS_FILE: &str = "settings.json";
const LEGACY_EXTRA_SETTINGS_FILE: &str = "desktop_settings.json";

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn push_setting(out: &mut Vec<StoredSetting>, key: &str, value: Value, now: u64) {
    out.push(StoredSetting {
        key: key.to_owned(),
        value,
        category: setting_category(key).to_owned(),
        updated_at_millis: now,
    });
}

fn collect_core_settings(out: &mut Vec<StoredSetting>, settings: &BrowserSettings, now: u64) {
    let theme = match settings.theme {
        browsr_proto::ThemePreference::Light => "light",
        browsr_proto::ThemePreference::Dark => "dark",
        browsr_proto::ThemePreference::System => "system",
    };
    push_setting(out, "theme", json!(theme), now);
    push_setting(out, "home_url", json!(settings.home_url), now);
    push_setting(
        out,
        "default_zoom",
        json!(settings.default_zoom_percent),
        now,
    );
    push_setting(
        out,
        "search_suggestions",
        json!(settings.search_suggestions),
        now,
    );
    push_setting(
        out,
        "show_home_button",
        json!(settings.show_home_button),
        now,
    );
    push_setting(
        out,
        "check_for_updates",
        json!(settings.check_for_updates),
        now,
    );
    push_setting(
        out,
        "ask_download_location",
        json!(settings.ask_download_location),
        now,
    );
    push_setting(
        out,
        "onboarding_completed",
        json!(settings.onboarding_completed),
        now,
    );
    push_setting(
        out,
        "max_concurrent_downloads",
        json!(settings.max_concurrent_downloads),
        now,
    );
    push_setting(out, "download_dir", json!(settings.download_dir), now);
    push_setting(out, "search_engine", json!(settings.search_engine), now);
    push_setting(out, "layout", json!(settings.layout), now);
    push_setting(out, "accent_rgb", json!(settings.accent_rgb), now);
    push_setting(
        out,
        "shield_mode",
        json!(settings.content_blocking.shield_mode),
        now,
    );
    push_setting(out, "autoplay_policy", json!(settings.autoplay_policy), now);
    push_setting(
        out,
        "crash_report_endpoint",
        json!(settings.crash_report_endpoint),
        now,
    );
    push_setting(
        out,
        "last_tab_close_behavior",
        json!(settings.last_tab_close_behavior),
        now,
    );
}

fn collect_extra_settings(out: &mut Vec<StoredSetting>, path: &Path, now: u64) {
    if check_path_not_symlink(path).is_err() {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
        return;
    };
    for &(key, _) in EXTRA_SETTING_DEFAULTS {
        if let Some(raw_val) = map.get(key)
            && let Ok(normalized) = normalize_extra_value(key, raw_val)
        {
            push_setting(out, key, normalized, now);
        }
    }
}

fn rename_to_migrated(path: &Path) {
    if !path.exists() || check_path_not_symlink(path).is_err() {
        return;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let dest = path.with_file_name(format!("{name}.migrated"));
    let _ = fs::rename(path, dest);
}

/// Run one-time legacy settings migration when both `durable_store` and `state_dir` are present.
pub(crate) fn migrate_for_boot(store: &BrowserStore, has_durable: bool, state_dir: Option<&Path>) {
    let Some(state_dir) = state_dir.filter(|_| has_durable) else {
        return;
    };
    let _ = migrate_legacy_settings_if_empty(store, state_dir);
    if let Some(root) = state_dir
        .parent()
        .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("profiles"))
        .and_then(Path::parent)
    {
        let _ = migrate_legacy_settings_if_empty(store, root);
    }
}

/// Import legacy `settings.json` / `desktop_settings.json` from `data_dir` into `store`
/// inside one `redb` transaction when `SETTINGS_TABLE` has no user keys yet.
///
/// Renames each imported legacy file to `<name>.migrated`. Returns `Ok(true)` when migrated.
pub fn migrate_legacy_settings_if_empty(
    store: &BrowserStore,
    data_dir: &Path,
) -> Result<bool, HostError> {
    let settings_path = data_dir.join(LEGACY_SETTINGS_FILE);
    let extra_path = data_dir.join(LEGACY_EXTRA_SETTINGS_FILE);
    let has_settings = settings_path.exists() && check_path_not_symlink(&settings_path).is_ok();
    let has_extra = extra_path.exists() && check_path_not_symlink(&extra_path).is_ok();
    if !has_settings && !has_extra {
        return Ok(false);
    }
    let now = now_millis();
    let mut entries = Vec::new();
    if has_settings && let Ok(settings) = load_settings(data_dir) {
        collect_core_settings(&mut entries, &settings, now);
    }
    if has_extra {
        collect_extra_settings(&mut entries, &extra_path, now);
    }
    let imported = store
        .import_settings_if_empty(&entries)
        .map_err(|err| HostError::Storage(err.to_string()))?;
    if imported {
        if has_settings {
            rename_to_migrated(&settings_path);
        }
        if has_extra {
            rename_to_migrated(&extra_path);
        }
    }
    Ok(imported)
}
