//! Page engine shared by the desktop shell and standalone CLI commands.
//!
//! On Unix and Windows every site runs in a sandboxed child renderer process via
//! [`RuntimeFactory`]. Other platforms report `Unsupported` unless explicit unsafe
//! dev mode is requested.

use std::sync::Arc;

use browsr_host::{ProfileRegistry, RuntimeConfig, RuntimeEngine, RuntimeFactory};
use browsr_sandbox::IsolationPolicy;
use tokio::task::JoinHandle;

/// Engine that runs web pages for the desktop shell and CLI commands.
#[cfg(any(unix, windows))]
pub(crate) type PageEngine = browsr_host::MultiProcessEngine;
/// Engine that runs web pages for the desktop shell and CLI commands.
#[cfg(not(any(unix, windows)))]
pub(crate) type PageEngine = browsr_host::SocketPairAdapter;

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
    pub(crate) sandbox_report: Option<browsr_sandbox::SandboxReport>,
    /// Renderer task inside the host process. `None` when pages run in child processes.
    pub(crate) renderer_task: Option<JoinHandle<()>>,
    /// Cross-OS crash notifications emitted by [`browsr_host::SupervisedRenderer`].
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) crash_rx: Option<tokio::sync::mpsc::Receiver<browsr_host::RendererCrashEvent>>,
}

/// Convert a child-attested [`browsr_sandbox::AppliedIsolationReport`] to a legacy `SandboxReport`.
pub(crate) fn isolation_to_sandbox_report(
    iso: &browsr_sandbox::AppliedIsolationReport,
) -> browsr_sandbox::SandboxReport {
    browsr_sandbox::SandboxReport {
        backend: iso.backend,
        degraded: iso.degraded,
        stages_applied: Vec::new(),
        landlock_status: iso.landlock_abi.map(|abi| {
            if abi >= 5 {
                browsr_sandbox::LandlockStatus::FullyEnforced
            } else {
                browsr_sandbox::LandlockStatus::PartiallyEnforced
            }
        }),
        seccomp_instructions: iso.seccomp_instructions,
    }
}

/// Start the page engine for the profiles in `registry` via [`RuntimeFactory`].
#[cfg(any(unix, windows))]
pub(crate) async fn start_page_engine(
    build_id: &'static str,
    registry: Arc<ProfileRegistry>,
    options: PageEngineOptions,
) -> Result<StartedPageEngine, String> {
    let policy = if options.allow_degraded_sandbox {
        IsolationPolicy::BestEffort { allow_jit: false }
    } else {
        IsolationPolicy::Required { allow_jit: false }
    };
    let handle = RuntimeFactory::start_runtime(RuntimeConfig {
        binary: crate::oopif_setup::resolve_renderer_child_binary(),
        build_id,
        policy,
        allow_loopback: options.allow_loopback,
        proxy_url: options.proxy_url,
        browser_headers: options.browser_headers,
        open_timeout: std::time::Duration::from_secs(15),
        profile_registry: registry,
    })
    .await
    .map_err(|err| err.to_string())?;
    let RuntimeEngine::MultiProcess(engine) = handle.engine.as_ref() else {
        return Err(
            "RuntimeFactory returned non-multiprocess engine under required policy".to_owned(),
        );
    };
    Ok(StartedPageEngine {
        engine: Arc::clone(engine),
        sandbox_report: Some(isolation_to_sandbox_report(&handle.isolation)),
        renderer_task: None,
        crash_rx: Some(handle.crash_rx),
    })
}

/// Reject unsupported platforms unless explicit unsafe in-process mode is wired.
#[cfg(not(any(unix, windows)))]
pub(crate) async fn start_page_engine(
    _build_id: &'static str,
    _registry: Arc<ProfileRegistry>,
    _options: PageEngineOptions,
) -> Result<StartedPageEngine, String> {
    Err("multi-process renderer isolation is unsupported on this platform".to_owned())
}
