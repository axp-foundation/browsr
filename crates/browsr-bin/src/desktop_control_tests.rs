#![cfg(test)]

use super::*;
use crate::desktop_settings::resolve_tab_title;
use browsr_host::{BrowserServerOptions, InProcessTestAdapter};
use browsr_proto::{
    AutoplayPolicy, ControlOwner, FilterListKind, HostEvent, LayoutPreference, SearchEngine,
    ShieldMode, ThemePreference,
};
use std::collections::HashMap;

fn test_state() -> (
    Arc<BrowserServerState<InProcessTestAdapter>>,
    tokio::sync::mpsc::Sender<HostEvent>,
    tokio::sync::mpsc::Receiver<HostEvent>,
) {
    let adapter = Arc::new(InProcessTestAdapter::new());
    let (tx, rx) = tokio::sync::mpsc::channel(128);
    let mut opts = BrowserServerOptions::insecure_for_tests();
    opts.download_event_tx = Some(tx.clone());
    let state = Arc::new(
        BrowserServerState::with_options(adapter, opts).expect("create test server state"),
    );
    (state, tx, rx)
}

#[tokio::test]
async fn settings_update_persists_and_emits_state_changed() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "theme".to_owned(),
            value: "Dark".to_owned(),
        },
    )
    .await;
    let snap = state.commands().get_settings().expect("get_settings");
    assert!(snap.theme_dark);
    assert_eq!(control_state.settings.theme, ThemePreference::Dark);

    let mut saw_settings = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/settings" && revision > 0)
        {
            saw_settings = true;
        }
    }
    assert!(
        saw_settings,
        "expected HostEvent::StateChanged for settings"
    );

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "default_zoom_percent".to_owned(),
            value: "120".to_owned(),
        },
    )
    .await;
    let snap = state.commands().get_settings().expect("get_settings");
    assert_eq!(snap.settings.default_zoom_percent, 120);
    assert_eq!(control_state.settings.default_zoom_percent, 120);
}

#[tokio::test]
async fn browsr_settings_keys_apply_persist_and_broadcast_snapshot() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();

    let updates = [
        ("search_engine", "Kagi"),
        ("layout", "UnifiedSidebar"),
        ("accent_rgb", "#3656c6"),
        ("shield_mode", "Strict"),
        ("filter_list.EasyList", "false"),
        ("filter_list.FanboyAnnoyance", "true"),
        ("theme", "System"),
        ("autoplay_policy", "BlockAll"),
        ("crash_report_endpoint", "https://crashes.example/upload"),
    ];
    for (key, value) in updates {
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: key.to_owned(),
                value: value.to_owned(),
            },
        )
        .await;
    }

    assert_eq!(control_state.settings.search_engine, SearchEngine::Kagi);
    assert_eq!(
        control_state.settings.layout,
        LayoutPreference::UnifiedSidebar
    );
    assert_eq!(control_state.settings.accent_rgb, [0x36, 0x56, 0xc6]);
    assert_eq!(
        control_state.settings.content_blocking.shield_mode,
        ShieldMode::Strict
    );
    assert!(
        !control_state
            .settings
            .content_blocking
            .enabled_lists
            .contains(&FilterListKind::EasyList)
    );
    assert!(
        control_state
            .settings
            .content_blocking
            .enabled_lists
            .contains(&FilterListKind::FanboyAnnoyance)
    );
    assert_eq!(control_state.settings.theme, ThemePreference::System);
    assert_eq!(
        control_state.settings.autoplay_policy,
        AutoplayPolicy::BlockAll
    );
    assert_eq!(
        control_state.settings.crash_report_endpoint.as_deref(),
        Some("https://crashes.example/upload")
    );

    let host_snap = state.commands().get_settings().expect("get_settings");
    assert_eq!(host_snap.settings, control_state.settings);

    let mut last_snapshot = None;
    while let Ok(ev) = rx.try_recv() {
        if let HostEvent::StateSnapshot {
            uri,
            revision,
            payload_json,
        } = ev
            && uri == "state://browser/settings"
            && revision > 0
        {
            last_snapshot = Some(payload_json);
        }
    }
    let payload = last_snapshot.expect("expected StateSnapshot for state://browser/settings");
    let parsed: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
    assert_eq!(parsed["settings"]["search_engine"], "Kagi");
    assert_eq!(parsed["settings"]["layout"], "UnifiedSidebar");
    assert_eq!(parsed["settings"]["theme"], "System");
}

