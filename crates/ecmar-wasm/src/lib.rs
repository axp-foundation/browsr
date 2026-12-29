//! Standalone ECMAScript `WebAssembly` API bindings backed by `ecmar` and optional `wasmtime`.

#[cfg(feature = "wasm")]
mod errors;
#[cfg(feature = "wasm")]
mod export_index;
mod host;
#[cfg(feature = "wasm")]
mod install;
#[cfg(feature = "wasm")]
mod instance;
#[cfg(feature = "wasm")]
mod memory;
#[cfg(feature = "wasm")]
mod rt;
#[cfg(not(feature = "wasm"))]
mod stub;
#[cfg(feature = "wasm")]
mod table;

pub use host::{WasmHost, WasmRuntimeHandle};
#[cfg(feature = "wasm")]
pub use install::{WasmRuntimeData, install_wasm_api};
#[cfg(not(feature = "wasm"))]
pub use stub::{WasmRuntimeData, install_wasm_api};
