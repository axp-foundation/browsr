//! Unified `RuntimeFactory` enforcing [`IsolationPolicy`] across all browser entry points.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use browsr_ipc::{
    SandboxAttestation, WireInputEvent, WireNodeRef, WireObservation, WireRealtimeEvent,
};
use browsr_proto::DevToolsSnapshot;
use browsr_sandbox::{AppliedIsolationReport, IsolationPolicy, ProcessModel, SandboxBackendKind};
use thiserror::Error;
use tokio::sync::mpsc;

use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, FrameTickResult, InputResult,
    NavigatedState, SettledState, WatermarkState,
};
use crate::error::HostError;
use crate::multi_process_adapter::MultiProcessEngine;
use crate::profile_registry::ProfileRegistry;
use crate::socket_adapter::SocketPairAdapter;
use crate::spawn::{ChildRendererConfig, spawn_renderer_child_with_attestation};

/// Default channel capacity for cross-OS renderer crash notifications.
pub const DEFAULT_CRASH_CHANNEL_CAPACITY: usize = 32;

/// Typed errors returned by [`RuntimeFactory::start_runtime`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RuntimeError {
    /// Required process or OS sandbox isolation could not be attested by the child.
    #[error("required isolation policy not satisfied: {reason}")]
    SandboxRequired {
        /// Human-readable reason the policy rejected the runtime.
        reason: String,
    },

    /// Failed to spawn or handshake with a renderer child process.
    #[error("renderer spawn failed: {reason}")]
    SpawnFailed {
        /// Human-readable spawn or IPC error detail.
        reason: String,
    },

    /// Supplied runtime config is internally inconsistent.
    #[error("invalid runtime config: {reason}")]
    InvalidConfig {
        /// Human-readable config error detail.
        reason: String,
    },
}

/// Cross-OS crash notification emitted by [`crate::SupervisedRenderer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererCrashEvent {
    /// Tab identifier owning the crashed frame, when scoped to a tab.
    pub tab_id: u64,
    /// Process exit code, when reported by the OS.
    pub exit_code: Option<i32>,
    /// Unix signal number, when terminated by a signal.
    pub signal: Option<i32>,
    /// Monotonic crash count recorded for this supervised renderer slot.
    pub crash_count: u64,
    /// Whether the sole 60-second cooldown permits an automatic restart.
    pub can_auto_restart: bool,
    /// Static human-readable diagnostic summary.
    pub message: &'static str,
}

/// Authoritative config consumed by [`RuntimeFactory::start_runtime`].
#[derive(Clone)]
pub struct RuntimeConfig {
    /// Path to the `browsr` executable supporting `renderer-child` and `media-child`.
    pub binary: PathBuf,
    /// Build identifier exchanged during the IPC handshake.
    pub build_id: &'static str,
    /// Explicit isolation policy (defaults to `IsolationPolicy::Required { allow_jit: false }`).
    pub policy: IsolationPolicy,
    /// Permit host fetches to loopback `http://` targets for local fixtures or tests.
    pub allow_loopback: bool,
    /// Optional outbound HTTP proxy URL (`http://[user:pass@]host:port`).
    pub proxy_url: Option<String>,
    /// Emit standard browser request headers when absent.
    pub browser_headers: bool,
    /// Timeout enforced while waiting for the renderer child IPC handshake.
    pub open_timeout: Duration,
    /// Shared profile registry owning per-profile storage and cookie jars.
    pub profile_registry: Arc<ProfileRegistry>,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("binary", &self.binary)
            .field("build_id", &self.build_id)
            .field("policy", &self.policy)
            .field("allow_loopback", &self.allow_loopback)
            .field("proxy_url", &self.proxy_url)
            .field("browser_headers", &self.browser_headers)
            .field("open_timeout", &self.open_timeout)
            .finish_non_exhaustive()
    }
}

/// Engine handle produced by [`RuntimeFactory::start_runtime`].
///
/// Uses [`Self::MultiProcess`] for all production policies and reserves
/// [`Self::InProcess`] strictly for explicit [`IsolationPolicy::UnsafeInProcessDevOnly`].
pub enum RuntimeEngine {
    /// Site-isolated multi-process renderer pool.
    MultiProcess(Arc<MultiProcessEngine>),
    /// Explicit unsafe in-process adapter (dev or benchmark override only).
    InProcess(Arc<SocketPairAdapter>),
}

impl RuntimeEngine {
    /// Return the inner [`MultiProcessEngine`] when running in multi-process mode.
    #[must_use]
    pub fn as_multi_process(&self) -> Option<&Arc<MultiProcessEngine>> {
        match self {
            Self::MultiProcess(engine) => Some(engine),
            Self::InProcess(_) => None,
        }
    }

