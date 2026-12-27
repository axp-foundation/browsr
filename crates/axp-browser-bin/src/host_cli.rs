//! Shared ephemeral host dispatch helpers for standalone CLI subcommands.

use std::sync::Arc;
use std::time::Duration;

use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, LiveTabScheduler, ProfileRegistry,
    dispatch_browser_capability, run_tabs_until_quiet,
};
use axp_browser_proto::{BROWSER_CLOSE, BROWSER_OPEN};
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
    /// Start a [`PageEngine`] and attach an in-memory [`BrowserServerState`].
    ///
    /// Direct human-invoked CLI subcommands pass `enforce_agent_grants: false` because
    /// the local user already authorized the invocation via the CLI.
    pub(crate) async fn spawn(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(
            build_id,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            true,
            true,
        )
        .await
    }

    /// Start a host configured for direct human CLI screenshots
    /// (`axp-browser screenshot`), keeping webpage sensitive-rect masking active while
    /// rendering unredacted omnibox chrome without an agent takeover banner.
    pub(crate) async fn spawn_for_screenshot(
        build_id: &'static str,
        allow_loopback: bool,
        allow_degraded_sandbox: bool,
        proxy: Option<&str>,
        browser_headers: bool,
    ) -> Result<Self, String> {
        Self::spawn_with_capture_policy(
            build_id,
            allow_loopback,
            allow_degraded_sandbox,
            proxy,
            browser_headers,
            false,
            false,
        )
        .await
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
            enforce_agent_grants: false,
            profile_registry: Some(registry),
            sandbox_report,
            chrome_frame_renderer,
            redact_chrome_sensitive_rects,
            show_agent_takeover_banner,
            ..BrowserServerOptions::default()
        };
        let state = match BrowserServerState::with_options(engine, options) {
            Ok(state) => Arc::new(state),
            Err(err) => {
                shutdown_renderer(renderer_task).await;
                return Err(err.to_string());
            }
        };

        Ok(Self {
            state,
            renderer_task,
        })
    }

    /// Configure authoritative window-independent UI presentation state before capture.
    pub(crate) fn configure_ui_presentation(
        &self,
        theme_dark: bool,
        sidebar_mode: axp_browser_ui::SidebarMode,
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
        let artifact = self
            .state
            .artifact_store()
            .get(id)
            .ok_or_else(|| format!("artifact `{id}` not found in host artifact store"))?;
        Ok(artifact.data.to_vec())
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
