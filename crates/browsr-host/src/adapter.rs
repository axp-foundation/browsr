//! Async `EngineAdapter` trait (native RPITIT).

use std::future::Future;

use browsr_ipc::{
    WireActionOp, WireDialogEvent, WireInputEvent, WireNodeRef, WireObservation,
    WireRealtimeCommand, WireRealtimeEvent, WireRect,
};
use browsr_proto::DevToolsSnapshot;

use crate::error::HostError;

/// Committed navigation state returned by `open_url` and `navigate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigatedState {
    /// Tab identifier owning the frame.
    pub tab_id: u64,
    /// Active frame identifier.
    pub frame_id: u64,
    /// Active origin identifier.
    pub origin_id: u64,
    /// Active document epoch.
    pub document_epoch: u64,
    /// Committed URL string.
    pub url: String,
    /// Whether the document answers a form that was sent with `POST`.
    pub posted: bool,
}

/// Renderer watermark snapshot used to gate host observation cache freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatermarkState {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Current document epoch in the renderer.
    pub document_epoch: u64,
    /// Current mutation sequence counter.
    pub mutation_seq: u64,
    /// Current projection patch cursor.
    pub cursor: u64,
}

/// Renderer quiescence status returned by `wait_settled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettledState {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Current document epoch in the renderer.
    pub document_epoch: u64,
    /// Current mutation sequence counter.
    pub mutation_seq: u64,
    /// Current projection patch cursor.
    pub cursor: u64,
    /// `true` when the frame has no pending fetches or in-flight work.
    pub settled: bool,
}

/// Fenced action dispatch parameters sent to an `EngineAdapter`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActRequest {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Expected origin identifier.
    pub origin_id: u64,
    /// Expected document epoch.
    pub document_epoch: u64,
    /// Authoritative control generation fencing stale agent actions.
    pub control_generation: u64,
    /// Target node slot index.
    pub slot_index: u32,
    /// Target node slot generation.
    pub slot_generation: u32,
    /// Action operation payload.
    pub op: WireActionOp,
}

/// Outcome returned by `EngineAdapter::act`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionResult {
    /// `true` when the renderer applied the action.
    pub applied: bool,
    /// Renderer mutation sequence after the action attempt.
    pub mutation_seq: u64,
    /// Optional diagnostic detail.
    pub detail: Option<String>,
    /// Recorded untrusted-web JS dialogs triggered during the action turn.
    pub dialogs: Vec<WireDialogEvent>,
}

/// Outcome returned by `EngineAdapter::send_input`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputResult {
    /// `true` when the input changed DOM, focus, scroll, or requested navigation.
    pub applied: bool,
    /// Page load that the input asked for through a link, form, or script.
    pub navigation: Option<browsr_ipc::WireNavigation>,
    /// Renderer mutation sequence after handling the event.
    pub mutation_seq: u64,
    /// Renderer projection cursor after handling the event.
    pub cursor: u64,
    /// Text that a copy or cut key took from a text field.
    pub copied_text: Option<String>,
    /// What the browser does next, because no listener canceled the input.
    pub follow_up: Option<browsr_ipc::WireInputFollowUp>,
    /// Cursor for the place under the mouse, when the input can change it.
    pub pointer: Option<browsr_ipc::WireCursor>,
}

/// Result returned by `EngineAdapter::tick_frame`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameTickResult {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Newly discovered subresources (dynamic scripts, module imports, fetches).
    pub pending_subresources: Vec<browsr_ipc::WireSubresourceHint>,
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
    /// Page load that the page asked for.
    pub navigation: Option<browsr_ipc::WireNavigation>,
    /// Unique request IDs of in-flight fetches or XHRs aborted during this tick.
    pub cancelled_fetch_ids: Vec<u64>,
    /// Outbound realtime/WebSocket commands emitted by the frame during this tick.
    pub realtime_commands: Vec<WireRealtimeCommand>,
    /// Media commands of the page and of its frames in other processes.
    pub media_requests: Vec<crate::media_player::MediaRequest>,
    /// `true` when the picture changed without a change of this page: a child document in another
    /// process changed, or the text caret blinked.
    pub needs_paint: bool,
    /// Messages about windows in other tabs.
    pub window_messages: Vec<crate::window_message::WindowMessage>,
}

/// Captured RGBA8 frame pixels returned by `EngineAdapter::capture`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureResult {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Raw RGBA8 pixel buffer.
    pub rgba: Vec<u8>,
    /// Layout-resolved sensitive pixel regions requiring redaction for agents.
    pub sensitive_rects: Vec<WireRect>,
}

/// Async host-to-engine boundary implemented by IPC adapters and test doubles.
pub trait EngineAdapter: Send + Sync {
    /// Open `url` in a new tab root frame.
    fn open_url(
        &self,
        tab_id: u64,
        url: &str,
    ) -> impl Future<Output = Result<NavigatedState, HostError>> + Send;

    /// Open `url` in a new tab root frame bound to `profile_id`.
    ///
    /// Adapters that do not isolate multiple profiles delegate to [`Self::open_url`].
    fn open_url_in_profile(
        &self,
        tab_id: u64,
        _profile_id: &str,
        url: &str,
    ) -> impl Future<Output = Result<NavigatedState, HostError>> + Send {
        self.open_url(tab_id, url)
    }

