//! `WasmHost` implementation binding `ecmar-wasm` to browser realm state, GC roots,
//! `ArrayBuffer` allocation, `DOMException`, and Fetch-compatible `instantiateStreaming`.

use std::rc::Rc;

use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};
use ecmar_wasm::{WasmHost, WasmRuntimeData};

use crate::js::dom_exception::NamedErrorCtors;
use crate::js::ecmar_rt::{dom_exception, make_dom_exception_obj, throw_dom_exception};
use crate::js::fetch_response::alloc_array_buffer;
use crate::js::internal_roots::{get_realm_state, pin_realm_gc_root, set_realm_state};

struct BrowserWasmHost;

impl WasmHost for BrowserWasmHost {
    fn pin_gc_root(&self, vm: &mut Vm, handle: Handle) {
        pin_realm_gc_root(vm, handle);
    }

    fn set_runtime_state(&self, vm: &mut Vm, data: WasmRuntimeData) {
        set_realm_state(vm, data);
    }

    fn runtime_state<'a>(&self, vm: &'a Vm) -> Option<&'a WasmRuntimeData> {
        get_realm_state::<WasmRuntimeData>(vm)
    }

    fn alloc_array_buffer(&self, vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
        alloc_array_buffer(vm, bytes)
    }

    fn register_error_ctors(&self, vm: &mut Vm, ctors: Vec<(&'static str, Handle)>) {
        set_realm_state(vm, NamedErrorCtors(ctors));
    }

    fn dom_exception(&self, name: &str, message: &str) -> EcmaError {
        dom_exception(name, message)
    }

    fn make_dom_exception_obj(
        &self,
        vm: &mut Vm,
        name: &str,
        message: &str,
    ) -> EcmaResult<JsValue> {
        make_dom_exception_obj(vm, name, message)
    }

    fn throw_dom_exception(&self, vm: &mut Vm, name: &str, message: &str) -> EcmaError {
        throw_dom_exception(vm, name, message)
    }
}

/// Register the global `WebAssembly` API and browser streaming helpers on `vm` and `window`.
pub(crate) fn install_wasm_api(vm: &mut Vm, window: Handle, allow_jit: bool) -> EcmaResult<()> {
    ecmar_wasm::install_wasm_api(vm, window, allow_jit, Rc::new(BrowserWasmHost))?;
    #[cfg(feature = "wasm")]
    {
        let _ = vm.eval_source(
            "WebAssembly.instantiateStreaming = function(source, imports) {\
                return Promise.resolve(source)\
                    .then(function(r) { return r.arrayBuffer(); })\
                    .then(function(b) { return WebAssembly.instantiate(b, imports); });\
            };",
        );
    }
    Ok(())
}

#[cfg(all(test, feature = "wasm"))]
#[path = "host_bridge_tests.rs"]
mod tests;
