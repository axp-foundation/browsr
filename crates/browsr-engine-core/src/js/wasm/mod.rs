//! Thin browser host bridge over the standalone `ecmar-wasm` crate.

mod host_bridge;

pub(crate) use host_bridge::install_wasm_api;
