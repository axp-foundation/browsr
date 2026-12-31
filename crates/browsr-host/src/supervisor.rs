//! Supervised out-of-process renderer lifecycle and crash recovery (`B12`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use browsr_ipc::{WireNodeRef, WireObservation};
use browsr_net::{CookieJar, PartitionedStorage};
use tokio::sync::Mutex;

use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, NavigatedState, SettledState,
    WatermarkState,
};
use crate::error::HostError;
use crate::oopif_bridge::OopifProcessPoolBridge;
use crate::runtime_factory::RendererCrashEvent;
use crate::socket_adapter::{FetchedDocument, SocketPairAdapter};
use crate::spawn::{
    ChildExitStatus, ChildRendererConfig, ChildRendererHandle,
    spawn_renderer_child_with_profile_and_storage,
};

const AUTO_RESTART_COOLDOWN: Duration = Duration::from_secs(60);

struct ActiveRenderer {
    adapter: Arc<SocketPairAdapter>,
    child: ChildRendererHandle,
    /// Owner of the processes that hold cross-site iframes of this renderer's pages.
    iframes: Arc<OopifProcessPoolBridge>,
}

impl ActiveRenderer {
    async fn launch(
        config: &ChildRendererConfig,
        cookie_jar: &Arc<std::sync::Mutex<CookieJar>>,
        profile_id: &str,
        web_storage: Option<&Arc<PartitionedStorage>>,
    ) -> Result<Self, HostError> {
        let (adapter, child) = spawn_renderer_child_with_profile_and_storage(
            config,
            Arc::clone(cookie_jar),
            profile_id,
            web_storage.cloned(),
        )
        .await?;
        #[cfg(unix)]
        let iframes = Arc::new(OopifProcessPoolBridge::new(
            profile_id,
            config.clone(),
            Arc::clone(cookie_jar),
            web_storage.cloned(),
        ));
        #[cfg(not(unix))]
        let iframes = Arc::new(OopifProcessPoolBridge::in_memory(profile_id));
        Ok(Self {
            adapter: Arc::new(adapter.with_oopif_bridge(Arc::clone(&iframes))),
            child,
            iframes,
        })
    }

    /// End the iframe processes and return the page process for reaping.
    async fn into_child(self) -> ChildRendererHandle {
        self.iframes.terminate_all().await;
        self.child
    }
}

struct SupervisedState {
    active: Option<ActiveRenderer>,
    generation: u64,
    crash_count: u64,
    crashed_this_gen: bool,
    last_exit_status: Option<ChildExitStatus>,
    last_auto_restart_at: Option<Instant>,
    /// Page size that a restarted process gets.
    page_size: Option<(u32, u32)>,
}

/// Supervises a live out-of-process renderer child and its IPC adapter.
///
/// Transport and IPC failures mark the active child dead and return a typed
/// [`HostError`] instead of panicking or terminating the host process.
pub struct SupervisedRenderer {
    config: ChildRendererConfig,
    cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    profile_id: String,
    web_storage: Option<Arc<PartitionedStorage>>,
    crash_tx: Option<tokio::sync::mpsc::Sender<RendererCrashEvent>>,
    restart_lock: Mutex<()>,
    state: Mutex<SupervisedState>,
}

impl SupervisedRenderer {
    /// Spawn an initial renderer child process using `config` with a fresh [`CookieJar`].
    pub async fn start(config: ChildRendererConfig) -> Result<Self, HostError> {
        Self::start_with_cookie_jar(config, Arc::new(std::sync::Mutex::new(CookieJar::new()))).await
    }

