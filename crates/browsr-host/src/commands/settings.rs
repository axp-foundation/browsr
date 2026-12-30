//! Authoritative browser settings commands (`get_settings`, `set_setting`, `reset_settings`).

use std::collections::BTreeMap;

use browsr_proto::{BrowserSettings, ThemePreference};
use browsr_store::StoredSetting;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::commands::settings_schema::{
    EXTRA_SETTING_DEFAULTS, KEY_DEFAULT_ZOOM_MILLI, KEY_DO_NOT_TRACK, KEY_JAVASCRIPT_ENABLED,
    apply_validated_setting, default_extra_settings, is_store_backed_key, normalize_extra_value,
    read_bool_extension, read_extra_settings, require_bool, setting_category,
};
use crate::error::HostError;
use crate::server::state_provider::{SETTINGS_URI, UI_URI};

/// Snapshot of live [`BrowserSettings`] plus host-level extensions and extra preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    /// Core browser settings schema.
    pub settings: BrowserSettings,
    /// Resolved dark-theme flag synced to `HostUiState`.
    pub theme_dark: bool,
    /// Whether JavaScript execution is enabled globally.
    pub javascript_enabled: bool,
    /// Whether the Do-Not-Track preference is enabled.
    pub do_not_track: bool,
    /// Desktop-shell extra preferences persisted inside `SETTINGS_TABLE`.
    #[serde(default)]
    pub extra: BTreeMap<String, Value>,
    /// Authoritative host state revision.
    pub revision: u64,
}

/// Authoritative outcome returned by [`BrowserCommandService::set_setting`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingUpdateResult {
    /// Updated setting key.
    pub key: String,
    /// Validated value applied for `key`.
    pub value: Value,
    /// Authoritative host state revision after the update (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

fn has_non_default_extra(store: &browsr_store::BrowserStore) -> bool {
    for &(key, raw_default) in EXTRA_SETTING_DEFAULTS {
        let Ok(Some(stored)) = store.get_setting(key) else {
            continue;
        };
        let default_val = match raw_default {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            other => Value::String(other.to_owned()),
        };
        if stored.value != default_val {
            return true;
        }
    }
    false
}