    /// Return the inner [`SocketPairAdapter`] when running in explicit unsafe in-process mode.
    #[must_use]
    pub fn as_in_process(&self) -> Option<&Arc<SocketPairAdapter>> {
        match self {
            Self::MultiProcess(_) => None,
            Self::InProcess(adapter) => Some(adapter),
        }
    }
}

/// Started runtime handle pairing the engine with its attested isolation report and crash feed.
pub struct RuntimeHandle {
    /// Authoritative page engine adapter.
    pub engine: Arc<RuntimeEngine>,
    /// Child-attested isolation report (or explicit `InProcessUnsafe` report).
    pub isolation: AppliedIsolationReport,
    /// Cross-OS crash notifications emitted by supervised renderer slots.
    pub crash_rx: mpsc::Receiver<RendererCrashEvent>,
}

/// Single authoritative factory constructing browser page runtimes under an [`IsolationPolicy`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RuntimeFactory;

impl RuntimeFactory {
    /// Start a page runtime enforcing `config.policy` with zero silent fallbacks.
    pub async fn start_runtime(config: RuntimeConfig) -> Result<RuntimeHandle, RuntimeError> {
        let (crash_tx, crash_rx) = mpsc::channel(DEFAULT_CRASH_CHANNEL_CAPACITY);
        if config.policy.allows_in_process() {
            return Err(RuntimeError::InvalidConfig {
                reason: "in-process unsafe runtime requires start_in_process_unsafe with caller-supplied SocketPairAdapter".to_owned(),
            });
        }
        let child_cfg = ChildRendererConfig::from_policy(
            config.binary,
            config.policy,
            config.open_timeout,
            config.allow_loopback,
            config.proxy_url,
            config.browser_headers,
        );
        // Perform an immediate child launch check so `Required` fails closed at startup
        // using the child's real post-apply IPC attestation rather than host probing.
        let (probe_transport, mut probe_child, attestation) =
            spawn_renderer_child_with_attestation(&child_cfg)
                .await
                .map_err(|err| RuntimeError::SpawnFailed {
                    reason: err.to_string(),
                })?;
        drop(probe_transport);
        let _ = probe_child.kill_now();
        let isolation = check_child_attestation(attestation.as_ref(), config.policy)?;
        let engine = Arc::new(MultiProcessEngine::with_profile_registry(
            child_cfg,
            config.profile_registry,
        ));
        let weak_engine = Arc::downgrade(&engine);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(50));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if crash_tx.is_closed() {
                    break;
                }
                let Some(engine) = weak_engine.upgrade() else {
                    break;
                };
                engine.poll_crashed_tabs(&crash_tx).await;
            }
        });
        Ok(RuntimeHandle {
            engine: Arc::new(RuntimeEngine::MultiProcess(engine)),
            isolation,
            crash_rx,
        })
    }

    /// Wrap a caller-constructed in-process [`SocketPairAdapter`] strictly under
    /// [`IsolationPolicy::UnsafeInProcessDevOnly`] with `in_process: true`.
    pub fn wrap_in_process_unsafe(
        adapter: Arc<SocketPairAdapter>,
        policy: IsolationPolicy,
    ) -> Result<RuntimeHandle, RuntimeError> {
        if !policy.allows_in_process() {
            return Err(RuntimeError::SandboxRequired {
                reason: "in-process runtime is forbidden unless IsolationPolicy::UnsafeInProcessDevOnly { in_process: true, .. } is set".to_owned(),
            });
        }
        let (_crash_tx, crash_rx) = mpsc::channel(DEFAULT_CRASH_CHANNEL_CAPACITY);
        Ok(RuntimeHandle {
            engine: Arc::new(RuntimeEngine::InProcess(adapter)),
            isolation: AppliedIsolationReport::in_process_unsafe(
                policy.allow_jit(),
                "explicit UnsafeInProcessDevOnly override",
            ),
            crash_rx,
        })
    }
}

/// Convert a wire [`SandboxAttestation`] into an [`AppliedIsolationReport`].
#[must_use]
pub fn attestation_to_report(att: &SandboxAttestation) -> AppliedIsolationReport {
    AppliedIsolationReport {
        process_model: ProcessModel::MultiProcess,
        backend: SandboxBackendKind::parse_str(&att.backend),
        enforced: att.enforced,
        degraded: att.degraded,
        degraded_reason: att.degraded_reason.clone(),
        allow_jit: att.allow_jit,
        stages_applied: att.stages_applied.clone(),
        seccomp_instructions: usize::try_from(att.seccomp_instructions).unwrap_or(usize::MAX),
        landlock_abi: att.landlock_abi,
        seatbelt_enforced: att.seatbelt_enforced,
        appcontainer_enforced: att.appcontainer_enforced,
    }
}

