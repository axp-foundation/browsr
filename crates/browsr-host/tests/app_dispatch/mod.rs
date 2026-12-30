//! Integration tests for [`HostAppDispatcher`] implementing [`browsr_app::AppDispatcher`].

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use browsr_app::{
    ActorContext, AgentControlAction, AppDispatcher, AppError, BookmarkCommand, BrowserCommand,
    BrowserQuery, CommandContext, HistoryClearScope, QueryResponse,
};
use browsr_host::{
    BrowserServerOptions, BrowserServerState, HostAppDispatcher, InProcessTestAdapter,
};
use browsr_store::{BrowserStore, ExtensionRecord};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_dispatcher(
    label: &str,
) -> Result<(HostAppDispatcher<InProcessTestAdapter>, std::path::PathBuf), Box<dyn std::error::Error>>
{
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "browsr-app-dispatch-{label}-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir)?;
    let store = Arc::new(BrowserStore::open(dir.join("storage.redb"))?);
    let state = Arc::new(BrowserServerState::with_options(
        Arc::new(InProcessTestAdapter::new()),
        BrowserServerOptions {
            durable_store: Some(store),
            state_dir: Some(dir.clone()),
            ..BrowserServerOptions::default()
        },
    )?);
    Ok((HostAppDispatcher::new(state), dir))
}