    /// Navigate an existing frame to `url`.
    fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> impl Future<Output = Result<NavigatedState, HostError>> + Send;

    /// Navigate an existing frame to `url` within `profile_id`.
    ///
    /// Adapters that do not isolate multiple profiles delegate to [`Self::navigate`].
    fn navigate_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        _profile_id: &str,
        url: &str,
    ) -> impl Future<Output = Result<NavigatedState, HostError>> + Send {
        self.navigate(tab_id, frame_id, url)
    }

    /// Query the renderer's live `(document_epoch, mutation_seq, cursor)` watermark.
    fn watermark(
        &self,
        frame_id: u64,
    ) -> impl Future<Output = Result<WatermarkState, HostError>> + Send;

    /// Check whether `frame_id` has settled within `quiet_window_ms` and `max_wait_ms`.
    fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> impl Future<Output = Result<SettledState, HostError>> + Send;

    /// Request an incremental projection patch or full snapshot for `frame_id`.
    fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> impl Future<Output = Result<WireObservation, HostError>> + Send;

    /// Find semantic nodes matching `query` within `frame_id`.
    fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<WireNodeRef>, HostError>> + Send;

    /// Dispatch a control-generation-fenced semantic action.
    fn act(
        &self,
        request: ActRequest,
    ) -> impl Future<Output = Result<ActionResult, HostError>> + Send;

    /// Forward an interactive user input event to `frame_id`.
    fn send_input(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> impl Future<Output = Result<InputResult, HostError>> + Send;

    /// Advance the renderer's live control generation fence.
    fn push_control_generation(
        &self,
        control_generation: u64,
    ) -> impl Future<Output = Result<u64, HostError>> + Send;

    /// Lay every page out at `width` x `height` CSS pixels, also pages that open later.
    ///
    /// Adapters without a layout engine keep the default, which does nothing.
    fn set_page_size(
        &self,
        _width: u32,
        _height: u32,
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        async { Ok(()) }
    }

    /// Set the CSS viewport size of a single frame without resizing other frames.
    ///
    /// Adapters without a layout engine keep the default, which does nothing.
    fn set_frame_viewport(
        &self,
        _frame_id: u64,
        _width: u32,
        _height: u32,
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        async { Ok(()) }
    }

    /// Set the per-frame page zoom level in milli-scale units (`1000` = 100%).
    ///
    /// Adapters without a layout engine keep the default, which does nothing.
    fn set_page_zoom(
        &self,
        _frame_id: u64,
        _zoom_milli: u32,
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        async { Ok(()) }
    }

    /// Capture a bounded RGBA8 visual snapshot of `frame_id`. Only the person at the screen sees it.
    fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> impl Future<Output = Result<CaptureResult, HostError>> + Send;

    /// Capture `frame_id` without its sensitive content. Every image for an agent uses this.
    fn capture_redacted(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> impl Future<Output = Result<CaptureResult, HostError>> + Send {
        async move {
            let mut capture = self.capture(frame_id, max_width, max_height).await?;
            capture.mask_sensitive()?;
            Ok(capture)
        }
    }

    /// Query live DevTools telemetry snapshot for `frame_id`.
    fn query_devtools(
        &self,
        frame_id: u64,
    ) -> impl Future<Output = Result<DevToolsSnapshot, HostError>> + Send;

    /// Read a typed zero-raster inspection stage snapshot for `req.frame_id`.
    fn inspect(
        &self,
        _req: browsr_proto::InspectRequest,
    ) -> impl Future<Output = Result<browsr_proto::InspectResponse, HostError>> + Send {
        async {
            Err(HostError::Server(
                "engine adapter does not support zero-raster inspect".to_owned(),
            ))
        }
    }

    /// Close `tab_id` and drop its associated frames.
    fn close(&self, tab_id: u64) -> impl Future<Output = Result<(), HostError>> + Send;

    /// Navigate `tab_id` to `url` while allowing cancellation ONLY during the network fetch.
    ///
    /// Once the fetched document is handed to the renderer IPC, that IPC step runs to completion
    /// uncancellably. Returns `Ok(None)` when cancelled before IPC submission.
    fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> impl Future<Output = Result<Option<NavigatedState>, HostError>> + Send {
        async move {
            if *cancel.borrow() {
                return Ok(None);
            }
            self.navigate_in_profile(tab_id, frame_id, profile_id, url)
                .await
                .map(Some)
        }
    }

    /// Load the document that a page asked for, with the form data of a `POST` request.
    ///
    /// Returns `Ok(None)` when `cancel` stops the network fetch.
    fn navigate_page_request(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> impl Future<Output = Result<Option<NavigatedState>, HostError>> + Send {
        async move {
            if request.post.is_some() {
                return Err(HostError::Server(format!(
                    "cannot send the form to {}: this engine adapter has no POST support",
                    request.url
                )));
            }
            match cancel {
                Some(cancel) => {
                    self.navigate_cancellable_in_profile(
                        tab_id,
                        frame_id,
                        profile_id,
                        &request.url,
                        cancel,
                    )
                    .await
                }
                None => self
                    .navigate_in_profile(tab_id, frame_id, profile_id, &request.url)
                    .await
                    .map(Some),
            }
        }
    }

    /// Advance `frame_id`'s event loop by `advance_ms`, optionally draining one `rAF` wave when `run_raf` is `true`.
    ///
    /// Nothing happens when the frame shows another document than `document_epoch`.
    fn tick_frame(
        &self,
        frame_id: u64,
        _advance_ms: u64,
        _run_raf: bool,
        _document_epoch: Option<u64>,
        _attention: Option<browsr_ipc::WirePageAttention>,
    ) -> impl Future<Output = Result<FrameTickResult, HostError>> + Send {
        async move {
            Ok(FrameTickResult {
                frame_id,
                ..FrameTickResult::default()
            })
        }
    }

    /// Fetch and push a single batch of subresource hints for `frame_id` without ticking the event loop.
    fn fetch_and_push_subresources(
        &self,
        _frame_id: u64,
        _hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> impl Future<Output = Result<u64, HostError>> + Send {
        async move { Ok(0) }
    }

    /// Fetch and push newly discovered subresources for `frame_id`.
    ///
    /// Returns `(pushed_count, optional_script_navigation)`.
    fn drain_frame_subresources(
        &self,
        _frame_id: u64,
        _initial_hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> impl Future<Output = Result<(u64, Option<browsr_ipc::WireNavigation>), HostError>> + Send
    {
        async move { Ok((0, None)) }
    }

    /// Abort specific in-flight host network tasks for `frame_id`.
    fn cancel_fetches(
        &self,
        _frame_id: u64,
        _request_ids: &[u64],
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Abort all in-flight host network tasks for `frame_id` (on navigation or tab close).
    fn cancel_all_fetches(&self, _frame_id: u64) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Keep commands of a turn that ran outside the live loop. The next turn returns them.
    fn hold_page_commands(
        &self,
        _frame_id: u64,
        _commands: crate::held_commands::PageCommands,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Load `request` as the first page of `tab_id`.
    ///
    /// Returns `Ok(None)` when `cancel` stops the network fetch.
    fn open_page_request(
        &self,
        tab_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        _cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> impl Future<Output = Result<Option<NavigatedState>, HostError>> + Send {
        async move {
            if request.post.is_some() {
                return Err(HostError::Server(format!(
                    "cannot send the form to {}: this engine adapter has no POST support",
                    request.url
                )));
            }
            self.open_url_in_profile(tab_id, profile_id, &request.url)
                .await
                .map(Some)
        }
    }

    /// Deliver a message of a page in another tab to `child_frame` of the page `frame_id`.
    fn deliver_window_message(
        &self,
        _frame_id: u64,
        _child_frame: Option<u64>,
        _message: browsr_ipc::WireCrossProcessMessage,
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        async { Ok(()) }
    }

    /// Read the file at `url`, which only the page `frame_id` has, from `offset` on.
    ///
    /// `child_frame` is the frame in another process that has the file. `None` means that the page
    /// has no such file.
    fn read_page_file(
        &self,
        _frame_id: u64,
        _child_frame: Option<u64>,
        _url: String,
        _offset: u64,
    ) -> impl Future<Output = Result<Option<browsr_ipc::WirePageFilePart>, HostError>> + Send {
        async { Ok(None) }
    }

    /// Move the page `frame_id` to its own history entry `select`, and take its history steps.
    fn page_history(
        &self,
        _frame_id: u64,
        _document_epoch: u64,
        _select: Option<u32>,
    ) -> impl Future<Output = Result<Vec<browsr_ipc::WireHistoryStep>, HostError>> + Send {
        async { Ok(Vec::new()) }
    }

    /// Set the place in the session history for the next document of `tab_id`.
    fn set_history_context(
        &self,
        _tab_id: u64,
        _context: browsr_ipc::WireHistoryContext,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Set what the user sees of the next document of `tab_id` when its first script runs.
    fn set_first_attention(
        &self,
        _tab_id: u64,
        _attention: browsr_ipc::WirePageAttention,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Record that a page opened `tab_id`. `opener_tab_id` is `None` when it keeps no link.
    fn open_window_context(
        &self,
        _tab_id: u64,
        _opener_tab_id: Option<u64>,
        _context: browsr_ipc::WireWindowContext,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Record the new address of the opener of `tab_id`. `None` removes the opener.
    fn set_window_opener_url(
        &self,
        _tab_id: u64,
        _url: Option<String>,
    ) -> impl Future<Output = ()> + Send {
        async {}
    }

    /// Return whether the last page load cut the links of `tab_id` to other tabs.
    fn take_window_severed(&self, _tab_id: u64) -> impl Future<Output = bool> + Send {
        async { false }
    }

    /// Deliver a host-managed realtime/WebSocket event into `frame_id`.
    fn send_realtime_event(
        &self,
        _frame_id: u64,
        _event: WireRealtimeEvent,
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        async { Ok(()) }
    }
}
