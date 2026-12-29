//! Host-side benchmark-mode RPC helpers and multi-round subresource draining
//! for [`SocketPairAdapter`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axp_browser_ipc::{
    HostToRenderer, MAX_SUBRESOURCE_HINTS, RendererToHost, WirePageAttention, WireSubresourceHint,
};

use super::adapter::SocketPairAdapter;
use super::net_bridge::{MAX_SUBRESOURCE_BYTES, fetch_single_hint, host_key_for_url};
use super::url_util::{TabFetchLimiter, acquire_fetch_permits};
use super::wire_codec::unexpected_or_error;
use crate::error::HostError;
use crate::window_message::WindowMessage;

/// Maximum multi-round subresource fetch iterations per [`SocketPairAdapter::drain_subresources`] call.
pub const MAX_SUBRESOURCE_ROUNDS: usize = 32;

/// Result returned by [`SocketPairAdapter::tick_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickFrameOutcome {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Newly discovered subresources (dynamic scripts, module imports, fetches).
    pub pending_subresources: Vec<WireSubresourceHint>,
    /// Number of timers still queued after this tick.
    pub pending_timers: u32,
    /// Number of `requestAnimationFrame` callbacks still queued after this tick.
    pub pending_raf: u32,
    /// Renderer DOM/layout mutation sequence after this tick.
    pub mutation_seq: u64,
    /// Milliseconds until the next due timer (`Some(0)` if animation frames are queued, `None` when idle).
    pub next_due_ms: Option<u64>,
    /// Most recent JavaScript error recorded on the frame, if any.
    pub last_script_error: Option<String>,
    /// Page load that the page asked for during this or an earlier turn.
    pub navigation: Option<axp_browser_ipc::WireNavigation>,
    /// Unique request IDs of in-flight fetches or XHRs aborted during this tick.
    pub cancelled_fetch_ids: Vec<u64>,
    /// Pending `document.cookie` writes `(document_url, raw_assignment)` recorded during this tick.
    pub cookie_writes: Vec<(String, String)>,
    /// Bounded child-origin `localStorage` write diffs `(origin, key, value)` from isolated agents.
    pub child_storage_writes: Vec<(String, String, Option<String>)>,
    /// Outbound cross-process messages emitted during this tick.
    pub outbound_cross_process_messages: Vec<axp_browser_ipc::WireCrossProcessMessage>,
    /// Outbound realtime/WebSocket commands emitted during this tick.
    pub realtime_commands: Vec<axp_browser_ipc::WireRealtimeCommand>,
    /// Media commands of the frame and of its child frames in other processes.
    pub media_requests: Vec<crate::media_player::MediaRequest>,
    /// `true` when the picture changed without a change of this page: a child document in another
    /// process changed, or the text caret blinked.
    pub needs_paint: bool,
    /// Messages about windows in other tabs, from the page and its child frames.
    pub window_messages: Vec<crate::window_message::WindowMessage>,
}

/// Result returned by [`SocketPairAdapter::click_selector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickSelectorOutcome {
    /// `true` when a matching element was found and clicked.
    pub clicked: bool,
    /// Most recent JavaScript error recorded on the frame, if any.
    pub last_script_error: Option<String>,
    /// Page load that the click asked for.
    pub navigation: Option<axp_browser_ipc::WireNavigation>,
}

/// Result returned by [`SocketPairAdapter::query_selector_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuerySelectorTextOutcome {
    /// `true` when a matching element was found.
    pub found: bool,
    /// Trimmed `textContent` of the matched element when found.
    pub text: Option<String>,
}

impl SocketPairAdapter {
    /// Enable or disable opt-in benchmark mode on both host and renderer.
    ///
    /// Benchmark mode configures `JsLimits::benchmark()`.
    pub async fn set_bench_mode(&self, enabled: bool) -> Result<bool, HostError> {
        let reply = self.call(HostToRenderer::SetBenchMode { enabled }).await?;
        match reply {
            RendererToHost::BenchModeAck { enabled: active } => {
                self.bench_mode.store(active, Ordering::Relaxed);
                Ok(active)
            }
            other => Err(unexpected_or_error(other, "BenchModeAck")),
        }
    }

    /// Return whether opt-in benchmark mode is currently enabled on this adapter.
    #[must_use]
    pub fn is_bench_mode(&self) -> bool {
        self.bench_mode.load(Ordering::Relaxed)
    }

    /// Return the active per-round subresource hint limit.
    pub(super) fn max_subresource_hints(&self) -> usize {
        MAX_SUBRESOURCE_HINTS
    }

