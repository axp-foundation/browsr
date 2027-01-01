//! Framed IPC `serve_loop` and host command dispatch for [`CoreRenderer`].

#[cfg(unix)]
use browsr_ipc::SyncFramedTransport;
use browsr_ipc::{
    FramedTransport, HostToRenderer, IpcError, RendererToHost, WirePermissionDecision,
    WirePermissionKind, WireResponse,
};
use browsr_proto::PermissionDecision;

use crate::error::CoreEngineError;

use super::renderer::CoreRenderer;

impl Default for CoreRenderer {
    fn default() -> Self {
        Self::new()
    }
}

fn decode(page: browsr_ipc::WireUndecodedPage) -> String {
    crate::page_text::decode_page(&page.bytes, &page.content_type).into_owned()
}

impl CoreRenderer {
    /// Record the child process's post-apply sandbox attestation for the IPC handshake reply.
    pub fn set_sandbox_attestation(&mut self, attestation: browsr_ipc::SandboxAttestation) {
        self.sandbox_attestation = Some(attestation);
    }

    /// Keep `source` for the next document, and return the text of its page.
    fn accept_document(
        &mut self,
        mut source: browsr_ipc::WireDocumentSource,
        html: Option<String>,
    ) -> Option<String> {
        let undecoded = source.undecoded.take();
        self.document_source = source;
        undecoded.map(decode).or(html)
    }

    /// Perform the renderer IPC handshake and serve requests until transport close.
    pub async fn serve_loop(
        &mut self,
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<(), CoreEngineError> {
        transport
            .handshake_renderer_with_attestation(build_id, self.sandbox_attestation.clone())
            .await
            .map_err(map_ipc)?;
        loop {
            let request = match transport.recv_request().await {
                Ok(req) => req,
                Err(IpcError::TransportClosed) => return Ok(()),
                Err(err) => return Err(map_ipc(err)),
            };
            let reply = self.handle_command(request.command).await;
            let response = WireResponse {
                request_id: request.request_id,
                reply,
            };
            if let Err(err) = transport.send_response(&response).await {
                if matches!(err, IpcError::TransportClosed) {
                    return Ok(());
                }
                return Err(map_ipc(err));
            }
        }
    }

    /// Perform the renderer IPC handshake and serve requests synchronously until transport close.
    ///
    /// Runs without an async runtime so sandboxed renderer processes never invoke `socketpair`
    /// for signal drivers under `seccomp-bpf`.
    #[cfg(unix)]
    pub fn serve_loop_sync(
        &mut self,
        mut transport: SyncFramedTransport,
        build_id: &str,
    ) -> Result<(), CoreEngineError> {
        transport
            .handshake_renderer_with_attestation(build_id, self.sandbox_attestation.clone())
            .map_err(map_ipc)?;
        loop {
            let request = match transport.recv_request() {
                Ok(req) => req,
                Err(IpcError::TransportClosed) => return Ok(()),
                Err(err) => return Err(map_ipc(err)),
            };
            let reply = self.handle_command_sync(request.command);
            let response = WireResponse {
                request_id: request.request_id,
                reply,
            };
            if let Err(err) = transport.send_response(&response) {
                if matches!(err, IpcError::TransportClosed) {
                    return Ok(());
                }
                return Err(map_ipc(err));
            }
        }
    }

    /// Dispatch a single host IPC command against this renderer and return its reply.
    pub async fn handle_command(&mut self, command: HostToRenderer) -> RendererToHost {
        self.handle_command_sync(command)
    }

    /// Synchronously dispatch a single host IPC command against this renderer.
    pub fn handle_command_sync(&mut self, command: HostToRenderer) -> RendererToHost {
        let result = match command {
            HostToRenderer::OpenUrl {
                tab_id,
                url,
                html,
                local_storage_seed,
                idb_seed,
                source,
            } => {
                let html = self.accept_document(source, html);
                self.open_url_with_idb(tab_id, &url, html.as_deref(), local_storage_seed, idb_seed)
            }
            HostToRenderer::OpenChildFrame {
                tab_id,
                child_frame_id,
                parent_frame_id,
                top_frame_id,
                parent_length,
                viewport_width,
                viewport_height,
                referrer,
                attention,
                url,
                html,
                undecoded,
                top_url,
                local_storage_seed,
                idb_seed,
            } => self.open_child_frame(super::oopif_routing::OpenChildFrameArgs {
                tab_id,
                child_frame_id,
                parent_frame_id,
                top_frame_id,
                parent_length,
                viewport_width,
                viewport_height,
                referrer,
                attention,
                url,
                html: undecoded.map_or(html, decode),
                top_url,
                local_storage_seed,
                idb_seed,
            }),
            HostToRenderer::DeliverCrossProcessMessage { frame_id, message } => {
                self.deliver_cross_process_message(frame_id, message)
            }
            HostToRenderer::QueryOopifRects { frame_id } => self.query_oopif_rects(frame_id),
            HostToRenderer::QueryOopifAt { frame_id, x, y } => self.query_oopif_at(frame_id, x, y),
            HostToRenderer::ReadPageFile {
                frame_id,
                url,
                offset,
            } => self.read_page_file(frame_id, url, offset),
            HostToRenderer::PageHistory {
                frame_id,
                document_epoch,
                select,
            } => self.page_history(frame_id, document_epoch, select),
            HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url,
                html,
                local_storage_seed,
                idb_seed,
                source,
            } => {
                let html = self.accept_document(source, html);
                self.navigate_with_idb(
                    tab_id,
                    frame_id,
                    &url,
                    html.as_deref(),
                    local_storage_seed,
                    idb_seed,
                )
            }
            HostToRenderer::Watermark { frame_id } => self.watermark(frame_id),
            HostToRenderer::WaitSettled {
                frame_id,
                quiet_window_ms,
                max_wait_ms,
            } => self.wait_settled(frame_id, quiet_window_ms, max_wait_ms),
            HostToRenderer::Observe {
                frame_id,
                since_cursor,
                max_nodes,
            } => self.observe(frame_id, since_cursor, max_nodes),
            HostToRenderer::Find {
                frame_id,
                query,
                limit,
            } => self.find(frame_id, &query, limit),
            other => self.handle_aux_command_sync(other),
        };

        result.unwrap_or_else(error_to_reply)
    }