    /// Spawn an initial renderer child process using `config` and sharing `cookie_jar`.
    pub async fn start_with_cookie_jar(
        config: ChildRendererConfig,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Result<Self, HostError> {
        Self::start_with_profile(config, cookie_jar, "default").await
    }

    /// Spawn an initial renderer child process using `config`, sharing `cookie_jar`,
    /// and tagging ephemeral cookie contexts with `profile_id`.
    pub async fn start_with_profile(
        config: ChildRendererConfig,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
        profile_id: impl Into<String>,
    ) -> Result<Self, HostError> {
        Self::start_with_storage(config, cookie_jar, profile_id, None).await
    }

    /// Spawn an initial renderer child process using `config`, sharing `cookie_jar`,
    /// tagging contexts with `profile_id`, and optionally persisting `localStorage`
    /// via `web_storage`.
    pub async fn start_with_storage(
        config: ChildRendererConfig,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
        profile_id: impl Into<String>,
        web_storage: Option<Arc<PartitionedStorage>>,
    ) -> Result<Self, HostError> {
        let profile_id = profile_id.into();
        let active =
            ActiveRenderer::launch(&config, &cookie_jar, &profile_id, web_storage.as_ref()).await?;
        let state = SupervisedState {
            active: Some(active),
            generation: 1,
            crash_count: 0,
            crashed_this_gen: false,
            last_exit_status: None,
            last_auto_restart_at: None,
            page_size: None,
        };
        Ok(Self {
            config,
            cookie_jar,
            profile_id,
            web_storage,
            crash_tx: None,
            restart_lock: Mutex::new(()),
            state: Mutex::new(state),
        })
    }

    /// Attach a cross-OS channel receiving [`RendererCrashEvent`] on child crash or IPC EOF.
    #[must_use]
    pub fn with_crash_channel(mut self, tx: tokio::sync::mpsc::Sender<RendererCrashEvent>) -> Self {
        self.crash_tx = Some(tx);
        self
    }

    fn emit_crash_event(&self, state: &SupervisedState, exit_status: Option<ChildExitStatus>) {
        if let Some(ref tx) = self.crash_tx {
            let can_auto_restart = can_auto_restart_at(state.last_auto_restart_at, Instant::now());
            let _ = tx.try_send(RendererCrashEvent {
                tab_id: 0,
                exit_code: exit_status.and_then(|s| s.exit_code),
                signal: exit_status.and_then(|s| s.signal),
                crash_count: state.crash_count,
                can_auto_restart,
                message: "renderer process ended unexpectedly",
            });
        }
    }

    /// Return the OS process ID of the current live child renderer, if any.
    pub async fn pid(&self) -> Option<u32> {
        let state = self.state.lock().await;
        state.active.as_ref().map(|active| active.child.pid())
    }

    /// Return the monotonic count of detected child crashes and restarts.
    pub async fn crash_count(&self) -> u64 {
        self.state.lock().await.crash_count
    }

    /// Return the exit status captured from the most recently exited or reaped child.
    pub async fn last_exit_status(&self) -> Option<ChildExitStatus> {
        self.state.lock().await.last_exit_status
    }

    /// Return whether the crash-loop circuit breaker permits an automatic restart.
    pub async fn can_auto_restart(&self) -> bool {
        let state = self.state.lock().await;
        can_auto_restart_at(state.last_auto_restart_at, Instant::now())
    }

    /// Record an automatic restart attempt to enforce the 60-second crash-loop cooldown.
    pub async fn record_auto_restart(&self) {
        self.state.lock().await.last_auto_restart_at = Some(Instant::now());
    }

    /// Check whether the current child process is still running without blocking.
    ///
    /// Detects an exited child, records the crash once for that generation, and
    /// clears the dead handle so [`Self::pid`] returns `None`.
    pub async fn is_alive(&self) -> bool {
        let mut state = self.state.lock().await;
        let Some(active) = state.active.as_mut() else {
            return false;
        };
        let exit_status = match active.child.try_exited_status() {
            Ok(None) => return true,
            Ok(Some(status)) => Some(status),
            Err(_) => None,
        };
        if exit_status.is_some() {
            state.last_exit_status = exit_status;
        }
        let prev_count = state.crash_count;
        record_crash(&mut state);
        if state.crash_count > prev_count {
            self.emit_crash_event(&state, state.last_exit_status);
        }
        let dead = state.active.take();
        drop(state);
        if let Some(dead) = dead {
            dead.iframes.terminate_all().await;
        }
        false
    }

    /// Kill and reap any existing child, spawn a fresh renderer child, and return its PID.
    ///
    /// Increments [`Self::crash_count`] if no crash was already recorded for the
    /// replaced child generation.
    pub async fn restart(&self) -> Result<u32, HostError> {
        let _restart_guard = self.restart_lock.lock().await;
        let old = {
            let mut state = self.state.lock().await;
            let old = state.active.take();
            state.generation = state.generation.saturating_add(1);
            record_crash(&mut state);
            old
        };
        if let Some(old) = old
            && let Ok(Some(status)) = reap_child(old.into_child().await).await
        {
            self.state.lock().await.last_exit_status = Some(status);
        }

        let active = ActiveRenderer::launch(
            &self.config,
            &self.cookie_jar,
            &self.profile_id,
            self.web_storage.as_ref(),
        )
        .await?;
        let page_size = self.state.lock().await.page_size;
        if let Some((width, height)) = page_size {
            active.adapter.set_page_size(width, height).await?;
        }
        let new_pid = active.child.pid();
        let mut state = self.state.lock().await;
        state.crashed_this_gen = false;
        state.active = Some(active);
        Ok(new_pid)
    }

    /// Terminate the active child renderer process immediately without restarting.
    ///
    /// Allows callers and tests to simulate a renderer crash (`B12`) without `unsafe`.
    pub async fn terminate_child(&self) -> Result<(), HostError> {
        let old = {
            let mut state = self.state.lock().await;
            let old = state.active.take();
            if old.is_some() {
                record_crash(&mut state);
            }
            old
        };
        let Some(old) = old else {
            return Ok(());
        };
        let status = reap_child(old.into_child().await).await.map_err(|err| {
            HostError::Server(format!("failed to terminate renderer child: {err}"))
        })?;
        if let Some(captured) = status {
            self.state.lock().await.last_exit_status = Some(captured);
        }
        Ok(())
    }

    /// Fetch the document that `request` names. Returns `Ok(None)` when `cancel` stops the fetch.
    pub(crate) async fn fetch_document(
        &self,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<FetchedDocument>, HostError> {
        let (_, adapter) = self.current_adapter().await?;
        Box::pin(adapter.fetch_document(request, cancel)).await
    }

    /// Load `doc` into `frame_id`, or into a new root frame when `frame_id` is `None`.
    pub(crate) async fn commit_document(
        &self,
        tab_id: u64,
        frame_id: Option<u64>,
        doc: FetchedDocument,
    ) -> Result<NavigatedState, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = Box::pin(adapter.commit_document(tab_id, frame_id, doc)).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn current_adapter(&self) -> Result<(u64, Arc<SocketPairAdapter>), HostError> {
        let state = self.state.lock().await;
        match state.active.as_ref() {
            Some(active) => Ok((state.generation, Arc::clone(&active.adapter))),
            None => Err(HostError::TransportClosed),
        }
    }

    async fn record_if_transport_error<T>(
        &self,
        call_gen: u64,
        result: Result<T, HostError>,
    ) -> Result<T, HostError> {
        if let Err(ref err) = result
            && is_transport_error(err)
        {
            self.mark_dead(call_gen).await;
        }
        result
    }

    async fn mark_dead(&self, call_gen: u64) {
        let dead = {
            let mut state = self.state.lock().await;
            if state.generation != call_gen {
                return;
            }
            let prev_count = state.crash_count;
            record_crash(&mut state);
            if state.crash_count > prev_count {
                self.emit_crash_event(&state, state.last_exit_status);
            }
            state.active.take()
        };
        if let Some(dead) = dead
            && let Ok(Some(status)) = reap_child(dead.into_child().await).await
        {
            let mut state = self.state.lock().await;
            if state.generation == call_gen {
                state.last_exit_status = Some(status);
            }
        }
    }
}

impl EngineAdapter for SupervisedRenderer {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.open_url(tab_id, url).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.navigate(tab_id, frame_id, url).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.watermark(frame_id).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter
            .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
            .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.observe(frame_id, since_cursor, max_nodes).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.find(frame_id, query, limit).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.act(request).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.push_control_generation(control_generation).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn set_page_size(&self, width: u32, height: u32) -> Result<(), HostError> {
        self.state.lock().await.page_size = Some((width, height));
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.set_page_size(width, height).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn set_frame_viewport(
        &self,
        frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<(), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.set_frame_viewport(frame_id, width, height).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn set_page_zoom(&self, frame_id: u64, zoom_milli: u32) -> Result<(), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.set_page_zoom(frame_id, zoom_milli).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.capture(frame_id, max_width, max_height).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn capture_redacted(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter
            .capture_redacted(frame_id, max_width, max_height)
            .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireInputEvent,
    ) -> Result<crate::adapter::InputResult, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.send_input(frame_id, event).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<browsr_proto::DevToolsSnapshot, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.query_devtools(frame_id).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn inspect(
        &self,
        req: browsr_proto::InspectRequest,
    ) -> Result<browsr_proto::InspectResponse, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.inspect(req).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = adapter.close(tab_id).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<crate::adapter::NavigatedState>, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = EngineAdapter::navigate_cancellable_in_profile(
            adapter.as_ref(),
            tab_id,
            frame_id,
            profile_id,
            url,
            cancel,
        )
        .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn navigate_page_request(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<crate::adapter::NavigatedState>, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = EngineAdapter::navigate_page_request(
            adapter.as_ref(),
            tab_id,
            frame_id,
            profile_id,
            request,
            cancel,
        )
        .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<browsr_ipc::WirePageAttention>,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = EngineAdapter::tick_frame(
            adapter.as_ref(),
            frame_id,
            advance_ms,
            run_raf,
            document_epoch,
            attention,
        )
        .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result =
            EngineAdapter::fetch_and_push_subresources(adapter.as_ref(), frame_id, hints).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<browsr_ipc::WireNavigation>), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result =
            EngineAdapter::drain_frame_subresources(adapter.as_ref(), frame_id, initial_hints)
                .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn cancel_fetches(&self, frame_id: u64, request_ids: &[u64]) {
        if let Ok((_, adapter)) = self.current_adapter().await {
            EngineAdapter::cancel_fetches(adapter.as_ref(), frame_id, request_ids).await;
        }
    }

    async fn hold_page_commands(&self, frame_id: u64, commands: crate::PageCommands) {
        if let Ok((_, adapter)) = self.current_adapter().await {
            EngineAdapter::hold_page_commands(adapter.as_ref(), frame_id, commands).await;
        }
    }

    async fn deliver_window_message(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        message: browsr_ipc::WireCrossProcessMessage,
    ) -> Result<(), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result =
            EngineAdapter::deliver_window_message(adapter.as_ref(), frame_id, child_frame, message)
                .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn read_page_file(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        url: String,
        offset: u64,
    ) -> Result<Option<browsr_ipc::WirePageFilePart>, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result =
            EngineAdapter::read_page_file(adapter.as_ref(), frame_id, child_frame, url, offset)
                .await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn page_history(
        &self,
        frame_id: u64,
        document_epoch: u64,
        select: Option<u32>,
    ) -> Result<Vec<browsr_ipc::WireHistoryStep>, HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result =
            EngineAdapter::page_history(adapter.as_ref(), frame_id, document_epoch, select).await;
        self.record_if_transport_error(call_gen, result).await
    }

    async fn set_history_context(&self, tab_id: u64, context: browsr_ipc::WireHistoryContext) {
        if let Ok((_, adapter)) = self.current_adapter().await {
            EngineAdapter::set_history_context(adapter.as_ref(), tab_id, context).await;
        }
    }

    async fn set_first_attention(&self, tab_id: u64, attention: browsr_ipc::WirePageAttention) {
        if let Ok((_, adapter)) = self.current_adapter().await {
            EngineAdapter::set_first_attention(adapter.as_ref(), tab_id, attention).await;
        }
    }

    async fn cancel_all_fetches(&self, frame_id: u64) {
        if let Ok((_, adapter)) = self.current_adapter().await {
            EngineAdapter::cancel_all_fetches(adapter.as_ref(), frame_id).await;
        }
    }

    async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireRealtimeEvent,
    ) -> Result<(), HostError> {
        let (call_gen, adapter) = self.current_adapter().await?;
        let result = EngineAdapter::send_realtime_event(adapter.as_ref(), frame_id, event).await;
        self.record_if_transport_error(call_gen, result).await
    }
}

impl Drop for SupervisedRenderer {
    fn drop(&mut self) {
        // The bridge and the adapter refer to each other, so dropping them frees neither.
        if let Some(active) = self.state.get_mut().active.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move { active.iframes.terminate_all().await });
        }
    }
}

