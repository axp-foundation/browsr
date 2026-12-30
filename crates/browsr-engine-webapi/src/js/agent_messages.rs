//! Messages routed between origin agents through the engine coordinator loop.

use super::SerializedValue;

/// Message routed between origin agents through the engine's coordinator loop.
#[derive(Debug, Clone, PartialEq)]
pub enum CrossAgentMessage {
    /// Cross-agent `window.postMessage(data, targetOrigin, transfer)` delivery.
    PostMessage {
        /// Destination frame identifier.
        target_frame_id: u64,
        /// Expected document epoch of the destination frame.
        target_epoch: u64,
        /// Source frame identifier.
        source_frame_id: u64,
        /// Serialized origin of the source frame.
        source_origin: String,
        /// Target origin filter passed to `postMessage`.
        target_origin: String,
        /// Structured-cloned message payload.
        payload: SerializedValue,
        /// Transferred `MessagePort` identifiers.
        port_ids: Vec<u64>,
        /// Peer identifiers matching `port_ids`.
        port_peers: Vec<u64>,
    },
    /// Cross-agent `MessagePort.postMessage` delivery.
    PortMessage {
        /// Receiving `MessagePort` identifier.
        port_id: u64,
        /// Sending peer `MessagePort` identifier.
        peer_id: u64,
        /// Structured-cloned message payload.
        payload: SerializedValue,
        /// Transferred `MessagePort` identifiers.
        transferred_port_ids: Vec<u64>,
        /// Peer identifiers matching `transferred_port_ids`.
        transferred_port_peers: Vec<u64>,
    },
    /// Request to load a new document in another frame.
    Navigate {
        /// Destination frame identifier.
        target_frame_id: u64,
        /// Navigation request parameters.
        navigation: browsr_proto::WireNavigation,
        /// Frame initiating the navigation.
        source_frame_id: u64,
    },
    /// Cross-agent `window.focus()` request.
    Focus {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Cross-agent `window.blur()` request.
    Blur {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Cross-agent `window.close()` request.
    Close {
        /// Destination frame identifier.
        target_frame_id: u64,
    },
    /// Notification that a child iframe document finished loading in another agent.
    FrameLoaded {
        /// Parent frame identifier.
        parent_frame_id: u64,
        /// Loaded child frame identifier.
        child_frame_id: u64,
        /// DOM slot index of the `<iframe>` element.
        iframe_slot: u32,
        /// DOM generation of the `<iframe>` element.
        generation: u32,
    },
    /// Request about a window in another tab.
    Window(browsr_proto::WireWindowMessage),
}
