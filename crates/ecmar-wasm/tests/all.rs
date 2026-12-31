//! Standalone embedding conformance suite proving `ecmar-wasm` runs inside any `ecmar::Vm`
//! with zero `browsr-*` dependencies.

#![cfg(feature = "wasm")]

use std::rc::Rc;

use ecmar::heap::{HeapObject, JsArrayBuffer};
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Realm, Vm};
use ecmar_wasm::{WasmHost, WasmRuntimeData, install_wasm_api};

struct StandaloneHost;

impl WasmHost for StandaloneHost {
    fn pin_gc_root(&self, _vm: &mut Vm, _handle: Handle) {}

    fn set_runtime_state(&self, vm: &mut Vm, data: WasmRuntimeData) {
        vm.set_host_state(data);
    }

    fn runtime_state<'a>(&self, vm: &'a Vm) -> Option<&'a WasmRuntimeData> {
        vm.host_state::<WasmRuntimeData>()
    }

    fn alloc_array_buffer(&self, vm: &mut Vm, bytes: Vec<u8>) -> EcmaResult<Handle> {
        vm.heap
            .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
                data: bytes,
                max_byte_length: None,
                detached: false,
                immutable: false,
                dirty: false,
                on_before_read: None,
            })))
    }

    fn register_error_ctors(&self, _vm: &mut Vm, _ctors: Vec<(&'static str, Handle)>) {}

    fn dom_exception(&self, name: &str, message: &str) -> EcmaError {
        EcmaError::Host {
            name: name.to_owned(),
            message: message.to_owned(),
        }
    }

    fn make_dom_exception_obj(
        &self,
        vm: &mut Vm,
        name: &str,
        message: &str,
    ) -> EcmaResult<JsValue> {
        let proto = vm.object_proto();
        let obj = vm.heap.alloc_object(proto)?;
        let n = vm.heap.alloc_string(name)?;
        let m = vm.heap.alloc_string(message)?;
        vm.set_property(JsValue::from_handle(obj), "name", n)?;
        vm.set_property(JsValue::from_handle(obj), "message", m)?;
        Ok(JsValue::from_handle(obj))
    }

    fn throw_dom_exception(&self, _vm: &mut Vm, name: &str, message: &str) -> EcmaError {
        EcmaError::Host {
            name: name.to_owned(),
            message: message.to_owned(),
        }
    }
}

fn new_wasm_realm() -> Result<Realm, String> {
    let mut realm = Realm::new().map_err(|err| format!("create ecmar realm: {err}"))?;
    let proto = realm.vm_mut().object_proto();
    let window = realm
        .vm_mut()
        .heap
        .alloc_object(proto)
        .map_err(|err| format!("alloc window obj: {err}"))?;
    install_wasm_api(realm.vm_mut(), window, true, Rc::new(StandaloneHost))
        .map_err(|err| format!("install_wasm_api: {err}"))?;
    Ok(realm)
}

#[test]
fn module_instance_export_add_and_error_classes() {
    let mut realm = new_wasm_realm().expect("wasm realm");
    let src = r#"
        // (module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))
        var addBytes = new Uint8Array([
            0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
            0x01,0x07,0x01,0x60,0x02,0x7f,0x7f,0x01,0x7f,
            0x03,0x02,0x01,0x00,
            0x07,0x07,0x01,0x03,0x61,0x64,0x64,0x00,0x00,
            0x0a,0x09,0x01,0x07,0x00,0x20,0x00,0x20,0x01,0x6a,0x0b
        ]);
        var mod = new WebAssembly.Module(addBytes);
        var inst = new WebAssembly.Instance(mod);
        var bad = new Uint8Array([1, 2, 3, 4]);
        var validOk = WebAssembly.validate(addBytes);
        var invalidOk = WebAssembly.validate(bad);
        var compileOk = false;
        try { new WebAssembly.Module(bad); } catch (e) { compileOk = (e && e.name === 'CompileError'); }
        [
            validOk,
            invalidOk,
            inst.exports.add(17, 25),
            compileOk,
            typeof WebAssembly.LinkError === 'function',
            typeof WebAssembly.RuntimeError === 'function'
        ].join('|');
    "#;
    let val = realm.vm_mut().eval_source(src).expect("eval add");
    assert_eq!(
        realm.vm_mut().format_value(val),
        "true|false|42|true|true|true"
    );
}

#[test]
fn memory_read_write_and_grow() {
    let mut realm = new_wasm_realm().expect("wasm realm");
    let src = r#"
        var mem = new WebAssembly.Memory({ initial: 1, maximum: 4 });
        var before = mem.buffer.byteLength;
        var view = new Int32Array(mem.buffer);
        view[0] = 123456;
        var prevPages = mem.grow(1);
        var after = mem.buffer.byteLength;
        var readBack = new Int32Array(mem.buffer)[0];
        [before, prevPages, after, readBack].join('|');
    "#;
    let val = realm.vm_mut().eval_source(src).expect("eval memory");
    assert_eq!(realm.vm_mut().format_value(val), "65536|1|131072|123456");
}

#[test]
fn host_js_import_callback_and_table_operations() {
    let mut realm = new_wasm_realm().expect("wasm realm");
    let src = r#"
        // (module (import "env" "cb" (func $cb (param i32) (result i32)))
        //         (func (export "run") (param i32) (result i32) local.get 0 call $cb))
        var bytes = new Uint8Array([
            0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
            0x01,0x06,0x01,0x60,0x01,0x7f,0x01,0x7f,
            0x02,0x0a,0x01,0x03,0x65,0x6e,0x76,0x02,0x63,0x62,0x00,0x00,
            0x03,0x02,0x01,0x00,
            0x07,0x07,0x01,0x03,0x72,0x75,0x6e,0x00,0x01,
            0x0a,0x08,0x01,0x06,0x00,0x20,0x00,0x10,0x00,0x0b
        ]);
        var mod = new WebAssembly.Module(bytes);
        var inst = new WebAssembly.Instance(mod, {
            env: { cb: function(x) { return x * 3 + 1; } }
        });
        var tbl = new WebAssembly.Table({ initial: 1, element: 'funcref' });
        tbl.set(0, inst.exports.run);
        var prevLen = tbl.grow(2, inst.exports.run);
        [
            inst.exports.run(10),
            tbl.get(0) === inst.exports.run,
            prevLen,
            tbl.length,
            tbl.get(2) === inst.exports.run
        ].join('|');
    "#;
    let val = realm.vm_mut().eval_source(src).expect("eval import+table");
    assert_eq!(realm.vm_mut().format_value(val), "31|true|1|3|true");
}

#[test]
fn async_instantiate_resolves_module_and_instance() {
    let mut realm = new_wasm_realm().expect("wasm realm");
    let src = r#"
        var bytes = new Uint8Array([
            0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
            0x01,0x06,0x01,0x60,0x01,0x7f,0x01,0x7f,
            0x03,0x02,0x01,0x00,
            0x07,0x07,0x01,0x03,0x69,0x6e,0x63,0x00,0x00,
            0x0a,0x09,0x01,0x07,0x00,0x20,0x00,0x41,0x01,0x6a,0x0b
        ]);
        var result = 'pending';
        WebAssembly.instantiate(bytes).then(function(res) {
            result = [
                res.module instanceof WebAssembly.Module,
                res.instance instanceof WebAssembly.Instance,
                res.instance.exports.inc(41)
            ].join('|');
        });
    "#;
    realm
        .vm_mut()
        .eval_source(src)
        .expect("eval async instantiate");
    realm.vm_mut().drain_microtasks().expect("drain microtasks");
    let out = realm.vm_mut().eval_source("result").expect("read result");
    assert_eq!(realm.vm_mut().format_value(out), "true|true|42");
}