/// Check a child process's post-apply [`SandboxAttestation`] against `policy`.
///
/// Fails closed under [`IsolationPolicy::Required`] when attestation is missing,
/// reports `enforced == false`, or reports `degraded == true`.
pub fn check_child_attestation(
    attestation: Option<&SandboxAttestation>,
    policy: IsolationPolicy,
) -> Result<AppliedIsolationReport, RuntimeError> {
    let report = match attestation {
        Some(att) => attestation_to_report(att),
        None => {
            return Err(RuntimeError::SandboxRequired {
                reason: "renderer child did not return a post-apply sandbox attestation".to_owned(),
            });
        }
    };
    report
        .check_against_policy(policy)
        .map_err(|err| RuntimeError::SandboxRequired {
            reason: err.to_string(),
        })?;
    Ok(report)
}

impl EngineAdapter for RuntimeEngine {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        match self {
            Self::MultiProcess(e) => e.open_url(tab_id, url).await,
            Self::InProcess(a) => a.open_url(tab_id, url).await,
        }
    }

    async fn open_url_in_profile(
        &self,
        tab_id: u64,
        profile_id: &str,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        match self {
            Self::MultiProcess(e) => e.open_url_in_profile(tab_id, profile_id, url).await,
            Self::InProcess(a) => a.open_url_in_profile(tab_id, profile_id, url).await,
        }
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        match self {
            Self::MultiProcess(e) => e.navigate(tab_id, frame_id, url).await,
            Self::InProcess(a) => a.navigate(tab_id, frame_id, url).await,
        }
    }

    async fn navigate_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.navigate_in_profile(tab_id, frame_id, profile_id, url)
                    .await
            }
            Self::InProcess(a) => {
                a.navigate_in_profile(tab_id, frame_id, profile_id, url)
                    .await
            }
        }
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        match self {
            Self::MultiProcess(e) => e.watermark(frame_id).await,
            Self::InProcess(a) => a.watermark(frame_id).await,
        }
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        match self {
            Self::MultiProcess(e) => e.wait_settled(frame_id, quiet_window_ms, max_wait_ms).await,
            Self::InProcess(a) => a.wait_settled(frame_id, quiet_window_ms, max_wait_ms).await,
        }
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        match self {
            Self::MultiProcess(e) => e.observe(frame_id, since_cursor, max_nodes).await,
            Self::InProcess(a) => a.observe(frame_id, since_cursor, max_nodes).await,
        }
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        match self {
            Self::MultiProcess(e) => e.find(frame_id, query, limit).await,
            Self::InProcess(a) => a.find(frame_id, query, limit).await,
        }
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        match self {
            Self::MultiProcess(e) => e.act(request).await,
            Self::InProcess(a) => a.act(request).await,
        }
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        match self {
            Self::MultiProcess(e) => e.send_input(frame_id, event).await,
            Self::InProcess(a) => a.send_input(frame_id, event).await,
        }
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        match self {
            Self::MultiProcess(e) => e.push_control_generation(control_generation).await,
            Self::InProcess(a) => a.push_control_generation(control_generation).await,
        }
    }

    async fn set_page_size(&self, width: u32, height: u32) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => e.set_page_size(width, height).await,
            Self::InProcess(a) => a.set_page_size(width, height).await,
        }
    }

    async fn set_frame_viewport(
        &self,
        frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => e.set_frame_viewport(frame_id, width, height).await,
            Self::InProcess(a) => a.set_frame_viewport(frame_id, width, height).await,
        }
    }

    async fn set_page_zoom(&self, frame_id: u64, zoom_milli: u32) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => e.set_page_zoom(frame_id, zoom_milli).await,
            Self::InProcess(a) => a.set_page_zoom(frame_id, zoom_milli).await,
        }
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        match self {
            Self::MultiProcess(e) => e.capture(frame_id, max_width, max_height).await,
            Self::InProcess(a) => a.capture(frame_id, max_width, max_height).await,
        }
    }

    async fn capture_redacted(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        match self {
            Self::MultiProcess(e) => e.capture_redacted(frame_id, max_width, max_height).await,
            Self::InProcess(a) => a.capture_redacted(frame_id, max_width, max_height).await,
        }
    }

    async fn query_devtools(&self, frame_id: u64) -> Result<DevToolsSnapshot, HostError> {
        match self {
            Self::MultiProcess(e) => e.query_devtools(frame_id).await,
            Self::InProcess(a) => a.query_devtools(frame_id).await,
        }
    }

    async fn inspect(
        &self,
        req: browsr_proto::InspectRequest,
    ) -> Result<browsr_proto::InspectResponse, HostError> {
        match self {
            Self::MultiProcess(e) => e.inspect(req).await,
            Self::InProcess(a) => a.inspect(req).await,
        }
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => e.close(tab_id).await,
            Self::InProcess(a) => a.close(tab_id).await,
        }
    }

    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavigatedState>, HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.navigate_cancellable_in_profile(tab_id, frame_id, profile_id, url, cancel)
                    .await
            }
            Self::InProcess(a) => {
                a.navigate_cancellable_in_profile(tab_id, frame_id, profile_id, url, cancel)
                    .await
            }
        }
    }

    async fn navigate_page_request(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.navigate_page_request(tab_id, frame_id, profile_id, request, cancel)
                    .await
            }
            Self::InProcess(a) => {
                a.navigate_page_request(tab_id, frame_id, profile_id, request, cancel)
                    .await
            }
        }
    }

    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<browsr_ipc::WirePageAttention>,
    ) -> Result<FrameTickResult, HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.tick_frame(frame_id, advance_ms, run_raf, document_epoch, attention)
                    .await
            }
            Self::InProcess(a) => {
                <SocketPairAdapter as EngineAdapter>::tick_frame(
                    a,
                    frame_id,
                    advance_ms,
                    run_raf,
                    document_epoch,
                    attention,
                )
                .await
            }
        }
    }

    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        match self {
            Self::MultiProcess(e) => e.fetch_and_push_subresources(frame_id, hints).await,
            Self::InProcess(a) => a.fetch_and_push_subresources(frame_id, hints).await,
        }
    }

    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<browsr_ipc::WireNavigation>), HostError> {
        match self {
            Self::MultiProcess(e) => e.drain_frame_subresources(frame_id, initial_hints).await,
            Self::InProcess(a) => a.drain_frame_subresources(frame_id, initial_hints).await,
        }
    }

    async fn cancel_fetches(&self, frame_id: u64, request_ids: &[u64]) {
        match self {
            Self::MultiProcess(e) => e.cancel_fetches(frame_id, request_ids).await,
            Self::InProcess(a) => a.cancel_fetches(frame_id, request_ids).await,
        }
    }

    async fn cancel_all_fetches(&self, frame_id: u64) {
        match self {
            Self::MultiProcess(e) => e.cancel_all_fetches(frame_id).await,
            Self::InProcess(a) => a.cancel_all_fetches(frame_id).await,
        }
    }

    async fn hold_page_commands(
        &self,
        frame_id: u64,
        commands: crate::held_commands::PageCommands,
    ) {
        match self {
            Self::MultiProcess(e) => e.hold_page_commands(frame_id, commands).await,
            Self::InProcess(a) => a.hold_page_commands(frame_id, commands).await,
        }
    }

    async fn open_page_request(
        &self,
        tab_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.open_page_request(tab_id, profile_id, request, cancel)
                    .await
            }
            Self::InProcess(a) => {
                a.open_page_request(tab_id, profile_id, request, cancel)
                    .await
            }
        }
    }

    async fn deliver_window_message(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        message: browsr_ipc::WireCrossProcessMessage,
    ) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => {
                e.deliver_window_message(frame_id, child_frame, message)
                    .await
            }
            Self::InProcess(a) => {
                a.deliver_window_message(frame_id, child_frame, message)
                    .await
            }
        }
    }

    async fn read_page_file(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        url: String,
        offset: u64,
    ) -> Result<Option<browsr_ipc::WirePageFilePart>, HostError> {
        match self {
            Self::MultiProcess(e) => e.read_page_file(frame_id, child_frame, url, offset).await,
            Self::InProcess(a) => a.read_page_file(frame_id, child_frame, url, offset).await,
        }
    }

    async fn page_history(
        &self,
        frame_id: u64,
        document_epoch: u64,
        select: Option<u32>,
    ) -> Result<Vec<browsr_ipc::WireHistoryStep>, HostError> {
        match self {
            Self::MultiProcess(e) => e.page_history(frame_id, document_epoch, select).await,
            Self::InProcess(a) => a.page_history(frame_id, document_epoch, select).await,
        }
    }

    async fn set_history_context(&self, tab_id: u64, context: browsr_ipc::WireHistoryContext) {
        match self {
            Self::MultiProcess(e) => e.set_history_context(tab_id, context).await,
            Self::InProcess(a) => a.set_history_context(tab_id, context).await,
        }
    }

    async fn set_first_attention(&self, tab_id: u64, attention: browsr_ipc::WirePageAttention) {
        match self {
            Self::MultiProcess(e) => e.set_first_attention(tab_id, attention).await,
            Self::InProcess(a) => a.set_first_attention(tab_id, attention).await,
        }
    }

    async fn open_window_context(
        &self,
        tab_id: u64,
        opener_tab_id: Option<u64>,
        context: browsr_ipc::WireWindowContext,
    ) {
        match self {
            Self::MultiProcess(e) => e.open_window_context(tab_id, opener_tab_id, context).await,
            Self::InProcess(a) => a.open_window_context(tab_id, opener_tab_id, context).await,
        }
    }

    async fn set_window_opener_url(&self, tab_id: u64, url: Option<String>) {
        match self {
            Self::MultiProcess(e) => e.set_window_opener_url(tab_id, url).await,
            Self::InProcess(a) => a.set_window_opener_url(tab_id, url).await,
        }
    }

    async fn take_window_severed(&self, tab_id: u64) -> bool {
        match self {
            Self::MultiProcess(e) => e.take_window_severed(tab_id).await,
            Self::InProcess(a) => a.take_window_severed(tab_id).await,
        }
    }

    async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: WireRealtimeEvent,
    ) -> Result<(), HostError> {
        match self {
            Self::MultiProcess(e) => e.send_realtime_event(frame_id, event).await,
            Self::InProcess(a) => a.send_realtime_event(frame_id, event).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux_att(enforced: bool, degraded: bool) -> SandboxAttestation {
        SandboxAttestation {
            backend: "linux".to_owned(),
            enforced,
            degraded,
            degraded_reason: degraded.then(|| "landlock unsupported".to_owned()),
            allow_jit: false,
            stages_applied: vec![
                "unshare_namespaces".to_owned(),
                "install_seccomp".to_owned(),
            ],
            seccomp_instructions: 64,
            landlock_abi: (!degraded).then_some(5),
            seatbelt_enforced: false,
            appcontainer_enforced: false,
        }
    }

    #[test]
    fn required_fails_closed_on_missing_degraded_or_unenforced_attestation() {
        let required = IsolationPolicy::required();
        assert!(matches!(
            check_child_attestation(None, required),
            Err(RuntimeError::SandboxRequired { .. })
        ));
        assert!(matches!(
            check_child_attestation(Some(&linux_att(false, false)), required),
            Err(RuntimeError::SandboxRequired { .. })
        ));
        assert!(matches!(
            check_child_attestation(Some(&linux_att(true, true)), required),
            Err(RuntimeError::SandboxRequired { .. })
        ));
        let ok = check_child_attestation(Some(&linux_att(true, false)), required)
            .expect("enforced non-degraded attestation accepted");
        assert!(ok.enforced);
        assert!(!ok.degraded);
        assert!(!ok.allow_jit);
        assert_eq!(ok.backend, SandboxBackendKind::Linux);
    }

    #[test]
    fn best_effort_accepts_degraded_child_attestation() {
        let policy = IsolationPolicy::best_effort();
        let report = check_child_attestation(Some(&linux_att(false, true)), policy)
            .expect("best-effort accepts degraded child");
        assert!(report.degraded);
        assert!(!report.enforced);
        assert_eq!(report.process_model, ProcessModel::MultiProcess);
    }

    #[tokio::test]
    async fn wrap_in_process_unsafe_requires_explicit_override() {
        let (host_tx, _renderer_tx) = browsr_ipc::FramedTransport::pair().expect("transport pair");
        let adapter = Arc::new(SocketPairAdapter::new(host_tx));
        assert!(matches!(
            RuntimeFactory::wrap_in_process_unsafe(
                Arc::clone(&adapter),
                IsolationPolicy::required()
            ),
            Err(RuntimeError::SandboxRequired { .. })
        ));
        let handle = RuntimeFactory::wrap_in_process_unsafe(
            adapter,
            IsolationPolicy::UnsafeInProcessDevOnly {
                in_process: true,
                disable_sandbox: true,
                allow_jit: false,
            },
        )
        .expect("explicit unsafe override allowed");
        assert_eq!(
            handle.isolation.process_model,
            ProcessModel::InProcessUnsafe
        );
        assert!(!handle.isolation.enforced);
    }
}