    fn handle_aux_command_sync(
        &mut self,
        command: HostToRenderer,
    ) -> Result<RendererToHost, CoreEngineError> {
        match command {
            HostToRenderer::Act {
                frame_id,
                origin_id,
                document_epoch,
                control_generation,
                slot_index,
                slot_generation,
                op,
            } => self.act(
                frame_id,
                origin_id,
                document_epoch,
                control_generation,
                slot_index,
                slot_generation,
                op,
            ),
            HostToRenderer::InputEvent { frame_id, event } => {
                self.handle_input_event(frame_id, event)
            }
            HostToRenderer::SetViewport { width, height } => Ok(self.set_page_size(width, height)),
            HostToRenderer::SetFrameViewport {
                frame_id,
                width,
                height,
            } => self.set_frame_viewport(frame_id, width, height),
            HostToRenderer::SetPageZoom {
                frame_id,
                zoom_milli,
            } => self.set_page_zoom(frame_id, zoom_milli),
            HostToRenderer::PushControlGeneration { control_generation } => {
                if control_generation > self.live_control_generation {
                    self.live_control_generation = control_generation;
                }
                Ok(RendererToHost::ControlGenAck {
                    control_generation: self.live_control_generation,
                })
            }
            HostToRenderer::Capture {
                frame_id,
                max_width,
                max_height,
            } => self.capture(frame_id, max_width, max_height),
            HostToRenderer::CaptureRedacted {
                frame_id,
                max_width,
                max_height,
            } => self.capture_page(frame_id, max_width, max_height, true, true),
            HostToRenderer::CaptureBehindFrames {
                frame_id,
                max_width,
                max_height,
                redact,
            } => self.capture_page(frame_id, max_width, max_height, redact, false),
            HostToRenderer::QueryDevTools { frame_id } => self.query_devtools_json(frame_id),
            HostToRenderer::Inspect {
                frame_id,
                request_json,
            } => self.inspect_json(frame_id, &request_json),
            HostToRenderer::SetCosmeticRules {
                frame_id,
                selectors,
            } => self.set_cosmetic_rules(frame_id, selectors),
            HostToRenderer::SubresourceHeaders {
                stream_id,
                status,
                headers,
                total_len,
            } => Ok(self.handle_subresource_headers(stream_id, status, headers, total_len)),
            HostToRenderer::SubresourceChunk {
                stream_id,
                seq,
                bytes,
                eof,
            } => Ok(self.handle_subresource_chunk(stream_id, seq, bytes, eof)),
            HostToRenderer::RealtimeEvent { frame_id, event } => {
                self.handle_realtime_event(frame_id, event)
            }
            other => self.handle_tail_command_sync(other),
        }
    }