fn store_value_changed(
    store: &browsr_store::BrowserStore,
    key: &str,
    value: &Value,
    preview_changed: bool,
) -> Result<bool, HostError> {
    match key {
        KEY_JAVASCRIPT_ENABLED => {
            Ok(read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true)
                != require_bool(key, value)?)
        }
        KEY_DO_NOT_TRACK => {
            Ok(read_bool_extension(store, KEY_DO_NOT_TRACK, false) != require_bool(key, value)?)
        }
        KEY_DEFAULT_ZOOM_MILLI => {
            let prev = store
                .get_setting(KEY_DEFAULT_ZOOM_MILLI)
                .ok()
                .flatten()
                .and_then(|s| s.value.as_u64());
            Ok(prev != value.as_u64() || preview_changed)
        }
        other if is_store_backed_key(other) => {
            let prev = store.get_setting(other).ok().flatten().map(|s| s.value);
            Ok(prev.as_ref() != Some(value))
        }
        _ => Ok(preview_changed),
    }
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Return the current validated browser settings snapshot.
    pub fn get_settings(&self) -> Result<SettingsSnapshot, HostError> {
        let settings = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?
            .clone();
        let store = self.state.persistent_store().store();
        let javascript_enabled = read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true);
        let do_not_track = read_bool_extension(store, KEY_DO_NOT_TRACK, false);
        let extra = read_extra_settings(store);
        Ok(SettingsSnapshot {
            theme_dark: settings.theme == ThemePreference::Dark,
            settings,
            javascript_enabled,
            do_not_track,
            extra,
            revision: self.state.uri_revision(SETTINGS_URI),
        })
    }

    /// Validate, commit to `redb` BEFORE mutating memory, and apply a single setting key.
    pub fn set_setting(
        &self,
        _actor: &ActorContext,
        key: &str,
        value: Value,
        opts: &ExecOptions,
    ) -> Result<SettingUpdateResult, HostError> {
        let mut live = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        self.check_expected_uri_revision(SETTINGS_URI, opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "settings.set",
            &json!({ "key": key, "value": value }),
        );
        if let Some(replayed) = self.lookup_idempotency::<SettingUpdateResult>(opts, &digest)? {
            return Ok(replayed);
        }
        // Validate against a clone before mutating store or live state.
        let mut preview = live.clone();
        let (theme_dark_update, home_url_update) =
            apply_validated_setting(&mut preview, key, &value)?;
        let persisted_value = if EXTRA_SETTING_DEFAULTS.iter().any(|&(k, _)| k == key) {
            normalize_extra_value(key, &value)?
        } else {
            value
        };
        if opts.dry_run {
            return Ok(SettingUpdateResult {
                key: key.to_owned(),
                value: persisted_value,
                revision: self.state.uri_revision(SETTINGS_URI),
                dry_run: true,
            });
        }
        let store = self.state.persistent_store().store();
        let changed = store_value_changed(store, key, &persisted_value, preview != *live)?;
        if !changed {
            let revision = self.state.uri_revision(SETTINGS_URI);
            drop(live);
            let result = SettingUpdateResult {
                key: key.to_owned(),
                value: persisted_value,
                revision,
                dry_run: false,
            };
            self.record_idempotency(opts, digest, &result)?;
            return Ok(result);
        }
        // Store-before-memory invariant: commit redb tx before changing live state or revision.
        let stored = StoredSetting {
            key: key.to_owned(),
            value: persisted_value.clone(),
            category: setting_category(key).to_owned(),
            updated_at_millis: self.state.persistent_store().now_millis(),
        };
        store
            .set_setting(&stored)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        *live = preview;
        let revision = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(SETTINGS_URI, revision);
        let show_home = live.show_home_button;
        drop(live);
        self.state.with_ui_state(|ui| {
            ui.set_show_home_button(show_home);
            if let Some(dark) = theme_dark_update {
                ui.set_theme_dark(dark);
            }
            if let Some(home_url) = home_url_update {
                ui.set_home_url(home_url);
            }
        })?;
        self.state.notify_state_changed(UI_URI, revision);
        let result = SettingUpdateResult {
            key: key.to_owned(),
            value: persisted_value,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Reset all browser settings to their defaults, clearing persisted overrides.
    pub fn reset_settings(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<SettingsSnapshot, HostError> {
        let mut live = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        self.check_expected_uri_revision(SETTINGS_URI, opts)?;
        let digest =
            CommandIdempotencyStore::canonical_request_digest("settings.reset", &json!({}));
        if let Some(replayed) = self.lookup_idempotency::<SettingsSnapshot>(opts, &digest)? {
            return Ok(replayed);
        }
        let defaults = BrowserSettings::default();
        let default_dark = defaults.theme == ThemePreference::Dark;
        if opts.dry_run {
            return Ok(SettingsSnapshot {
                theme_dark: default_dark,
                settings: defaults,
                javascript_enabled: true,
                do_not_track: false,
                extra: default_extra_settings(),
                revision: self.state.uri_revision(SETTINGS_URI),
            });
        }
        let store = self.state.persistent_store().store();
        let prev_js = read_bool_extension(store, KEY_JAVASCRIPT_ENABLED, true);
        let prev_dnt = read_bool_extension(store, KEY_DO_NOT_TRACK, false);
        let prev_extra = has_non_default_extra(store);
        if *live == defaults && prev_js && !prev_dnt && !prev_extra {
            let revision = self.state.uri_revision(SETTINGS_URI);
            drop(live);
            let snapshot = SettingsSnapshot {
                theme_dark: default_dark,
                settings: defaults,
                javascript_enabled: true,
                do_not_track: false,
                extra: default_extra_settings(),
                revision,
            };
            self.record_idempotency(opts, digest, &snapshot)?;
            return Ok(snapshot);
        }
        store
            .reset_settings()
            .map_err(|err| HostError::Storage(err.to_string()))?;
        *live = defaults.clone();
        let revision = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(SETTINGS_URI, revision);
        drop(live);
        let default_home = defaults.home_url.clone();
        let default_show_home = defaults.show_home_button;
        self.state.with_ui_state(|ui| {
            ui.set_theme_dark(default_dark);
            ui.set_home_url(default_home);
            ui.set_show_home_button(default_show_home);
        })?;
        self.state.notify_state_changed(UI_URI, revision);
        let snapshot = SettingsSnapshot {
            theme_dark: default_dark,
            settings: defaults,
            javascript_enabled: true,
            do_not_track: false,
            extra: default_extra_settings(),
            revision,
        };
        self.record_idempotency(opts, digest, &snapshot)?;
        Ok(snapshot)
    }
}
