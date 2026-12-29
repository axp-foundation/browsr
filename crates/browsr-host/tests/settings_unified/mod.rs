//! Integration tests for unified `redb`-backed settings authority and legacy JSON import.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use browsr_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, ExecOptions, InProcessTestAdapter,
    SettingsSnapshot, migrate_legacy_settings_if_empty,
};
use browsr_proto::{
    AutoplayPolicy, BrowserSettings, FilterListKind, LastTabCloseBehavior, LayoutPreference,
    SearchEngine, ShieldMode, ThemePreference,
};
use browsr_store::BrowserStore;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn temp_profile_dir(label: &str) -> Result<std::path::PathBuf, std::io::Error> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "browsr-settings-unified-{label}-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn open_state(
    dir: &std::path::Path,
) -> Result<BrowserServerState<InProcessTestAdapter>, Box<dyn std::error::Error>> {
    let store = Arc::new(BrowserStore::open(dir.join("storage.redb"))?);
    let state = BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            durable_store: Some(store),
            state_dir: Some(dir.to_path_buf()),
            ..BrowserServerOptions::default()
        },
    )?;
    Ok(state)
}

fn assert_reopened_unified_settings(snap: &SettingsSnapshot, target_dl: &str) {
    assert_eq!(snap.settings.theme, ThemePreference::System);
    assert_eq!(snap.settings.search_engine, SearchEngine::Kagi);
    assert_eq!(snap.settings.layout, LayoutPreference::UnifiedSidebar);
    assert_eq!(snap.settings.accent_rgb, [0x36, 0x56, 0xc6]);
    assert_eq!(
        snap.settings.content_blocking.shield_mode,
        ShieldMode::Strict
    );
    assert!(
        !snap
            .settings
            .content_blocking
            .enabled_lists
            .contains(&FilterListKind::EasyList)
    );
    assert!(
        snap.settings
            .content_blocking
            .enabled_lists
            .contains(&FilterListKind::FanboyAnnoyance)
    );
    assert_eq!(snap.settings.autoplay_policy, AutoplayPolicy::BlockAll);
    assert_eq!(
        snap.settings.crash_report_endpoint.as_deref(),
        Some("https://crashes.example/upload")
    );
    assert_eq!(
        snap.settings.last_tab_close_behavior,
        LastTabCloseBehavior::CloseWindow
    );
    assert_eq!(snap.settings.default_zoom_percent, 125);
    assert_eq!(snap.settings.download_dir.as_deref(), Some(target_dl));
    assert!(!snap.javascript_enabled);
    assert!(snap.do_not_track);
    assert_eq!(snap.extra.get("bookmarks_bar"), Some(&json!(true)));
    assert_eq!(snap.extra.get("sidebar_mode"), Some(&json!("compact")));
    assert_eq!(
        snap.extra.get("open_on_startup"),
        Some(&json!("continue_session"))
    );
    assert_eq!(
        snap.extra.get("confirm_before_closing"),
        Some(&json!(false))
    );
    assert_eq!(
        snap.extra.get("toolbar_density"),
        Some(&json!("comfortable"))
    );
    assert_eq!(snap.extra.get("show_tab_previews"), Some(&json!(false)));
    assert_eq!(snap.extra.get("restore_pinned_tabs"), Some(&json!(false)));
}

