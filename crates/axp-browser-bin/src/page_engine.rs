//! Page engine shared by the desktop shell and the standalone CLI commands.
//!
//! On Unix each site runs in its own renderer process, inside the renderer sandbox on Linux.
//! Other platforms have no child renderer yet, so pages run in a task of the host process.

use std::sync::Arc;

use axp_browser_host::ProfileRegistry;
use axp_browser_sandbox::SandboxReport;
use tokio::task::JoinHandle;

/// Engine that runs web pages for the desktop shell and CLI commands.
#[cfg(unix)]
pub(crate) type PageEngine = axp_browser_host::MultiProcessEngine;
/// Engine that runs web pages for the desktop shell and CLI commands.
#[cfg(not(unix))]
pub(crate) type PageEngine = axp_browser_host::SocketPairAdapter;

/// Network and sandbox policy of a [`PageEngine`].
#[derive(Debug, Clone, Default)]
pub(crate) struct PageEngineOptions {
    /// Permit pages on loopback and private addresses.
    pub(crate) allow_loopback: bool,
    /// Accept a weaker sandbox when the OS lacks a required layer.
    pub(crate) allow_degraded_sandbox: bool,
    /// Outbound proxy URL.
    pub(crate) proxy_url: Option<String>,
    /// Send browser-like request headers.
    pub(crate) browser_headers: bool,
}

/// Running [`PageEngine`] with its sandbox evidence.
pub(crate) struct StartedPageEngine {
    /// Engine handle for the browser host.
    pub(crate) engine: Arc<PageEngine>,
    /// Sandbox layers that the OS grants to renderer processes.
    pub(crate) sandbox_report: Option<SandboxReport>,
    /// Renderer task inside the host process. `None` when pages run in child processes.
    pub(crate) renderer_task: Option<JoinHandle<()>>,
}

/// Start the page engine for the profiles in `registry`.
#[cfg(unix)]
pub(crate) async fn start_page_engine(
    _build_id: &'static str,
    registry: Arc<ProfileRegistry>,
    options: PageEngineOptions,
) -> Result<StartedPageEngine, String> {
    let config = crate::oopif_setup::default_renderer_child_config(
        options.allow_loopback,
        options.allow_degraded_sandbox,
        options.proxy_url,
        options.browser_headers,
    );
    let sandbox_report = config.sandbox.then(|| {
        let probe = axp_browser_sandbox::SandboxApplyOptions::strict()
            .with_allow_degraded(options.allow_degraded_sandbox);
        axp_browser_sandbox::probe_sandbox_report(&probe)
    });
    Ok(StartedPageEngine {
        engine: Arc::new(PageEngine::with_profile_registry(config, registry)),
        sandbox_report,
        renderer_task: None,
    })
}

/// Start the page engine for the default profile of `registry`.
#[cfg(not(unix))]
pub(crate) async fn start_page_engine(
    build_id: &'static str,
    registry: Arc<ProfileRegistry>,
    options: PageEngineOptions,
) -> Result<StartedPageEngine, String> {
    eprintln!("axp-browser: pages run without process isolation on this platform");
    let profile = registry
        .get_or_open(registry.default_profile_id())
        .map_err(|err| err.to_string())?;
    let (host_tx, renderer_tx) =
        axp_browser_ipc::FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = axp_browser_engine_core::CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, build_id).await;
    });
    let connected = PageEngine::connect_with_cookie_jar_and_options(
        host_tx,
        build_id,
        options.allow_loopback,
        Arc::clone(&profile.cookie_jar),
        options.proxy_url.as_deref(),
        options.browser_headers,
    )
    .await;
    let mut engine = match connected {
        Ok(engine) => engine.with_profile_id(registry.default_profile_id()),
        Err(err) => {
            renderer_task.abort();
            return Err(err.to_string());
        }
    };
    if let Some(storage) = profile.web_storage.clone() {
        engine = engine.with_web_storage(storage);
    }
    Ok(StartedPageEngine {
        engine: Arc::new(engine),
        sandbox_report: None,
        renderer_task: Some(renderer_task),
    })
}
