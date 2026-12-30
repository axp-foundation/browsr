//! Transport-backed `EventSource` and `WebSocket` surfaces with bounded
//! command/event queues for host-to-renderer realtime wiring.

mod event_source;
mod queue;
mod websocket;

pub use queue::RealtimeEvent;
pub(crate) use queue::{
    deliver_realtime_events, install_realtime_apis, realtime_command_to_wire,
    take_realtime_commands, wire_to_realtime_event,
};
