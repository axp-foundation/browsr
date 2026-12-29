//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

mod adapter;
mod adapter_engine;
mod bench;
mod bench_drain;
mod document;
mod document_fetch;
mod iframe_file;
mod input;
pub(crate) mod net_bridge;
mod net_bridge_streaming;
mod observe;
mod oopif;
mod storage;
mod tab_focus;
mod url_util;
mod wire_codec;

pub use adapter::{SocketPairAdapter, serve_renderer_loop};
pub use bench::{
    ClickSelectorOutcome, MAX_SUBRESOURCE_ROUNDS, QuerySelectorTextOutcome, TickFrameOutcome,
};
pub(crate) use document::FetchedDocument;
pub(crate) use input::InputFrame;
pub(crate) use net_bridge::host_key_for_url;
pub(crate) use url_util::{FetchedSubresource, TabFetchLimiter, acquire_fetch_permits};
