//! No-op `WebAssembly` installer compiled when the `wasm` Cargo feature is disabled.

use ecmar::{EcmaResult, Handle, Vm};

use crate::host::WasmRuntimeHandle;

/// Empty runtime state placeholder compiled when the `wasm` feature is disabled.
#[derive(Clone, Default)]
pub struct WasmRuntimeData;

/// No-op `WebAssembly` installer compiled when the `wasm` feature is disabled.
pub fn install_wasm_api(
    _vm: &mut Vm,
    _window: Handle,
    _allow_jit: bool,
    _host: WasmRuntimeHandle,
) -> EcmaResult<()> {
    Ok(())
}
