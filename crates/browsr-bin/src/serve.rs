//! Native AXP v1.0 Unix-socket server command (`browsr serve`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use browsr_engine_core::CoreRenderer;
#[cfg(unix)]
use browsr_host::serve_browser_unix_with_shutdown;
use browsr_host::{
    BrowserServerOptions, BrowserStore, ProfileContext, ProfileKind, ProfileRegistry,
    ReceiptLedger, SocketPairAdapter, build_browser_app_state_and_state_with_options,
    validate_profile_id,
};
use browsr_ipc::FramedTransport;
use browsr_net::{CookieJar, PartitionedStorage, TransferBroker, TransferLimits};

use crate::profile_storage::{ProfileStorageLayout, prepare_profile_storage};

#[path = "offscreen.rs"]
mod offscreen;

const SERVE_BUILD_ID: &str = concat!("browsr-", env!("CARGO_PKG_VERSION"));
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(unix, windows))]
const MULTIPROCESS_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// Run the native AXP v1.0 Unix-socket browser host until interrupted.
#[allow(clippy::too_many_arguments)]
pub fn run_serve(
    socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> ExitCode {
    run_serve_with_sideband(
        socket,
        None,
        multiprocess,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        allow_loopback,
        proxy,
        browser_headers,
        data_dir,
        profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )
}

/// Run the native AXP v1.0 Unix-socket browser host with an optional viewer sideband socket.
#[allow(clippy::too_many_arguments)]
pub fn run_serve_with_sideband(
    socket: Option<PathBuf>,
    sideband_socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> ExitCode {
    crate::panic_hook::install_host_panic_hook(crate::panic_hook::default_crashes_dir(
        data_dir.as_deref(),
    ));
    if sandbox && !multiprocess {
        eprintln!(
            "browsr serve: --sandbox requires --multiprocess (in-process mode cannot isolate the host)"
        );
        return ExitCode::from(2);
    }
    if allow_degraded_sandbox && multiprocess && !sandbox {
        eprintln!("browsr serve: --allow-degraded-sandbox requires --sandbox");
        return ExitCode::from(2);
    }
    let resolved_mcp_token = if mcp_edge {
        let tok = mcp_bootstrap_token
            .or_else(|| std::env::var("BROWSR_MCP_TOKEN").ok())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let Some(tok) = tok else {
            eprintln!(
                "browsr serve: --mcp requires a non-empty --mcp-bootstrap-token or BROWSR_MCP_TOKEN"
            );
            return ExitCode::from(2);
        };
        Some(tok)
    } else {
        None
    };
    let effective_grants = enforce_agent_grants || mcp_edge;
    if allow_degraded_sandbox {
        eprintln!(
            "WARNING: event=sandbox_degraded_enabled component=serve reason=allow_degraded_sandbox"
        );
    }
    if let Err(err) = validate_profile_id(&profile) {
        eprintln!("browsr serve: {err}");
        return ExitCode::from(2);
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    let socket_path = resolve_socket_path(socket);
    match runtime.block_on(serve_until_ctrl_c(
        socket_path,
        sideband_socket,
        multiprocess,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        allow_loopback,
        proxy,
        browser_headers,
        data_dir,
        profile,
        effective_grants,
        mcp_edge,
        resolved_mcp_token,
    )) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("browsr serve failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Resolve the Unix socket path from `--socket`, `XDG_RUNTIME_DIR`, or `/tmp`.
#[must_use]
pub fn resolve_socket_path(socket: Option<PathBuf>) -> PathBuf {
    if let Some(path) = socket {
        return path;
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime_dir.is_empty()
    {
        return PathBuf::from(runtime_dir).join("browsr").join("axp.sock");
    }
    let uid = current_uid().unwrap_or(0);
    PathBuf::from(format!("/tmp/browsr-{uid}")).join("axp.sock")
}

fn open_profile_storage(
    data_dir: Option<&Path>,
    profile: &str,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(Option<ProfileStorageLayout>, BrowserServerOptions), String> {
    validate_profile_id(profile).map_err(|err| err.to_string())?;
    #[cfg(feature = "desktop")]
    let chrome_frame_renderer = Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer());
    #[cfg(not(feature = "desktop"))]
    let chrome_frame_renderer = None;
    let mut options = BrowserServerOptions {
        default_profile_id: profile.to_owned(),
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
        chrome_frame_renderer,
        ..BrowserServerOptions::production()
    };
    let Some(dir) = data_dir else {
        return Ok((None, options));
    };
    let layout = prepare_profile_storage(dir, profile)?;
    let ledger = ReceiptLedger::open(&layout.receipts_path)
        .map_err(|e| format!("open receipts {}: {e}", layout.receipts_path.display()))?;
    let recovered = ledger
        .recover_in_flight()
        .map_err(|e| format!("recover receipts {}: {e}", layout.receipts_path.display()))?;
    if !recovered.is_empty() {
        eprintln!(
            "recovered {} in-flight action receipt(s) as outcome_unknown",
            recovered.len()
        );
    }
    let store_path = layout.profile_dir.join("session.redb");
    let store = BrowserStore::open(&store_path)
        .map_err(|e| format!("open session store {}: {e}", store_path.display()))?;
    options.receipts = Some(Arc::new(ledger));
    options.durable_store = Some(Arc::new(store));
    options.artifact_dir = Some(layout.profile_dir.join("artifacts"));
    options.transfer_root = Some(layout.transfers_dir.clone());
    options.state_dir = Some(layout.profile_dir.join("axp-state"));
    Ok((Some(layout), options))
}

type ProfileRegistryAndJar = (
    Arc<ProfileRegistry>,
    Option<Arc<std::sync::Mutex<CookieJar>>>,
    Option<Arc<PartitionedStorage>>,
);

fn open_profile_registry_and_jar(
    data_dir: Option<&Path>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
    receipts: Option<&Arc<ReceiptLedger>>,
) -> Result<ProfileRegistryAndJar, String> {
    let (Some(dir), Some(profile_layout)) = (data_dir, layout) else {
        return Ok((
            Arc::new(ProfileRegistry::in_memory(profile).map_err(|e| e.to_string())?),
            None,
            None,
        ));
    };
    let jar = CookieJar::open_persistent(&profile_layout.cookies_path, profile).map_err(|err| {
        format!(
            "failed to open persistent cookie store at {}: {err}",
            profile_layout.cookies_path.display()
        )
    })?;
    let web_storage = PartitionedStorage::open(&profile_layout.webstorage_path).map_err(|err| {
        format!(
            "failed to open persistent web storage at {}: {err}",
            profile_layout.webstorage_path.display()
        )
    })?;
    let receipts = receipts
        .cloned()
        .ok_or_else(|| "missing persistent receipt ledger".to_owned())?;
    let transfer_broker = TransferBroker::new(
        profile_layout.transfers_dir.clone(),
        TransferLimits::default(),
    )
    .map_err(|err| format!("failed to open transfer broker: {err}"))?;
    let jar = Arc::new(std::sync::Mutex::new(jar));
    let web_storage = Arc::new(web_storage);
    let upload_root = profile_layout.transfers_dir.join("uploads");
    let ctx = Arc::new(ProfileContext::from_parts(
        profile.to_owned(),
        ProfileKind::Persistent,
        Arc::clone(&jar),
        Some(Arc::clone(&web_storage)),
        receipts,
        Arc::new(tokio::sync::Mutex::new(transfer_broker)),
        upload_root,
        Some(profile_layout.profile_dir.clone()),
    ));
    let registry = Arc::new(ProfileRegistry::with_default_context(
        Some(dir.to_path_buf()),
        ctx,
    ));
    Ok((registry, Some(jar), Some(web_storage)))
}

#[allow(clippy::too_many_arguments)]
async fn serve_until_ctrl_c(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    multiprocess: bool,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    if multiprocess {
        serve_multiprocess(
            socket_path,
            sideband_socket,
            sandbox,
            allow_degraded_sandbox,
            allow_jit,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants,
            mcp_edge,
            mcp_bootstrap_token,
        )
        .await
    } else {
        serve_in_process(
            socket_path,
            sideband_socket,
            allow_degraded_sandbox,
            allow_loopback,
            proxy,
            browser_headers,
            data_dir,
            profile,
            enforce_agent_grants,
            mcp_edge,
            mcp_bootstrap_token,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_in_process_adapter(
    host_tx: FramedTransport,
    profile_id: &str,
    cookie_jar: Option<Arc<std::sync::Mutex<CookieJar>>>,
    web_storage: Option<Arc<PartitionedStorage>>,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<SocketPairAdapter, String> {
    let shared_jar =
        cookie_jar.unwrap_or_else(|| Arc::new(std::sync::Mutex::new(CookieJar::new())));
    let mut adapter = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        SERVE_BUILD_ID,
        allow_loopback,
        Arc::clone(&shared_jar),
        proxy,
        browser_headers,
    )
    .await
    .map_err(|err| err.to_string())?
    .with_profile_id(profile_id);
    if let Some(storage) = web_storage.clone() {
        adapter = adapter.with_web_storage(storage);
    }
    #[cfg(unix)]
    {
        let bridge = crate::oopif_setup::default_oopif_bridge(
            profile_id,
            shared_jar,
            web_storage,
            allow_loopback,
            allow_degraded_sandbox,
            proxy.map(str::to_owned),
            browser_headers,
        );
        adapter = adapter.with_oopif_bridge(bridge);
    }
    #[cfg(not(unix))]
    let _ = allow_degraded_sandbox;
    Ok(adapter)
}

async fn run_served_engine<A: browsr_host::EngineAdapter + 'static>(
    engine: Arc<A>,
    server_options: BrowserServerOptions,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
    socket_path: &Path,
    sideband_socket: Option<&Path>,
    label: &str,
) -> Result<(), String> {
    let (app_state, server_state) =
        build_browser_app_state_and_state_with_options(engine, server_options)
            .map_err(|err| err.to_string())?;
    attach_credential_vault(&server_state, layout, profile)?;
    attach_sync_engine(&server_state, layout, profile)?;
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let live_loop =
        browsr_host::spawn_headless_live_loop(Arc::clone(&server_state), shutdown_rx.clone());
    let sideband = start_sideband_server(sideband_socket, server_state, shutdown_rx.clone())?;
    let shutdown = wait_for_shutdown(shutdown_rx);
    eprintln!("browsr serving AXP 1.0{label} on {}", socket_path.display());
    #[cfg(unix)]
    let serve_result = serve_browser_unix_with_shutdown(socket_path, app_state, shutdown).await;
    #[cfg(not(unix))]
    let serve_result: std::io::Result<()> = {
        let _ = (app_state, shutdown);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Unix domain socket serving is only supported on Unix platforms",
        ))
    };
    let _ = shutdown_tx.send(true);
    let _ = live_loop.await;
    stop_sideband_server(sideband).await;
    serve_result.map_err(|err| err.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn serve_in_process(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    allow_degraded_sandbox: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    let (layout, mut server_options) = open_profile_storage(
        data_dir.as_deref(),
        &profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )?;
    let (registry, cookie_jar, web_storage) = open_profile_registry_and_jar(
        data_dir.as_deref(),
        layout.as_ref(),
        &profile,
        server_options.receipts.as_ref(),
    )?;
    server_options.profile_registry = Some(registry);
    server_options.capture_permit_gate = Some(Arc::new(
        offscreen::HeadlessPresentationContext::default_headless(),
    ));
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, SERVE_BUILD_ID).await;
    });
    let adapter = connect_in_process_adapter(
        host_tx,
        &profile,
        cookie_jar,
        web_storage,
        allow_loopback,
        allow_degraded_sandbox,
        proxy.as_deref(),
        browser_headers,
    )
    .await?;
    let res = run_served_engine(
        Arc::new(adapter),
        server_options,
        layout.as_ref(),
        &profile,
        &socket_path,
        sideband_socket.as_deref(),
        "",
    )
    .await;
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut renderer_task)
        .await
        .is_err()
    {
        renderer_task.abort();
        let _ = renderer_task.await;
    }
    res
}

#[cfg(any(unix, windows))]
#[allow(clippy::too_many_arguments)]
async fn serve_multiprocess(
    socket_path: PathBuf,
    sideband_socket: Option<PathBuf>,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    allow_loopback: bool,
    proxy: Option<String>,
    browser_headers: bool,
    data_dir: Option<PathBuf>,
    profile: String,
    enforce_agent_grants: bool,
    mcp_edge: bool,
    mcp_bootstrap_token: Option<String>,
) -> Result<(), String> {
    use browsr_host::{RuntimeConfig, RuntimeEngine, RuntimeFactory};
    use browsr_sandbox::IsolationPolicy;

    let binary = std::env::current_exe().map_err(|err| format!("current_exe failed: {err}"))?;
    let policy = match (sandbox, allow_degraded_sandbox) {
        (false, _) => IsolationPolicy::UnsafeInProcessDevOnly {
            in_process: false,
            disable_sandbox: true,
            allow_jit,
        },
        (true, true) => IsolationPolicy::BestEffort { allow_jit },
        (true, false) => IsolationPolicy::Required { allow_jit },
    };
    let (layout, mut opts) = open_profile_storage(
        data_dir.as_deref(),
        &profile,
        enforce_agent_grants,
        mcp_edge,
        mcp_bootstrap_token,
    )?;
    let (registry, _, _) = open_profile_registry_and_jar(
        data_dir.as_deref(),
        layout.as_ref(),
        &profile,
        opts.receipts.as_ref(),
    )?;
    let rt = RuntimeFactory::start_runtime(RuntimeConfig {
        binary,
        build_id: SERVE_BUILD_ID,
        policy,
        allow_loopback,
        proxy_url: proxy,
        browser_headers,
        open_timeout: MULTIPROCESS_OPEN_TIMEOUT,
        profile_registry: Arc::clone(&registry),
    })
    .await
    .map_err(|err| err.to_string())?;
    let RuntimeEngine::MultiProcess(engine) = rt.engine.as_ref() else {
        return Err("RuntimeFactory returned non-multiprocess engine".to_owned());
    };
    let iso = &rt.isolation;
    eprintln!(
        "browsr sandbox backend={} enforced={} degraded={} allow_jit={} seccomp_insns={}",
        iso.backend.as_str(),
        iso.enforced,
        iso.degraded,
        iso.allow_jit,
        iso.seccomp_instructions
    );
    opts.profile_registry = Some(Arc::clone(&registry));
    opts.sandbox_report = Some(crate::page_engine::isolation_to_sandbox_report(iso));
    opts.capture_permit_gate = Some(Arc::new(
        offscreen::HeadlessPresentationContext::default_headless(),
    ));
    run_served_engine(
        Arc::clone(engine),
        opts,
        layout.as_ref(),
        &profile,
        &socket_path,
        sideband_socket.as_deref(),
        " (multiprocess)",
    )
    .await
}

#[cfg(not(any(unix, windows)))]
#[allow(clippy::too_many_arguments)]
async fn serve_multiprocess(
    _: PathBuf,
    _: Option<PathBuf>,
    _: bool,
    _: bool,
    _: bool,
    _: bool,
    _: Option<String>,
    _: bool,
    _: Option<PathBuf>,
    _: String,
    _: bool,
    _: bool,
    _: Option<String>,
) -> Result<(), String> {
    Err("--multiprocess is only supported on Unix and Windows platforms".to_owned())
}

fn attach_credential_vault<A: browsr_host::EngineAdapter + 'static>(
    server_state: &browsr_host::BrowserServerState<A>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
) -> Result<(), String> {
    let vault_path = layout.map(|l| l.profile_dir.join("vault.redb"));
    let vault = server_state
        .subsystems()
        .open_or_create_vault(vault_path.as_deref(), profile)
        .map_err(|err| format!("failed to open credential vault: {err}"))?;
    server_state
        .subsystems()
        .set_vault(Some(vault))
        .map_err(|err| format!("failed to attach credential vault: {err}"))
}

#[cfg(feature = "sync")]
fn attach_sync_engine<A: browsr_host::EngineAdapter + 'static>(
    server_state: &browsr_host::BrowserServerState<A>,
    layout: Option<&ProfileStorageLayout>,
    profile: &str,
) -> Result<(), String> {
    let Some(profile_layout) = layout else {
        return Ok(());
    };
    let sync_dir = profile_layout.profile_dir.join("sync-local");
    server_state
        .subsystems()
        .attach_local_dir_sync(&sync_dir, profile, "host")
        .map_err(|err| format!("failed to attach local-dir sync engine: {err}"))
}

#[cfg(not(feature = "sync"))]
fn attach_sync_engine<A: browsr_host::EngineAdapter + 'static>(
    _server_state: &browsr_host::BrowserServerState<A>,
    _layout: Option<&ProfileStorageLayout>,
    _profile: &str,
) -> Result<(), String> {
    Ok(())
}

async fn wait_for_shutdown(mut shutdown_rx: tokio::sync::watch::Receiver<bool>) {
    tokio::select! {
        biased;
        _ = tokio::signal::ctrl_c() => {}
        _ = shutdown_rx.changed() => {}
    }
}

#[cfg(target_os = "linux")]
fn start_sideband_server<A: browsr_host::EngineAdapter + 'static>(
    sideband_socket: Option<&Path>,
    state: Arc<browsr_host::BrowserServerState<A>>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<(PathBuf, tokio::task::JoinHandle<()>)>, String> {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(path) = sideband_socket else {
        return Ok(None);
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create sideband dir {}: {err}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let listener = browsr_present::bind_validated_listener(path)
        .map_err(|err| format!("failed to bind sideband {}: {err}", path.display()))?;
    let uid = current_uid().ok_or_else(|| "failed to determine effective uid".to_owned())?;
    eprintln!("browsr sideband listening on {}", path.display());
    let handle = tokio::spawn(browsr_host::run_sideband_accept_loop(
        listener,
        state,
        uid,
        shutdown_rx,
    ));
    Ok(Some((path.to_path_buf(), handle)))
}

#[cfg(not(target_os = "linux"))]
fn start_sideband_server<A: browsr_host::EngineAdapter + 'static>(
    sideband_socket: Option<&Path>,
    _state: Arc<browsr_host::BrowserServerState<A>>,
    _shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<Option<(PathBuf, tokio::task::JoinHandle<()>)>, String> {
    if sideband_socket.is_some() {
        eprintln!("browsr serve: non-Linux sideband uses loopback TCP transport");
    }
    Ok(None)
}

async fn stop_sideband_server(sideband: Option<(PathBuf, tokio::task::JoinHandle<()>)>) {
    let Some((path, mut h)) = sideband else {
        return;
    };
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut h)
        .await
        .is_err()
    {
        h.abort();
        let _ = h.await;
    }
    let _ = std::fs::remove_file(path);
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}
#[cfg(not(unix))]
fn current_uid() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_allow_degraded_sandbox_without_sandbox() {
        let code = run_serve(
            Some(PathBuf::from("/tmp/unused-axp.sock")),
            true,
            false,
            true,
            false,
            false,
            None,
            false,
            None,
            "default".to_owned(),
            true,
            false,
            None,
        );
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn rejects_mcp_without_bootstrap_token() {
        let code = run_serve(
            Some(PathBuf::from("/tmp/unused-axp.sock")),
            false,
            false,
            false,
            false,
            false,
            None,
            false,
            None,
            "default".to_owned(),
            true,
            true,
            None,
        );
        assert_eq!(code, ExitCode::from(2));
    }
}