    /// Return the active per-subresource response byte limit.
    pub(super) fn max_subresource_bytes(&self) -> usize {
        MAX_SUBRESOURCE_BYTES
    }

    /// Advance a frame's event loop, draining due timers and one `rAF` wave.
    pub async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
    ) -> Result<TickFrameOutcome, HostError> {
        self.tick_frame_with_raf(frame_id, advance_ms, true).await
    }

    /// Advance a frame's event loop on its own renderer process without recursing into OOPIF children.
    pub(crate) async fn tick_frame_single_process(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<WirePageAttention>,
    ) -> Result<TickFrameOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::TickFrame {
                frame_id,
                advance_ms,
                run_raf,
                document_epoch,
                attention,
            })
            .await?;
        match reply {
            RendererToHost::TickFrameResult {
                frame_id,
                pending_subresources,
                pending_timers,
                pending_raf,
                mutation_seq,
                next_due_ms,
                needs_paint,
                last_script_error,
                navigation,
                cancelled_fetch_ids,
                cookie_writes,
                child_storage_writes,
                outbound_cross_process_messages,
                mut realtime_commands,
                idb_ops,
            } => {
                let media = self
                    .take_media_requests(frame_id, &mut realtime_commands)
                    .await;
                let mut commands = crate::PageCommands {
                    realtime: realtime_commands,
                    media,
                    windows: Vec::new(),
                };
                self.release_commands(frame_id, &mut commands).await;
                if !cookie_writes.is_empty()
                    || !child_storage_writes.is_empty()
                    || !idb_ops.is_empty()
                {
                    let base_url = self.frame_url(frame_id).await.unwrap_or_default();
                    let top_url = self.storage_top_url(frame_id, &base_url).await;
                    self.apply_script_cookie_writes_for_top(&top_url, &cookie_writes);
                    self.persist_frame_storage(
                        frame_id,
                        &base_url,
                        Vec::new(),
                        child_storage_writes.clone(),
                        &idb_ops,
                    )
                    .await;
                }
                Ok(TickFrameOutcome {
                    frame_id,
                    pending_subresources,
                    pending_timers,
                    pending_raf,
                    mutation_seq,
                    next_due_ms,
                    last_script_error,
                    navigation,
                    cancelled_fetch_ids,
                    cookie_writes,
                    child_storage_writes,
                    outbound_cross_process_messages,
                    realtime_commands: commands.realtime,
                    media_requests: commands.media,
                    needs_paint,
                    window_messages: commands.windows,
                })
            }
            other => Err(unexpected_or_error(other, "TickFrameResult")),
        }
    }

    /// Advance a frame's event loop, draining due timers and optionally one `rAF` wave when `run_raf` is `true`.
    pub async fn tick_frame_with_raf(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<TickFrameOutcome, HostError> {
        self.tick_document(frame_id, advance_ms, run_raf, None, None)
            .await
    }

    async fn tick_document(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<WirePageAttention>,
    ) -> Result<TickFrameOutcome, HostError> {
        self.reap_crashed_oopif_children(frame_id).await;
        let focused_child = match self.oopif_bridge.as_ref() {
            Some(bridge) => bridge.focused_frame(self, frame_id).await,
            None => None,
        };
        let page_attention = match (attention, focused_child) {
            (Some(WirePageAttention::Focused), Some(child)) => {
                Some(WirePageAttention::FocusInFrame(child))
            }
            _ => attention,
        };
        let mut out = self
            .tick_frame_single_process(
                frame_id,
                advance_ms,
                run_raf,
                document_epoch,
                page_attention,
            )
            .await?;
        let (windows, frames) = crate::window_message::split_window_messages(std::mem::take(
            &mut out.outbound_cross_process_messages,
        ));
        out.outbound_cross_process_messages = frames;
        out.window_messages
            .extend(windows.into_iter().map(WindowMessage::of_page));
        if let Some(bridge) = self.oopif_bridge.as_ref() {
            bridge.register_parent_adapter(frame_id, self.clone()).await;
            if !out.outbound_cross_process_messages.is_empty() {
                bridge
                    .route_cross_process_messages(
                        frame_id,
                        out.outbound_cross_process_messages.clone(),
                    )
                    .await;
            }
            bridge
                .resize_children(frame_id, self, frame_id, out.mutation_seq)
                .await;
            bridge
                .tick_children_and_route(frame_id, advance_ms, run_raf, page_attention)
                .await
                .merge_into(&mut out);
            out.window_messages
                .extend(bridge.take_window_messages(frame_id).await);
        }
        Ok(out)
    }

    /// Click the first element matching CSS `selector` in `frame_id`.
    pub async fn click_selector(
        &self,
        frame_id: u64,
        selector: &str,
    ) -> Result<ClickSelectorOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::ClickSelector {
                frame_id,
                selector: selector.to_owned(),
            })
            .await?;
        match reply {
            RendererToHost::ClickSelectorResult {
                clicked,
                last_script_error,
                navigation,
            } => Ok(ClickSelectorOutcome {
                clicked,
                last_script_error,
                navigation,
            }),
            other => Err(unexpected_or_error(other, "ClickSelectorResult")),
        }
    }

    /// Query the trimmed `textContent` of the first element matching CSS `selector`.
    pub async fn query_selector_text(
        &self,
        frame_id: u64,
        selector: &str,
    ) -> Result<QuerySelectorTextOutcome, HostError> {
        let reply = self
            .call(HostToRenderer::QuerySelectorText {
                frame_id,
                selector: selector.to_owned(),
            })
            .await?;
        match reply {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                Ok(QuerySelectorTextOutcome { found, text })
            }
            other => Err(unexpected_or_error(other, "QuerySelectorTextResult")),
        }
    }

    /// Query per-frame diagnostics (URL, `readyState`, script/console/promise errors, open requests).
    pub async fn query_frame_diagnostics(
        &self,
        frame_id: u64,
    ) -> Result<Vec<axp_browser_ipc::WireFrameDiagnostics>, HostError> {
        let reply = self
            .call(HostToRenderer::QueryFrameDiagnostics { frame_id })
            .await?;
        match reply {
            RendererToHost::FrameDiagnosticsResult { frames } => Ok(frames),
            other => Err(unexpected_or_error(other, "FrameDiagnosticsResult")),
        }
    }

    /// Query visible layout boxes touching the first two `1280x720` screens.
    #[cfg(feature = "site-replay")]
    pub async fn query_visible_boxes(
        &self,
        frame_id: u64,
    ) -> Result<Vec<axp_browser_ipc::WireVisibleBox>, HostError> {
        let reply = self
            .call(HostToRenderer::QueryVisibleBoxes { frame_id })
            .await?;
        match reply {
            RendererToHost::VisibleBoxesResult { boxes } => Ok(boxes),
            other => Err(unexpected_or_error(other, "VisibleBoxesResult")),
        }
    }

    /// Open `url` with pre-supplied `html` directly in the renderer (bypassing the initial fetch).
    pub async fn open_url_with_html(
        &self,
        tab_id: u64,
        url: &str,
        html: &str,
    ) -> Result<crate::adapter::NavigatedState, HostError> {
        let local_storage_seed = self.load_local_storage_seed(url);
        let idb_seed = self.load_idb_seed(url);
        let reply = self
            .call(HostToRenderer::OpenUrl {
                tab_id,
                url: url.to_owned(),
                html: Some(html.to_owned()),
                local_storage_seed,
                idb_seed,
                source: axp_browser_ipc::WireDocumentSource::default(),
            })
            .await?;
        self.finish_navigation(reply).await
    }

    pub(super) async fn tick_frame_adapter_result(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<WirePageAttention>,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        let out = self
            .tick_document(frame_id, advance_ms, run_raf, document_epoch, attention)
            .await?;
        Ok(crate::adapter::FrameTickResult {
            frame_id: out.frame_id,
            pending_subresources: out.pending_subresources,
            pending_timers: out.pending_timers,
            pending_raf: out.pending_raf,
            mutation_seq: out.mutation_seq,
            next_due_ms: out.next_due_ms,
            last_script_error: out.last_script_error,
            navigation: out.navigation,
            cancelled_fetch_ids: out.cancelled_fetch_ids,
            realtime_commands: out.realtime_commands,
            media_requests: out.media_requests,
            needs_paint: out.needs_paint,
            window_messages: out.window_messages,
        })
    }

    /// Abort specific in-flight host network tasks for `frame_id`.
    pub fn cancel_fetches_sync(&self, frame_id: u64, request_ids: &[u64]) {
        if request_ids.is_empty() {
            return;
        }
        if let Ok(mut map) = self.in_flight_fetches.lock() {
            for &req_id in request_ids {
                if let Some(handle) = map.remove(&(frame_id, req_id)) {
                    handle.abort();
                }
            }
        }
    }

    /// Abort all in-flight host network tasks for `frame_id` (on navigation or tab close).
    pub fn cancel_all_fetches_sync(&self, frame_id: u64) {
        if let Ok(mut map) = self.in_flight_fetches.lock() {
            let keys: Vec<(u64, u64)> = map
                .keys()
                .copied()
                .filter(|(fid, _)| *fid == frame_id)
                .collect();
            for key in keys {
                if let Some(handle) = map.remove(&key) {
                    handle.abort();
                }
            }
        }
        if let Ok(mut limiters) = self.frame_fetch_limiters.lock() {
            limiters.remove(&frame_id);
        }
    }

    /// Return the number of background `Fetch` tasks currently in flight for `frame_id`.
    #[must_use]
    pub fn in_flight_fetch_count(&self, frame_id: u64) -> usize {
        self.in_flight_fetches
            .lock()
            .map(|m| m.keys().filter(|(fid, _)| *fid == frame_id).count())
            .unwrap_or(0)
    }

    pub(super) async fn frame_committed_origins(
        &self,
        frame_id: u64,
    ) -> std::collections::HashSet<String> {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map(|m| m.committed_origins.clone())
            .unwrap_or_default()
    }

    pub(super) async fn record_committed_frame_origin(&self, frame_id: u64, url: &str) {
        let Some(origin) = super::net_bridge::parse_origin(url)
            .as_ref()
            .map(super::net_bridge::format_origin)
        else {
            return;
        };
        if let Some(meta) = self.state.lock().await.frames.get_mut(&frame_id) {
            meta.committed_origins.insert(origin);
        }
    }

    pub(super) async fn record_committed_opaque_origin(&self, frame_id: u64) {
        if let Some(meta) = self.state.lock().await.frames.get_mut(&frame_id) {
            meta.committed_origins.insert("null".to_owned());
        }
    }

    /// Spawn each `Fetch` hint as an independent, cancellable background task enforcing
    /// per-tab (64) and per-host (6) concurrency and streaming each response immediately.
    /// Returns a `Notify` signalled once all hints in this batch finish.
    pub async fn spawn_background_fetches(
        &self,
        frame_id: u64,
        hints: Vec<WireSubresourceHint>,
    ) -> Arc<tokio::sync::Notify> {
        let done_notify = Arc::new(tokio::sync::Notify::new());
        if hints.is_empty() {
            done_notify.notify_waiters();
            return done_notify;
        }
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let Ok(client) = self.net_client.clone() else {
            self.push_failed_fetch_hints(frame_id, &hints).await;
            done_notify.notify_waiters();
            return done_notify;
        };
        let committed_origins = Arc::new(self.frame_committed_origins(frame_id).await);
        let max_bytes = self.max_subresource_bytes();
        let remaining = Arc::new(AtomicUsize::new(hints.len()));
        for hint in hints {
            let host_key = host_key_for_url(&base_url, &hint.raw_url);
            let (host_sem, tab_sem) = self
                .frame_fetch_limiters
                .lock()
                .map(|mut map| map.entry(frame_id).or_default().permits_for_host(&host_key))
                .unwrap_or_else(|_| TabFetchLimiter::default().permits_for_host(&host_key));
            let adapter = self.clone();
            let client_c = client.clone();
            let base_c = base_url.clone();
            let origins_c = Arc::clone(&committed_origins);
            let rem_c = Arc::clone(&remaining);
            let notify_c = Arc::clone(&done_notify);
            let req_key = hint.request_id.unwrap_or_else(|| {
                self.next_stream_id.fetch_add(1, Ordering::Relaxed) | (1u64 << 63)
            });
            let handle = tokio::spawn(async move {
                let _permits = acquire_fetch_permits(host_sem, tab_sem).await;
                let item = fetch_single_hint(
                    &client_c,
                    &base_c,
                    &origins_c,
                    hint,
                    adapter.fetch_https,
                    &adapter.profile_id,
                    max_bytes,
                )
                .await;
                if let Some(fetched) = item {
                    if fetched.status == 0 {
                        adapter.subresource_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = adapter
                        .push_fetched_subresource(frame_id, &base_c, &fetched)
                        .await;
                }
                if let Ok(mut map) = adapter.in_flight_fetches.lock() {
                    map.remove(&(frame_id, req_key));
                }
                if rem_c.fetch_sub(1, Ordering::AcqRel) == 1 {
                    notify_c.notify_waiters();
                }
            });
            if let Ok(mut map) = self.in_flight_fetches.lock() {
                map.insert((frame_id, req_key), handle.abort_handle());
            }
        }
        done_notify
    }
}
