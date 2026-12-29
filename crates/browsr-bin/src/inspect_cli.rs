//! Zero-raster stage inspection command (`browsr inspect`).

use std::process::ExitCode;
use std::sync::Arc;

use browsr_app::{AppDispatcher, BrowserQuery, QueryResponse};
use browsr_host::HostAppDispatcher;
use browsr_proto::{DEFAULT_INSPECT_MAX_ENTRIES, InspectRequest, InspectStage};

use crate::host_cli::EphemeralHost;

const BUILD_ID: &str = concat!("browsr-", env!("CARGO_PKG_VERSION"));

/// Run the zero-raster `browsr inspect <stage> <url>` CLI command.
pub(crate) fn run_inspect(
    stage: String,
    url: String,
    node_id: Option<u64>,
    cursor: Option<u64>,
    limit: Option<u32>,
    pretty: bool,
    allow_loopback: bool,
) -> ExitCode {
    let Some(stage) = InspectStage::parse_str(&stage) else {
        eprintln!("browsr inspect: unknown stage `{stage}`");
        return ExitCode::from(2);
    };
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        eprintln!("browsr inspect: failed to build tokio runtime");
        return ExitCode::from(1);
    };
    match rt.block_on(run_async(
        stage,
        &url,
        node_id,
        cursor,
        limit,
        allow_loopback,
    )) {
        Ok(resp) => {
            let enc = if pretty {
                serde_json::to_string_pretty(&resp)
            } else {
                serde_json::to_string(&resp)
            };
            match enc {
                Ok(out) => {
                    println!("{out}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("browsr inspect: encode failed: {err}");
                    ExitCode::from(1)
                }
            }
        }
        Err(err) => {
            eprintln!("browsr inspect failed: {err}");
            ExitCode::from(1)
        }
    }
}

async fn run_async(
    stage: InspectStage,
    url: &str,
    node_id: Option<u64>,
    cursor: Option<u64>,
    limit: Option<u32>,
    allow_loopback: bool,
) -> Result<browsr_proto::InspectResponse, String> {
    let host = EphemeralHost::spawn(BUILD_ID, allow_loopback, false, None, true).await?;
    let tab_id = match host.open_tab(url).await {
        Ok(id) => id,
        Err(err) => {
            host.shutdown().await;
            return Err(err);
        }
    };
    let res = match host.state.get_tab(tab_id).await {
        Ok(tab) => {
            let max_entries = limit.unwrap_or(DEFAULT_INSPECT_MAX_ENTRIES);
            let req = InspectRequest {
                frame_id: tab.root_frame_id,
                stage,
                node_id,
                cursor,
                max_entries,
            };
            match HostAppDispatcher::new(Arc::clone(&host.state))
                .query(BrowserQuery::Inspect(req))
                .await
            {
                Ok(QueryResponse::Inspect(resp)) => Ok(*resp),
                Ok(other) => Err(format!("unexpected inspect response: {other:?}")),
                Err(err) => Err(err.to_string()),
            }
        }
        Err(err) => Err(err.to_string()),
    };
    host.close_tab(tab_id).await;
    host.shutdown().await;
    res
}
