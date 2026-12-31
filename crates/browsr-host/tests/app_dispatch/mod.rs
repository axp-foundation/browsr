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

struct RecordingViewportAdapter {
    inner: InProcessTestAdapter,
    calls: std::sync::Mutex<Vec<(u64, u32, u32)>>,
    event_log: std::sync::Mutex<Vec<String>>,
    fail_next: std::sync::atomic::AtomicBool,
    fail_on_call: std::sync::atomic::AtomicUsize,
    fail_on_calls: std::sync::Mutex<std::collections::BTreeSet<usize>>,
    call_count: std::sync::atomic::AtomicUsize,
}

impl RecordingViewportAdapter {
    fn new() -> Self {
        Self {
            inner: InProcessTestAdapter::new(),
            calls: std::sync::Mutex::new(Vec::new()),
            event_log: std::sync::Mutex::new(Vec::new()),
            fail_next: std::sync::atomic::AtomicBool::new(false),
            fail_on_call: std::sync::atomic::AtomicUsize::new(0),
            fail_on_calls: std::sync::Mutex::new(std::collections::BTreeSet::new()),
            call_count: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn take_calls(&self) -> Vec<(u64, u32, u32)> {
        self.call_count
            .store(0, std::sync::atomic::Ordering::Release);
        self.calls
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn take_event_log(&self) -> Vec<String> {
        self.event_log
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn fail_on_nth_call(&self, nth: usize) {
        self.call_count
            .store(0, std::sync::atomic::Ordering::Release);
        self.fail_on_call
            .store(nth, std::sync::atomic::Ordering::Release);
        if let Ok(mut g) = self.fail_on_calls.lock() {
            g.clear();
        }
    }

    fn fail_on_nth_calls(&self, calls: &[usize]) {
        self.call_count
            .store(0, std::sync::atomic::Ordering::Release);
        self.fail_on_call
            .store(0, std::sync::atomic::Ordering::Release);
        if let Ok(mut g) = self.fail_on_calls.lock() {
            g.clear();
            g.extend(calls.iter().copied());
        }
    }
}

impl browsr_host::EngineAdapter for RecordingViewportAdapter {
    async fn open_url(
        &self,
        tab_id: u64,
        url: &str,
    ) -> Result<browsr_host::NavigatedState, browsr_host::HostError> {
        self.inner.open_url(tab_id, url).await
    }
    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<browsr_host::NavigatedState, browsr_host::HostError> {
        self.inner.navigate(tab_id, frame_id, url).await
    }
    async fn watermark(
        &self,
        frame_id: u64,
    ) -> Result<browsr_host::WatermarkState, browsr_host::HostError> {
        self.inner.watermark(frame_id).await
    }
    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<browsr_host::SettledState, browsr_host::HostError> {
        self.inner
            .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
            .await
    }
    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<browsr_ipc::WireObservation, browsr_host::HostError> {
        self.inner.observe(frame_id, since_cursor, max_nodes).await
    }
    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<browsr_ipc::WireNodeRef>, browsr_host::HostError> {
        self.inner.find(frame_id, query, limit).await
    }
    async fn act(
        &self,
        req: browsr_host::ActRequest,
    ) -> Result<browsr_host::ActionResult, browsr_host::HostError> {
        self.inner.act(req).await
    }
    async fn push_control_generation(&self, g: u64) -> Result<u64, browsr_host::HostError> {
        self.inner.push_control_generation(g).await
    }
    async fn set_page_size(&self, w: u32, h: u32) -> Result<(), browsr_host::HostError> {
        if let Ok(mut g) = self.event_log.lock() {
            g.push(format!("page_size:{w}x{h}"));
        }
        self.inner.set_page_size(w, h).await
    }
    async fn set_frame_viewport(
        &self,
        frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<(), browsr_host::HostError> {
        if let Ok(mut g) = self.event_log.lock() {
            g.push(format!("viewport:{frame_id}:{width}x{height}"));
        }
        let nth = self
            .call_count
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let fail_at = self.fail_on_call.load(std::sync::atomic::Ordering::Acquire);
        let fail_set = self
            .fail_on_calls
            .lock()
            .map(|g| g.contains(&nth))
            .unwrap_or(false);
        if (fail_at != 0 && nth == fail_at)
            || fail_set
            || self
                .fail_next
                .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(browsr_host::HostError::Ipc(
                "injected set_frame_viewport failure".to_owned(),
            ));
        }
        if let Ok(mut g) = self.calls.lock() {
            g.push((frame_id, width, height));
        }
        Ok(())
    }
    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<browsr_host::CaptureResult, browsr_host::HostError> {
        self.inner.capture(frame_id, max_width, max_height).await
    }
    async fn capture_redacted(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<browsr_host::CaptureResult, browsr_host::HostError> {
        self.inner
            .capture_redacted(frame_id, max_width, max_height)
            .await
    }
    async fn send_input(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireInputEvent,
    ) -> Result<browsr_host::InputResult, browsr_host::HostError> {
        self.inner.send_input(frame_id, event).await
    }
    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<browsr_proto::DevToolsSnapshot, browsr_host::HostError> {
        self.inner.query_devtools(frame_id).await
    }
    async fn close(&self, tab_id: u64) -> Result<(), browsr_host::HostError> {
        self.inner.close(tab_id).await
    }
}

fn make_recording_dispatcher(
    label: &str,
) -> Result<
    (
        HostAppDispatcher<RecordingViewportAdapter>,
        std::path::PathBuf,
    ),
    Box<dyn std::error::Error>,
> {
    let dir = std::env::temp_dir().join(format!(
        "browsr-app-dispatch-rec-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let store = Arc::new(browsr_host::BrowserStore::open(dir.join("session.redb"))?);
    let mut opts = BrowserServerOptions::insecure_for_tests();
    opts.durable_store = Some(store);
    opts.state_dir = Some(dir.clone());
    let adapter = Arc::new(RecordingViewportAdapter::new());
    let state = Arc::new(BrowserServerState::with_options(adapter, opts)?);
    Ok((HostAppDispatcher::new(state), dir))
}

#[tokio::test]
async fn split_viewport_lifecycle_propagates_errors_and_capture_is_read_only() -> TestResult {
    let (disp, dir) = make_recording_dispatcher("split-vp-lifecycle")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let (page_w, page_h) = state.commands().page_area()?;
    let f1 = state.get_tab(t1).await?.root_frame_id;
    let f2 = state.get_tab(t2).await?.root_frame_id;
    state.adapter().take_calls();

    // Toggle split ON -> narrow proportional logical viewports.
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let on_calls = state.adapter().take_calls();
    assert_eq!(on_calls.len(), 2);
    assert!(on_calls.contains(&(f1, page_w - page_w / 2, page_h)));
    assert!(on_calls.contains(&(f2, page_w / 2, page_h)));

    // SetSplitRatio(700) -> 70/30 proportional logical viewports.
    disp.execute(
        BrowserCommand::SetSplitRatio {
            window_id: 1,
            ratio_milli: 700,
        },
        CommandContext::human(),
    )
    .await?;
    let ratio_calls = state.adapter().take_calls();
    let w_a = ratio_calls
        .iter()
        .find(|c| c.0 == f2)
        .map(|c| c.1)
        .ok_or("missing f2 ratio call")?;
    let w_b = ratio_calls
        .iter()
        .find(|c| c.0 == f1)
        .map(|c| c.1)
        .ok_or("missing f1 ratio call")?;
    assert!(w_a > w_b);

    // resize_page_area while split is active re-applies proportional viewports.
    state.commands().resize_page_area(1000, 600).await?;
    let resize_calls = state.adapter().take_calls();
    assert!(resize_calls.contains(&(f2, 700, 600)));
    assert!(resize_calls.contains(&(f1, 300, 600)));

    // Repeated window capture makes ZERO set_frame_viewport calls.
    if let Ok(grants) = state.subsystems().agent_grants().lock() {
        grants.grant_session(
            state.active_session_id(),
            browsr_proto::AgentGrantScope {
                allowed_profiles: ["default".to_owned()].into(),
                allowed_workspaces: ["*".to_owned()].into(),
                origin_patterns: vec!["*".to_owned()],
                capabilities: [browsr_proto::BROWSER_CAPTURE.to_owned()].into(),
                modalities: [browsr_proto::ModalityKind::Image].into(),
                max_actions: None,
                transfer_root: None,
            },
        );
    }
    for _ in 0..2 {
        let _ = browsr_host::dispatch_browser_capability(
            &state,
            browsr_proto::BROWSER_CAPTURE,
            &json!({ "tab_id": t2, "target": "window" }),
        )
        .await?;
    }
    assert!(
        state.adapter().take_calls().is_empty(),
        "window capture must never call set_frame_viewport"
    );

    // Error propagation: adapter failure surfaces out of sync_window_pane_viewports and ToggleSplitPane.
    state
        .adapter()
        .fail_next
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(state.sync_window_pane_viewports(1).await.is_err());

    // Toggle split OFF -> restores full logical (1000, 600) without window resize.
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let off_calls = state.adapter().take_calls();
    assert!(off_calls.contains(&(f1, 1000, 600)));
    assert!(off_calls.contains(&(f2, 1000, 600)));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn split_mutation_rolls_back_first_pane_and_state_on_second_pane_failure() -> TestResult {
    let (disp, dir) = make_recording_dispatcher("split-vp-rollback")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let (page_w, page_h) = state.commands().page_area()?;
    let f1 = state.get_tab(t1).await?.root_frame_id;
    let f2 = state.get_tab(t2).await?.root_frame_id;
    let mut events = state.subscribe_state_events();
    while events.try_recv().is_ok() {}
    state.adapter().take_calls();

    // (a) ToggleSplitPane ON failing on pane 2 rolls back pane 1 and leaves state unchanged.
    let prev_host_rev = state.uri_revision("state://browser/ui");
    let prev_visual_rev = state.ui_revision()?;
    state.adapter().fail_on_nth_call(2);
    let err = disp
        .execute(
            BrowserCommand::ToggleSplitPane { window_id: 1 },
            CommandContext::human(),
        )
        .await;
    assert!(err.is_err());
    let calls = state.adapter().take_calls();
    assert_eq!(calls.len(), 2, "expected apply(f1) then rollback(f1)");
    assert_eq!(calls[0].0, f1);
    assert_eq!(calls[1], (f1, page_w, page_h));
    assert!(state.ui_split_tree_for_window(1).is_none());
    assert_eq!(state.uri_revision("state://browser/ui"), prev_host_rev);
    assert_eq!(state.ui_revision()?, prev_visual_rev);
    assert!(events.try_recv().is_err());

    // Open split cleanly at ratio 500.
    state.adapter().fail_on_nth_call(0);
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let open_calls = state.adapter().take_calls();
    let f1_open_w = open_calls
        .iter()
        .find(|c| c.0 == f1)
        .map(|c| c.1)
        .ok_or("missing f1 open call")?;
    assert!(open_calls.iter().any(|c| c.0 == f2));
    while events.try_recv().is_ok() {}

    // (b) SetSplitRatio(700) failing on pane 2 rolls back pane 1 to 500 width.
    let prev_host_rev = state.uri_revision("state://browser/ui");
    let prev_visual_rev = state.ui_revision()?;
    state.adapter().fail_on_nth_call(2);
    let err = disp
        .execute(
            BrowserCommand::SetSplitRatio {
                window_id: 1,
                ratio_milli: 700,
            },
            CommandContext::human(),
        )
        .await;
    assert!(err.is_err());
    let calls = state.adapter().take_calls();
    assert_eq!(calls.len(), 2, "expected apply(f1) then rollback(f1)");
    assert_eq!(calls[0].0, f1);
    assert_eq!(calls[1], (f1, f1_open_w, page_h));
    let ratio = match state.ui_split_tree_for_window(1) {
        Some(browsr_ui::SplitNode::Split { ratio_milli, .. }) => ratio_milli,
        _ => return Err("expected active split tree after rollback".into()),
    };
    assert_eq!(ratio, browsr_ui::SplitNode::DEFAULT_RATIO_MILLI);
    assert_eq!(state.uri_revision("state://browser/ui"), prev_host_rev);
    assert_eq!(state.ui_revision()?, prev_visual_rev);
    assert!(events.try_recv().is_err());

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn set_split_ratio_only_resizes_split_panes_not_background_tabs() -> TestResult {
    let (disp, dir) = make_recording_dispatcher("split-ratio-leaves-only")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let t3 = state
        .commands()
        .create_tab(&human, 1, None, "https://three.example/", &opts)
        .await?
        .tab_id;
    let f1 = state.get_tab(t1).await?.root_frame_id;
    let f2 = state.get_tab(t2).await?.root_frame_id;
    let f3 = state.get_tab(t3).await?.root_frame_id;

    // Select t1 so ToggleSplitPane pairs t1 and t2, leaving t3 in the background.
    state.commands().select_tab(1, t1).await?;
    state.adapter().take_calls();
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let _ = state.adapter().take_calls();

    disp.execute(
        BrowserCommand::SetSplitRatio {
            window_id: 1,
            ratio_milli: 700,
        },
        CommandContext::human(),
    )
    .await?;
    let calls = state.adapter().take_calls();
    assert!(calls.iter().any(|c| c.0 == f1));
    assert!(calls.iter().any(|c| c.0 == f2));
    assert!(
        calls.iter().all(|c| c.0 != f3),
        "background tab must not receive set_frame_viewport on SetSplitRatio"
    );
    assert_eq!(calls.len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn resize_page_area_rolls_back_on_split_leaf_failure() -> TestResult {
    let (disp, dir) = make_recording_dispatcher("resize-page-area-rollback")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let f1 = state.get_tab(t1).await?.root_frame_id;
    let f2 = state.get_tab(t2).await?.root_frame_id;

    state.commands().resize_page_area(1200, 800).await?;
    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let open_calls = state.adapter().take_calls();
    let f1_open_w = open_calls
        .iter()
        .find(|c| c.0 == f1)
        .map(|c| c.1)
        .ok_or("missing f1 open call")?;
    assert!(open_calls.iter().any(|c| c.0 == f2));
    let _ = state.adapter().take_event_log();

    // Fail on the second split leaf viewport resize during resize_page_area(1000, 700).
    state.adapter().fail_on_nth_call(2);
    let err = state.commands().resize_page_area(1000, 700).await;
    assert!(err.is_err());
    assert_eq!(state.commands().page_area()?, (1200, 800));
    let log = state.adapter().take_event_log();
    let f2_open_w = open_calls
        .iter()
        .find(|c| c.0 == f2)
        .map(|c| c.1)
        .ok_or("missing f2 open call")?;
    assert_eq!(
        log,
        vec![
            "page_size:1000x700".to_owned(),
            format!("viewport:{f1}:500x700"),
            format!("viewport:{f2}:500x700"),
            "page_size:1200x800".to_owned(),
            format!("viewport:{f1}:{f1_open_w}x800"),
            format!("viewport:{f2}:{f2_open_w}x800"),
        ],
        "set_page_size(1200, 800) must run before restoring BOTH split leaves"
    );
    assert!(!state.window_needs_viewport_reconcile(1));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn dirty_reconcile_window_auto_reconciles_before_next_layout_op_and_reports_retry_exhaustion()
-> TestResult {
    let (disp, dir) = make_recording_dispatcher("dirty-reconcile-auto")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let _f1 = state.get_tab(t1).await?.root_frame_id;
    let _f2 = state.get_tab(t2).await?.root_frame_id;

    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let _ = state.adapter().take_calls();

    // Trigger rollback failure so window 1 is marked dirty for reconciliation.
    state.adapter().fail_on_nth_calls(&[2, 3]);
    let _ = disp
        .execute(
            BrowserCommand::SetSplitRatio {
                window_id: 1,
                ratio_milli: 700,
            },
            CommandContext::human(),
        )
        .await
        .expect_err("expected forward + rollback failure");
    assert!(state.window_needs_viewport_reconcile(1));

    // Both reconciliation retry attempts fail -> error reports exhaustion and flag stays set.
    state.adapter().fail_on_nth_calls(&[1, 2]);
    let err = disp
        .execute(
            BrowserCommand::SetSplitRatio {
                window_id: 1,
                ratio_milli: 700,
            },
            CommandContext::human(),
        )
        .await
        .expect_err("expected reconciliation exhaustion");
    assert!(
        err.to_string().contains("reconciliation failed"),
        "unexpected error: {err}"
    );
    assert!(state.window_needs_viewport_reconcile(1));

    // First retry fails, second succeeds -> auto-reconciles, clears flag, completes SetSplitRatio(700).
    state.adapter().fail_on_nth_calls(&[1]);
    disp.execute(
        BrowserCommand::SetSplitRatio {
            window_id: 1,
            ratio_milli: 700,
        },
        CommandContext::human(),
    )
    .await?;
    assert!(!state.window_needs_viewport_reconcile(1));
    let ratio = match state.ui_split_tree_for_window(1) {
        Some(browsr_ui::SplitNode::Split { ratio_milli, .. }) => ratio_milli,
        _ => return Err("expected active split tree after auto-reconcile".into()),
    };
    assert_eq!(ratio, 700);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn rollback_failure_marks_window_for_reconciliation_and_reconcile_recovers() -> TestResult {
    let (disp, dir) = make_recording_dispatcher("rollback-fail-reconcile")?;
    let state = Arc::clone(disp.state());
    let human = browsr_host::ActorContext::Human;
    let opts = browsr_host::ExecOptions::default();
    let t1 = state
        .commands()
        .create_tab(&human, 1, None, "https://one.example/", &opts)
        .await?
        .tab_id;
    let t2 = state
        .commands()
        .create_tab(&human, 1, None, "https://two.example/", &opts)
        .await?
        .tab_id;
    let f1 = state.get_tab(t1).await?.root_frame_id;
    let f2 = state.get_tab(t2).await?.root_frame_id;

    disp.execute(
        BrowserCommand::ToggleSplitPane { window_id: 1 },
        CommandContext::human(),
    )
    .await?;
    let _ = state.adapter().take_calls();

    // Call 1: forward f1 (ok). Call 2: forward f2 (fail). Call 3: rollback f1 (fail).
    state.adapter().fail_on_nth_calls(&[2, 3]);
    let err = disp
        .execute(
            BrowserCommand::SetSplitRatio {
                window_id: 1,
                ratio_milli: 700,
            },
            CommandContext::human(),
        )
        .await
        .expect_err("expected forward + rollback failure");
    assert!(
        err.to_string().contains("rollback failed"),
        "unexpected error: {err}"
    );
    assert!(state.window_needs_viewport_reconcile(1));

    // Recover by clearing injected failures and invoking reconcile_window_viewports.
    state.adapter().fail_on_nth_calls(&[]);
    let _ = state.adapter().take_calls();
    state.reconcile_window_viewports(1).await?;
    assert!(!state.window_needs_viewport_reconcile(1));
    let calls = state.adapter().take_calls();
    assert!(calls.iter().any(|c| c.0 == f1));
    assert!(calls.iter().any(|c| c.0 == f2));

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
