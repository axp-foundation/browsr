//! Windows in other tabs that a page opened, and the window that opened the page.
//!
//! Each window is a remote node of the frame tree without a parent, so the same proxy that shows a
//! frame of another process shows it. The host carries every message to the other tab.

use browsr_ipc::{RendererToHost, WireCrossProcessMessage, WireWindowMessage, is_window_id};

use super::agent_pool::CrossAgentMessage;
use super::frame_state::FrameState;
use super::renderer::CoreRenderer;
use crate::error::CoreEngineError;
use crate::js::SerializedValue;

/// Turn a message of the window `source` into one that the frames of this page exchange.
///
/// The host checked `origin`, so the tree answers with it while the message runs.
fn message_from_window(
    frame: &FrameState,
    message: WireCrossProcessMessage,
) -> Option<(u64, String, CrossAgentMessage)> {
    match message {
        WireCrossProcessMessage::PostMessage {
            target_frame_id,
            source_frame_id,
            source_origin,
            target_origin,
            payload_json,
            ..
        } => {
            frame.frame_tree.node(target_frame_id)?;
            let message = CrossAgentMessage::PostMessage {
                target_frame_id,
                target_epoch: 0,
                source_frame_id,
                source_origin: source_origin.clone(),
                target_origin,
                payload: SerializedValue::from_wire_json(&payload_json)?,
                port_ids: Vec::new(),
                port_peers: Vec::new(),
            };
            Some((source_frame_id, source_origin, message))
        }
        WireCrossProcessMessage::Navigate {
            target_frame_id,
            navigation,
            source_frame_id,
        } => {
            frame.frame_tree.node(target_frame_id)?;
            let origin = navigation
                .source_origin
                .clone()
                .unwrap_or_else(|| "null".to_owned());
            let message = CrossAgentMessage::Navigate {
                target_frame_id,
                navigation: navigation.into(),
                source_frame_id,
            };
            Some((source_frame_id, origin, message))
        }
        _ => None,
    }
}

impl CoreRenderer {
    /// Deliver a message of another tab to `frame_id`.
    pub(super) fn deliver_window_message(
        &mut self,
        frame_id: u64,
        message: WireCrossProcessMessage,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if let WireCrossProcessMessage::Window(WireWindowMessage::State {
            window_id,
            url,
            closed,
        }) = &message
        {
            frame
                .frame_tree
                .update_window(*window_id, url.as_deref(), *closed);
        } else if let Some((source, origin, message)) = message_from_window(frame, message)
            && is_window_id(source)
        {
            if frame.frame_tree.node(source).is_none() {
                frame.frame_tree.update_window(source, None, false);
            }
            let shown = frame.frame_tree.set_origin(source, origin);
            self.drain_remote_outbound(frame_id, &mut vec![message], limits);
            if let Some((frame, origin)) = self.frames.get_mut(&frame_id).zip(shown) {
                frame.frame_tree.set_origin(source, origin);
            }
        }
        self.try_fire_load_event(frame_id);
        Ok(RendererToHost::ControlGenAck {
            control_generation: self.live_control_generation,
        })
    }
}