#[tokio::test]
async fn set_zoom_and_toggle_split_pane_update_state_and_broadcast_snapshots() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();
    let (human, opts) = (ActorContext::Human, ExecOptions::default());
    let cmd = state.commands();
    let mut ids = Vec::new();
    for url in ["https://example.com/", "https://example.org/"] {
        ids.push(
            cmd.create_tab(&human, DESKTOP_WINDOW_ID, None, url, &opts)
                .await
                .expect("tab")
                .tab_id,
        );
    }
    let tid = ids[0];

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SetZoom {
            tab_id: tid,
            delta_milli: 250,
        },
    )
    .await;
    // Clamping check: subtracting 2000 from 1250 clamps to 250.
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SetZoom {
            tab_id: tid,
            delta_milli: -2000,
        },
    )
    .await;
    // Delta +1000 is a normal relative delta (no magic reset sentinel): 250 + 1000 = 1250.
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SetZoom {
            tab_id: tid,
            delta_milli: 1000,
        },
    )
    .await;
    // Explicit ResetZoom resets zoom cleanly back to 1000 (100%).
    assert!(crate::desktop_settings::is_allowed_desktop_control_command(
        &ShellControlCommand::ResetZoom { tab_id: tid }
    ));
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::ResetZoom { tab_id: tid },
    )
    .await;

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::ToggleSplitPane { window_id: 1 },
    )
    .await;
    assert!(state.ui_split_tree().is_some());

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::ToggleSplitPane { window_id: 1 },
    )
    .await;
    assert!(state.ui_split_tree().is_none());

    let mut snapshots = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let HostEvent::StateSnapshot {
            uri,
            revision,
            payload_json,
        } = ev
            && uri == "state://browser/ui"
            && revision > 0
        {
            snapshots.push(payload_json);
        }
    }
    assert_eq!(snapshots.len(), 6);
    let first: serde_json::Value = serde_json::from_str(&snapshots[0]).expect("valid json");
    assert_eq!(first["tab_id"], tid);
    assert_eq!(first["zoom_milli"], 1250);
    let plus_thousand: serde_json::Value = serde_json::from_str(&snapshots[2]).expect("valid json");
    assert_eq!(plus_thousand["tab_id"], tid);
    assert_eq!(plus_thousand["zoom_milli"], 1250);
    let reset: serde_json::Value = serde_json::from_str(&snapshots[3]).expect("valid json");
    assert_eq!(reset["tab_id"], tid);
    assert_eq!(reset["zoom_milli"], 1000);
}

#[test]
fn open_external_url_allows_http_https_and_rejects_unsafe_schemes() {
    assert_eq!(
        validate_external_url("https://example.com/docs?q=1").expect("https allowed"),
        "https://example.com/docs?q=1"
    );
    assert_eq!(
        validate_external_url("http://example.org:8080/").expect("http allowed"),
        "http://example.org:8080/"
    );
    for rejected in [
        "",
        "   ",
        "view-source:https://example.com/",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<h1>x</h1>",
        "browsr://settings",
        "https://",
        "https:///missing-host",
        "https://example.com/\nnewline",
    ] {
        assert!(
            validate_external_url(rejected).is_err(),
            "expected OpenExternalUrl rejection for `{rejected}`"
        );
    }
}

#[tokio::test]
async fn bookmark_settings_update_broadcasts_bookmarks_snapshot() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "bookmark.add".to_owned(),
            value: r#"{"url":"https://example.test/bm","title":"BM"}"#.to_owned(),
        },
    )
    .await;

    let mut found = false;
    while let Ok(ev) = rx.try_recv() {
        if let HostEvent::StateSnapshot {
            uri,
            revision,
            payload_json,
        } = ev
            && uri == "state://browser/bookmarks"
            && revision > 0
        {
            let parsed: serde_json::Value =
                serde_json::from_str(&payload_json).expect("valid json");
            assert!(parsed["bookmarks"].is_array());
            found = true;
        }
    }
    assert!(found, "expected state://browser/bookmarks snapshot");
    assert!(crate::desktop_settings::is_allowed_desktop_control_command(
        &ShellControlCommand::OpenExternalUrl {
            url: "https://example.test".to_owned(),
            activation_token: None,
        }
    ));
}