#[tokio::test]
async fn set_setting_dry_run_and_revision_conflict() -> TestResult {
    let (disp, dir) = make_dispatcher("settings")?;
    let dry = CommandContext {
        dry_run: true,
        ..CommandContext::human()
    };
    let preview = disp
        .execute(
            BrowserCommand::SetSetting {
                key: "search_engine".to_owned(),
                value: json!("Kagi"),
            },
            dry,
        )
        .await?;
    assert!(preview.dry_run);
    assert_eq!(preview.previous_revision, preview.new_revision);
    assert!(preview.events.is_empty());

    let committed = disp
        .execute(
            BrowserCommand::SetSetting {
                key: "search_engine".to_owned(),
                value: json!("Kagi"),
            },
            CommandContext::human(),
        )
        .await?;
    assert!(!committed.dry_run);
    assert!(committed.new_revision > committed.previous_revision);

    let conflict = disp
        .execute(
            BrowserCommand::SetSetting {
                key: "search_engine".to_owned(),
                value: json!("Brave"),
            },
            CommandContext {
                expected_revision: Some(999_999),
                ..CommandContext::human()
            },
        )
        .await
        .err()
        .ok_or("expected revision conflict")?;
    assert!(matches!(conflict, AppError::RevisionConflict { .. }));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn bookmark_history_extension_and_human_control_guard() -> TestResult {
    let (disp, dir) = make_dispatcher("domains")?;
    if let Some(store) = disp.state().durable_store() {
        store.put_extension(&ExtensionRecord {
            id: "ext-1".to_owned(),
            name: "Test Ext".to_owned(),
            version: "1.0.0".to_owned(),
            enabled: false,
            permissions: Vec::new(),
            config: json!({}),
            installed_at_ms: 0,
        })?;
    }
    let ext_receipt = disp
        .execute(
            BrowserCommand::ExtensionSetEnabled {
                id: "ext-1".to_owned(),
                enabled: true,
            },
            CommandContext::human(),
        )
        .await?;
    assert_eq!(ext_receipt.command_name, "extensions.set_enabled");
    assert!(
        disp.state()
            .durable_store()
            .and_then(|s| s.get_extension("ext-1").ok().flatten())
            .is_some_and(|e| e.enabled)
    );

    disp.execute(
        BrowserCommand::BookmarkMutate(BookmarkCommand::Add {
            url: "https://example.test/".to_owned(),
            title: Some("Example".to_owned()),
            folder: None,
        }),
        CommandContext::human(),
    )
    .await?;
    let cleared = disp
        .execute(
            BrowserCommand::HistoryClear {
                scope: HistoryClearScope::All,
            },
            CommandContext::human(),
        )
        .await?;
    assert_eq!(cleared.command_name, "history.clear");

    let created = disp
        .execute(
            BrowserCommand::CreateTab {
                window_id: 1,
                url: Some("https://example.test/".to_owned()),
                background: false,
            },
            CommandContext::human(),
        )
        .await?;
    let tab_id = disp.state().active_tab_id(1).ok_or("missing active tab")?;
    assert_eq!(created.command_name, "tabs.create");

    disp.execute(
        BrowserCommand::AgentControl {
            tab_id,
            action: AgentControlAction::Takeover,
        },
        CommandContext::human(),
    )
    .await?;
    let refused = disp
        .execute(
            BrowserCommand::SetTabZoom {
                tab_id,
                delta_milli: 100,
            },
            CommandContext {
                actor: ActorContext::agent(42),
                ..CommandContext::human()
            },
        )
        .await
        .err()
        .ok_or("agent zoom must fail under human control")?;
    assert!(matches!(refused, AppError::HumanControlActive { .. }));

    let zoom_q = disp.query(BrowserQuery::GetTabZoom { tab_id }).await?;
    assert!(matches!(
        zoom_q,
        QueryResponse::TabZoom {
            zoom_milli: 1000,
            ..
        }
    ));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn zoom_is_authoritative_per_tab_and_resets_cleanly() -> TestResult {
    let (disp, dir) = make_dispatcher("zoom-isolation")?;
    let t1 = disp
        .state()
        .commands()
        .create_tab(
            &browsr_host::ActorContext::Human,
            1,
            None,
            "https://one.test/",
            &browsr_host::ExecOptions::default(),
        )
        .await?
        .tab_id;
    let t2 = disp
        .state()
        .commands()
        .create_tab(
            &browsr_host::ActorContext::Human,
            1,
            None,
            "https://two.test/",
            &browsr_host::ExecOptions::default(),
        )
        .await?
        .tab_id;

    let r1 = disp
        .execute(
            BrowserCommand::SetTabZoom {
                tab_id: t1,
                delta_milli: 1000,
            },
            CommandContext::human(),
        )
        .await?;
    assert_eq!(r1.command_name, "ui.set_zoom");
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t1 }).await?,
        QueryResponse::TabZoom {
            tab_id: t1,
            zoom_milli: 2000
        }
    );
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t2 }).await?,
        QueryResponse::TabZoom {
            tab_id: t2,
            zoom_milli: 1000
        }
    );

    disp.execute(
        BrowserCommand::ResetTabZoom { tab_id: t1 },
        CommandContext::human(),
    )
    .await?;
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t1 }).await?,
        QueryResponse::TabZoom {
            tab_id: t1,
            zoom_milli: 1000
        }
    );

    // Fresh dispatcher over the same BrowserServerState sees identical authoritative zoom.
    let disp2 = HostAppDispatcher::new(Arc::clone(disp.state()));
    disp2
        .execute(
            BrowserCommand::SetTabZoom {
                tab_id: t1,
                delta_milli: 250,
            },
            CommandContext::human(),
        )
        .await?;
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t1 }).await?,
        QueryResponse::TabZoom {
            tab_id: t1,
            zoom_milli: 1250
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn inspect_query_routes_through_app_dispatcher() -> TestResult {
    let (disp, dir) = make_dispatcher("inspect")?;
    let req = browsr_proto::InspectRequest::new(1, browsr_proto::InspectStage::Dom);
    let err = disp
        .query(BrowserQuery::Inspect(req))
        .await
        .err()
        .ok_or("expected default adapter inspect error")?;
    assert!(err.to_string().contains("zero-raster inspect"));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn axp_zoom_theme_split_and_host_chrome_state_single_authority() -> TestResult {
    let (disp, dir) = make_dispatcher("single-authority")?;
    let state = Arc::clone(disp.state());

    // Unknown tab_id MUST fail zoom instead of silently succeeding.
    assert!(
        disp.execute(
            BrowserCommand::SetTabZoom {
                tab_id: 9999,
                delta_milli: 100,
            },
            CommandContext::human(),
        )
        .await
        .is_err()
    );

    // Create 2 tabs and toggle split pane across two separate dispatcher instances.
    let _t1 = state
        .commands()
        .open_sleeping_tab(1, None, "https://one.example/")
        .await?;
    let t2 = state
        .commands()
        .open_sleeping_tab(1, None, "https://two.example/")
        .await?;
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    assert!(state.ui_split_tree().is_some());
    let disp2 = HostAppDispatcher::new(Arc::clone(&state));
    disp2
        .execute(
            BrowserCommand::ToggleSplitPane { window_id: 1 },
            CommandContext::human(),
        )
        .await?;
    assert!(state.ui_split_tree().is_none());

    // AXP shortcut zoom.in updates authoritative tab zoom and advances revision.
    if let Ok(grants) = state.subsystems().agent_grants().lock() {
        grants.grant_session(
            state.active_session_id(),
            browsr_proto::AgentGrantScope {
                allowed_profiles: ["default".to_owned()].into(),
                allowed_workspaces: ["*".to_owned()].into(),
                origin_patterns: vec!["*".to_owned()],
                capabilities: [browsr_proto::BROWSER_UI_SHORTCUT_INVOKE.to_owned()].into(),
                modalities: [browsr_proto::ModalityKind::Semantic].into(),
                max_actions: None,
                transfer_root: None,
            },
        );
    }
    let rev_before = state.uri_revision("state://browser/ui");
    let _ = browsr_host::dispatch_browser_capability(
        &state,
        browsr_proto::BROWSER_UI_SHORTCUT_INVOKE,
        &json!({ "shortcut": "ctrl+=" }),
    )
    .await?;
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t2 }).await?,
        QueryResponse::TabZoom {
            tab_id: t2,
            zoom_milli: 1100
        }
    );
    assert!(state.uri_revision("state://browser/ui") > rev_before);

    // AXP theme toggle flips theme_dark once cleanly via HostAppDispatcher.
    let dark_before = state.commands().get_settings()?.theme_dark;
    let _ = browsr_host::dispatch_browser_capability(
        &state,
        browsr_proto::BROWSER_UI_SHORTCUT_INVOKE,
        &json!({ "shortcut": "ctrl+shift+d" }),
    )
    .await?;
    assert_eq!(state.commands().get_settings()?.theme_dark, !dark_before);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn host_chrome_state_setters_and_show_home_button_flow_into_ui_snapshot() -> TestResult {
    let (disp, dir) = make_dispatcher("chrome-state")?;
    let state = Arc::clone(disp.state());
    let t1 = state
        .commands()
        .open_sleeping_tab(1, None, "https://one.example/")
        .await?;
    let t2 = state
        .commands()
        .open_sleeping_tab(1, None, "https://two.example/")
        .await?;
    let split = browsr_ui::SplitNode::Split {
        axis: browsr_ui::SplitAxis::Horizontal,
        ratio_milli: browsr_ui::SplitNode::DEFAULT_RATIO_MILLI,
        first: Box::new(browsr_ui::SplitNode::Leaf { tab_id: t1 }),
        second: Box::new(browsr_ui::SplitNode::Leaf { tab_id: t2 }),
    };
    state.set_ui_window_id(7);
    state.set_ui_split_tree(Some(split.clone()));
    state.set_ui_devtools_dock(browsr_ui::DevToolsDock::Right);
    state.set_ui_profile_rows(vec![browsr_ui::ProfileRowInput {
        id: "work".to_owned(),
        name: "Work".to_owned(),
    }]);
    disp.execute(
        BrowserCommand::SetSetting {
            key: "show_home_button".to_owned(),
            value: json!(false),
        },
        CommandContext::human(),
    )
    .await?;
    assert_eq!(state.ui_window_id(), 7);
    assert_eq!(state.ui_split_tree(), Some(split));
    assert_eq!(state.ui_devtools_dock(), browsr_ui::DevToolsDock::Right);
    let snap = disp
        .query(BrowserQuery::ReadStateSnapshot {
            uri: "state://browser/ui".to_owned(),
        })
        .await?;
    let QueryResponse::JsonSnapshot { payload, .. } = snap else {
        return Err("expected JsonSnapshot".into());
    };
    assert!(payload["layout"]["home_button"].is_null());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn multi_window_split_and_tab_switch_zoom_sync() -> TestResult {
    let (disp, dir) = make_dispatcher("multi-win-split-zoom")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();

    // Dry-run SetTabZoom on nonexistent tab must fail.
    let dry_err = disp
        .execute(
            BrowserCommand::SetTabZoom {
                tab_id: 9999,
                delta_milli: 100,
            },
            CommandContext {
                dry_run: true,
                ..CommandContext::human()
            },
        )
        .await;
    assert!(dry_err.is_err());

    // Toggling split with only 1 tab in window 1 must fail.
    let t1 = state
        .commands()
        .open_sleeping_tab(1, None, "https://one.example/")
        .await?;
    assert!(
        disp.execute(
            BrowserCommand::ToggleSplitPane { window_id: 1 },
            CommandContext::human(),
        )
        .await
        .is_err()
    );
    let t2 = state
        .commands()
        .open_sleeping_tab(1, None, "https://two.example/")
        .await?;
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    assert!(state.ui_split_tree_for_window(1).is_some());
    assert!(state.ui_split_tree_for_window(2).is_none());

    // Switching between a 150% tab and a 100% tab syncs UiState.zoom_milli immediately.
    disp.execute(
        BrowserCommand::SetTabZoom {
            tab_id: t1,
            delta_milli: 500,
        },
        CommandContext::human(),
    )
    .await?;
    state.commands().activate_tab(&human, 1, t2, &opts).await?;
    let snap2 = disp
        .query(BrowserQuery::ReadStateSnapshot {
            uri: "state://browser/ui".to_owned(),
        })
        .await?;
    let QueryResponse::JsonSnapshot { payload: p2, .. } = snap2 else {
        return Err("expected JsonSnapshot".into());
    };
    assert_eq!(p2["state"]["zoom_milli"], 1000);
    state.commands().activate_tab(&human, 1, t1, &opts).await?;
    let snap1 = disp
        .query(BrowserQuery::ReadStateSnapshot {
            uri: "state://browser/ui".to_owned(),
        })
        .await?;
    let QueryResponse::JsonSnapshot { payload: p1, .. } = snap1 else {
        return Err("expected JsonSnapshot".into());
    };
    assert_eq!(p1["state"]["zoom_milli"], 1500);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn closing_background_tab_preserves_active_tab_zoom_and_prunes_closed_entry() -> TestResult {
    let (disp, dir) = make_dispatcher("bg-close-zoom")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();

    let _t1 = state
        .commands()
        .open_sleeping_tab(1, None, "https://one.example/")
        .await?;
    let t2 = state
        .commands()
        .open_sleeping_tab(1, None, "https://two.example/")
        .await?;
    let t3 = state
        .commands()
        .open_sleeping_tab(1, None, "https://three.example/")
        .await?;
    disp.execute(
        BrowserCommand::SetTabZoom {
            tab_id: t2,
            delta_milli: 250,
        },
        CommandContext::human(),
    )
    .await?;
    disp.execute(
        BrowserCommand::SetTabZoom {
            tab_id: t3,
            delta_milli: 500,
        },
        CommandContext::human(),
    )
    .await?;
    state.commands().activate_tab(&human, 1, t3, &opts).await?;

    state.commands().remove_tab(&human, t2, &opts).await?;
    let snap = disp
        .query(BrowserQuery::ReadStateSnapshot {
            uri: "state://browser/ui".to_owned(),
        })
        .await?;
    let QueryResponse::JsonSnapshot { payload, .. } = snap else {
        return Err("expected JsonSnapshot".into());
    };
    assert_eq!(payload["state"]["zoom_milli"], 1500);
    assert_eq!(
        disp.query(BrowserQuery::GetTabZoom { tab_id: t2 }).await?,
        QueryResponse::TabZoom {
            tab_id: t2,
            zoom_milli: 1000
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn split_dry_run_rejects_single_tab_window() -> TestResult {
    let (disp, dir) = make_dispatcher("split-dry-run-one-tab")?;
    let state = Arc::clone(disp.state());
    let _t1 = state
        .commands()
        .open_sleeping_tab(1, None, "https://only.example/")
        .await?;
    let err = disp
        .execute(
            BrowserCommand::ToggleSplitPane { window_id: 1 },
            CommandContext {
                dry_run: true,
                ..CommandContext::human()
            },
        )
        .await;
    assert!(err.is_err());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