fn record_crash(state: &mut SupervisedState) {
    if !state.crashed_this_gen {
        state.crash_count = state.crash_count.saturating_add(1);
        state.crashed_this_gen = true;
    }
}

fn is_transport_error(err: &HostError) -> bool {
    matches!(err, HostError::TransportClosed | HostError::Ipc(_))
}

fn can_auto_restart_at(last_auto_restart_at: Option<Instant>, now: Instant) -> bool {
    match last_auto_restart_at {
        None => true,
        Some(last) => now.saturating_duration_since(last) >= AUTO_RESTART_COOLDOWN,
    }
}

async fn reap_child(mut child: ChildRendererHandle) -> std::io::Result<Option<ChildExitStatus>> {
    tokio::task::spawn_blocking(move || {
        child.kill_now()?;
        Ok(child.last_exit_status())
    })
    .await
    .map_err(std::io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_restart_circuit_breaker_blocks_second_crash_within_60s() {
        let start = Instant::now();
        assert!(can_auto_restart_at(None, start));

        let within_cooldown = start + Duration::from_secs(59);
        assert!(!can_auto_restart_at(Some(start), within_cooldown));

        let at_cooldown = start + AUTO_RESTART_COOLDOWN;
        assert!(can_auto_restart_at(Some(start), at_cooldown));
    }
}