#[test]
fn invalid_relative_download_dir_fails_with_zero_state_drift() -> TestResult {
    let dir = temp_profile_dir("invalid-dir")?;
    let state = open_state(&dir)?;
    let before = state.commands().get_settings()?;
    let err = state
        .commands()
        .set_setting(
            &ActorContext::Human,
            "download_dir",
            json!("relative/downloads"),
            &ExecOptions::default(),
        )
        .err()
        .ok_or("relative download_dir must fail")?;
    assert!(err.to_string().contains("absolute path"));
    let after = state.commands().get_settings()?;
    assert_eq!(after.settings.download_dir, before.settings.download_dir);
    assert_eq!(after.revision, before.revision);
    assert!(!dir.join("settings.json").exists());
    assert!(!dir.join("desktop_settings.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn unified_settings_persist_across_cold_reopen_without_json_files() -> TestResult {
    let dir = temp_profile_dir("cold-reopen")?;
    let target_dl = dir.join("downloads").to_string_lossy().into_owned();
    {
        let state = open_state(&dir)?;
        let cmds = state.commands();
        let opts = ExecOptions::default();
        for (key, value) in [
            ("theme", json!("System")),
            ("search_engine", json!("Kagi")),
            ("layout", json!("UnifiedSidebar")),
            ("accent_rgb", json!("#3656c6")),
            ("shield_mode", json!("Strict")),
            ("filter_list.EasyList", json!(false)),
            ("filter_list.FanboyAnnoyance", json!(true)),
            ("autoplay_policy", json!("BlockAll")),
            (
                "crash_report_endpoint",
                json!("https://crashes.example/upload"),
            ),
            ("last_tab_close_behavior", json!("close_window")),
            ("bookmarks_bar", json!(true)),
            ("sidebar_mode", json!("compact")),
            ("open_on_startup", json!("continue_session")),
            ("confirm_before_closing", json!(false)),
            ("toolbar_density", json!("comfortable")),
            ("show_tab_previews", json!(false)),
            ("restore_pinned_tabs", json!(false)),
            ("default_zoom_milli", json!(1250)),
            ("download_dir", json!(target_dl)),
            ("javascript_enabled", json!(false)),
            ("do_not_track", json!(true)),
        ] {
            cmds.set_setting(&ActorContext::Human, key, value, &opts)?;
        }
        let payload = state
            .build_state_snapshot("state://browser/settings")
            .await
            .ok_or("missing settings snapshot")?;
        let parsed: serde_json::Value = serde_json::from_str(&payload)?;
        assert_eq!(parsed["bookmarks_bar"], true);
        assert_eq!(parsed["sidebar_mode"], "compact");
        assert_eq!(parsed["settings"]["search_engine"], "Kagi");
    }

    assert!(!dir.join("settings.json").exists());
    assert!(!dir.join("desktop_settings.json").exists());

    let reopened = open_state(&dir)?;
    let snap = reopened.commands().get_settings()?;
    assert_reopened_unified_settings(&snap, &target_dl);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn legacy_json_settings_migrate_once_into_redb_and_rename() -> TestResult {
    let dir = temp_profile_dir("legacy-migrate")?;
    let legacy = BrowserSettings {
        search_engine: SearchEngine::Brave,
        default_zoom_percent: 115,
        ..BrowserSettings::default()
    };
    browsr_proto::save_settings(&dir, &legacy)?;
    std::fs::write(
        dir.join("desktop_settings.json"),
        serde_json::to_vec(&json!({
            "bookmarks_bar": true,
            "sidebar_mode": "auto_hide",
            "open_on_startup": "home_page"
        }))?,
    )?;

    let store = BrowserStore::open(dir.join("storage.redb"))?;
    assert!(migrate_legacy_settings_if_empty(&store, &dir)?);
    assert!(!dir.join("settings.json").exists());
    assert!(!dir.join("desktop_settings.json").exists());
    assert!(dir.join("settings.json.migrated").exists());
    assert!(dir.join("desktop_settings.json.migrated").exists());
    assert!(!migrate_legacy_settings_if_empty(&store, &dir)?);

    let state = BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            durable_store: Some(Arc::new(store)),
            state_dir: Some(dir.clone()),
            ..BrowserServerOptions::default()
        },
    )?;
    let snap = state.commands().get_settings()?;
    assert_eq!(snap.settings.search_engine, SearchEngine::Brave);
    assert_eq!(snap.settings.default_zoom_percent, 115);
    assert_eq!(snap.extra.get("bookmarks_bar"), Some(&json!(true)));
    assert_eq!(snap.extra.get("sidebar_mode"), Some(&json!("auto_hide")));
    assert_eq!(snap.extra.get("open_on_startup"), Some(&json!("home_page")));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
