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
