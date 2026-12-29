//! Host-hook trait decoupling `ecmar-wasm` from browser realm, GC, and exception internals.

use std::rc::Rc;

use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};

#[cfg(feature = "wasm")]
use crate::install::WasmRuntimeData;
#[cfg(not(feature = "wasm"))]
use crate::stub::WasmRuntimeData;

/// Opaque type-erased handle to a [`WasmHost`] stored on the `ecmar::Vm`.
pub type WasmRuntimeHandle = Rc<dyn WasmHost>;

/// Host integration hooks required by `ecmar-wasm`.
pub trait WasmHost: 'static {
    /// Pin a handle as a GC root for the lifetime of the current realm.
    fn pin_gc_root(&self, vm: &mut Vm, handle: Handle);

    /// Store per-realm [`WasmRuntimeData`] attached to the current realm.
    fn set_runtime_state(&self, vm: &mut Vm, data: WasmRuntimeData);

    /// Borrow per-realm [`WasmRuntimeData`] attached to the current realm.
    fn runtime_state<'a>(&self, vm: &'a Vm) -> Option<&'a WasmRuntimeData>;

    /// Allocate a JS `ArrayBuffer` containing `bytes`.
    fn alloc_array_buffer(&self, vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle>;

    /// Register named WebAssembly error constructors (`CompileError`, `LinkError`, `RuntimeError`).
    fn register_error_ctors(&self, vm: &mut Vm, ctors: Vec<(&'static str, Handle)>);

    /// Construct a typed error value for a named exception without throwing on `vm`.
    fn dom_exception(&self, name: &str, message: &str) -> EcmaError;

    /// Construct a JS `DOMException` object for a rejected Promise reason.
    fn make_dom_exception_obj(&self, vm: &mut Vm, name: &str, message: &str)
    -> EcmaResult<JsValue>;

    /// Construct and return a throwable `DOMException` error bound to `vm`.
    fn throw_dom_exception(&self, vm: &mut Vm, name: &str, message: &str) -> EcmaError;
}

struct InstalledWasmHost(Rc<dyn WasmHost>);

pub(crate) fn install_host(vm: &mut Vm, host: Rc<dyn WasmHost>) {
    vm.set_host_state(InstalledWasmHost(host));
}

pub(crate) fn host(vm: &Vm) -> Option<Rc<dyn WasmHost>> {
    vm.host_state::<InstalledWasmHost>()
        .map(|h| Rc::clone(&h.0))
}

#[cfg(feature = "wasm")]
pub(crate) fn runtime_state(vm: &Vm) -> Option<WasmRuntimeData> {
    let h = host(vm)?;
    h.runtime_state(vm).cloned()
}

#[cfg(feature = "wasm")]
pub(crate) fn pin_gc_root(vm: &mut Vm, handle: Handle) {
    if let Some(h) = host(vm) {
        h.pin_gc_root(vm, handle);
    }
}

#[cfg(feature = "wasm")]
pub(crate) fn set_runtime_state(vm: &mut Vm, data: WasmRuntimeData) {
    if let Some(h) = host(vm) {
        h.set_runtime_state(vm, data);
    }
}

#[cfg(feature = "wasm")]
pub(crate) fn alloc_array_buffer(vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
    let h = host(vm).ok_or_else(|| EcmaError::TypeError("WasmHost not installed".to_owned()))?;
    h.alloc_array_buffer(vm, bytes)
}

#[cfg(feature = "wasm")]
pub(crate) fn register_error_ctors(vm: &mut Vm, ctors: Vec<(&'static str, Handle)>) {
    if let Some(h) = host(vm) {
        h.register_error_ctors(vm, ctors);
    }
}

#[cfg(feature = "wasm")]
pub(crate) fn dom_exception(vm: &Vm, name: &str, message: &str) -> EcmaError {
    if let Some(h) = host(vm) {
        h.dom_exception(name, message)
    } else {
        EcmaError::TypeError(format!("{name}: {message}"))
    }
}

#[cfg(feature = "wasm")]
pub(crate) fn make_dom_exception_obj(
    vm: &mut Vm,
    name: &str,
    message: &str,
) -> EcmaResult<JsValue> {
    let h = host(vm).ok_or_else(|| EcmaError::TypeError("WasmHost not installed".to_owned()))?;
    h.make_dom_exception_obj(vm, name, message)
}

#[cfg(feature = "wasm")]
pub(crate) fn throw_dom_exception(vm: &mut Vm, name: &str, message: &str) -> EcmaError {
    if let Some(h) = host(vm) {
        h.throw_dom_exception(vm, name, message)
    } else {
        EcmaError::TypeError(format!("{name}: {message}"))
    }
}