#[tokio::test]
async fn agent_control_takeover_pause_resume_disconnect_updates_arbiter() {
    let (state, tx, _rx) = test_state();
    let mut control_state = DesktopControlState::default();
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            "about:blank",
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::AgentControl {
            action: "takeover".to_owned(),
        },
    )
    .await;
    let after_takeover = state.get_tab(tab.tab_id).await.expect("get_tab");
    assert_eq!(after_takeover.arbiter.owner(), ControlOwner::Human);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::AgentControl {
            action: "resume".to_owned(),
        },
    )
    .await;
    let after_resume = state.get_tab(tab.tab_id).await.expect("get_tab");
    assert_ne!(after_resume.arbiter.owner(), ControlOwner::Human);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::AgentControl {
            action: "pause".to_owned(),
        },
    )
    .await;
    let after_pause = state.get_tab(tab.tab_id).await.expect("get_tab");
    assert_eq!(after_pause.arbiter.owner(), ControlOwner::Human);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::AgentControl {
            action: "disconnect".to_owned(),
        },
    )
    .await;
    let after_disconnect = state.get_tab(tab.tab_id).await.expect("get_tab");
    assert!(after_disconnect.surface_token.is_none());
}

#[tokio::test]
async fn sync_and_extension_commands_dispatch_without_panicking() {
    let (state, tx, _rx) = test_state();
    let mut control_state = DesktopControlState::default();
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SyncConfigure {
            enabled: true,
            backend: "local_dir".to_owned(),
            endpoint: None,
            token_ref: None,
            allow_loopback_http: false,
        },
    )
    .await;
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SyncTrigger,
    )
    .await;
    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::ExtensionSetEnabled {
            id: "missing-ext".to_owned(),
            enabled: false,
        },
    )
    .await;
}

#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_configure_local_backend_and_trigger_emit_state_changed() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();
    let sync_dir = std::env::temp_dir().join(format!(
        "axp-desktop-sync-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&sync_dir).expect("create sync temp dir");

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SyncConfigure {
            enabled: true,
            backend: "local_dir".to_owned(),
            endpoint: Some(sync_dir.to_string_lossy().into_owned()),
            token_ref: None,
            allow_loopback_http: false,
        },
    )
    .await;
    let status = state.subsystems().sync_status().expect("sync_status");
    assert!(status.configured);
    assert_eq!(status.backend, "local_dir");

    let mut saw_config_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/sync" && revision > 0)
        {
            saw_config_event = true;
        }
    }
    assert!(
        saw_config_event,
        "expected StateChanged for state://browser/sync after SyncConfigure"
    );

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SyncTrigger,
    )
    .await;
    let mut saw_trigger_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, HostEvent::StateChanged { ref uri, revision } if uri == "state://browser/sync" && revision > 0)
        {
            saw_trigger_event = true;
        }
    }
    assert!(
        saw_trigger_event,
        "expected StateChanged for state://browser/sync after SyncTrigger"
    );

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SyncConfigure {
            enabled: false,
            backend: "local_dir".to_owned(),
            endpoint: None,
            token_ref: None,
            allow_loopback_http: false,
        },
    )
    .await;
    let disabled = state.subsystems().sync_status().expect("sync_status");
    assert!(!disabled.configured);

    let _ = std::fs::remove_dir_all(&sync_dir);
}

#[test]
fn default_tab_url_respects_onboarding_and_home_url() {
    let mut settings = browsr_proto::BrowserSettings::default();
    assert!(!settings.onboarding_completed);
    assert_eq!(
        resolve_default_tab_url(&settings),
        browsr_proto::WELCOME_URL
    );

    settings.onboarding_completed = true;
    assert_eq!(
        resolve_default_tab_url(&settings),
        crate::desktop_settings::HOME_URL
    );

    settings.home_url = "   ".to_owned();
    assert_eq!(
        resolve_default_tab_url(&settings),
        crate::desktop_settings::HOME_URL
    );

    settings.home_url = "https://example.org/start".to_owned();
    assert_eq!(
        resolve_default_tab_url(&settings),
        "https://example.org/start"
    );
}

