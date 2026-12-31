//! Shared ephemeral host dispatch helpers for standalone CLI subcommands.

use std::sync::Arc;
use std::time::Duration;

use browsr_host::{
    BrowserServerOptions, BrowserServerState, LiveTabScheduler, ProfileRegistry,
    dispatch_browser_capability, run_tabs_until_quiet,
};
use browsr_proto::{BROWSER_CLOSE, BROWSER_OPEN};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::page_engine::{PageEngine, PageEngineOptions, StartedPageEngine, start_page_engine};

/// Longest time a one-shot command waits for page scripts before it reads the page.
const PAGE_LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Ephemeral browser host session whose pages run in the sandboxed [`PageEngine`].
pub(crate) struct EphemeralHost {
    pub(crate) state: Arc<BrowserServerState<PageEngine>>,
    renderer_task: Option<JoinHandle<()>>,
}

impl EphemeralHost {
    /// Start a host with default capture masking (`extract`, `ext`, `media`).
    pub(crate) async fn spawn(
        b: &'static str,
        lb: bool,
        deg: bool,
        p: Option<&str>,
        h: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(b, lb, deg, p, h, true, true).await
    }
    /// Start a host for `browsr screenshot` (production masking policy active).
    pub(crate) async fn spawn_for_screenshot(
        b: &'static str,
        lb: bool,
        deg: bool,
        p: Option<&str>,
        h: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(b, lb, deg, p, h, true, false).await
    }

    async fn spawn_with_capture_policy(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
        redact_chrome_sensitive_rects: bool,
        show_agent_takeover_banner: bool,
    ) -> Result<Self, String> {
        let registry =
            Arc::new(ProfileRegistry::in_memory("default").map_err(|err| err.to_string())?);
        let StartedPageEngine {
            engine,
            sandbox_report,
            renderer_task,
            crash_rx: _,
        } = start_page_engine(
            build_id,
            Arc::clone(&registry),
            PageEngineOptions {
                allow_loopback,
                allow_degraded_sandbox,
                proxy_url: proxy.map(str::to_owned),
                browser_headers,
            },
        )
        .await?;

        #[cfg(feature = "desktop")]
        let chrome_frame_renderer =
            Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer());
        #[cfg(not(feature = "desktop"))]
        let chrome_frame_renderer = None;

        let options = BrowserServerOptions {
            enforce_agent_grants: true,
            profile_registry: Some(registry),
            sandbox_report,
            chrome_frame_renderer,
            redact_chrome_sensitive_rects,
            show_agent_takeover_banner,
            local_hidpi_capture_limits: !show_agent_takeover_banner,
            ..BrowserServerOptions::default()
        };
        let state = match BrowserServerState::with_options(engine, options) {
            Ok(state) => Arc::new(state),
            Err(err) => {
                shutdown_renderer(renderer_task).await;
                return Err(err.to_string());
            }
        };
        if let Ok(grants) = state.subsystems().agent_grants().lock() {
            let caps = [
                BROWSER_OPEN,
                BROWSER_CLOSE,
                browsr_proto::BROWSER_OBSERVE,
                browsr_proto::BROWSER_CAPTURE,
                browsr_proto::BROWSER_EXTENSIONS,
            ];
            grants.grant_session(
                state.session_id(),
                browsr_proto::AgentGrantScope {
                    allowed_profiles: ["default".to_owned()].into(),
                    allowed_workspaces: ["*".to_owned()].into(),
                    origin_patterns: vec!["*".to_owned()],
                    capabilities: caps.into_iter().map(str::to_owned).collect(),
                    modalities: [
                        browsr_proto::ModalityKind::Semantic,
                        browsr_proto::ModalityKind::Image,
                        browsr_proto::ModalityKind::Video,
                        browsr_proto::ModalityKind::Audio,
                    ]
                    .into(),
                    max_actions: None,
                    transfer_root: None,
                },
            );
        }
        Ok(Self {
            state,
            renderer_task,
        })
    }

    /// Configure authoritative window-independent UI presentation state before capture.
    pub(crate) fn configure_ui_presentation(
        &self,
        theme_dark: bool,
        sidebar_mode: browsr_ui::SidebarMode,
        devtools_open: bool,
    ) {
        self.state
            .configure_ui_presentation(theme_dark, sidebar_mode, devtools_open);
    }

    /// Dispatch a `browser.*` capability directly through the authoritative host handler.
    pub(crate) async fn call(&self, capability: &str, params: &Value) -> Result<Value, String> {
        Box::pin(dispatch_browser_capability(&self.state, capability, params))
            .await
            .map_err(|err| err.to_string())
    }

    /// Open `url` via `browser.open`, run the page until it goes quiet, and return its `tab_id`.
    pub(crate) async fn open_tab(&self, url: &str) -> Result<u64, String> {
        let opened = self.call(BROWSER_OPEN, &json!({ "url": url })).await?;
        let tab_id = opened["tab_id"]
            .as_u64()
            .ok_or_else(|| "browser.open response missing tab_id".to_owned())?;
        let mut scheduler = LiveTabScheduler::new(Arc::clone(&self.state), None);
        let _ = Box::pin(run_tabs_until_quiet(&mut scheduler, PAGE_LOAD_TIMEOUT)).await;
        Ok(tab_id)
    }

    /// Best-effort close of a tab via `browser.close`.
    pub(crate) async fn close_tab(&self, tab_id: u64) {
        let _ = self.call(BROWSER_CLOSE, &json!({ "tab_id": tab_id })).await;
    }

    /// Read artifact bytes stored by a host capability call from `state.artifact_store()`.
    pub(crate) fn read_artifact_bytes(&self, response: &Value) -> Result<Vec<u8>, String> {
        let id = response["artifact"]["artifact_id"]
            .as_str()
            .ok_or_else(|| "capability response missing artifact.artifact_id".to_owned())?;
        self.state
            .artifact_store()
            .get(id)
            .map(|a| a.data.to_vec())
            .ok_or_else(|| format!("artifact `{id}` not found in host artifact store"))
    }

    /// End the renderer. Dropping the state ends every renderer process.
    pub(crate) async fn shutdown(self) {
        drop(self.state);
        shutdown_renderer(self.renderer_task).await;
    }
}

async fn shutdown_renderer(task: Option<JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
        let _ = tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, task).await;
    }
}