    fn handle_tail_command_sync(
        &mut self,
        command: HostToRenderer,
    ) -> Result<RendererToHost, CoreEngineError> {
        match command {
            HostToRenderer::CloseFrame { frame_id } => match self.frames.remove(&frame_id) {
                Some(frame) => Ok(RendererToHost::Closed {
                    tab_id: frame.tab_id,
                }),
                None => Err(CoreEngineError::UnknownFrame(frame_id)),
            },
            HostToRenderer::Close { tab_id } => {
                self.frames.retain(|_, frame| frame.tab_id != tab_id);
                self.subresources.clear();
                if self.frames.is_empty() {
                    self.image_cache.evict_all();
                    self.image_cache_epoch = self.image_cache_epoch.saturating_add(1);
                    self.image_cache_snapshot = None;
                }
                Ok(RendererToHost::Closed { tab_id })
            }
            HostToRenderer::GeolocationResponse { request_id, result } => {
                const MAX_GEOLOCATION_RESPONSES: usize = 64;
                let mut actor_count = self
                    .frames
                    .values()
                    .filter(|f| f.js_actor.is_some())
                    .count();
                if actor_count > 0 {
                    let mut remaining = Some(result);
                    for frame in self.frames.values_mut() {
                        if let Some(actor) = frame.js_actor.as_mut() {
                            actor_count -= 1;
                            let msg = if actor_count == 0 {
                                remaining.take()
                            } else {
                                remaining.clone()
                            };
                            if let Some(msg) = msg {
                                actor.resolve_geolocation(request_id, msg.into());
                            }
                        }
                    }
                } else {
                    if self.geolocation_responses.len() >= MAX_GEOLOCATION_RESPONSES {
                        self.geolocation_responses.pop_front();
                    }
                    self.geolocation_responses.push_back((request_id, result));
                }
                Ok(RendererToHost::ControlGenAck {
                    control_generation: self.live_control_generation,
                })
            }
            HostToRenderer::PermissionPolicyUpdated {
                origin,
                kind,
                decision,
            } => {
                if kind == WirePermissionKind::Autoplay {
                    let mapped = match decision {
                        WirePermissionDecision::Allow => PermissionDecision::Allow,
                        WirePermissionDecision::Deny => PermissionDecision::Deny,
                        WirePermissionDecision::Prompt => PermissionDecision::Prompt,
                    };
                    for frame in self.frames.values_mut() {
                        if let Some(actor) = frame.js_actor.as_mut() {
                            actor.set_autoplay_override(origin.clone(), mapped);
                        }
                    }
                    self.autoplay_overrides.insert(origin, mapped);
                }
                Ok(RendererToHost::ControlGenAck {
                    control_generation: self.live_control_generation,
                })
            }
            HostToRenderer::SetBenchMode { enabled } => Ok(self.set_bench_mode(enabled)),
            HostToRenderer::TickFrame {
                frame_id,
                advance_ms,
                run_raf,
                document_epoch,
                attention,
            } => {
                self.set_page_attention(frame_id, document_epoch, attention);
                self.tick_document(frame_id, document_epoch, advance_ms, run_raf)
            }
            HostToRenderer::ClickSelector { frame_id, selector } => {
                self.click_selector(frame_id, &selector)
            }
            HostToRenderer::QuerySelectorText { frame_id, selector } => {
                self.query_selector_text(frame_id, &selector)
            }
            HostToRenderer::QueryFrameDiagnostics { frame_id } => {
                self.query_frame_diagnostics(frame_id)
            }
            #[cfg(feature = "site-replay")]
            HostToRenderer::QueryVisibleBoxes { frame_id } => self.query_visible_boxes(frame_id),
            _ => Err(CoreEngineError::UnknownFrame(0)),
        }
    }
}

fn error_to_reply(err: CoreEngineError) -> RendererToHost {
    let code = match err {
        CoreEngineError::StaleControlGeneration { .. } => 1,
        CoreEngineError::UnknownFrame(_) => 2,
        CoreEngineError::ActionRejected(_) => 3,
        _ => 4,
    };
    RendererToHost::Error {
        code,
        message: err.to_string(),
    }
}

fn map_ipc(err: IpcError) -> CoreEngineError {
    CoreEngineError::Ipc(err.to_string())
}