#[tokio::test]
async fn switch_workspace_is_whitelisted_and_broadcasts_state_snapshot() {
    let cmd = ShellControlCommand::SwitchWorkspace {
        profile_id: "default".to_owned(),
        workspace_id: "work".to_owned(),
        tab_id: None,
    };
    assert!(crate::desktop_settings::is_allowed_desktop_control_command(
        &cmd
    ));

    let (state, tx, mut rx) = test_state();
    let (human, opts) = (ActorContext::Human, ExecOptions::default());
    let ws = state
        .commands()
        .create_workspace(&human, "Work", &[], &[], true, &opts)
        .await
        .expect("ws");
    let tab = state
        .commands()
        .create_tab(
            &human,
            DESKTOP_WINDOW_ID,
            Some("default"),
            "https://example.com",
            &opts,
        )
        .await
        .expect("tab");

    let focused = apply_switch_workspace(
        &state,
        Some(&tx),
        &ws.id,
        Some(tab.tab_id),
        &ExecOptions::default(),
    )
    .await;
    assert_eq!(focused, Some(tab.tab_id));

    let mut saw_snapshot = false;
    while let Ok(ev) = rx.try_recv() {
        if let HostEvent::StateSnapshot {
            uri, payload_json, ..
        } = ev
            && uri == "state://browser/workspaces"
        {
            let parsed: serde_json::Value =
                serde_json::from_str(&payload_json).expect("valid workspaces json");
            let has_work = parsed["workspaces"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|w| w["id"] == ws.id && w["active"] == true));
            assert!(
                has_work,
                "expected active workspace '{}' in {payload_json}",
                ws.id
            );
            saw_snapshot = true;
        }
    }
    assert!(
        saw_snapshot,
        "expected HostEvent::StateSnapshot for state://browser/workspaces"
    );
}

#[tokio::test]
async fn extra_desktop_settings_apply_persist_and_broadcast_snapshot() {
    let (state, tx, mut rx) = test_state();
    let mut control_state = DesktopControlState::default();

    let updates = [
        ("last_tab_close_behavior", "close_window"),
        ("bookmarks_bar", "true"),
        ("sidebar_mode", "compact"),
        ("open_on_startup", "continue_session"),
        ("confirm_before_closing", "false"),
        ("toolbar_density", "comfortable"),
        ("show_tab_previews", "false"),
        ("restore_pinned_tabs", "false"),
    ];
    for (key, value) in updates {
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: key.to_owned(),
                value: value.to_owned(),
            },
        )
        .await;
    }

    assert_eq!(
        control_state.settings.last_tab_close_behavior,
        LastTabCloseBehavior::CloseWindow
    );
    assert!(control_state.extra.bookmarks_bar);
    assert_eq!(control_state.extra.sidebar_mode, "compact");
    assert_eq!(control_state.extra.open_on_startup, "continue_session");
    assert!(!control_state.extra.confirm_before_closing);
    assert_eq!(control_state.extra.toolbar_density, "comfortable");
    assert!(!control_state.extra.show_tab_previews);
    assert!(!control_state.extra.restore_pinned_tabs);

    // Toggle bookmarks_bar and sidebar_mode.
    for (key, value) in [
        ("bookmarks_bar", "toggle"),
        ("sidebar_mode", "auto_hide"),
        ("sidebar_mode", "collapsed"),
        ("sidebar_mode", "expanded"),
        ("last_tab_close_behavior", "show_home_page"),
    ] {
        apply_control_command(
            &state,
            &mut control_state,
            Some(&tx),
            ShellControlCommand::SettingsUpdate {
                key: key.to_owned(),
                value: value.to_owned(),
            },
        )
        .await;
    }
    assert!(!control_state.extra.bookmarks_bar);
    assert_eq!(control_state.extra.sidebar_mode, "expanded");
    assert_eq!(
        control_state.settings.last_tab_close_behavior,
        LastTabCloseBehavior::ShowHomePage
    );

    let reloaded = DesktopControlState::from_host_state(&state, None);
    assert_eq!(
        reloaded.settings.last_tab_close_behavior,
        LastTabCloseBehavior::ShowHomePage
    );
    assert_eq!(reloaded.extra.open_on_startup, "continue_session");
    assert_eq!(reloaded.extra.toolbar_density, "comfortable");
    assert!(!reloaded.extra.show_tab_previews);

    let mut last_snapshot = None;
    while let Ok(ev) = rx.try_recv() {
        if let HostEvent::StateSnapshot {
            uri, payload_json, ..
        } = ev
            && uri == "state://browser/settings"
        {
            last_snapshot = Some(payload_json);
        }
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&last_snapshot.expect("settings snapshot")).expect("valid json");
    assert_eq!(parsed["last_tab_close_behavior"], "show_home_page");
    assert_eq!(parsed["bookmarks_bar"], false);
    assert_eq!(parsed["sidebar_mode"], "expanded");
    assert_eq!(parsed["open_on_startup"], "continue_session");
    assert_eq!(parsed["toolbar_density"], "comfortable");
    assert_eq!(parsed["settings"]["sidebar_mode"], "expanded");
}

