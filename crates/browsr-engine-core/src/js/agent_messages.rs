//! Messages routed between origin agents through the engine coordinator loop.

use super::SerializedValue;

/// Message routed between origin agents through the engine's coordinator loop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CrossAgentMessage {
    /// Cross-agent `window.postMessage(data, targetOrigin, transfer)` delivery.
    PostMessage {
        target_frame_id: u64,
        target_epoch: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: SerializedValue,
        port_ids: Vec<u64>,
        port_peers: Vec<u64>,
    },
    /// Cross-agent `MessagePort.postMessage` delivery.
    PortMessage {
        port_id: u64,
        peer_id: u64,
        payload: SerializedValue,
        transferred_port_ids: Vec<u64>,
        transferred_port_peers: Vec<u64>,
    },
    /// Request to load a new document in another frame.
    Navigate {
        target_frame_id: u64,
        navigation: browsr_proto::WireNavigation,
        source_frame_id: u64,
    },
    /// Cross-agent `window.focus()` request.
    Focus { target_frame_id: u64 },
    /// Cross-agent `window.blur()` request.
    Blur { target_frame_id: u64 },
    /// Cross-agent `window.close()` request.
    Close { target_frame_id: u64 },
    /// Notification that a child iframe document finished loading in another agent.
    FrameLoaded {
        parent_frame_id: u64,
        child_frame_id: u64,
        iframe_slot: u32,
        generation: u32,
    },
    /// Request about a window in another tab.
    Window(browsr_proto::WireWindowMessage),
}
