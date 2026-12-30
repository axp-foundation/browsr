//! `EngineAdapter` trait implementation for [`SocketPairAdapter`].

use browsr_ipc::{HostToRenderer, RendererToHost, WireNodeRef, WireObservation};

use super::adapter::SocketPairAdapter;
use super::net_bridge::{execute_host_post, require_network_client};
use super::wire_codec::unexpected_or_error;
use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, NavigatedState, SettledState,
    WatermarkState,
};
use crate::error::HostError;

impl EngineAdapter for SocketPairAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let doc = self
            .fetch_document(&browsr_ipc::WireNavigation::get(url), None)
            .await?
            .ok_or_else(|| cancelled_fetch(url))?;
        self.commit_tab_document(tab_id, None, doc).await
    }

    async fn open_page_request(
        &self,
        tab_id: u64,
        _profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let Some(doc) = self.fetch_document(request, cancel).await? else {
            return Ok(None);
        };
        self.commit_tab_document(tab_id, None, doc).await.map(Some)
    }

    async fn open_window_context(
        &self,
        tab_id: u64,
        opener_tab_id: Option<u64>,
        context: browsr_ipc::WireWindowContext,
    ) {
        self.with_windows(|windows| windows.open(tab_id, opener_tab_id, context));
    }

    async fn read_page_file(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        url: String,
        offset: u64,
    ) -> Result<Option<browsr_ipc::WirePageFilePart>, HostError> {
        let Some(child_frame) = child_frame else {
            return self.request_page_file(frame_id, url, offset).await;
        };
        let child = match self.oopif_bridge.as_ref() {
            Some(bridge) => bridge.child_adapter(child_frame).await,
            None => None,
        };
        let (adapter, remote_id) = child.ok_or(HostError::UnknownFrame(child_frame))?;
        adapter.request_page_file(remote_id, url, offset).await
    }

    async fn page_history(
        &self,
        frame_id: u64,
        document_epoch: u64,
        select: Option<u32>,
    ) -> Result<Vec<browsr_ipc::WireHistoryStep>, HostError> {
        self.request_page_history(frame_id, document_epoch, select)
            .await
    }

    async fn set_history_context(&self, tab_id: u64, context: browsr_ipc::WireHistoryContext) {
        self.with_windows(|windows| windows.set_history(tab_id, context));
    }

    async fn set_first_attention(&self, tab_id: u64, attention: browsr_ipc::WirePageAttention) {
        self.with_windows(|windows| windows.set_attention(tab_id, attention));
    }

    async fn set_window_opener_url(&self, tab_id: u64, url: Option<String>) {
        self.with_windows(|windows| windows.set_opener_url(tab_id, url));
    }

    async fn take_window_severed(&self, tab_id: u64) -> bool {
        self.with_windows(|windows| windows.take_severed(tab_id))
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let doc = self
            .fetch_document(&browsr_ipc::WireNavigation::get(url), None)
            .await?
            .ok_or_else(|| cancelled_fetch(url))?;
        self.commit_tab_document(tab_id, Some(frame_id), doc).await
    }

    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        _profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let request = browsr_ipc::WireNavigation::get(url);
        self.navigate_page_request(tab_id, frame_id, "", &request, Some(cancel))
            .await
    }

    async fn navigate_page_request(
        &self,
        tab_id: u64,
        frame_id: u64,
        _profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let Some(doc) = self.fetch_document(request, cancel).await? else {
            return Ok(None);
        };
        self.commit_tab_document(tab_id, Some(frame_id), doc)
            .await
            .map(Some)
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        match self.call(HostToRenderer::Watermark { frame_id }).await? {
            RendererToHost::Watermark {
                frame_id,
                document_epoch,
                mutation_seq,
                cursor,
            } => Ok(WatermarkState {
                frame_id,
                document_epoch,
                mutation_seq,
                cursor,
            }),
            other => Err(unexpected_or_error(other, "Watermark")),
        }
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        self.wait_settled_rpc(frame_id, quiet_window_ms, max_wait_ms)
            .await
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        let reply = self
            .call(HostToRenderer::Observe {
                frame_id,
                since_cursor,
                max_nodes,
            })
            .await?;
        match reply {
            RendererToHost::Observation(obs) => {
                self.validate_and_cache_observation(frame_id, obs, max_nodes)
                    .await
            }
            other => Err(unexpected_or_error(other, "Observation")),
        }
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        let reply = self
            .call(HostToRenderer::Find {
                frame_id,
                query: query.to_string(),
                limit,
            })
            .await?;
        match reply {
            RendererToHost::FindResult { matches, .. } => Ok(matches),
            other => Err(unexpected_or_error(other, "FindResult")),
        }
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        let reply = self
            .call(HostToRenderer::Act {
                frame_id: request.frame_id,
                origin_id: request.origin_id,
                document_epoch: request.document_epoch,
                control_generation: request.control_generation,
                slot_index: request.slot_index,
                slot_generation: request.slot_generation,
                op: request.op,
            })
            .await?;
        match reply {
            RendererToHost::ActionOutcome {
                applied,
                mutation_seq,
                detail,
                dialogs,
            } => Ok(ActionResult {
                applied,
                mutation_seq,
                detail,
                dialogs,
            }),
            RendererToHost::HttpPostRequest {
                url,
                payload_json,
                mutation_seq,
            } => {
                let initiator_origin = self.check_post_same_origin(request.frame_id, &url).await?;
                let client = require_network_client(&self.net_client)?;
                execute_host_post(
                    client,
                    &url,
                    &payload_json,
                    mutation_seq,
                    Some(initiator_origin),
                    &self.profile_id,
                )
                .await
            }
            other => Err(unexpected_or_error(other, "ActionOutcome")),
        }
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        let reply = self
            .call(HostToRenderer::PushControlGeneration { control_generation })
            .await?;
        match reply {
            RendererToHost::ControlGenAck { control_generation } => Ok(control_generation),
            other => Err(unexpected_or_error(other, "ControlGenAck")),
        }
    }

    async fn set_page_size(&self, width: u32, height: u32) -> Result<(), HostError> {
        match self
            .call(HostToRenderer::SetViewport { width, height })
            .await?
        {
            RendererToHost::ControlGenAck { .. } => Ok(()),
            other => Err(unexpected_or_error(other, "ControlGenAck")),
        }
    }

    async fn set_frame_viewport(
        &self,
        frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<(), HostError> {
        match self
            .call(HostToRenderer::SetFrameViewport {
                frame_id,
                width,
                height,
            })
            .await?
        {
            RendererToHost::ControlGenAck { .. } => Ok(()),
            other => Err(unexpected_or_error(other, "ControlGenAck")),
        }
    }

    async fn set_page_zoom(&self, frame_id: u64, zoom_milli: u32) -> Result<(), HostError> {
        match self
            .call(HostToRenderer::SetPageZoom {
                frame_id,
                zoom_milli,
            })
            .await?
        {
            RendererToHost::ControlGenAck { .. } => Ok(()),
            other => Err(unexpected_or_error(other, "ControlGenAck")),
        }
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        self.capture_page(frame_id, max_width, max_height, false)
            .await
    }

    async fn capture_redacted(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let mut capture = self
            .capture_page(frame_id, max_width, max_height, true)
            .await?;
        capture.mask_sensitive()?;
        Ok(capture)
    }

    async fn send_input(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireInputEvent,
    ) -> Result<crate::adapter::InputResult, HostError> {
        self.send_input_rpc(frame_id, event).await
    }
    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<browsr_proto::DevToolsSnapshot, HostError> {
        self.query_devtools_rpc(frame_id).await
    }
    async fn inspect(
        &self,
        req: browsr_proto::InspectRequest,
    ) -> Result<browsr_proto::InspectResponse, HostError> {
        self.inspect_rpc(req).await
    }
    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        self.with_windows(|windows| windows.remove(tab_id));
        let reply = match self.call(HostToRenderer::Close { tab_id }).await {
            Ok(reply) => reply,
            Err(HostError::TransportClosed) => {
                self.cleanup_tab(tab_id).await;
                return Err(HostError::TransportClosed);
            }
            Err(err) => return Err(err),
        };
        match reply {
            RendererToHost::Closed { .. } => {
                self.cleanup_tab(tab_id).await;
                Ok(())
            }
            other => Err(unexpected_or_error(other, "Closed")),
        }
    }
    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<browsr_ipc::WirePageAttention>,
    ) -> Result<crate::adapter::FrameTickResult, HostError> {
        self.tick_frame_adapter_result(frame_id, advance_ms, run_raf, document_epoch, attention)
            .await
    }
    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        self.fetch_and_push_subresources_batch(frame_id, hints)
            .await
    }
    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<browsr_ipc::WireNavigation>), HostError> {
        self.drain_subresources_or_nav(frame_id, initial_hints)
            .await
    }
    async fn cancel_fetches(&self, frame_id: u64, request_ids: &[u64]) {
        self.cancel_fetches_sync(frame_id, request_ids);
    }
    async fn hold_page_commands(&self, frame_id: u64, commands: crate::PageCommands) {
        self.hold_commands(frame_id, commands).await;
    }
    async fn deliver_window_message(
        &self,
        frame_id: u64,
        child_frame: Option<u64>,
        message: browsr_ipc::WireCrossProcessMessage,
    ) -> Result<(), HostError> {
        let Some(child_frame) = child_frame else {
            return self.deliver_cross_process_message(frame_id, message).await;
        };
        let child = match self.oopif_bridge.as_ref() {
            Some(bridge) => bridge.child_adapter(child_frame).await,
            None => None,
        };
        let (adapter, remote_id) = child.ok_or(HostError::UnknownFrame(child_frame))?;
        adapter
            .deliver_cross_process_message(remote_id, message)
            .await
    }
    async fn cancel_all_fetches(&self, frame_id: u64) {
        self.cancel_all_fetches_sync(frame_id);
    }
    async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireRealtimeEvent,
    ) -> Result<(), HostError> {
        self.send_realtime_event(frame_id, event).await
    }
}

fn cancelled_fetch(url: &str) -> HostError {
    HostError::Server(format!("fetch of {url} was cancelled"))
}