#[tokio::test]
async fn tab_mute_and_bookmark_settings_update_host_authoritatively() {
    let (state, tx, _rx) = test_state();
    let mut control_state = DesktopControlState::default();
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            Some("default"),
            "https://www.google.com/",
            &ExecOptions::default(),
        )
        .await
        .expect("create tab");
    assert!(!state.get_tab(tab.tab_id).await.expect("get tab").muted);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "tab.mute".to_owned(),
            value: "toggle".to_owned(),
        },
    )
    .await;
    assert!(state.get_tab(tab.tab_id).await.expect("get tab").muted);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "tab.mute".to_owned(),
            value: "false".to_owned(),
        },
    )
    .await;
    assert!(!state.get_tab(tab.tab_id).await.expect("get tab").muted);

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "bookmark.add".to_owned(),
            value: r#"{"url":"https://www.google.com/","title":"Google","folder":"search"}"#
                .to_owned(),
        },
    )
    .await;
    let saved = state
        .commands()
        .list_bookmarks(None)
        .expect("list bookmarks");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].url, "https://www.google.com/");
    assert_eq!(saved[0].title, "Google");

    apply_control_command(
        &state,
        &mut control_state,
        Some(&tx),
        ShellControlCommand::SettingsUpdate {
            key: "bookmark.remove".to_owned(),
            value: "https://www.google.com/".to_owned(),
        },
    )
    .await;
    let after = state
        .commands()
        .list_bookmarks(None)
        .expect("list bookmarks");
    assert!(after.is_empty());
}

#[tokio::test]
async fn close_last_tab_respects_last_tab_close_behavior() {
    let (state, _tx, _rx) = test_state();
    let mut control_state = DesktopControlState::default();
    let opts = ExecOptions::default();

    let t1 = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            Some("default"),
            "https://www.google.com/",
            &opts,
        )
        .await
        .expect("create t1");

    // Default ShowHomePage: closing the last tab opens browsr://home.
    let replacement = close_tab_with_policy(&state, &control_state, "default", t1.tab_id).await;
    let tabs = state.commands().list_tabs(None).await;
    assert_eq!(tabs.len(), 1);
    assert_eq!(replacement, Some(tabs[0].tab_id));
    assert_eq!(tabs[0].url, HOME_URL);

    // CloseWindow: closing the last tab leaves 0 tabs.
    control_state.settings.last_tab_close_behavior = LastTabCloseBehavior::CloseWindow;
    let after_close =
        close_tab_with_policy(&state, &control_state, "default", tabs[0].tab_id).await;
    assert!(after_close.is_none());
    assert!(state.commands().list_tabs(None).await.is_empty());
}

#[tokio::test]
async fn tab_title_fallback_and_enriched_snapshot_never_show_about_blank() {
    assert_eq!(
        resolve_tab_title("Google", "https://www.google.com/"),
        "Google"
    );
    assert_eq!(
        resolve_tab_title("", "https://www.google.com/"),
        "google.com"
    );
    assert_eq!(
        resolve_tab_title("about:blank", "https://www.google.com/"),
        "google.com"
    );
    assert_eq!(resolve_tab_title("", "browsr://home"), "New Tab");
    assert_eq!(
        resolve_tab_title("browsr://home", "browsr://home"),
        "New Tab"
    );
    assert_eq!(
        resolve_tab_title("about:blank", "browsr://settings"),
        "Settings"
    );
    assert_eq!(resolve_tab_title("", "about:blank"), "New Tab");

    let (state, _tx, _rx) = test_state();
    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            Some("default"),
            "https://www.google.com/",
            &ExecOptions::default(),
        )
        .await
        .expect("create tab");
    let raw = state
        .build_state_snapshot("state://browser/tabs")
        .await
        .expect("raw tabs snapshot");
    let enriched =
        crate::desktop_settings::enrich_tabs_snapshot_json(&state, &HashMap::new(), &raw).await;
    let parsed: serde_json::Value = serde_json::from_str(&enriched).expect("valid json");
    let tabs = parsed["tabs"].as_array().expect("tabs array");
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0]["tab_id"], tab.tab_id);
    let title = tabs[0]["title"].as_str().expect("title string");
    assert!(!title.is_empty());
    assert_ne!(title, "about:blank");
}
