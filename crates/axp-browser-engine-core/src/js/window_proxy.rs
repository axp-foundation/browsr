//! `WindowProxy` behavior for every window in this agent.
//!
//! Each browsing context has one proxy: `window` in the frame, `iframe.contentWindow`,
//! `parent`, `top` and `event.source` are the same object. The proxy traps check the origin of the
//! script that called them and then work on the window in the window's own realm.

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, JsValue, RealmId, Vm};

use crate::js::cross_origin::{
    cross_origin_window_get_value, cross_origin_window_own_keys,
    is_allowed_cross_origin_window_key, is_cross_origin_silent_key,
    make_cross_origin_window_location_desc, make_data_desc, navigate_target_window_location,
    parse_frame_index, throw_cross_origin_security_error,
};
use crate::js::dom_bridge::{RootWindowRef, with_bridge, with_bridge_in_realm};
use crate::js::dom_bridge_install::{has_window_named_access, lookup_window_named_access};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, call_reflect_method, define_stateless_method,
    get_property_with_receiver, get_vm_data, js_bool, js_null, js_num, js_undef, set_vm_data,
};
use crate::js::realm_document::{DETACHED_DOC_ID, with_caller_bridge};

/// A window of this agent as seen through its proxy.
#[derive(Clone, Copy)]
pub(crate) struct LocalWindow {
    /// Document of the window: `None` for the main document, [`DETACHED_DOC_ID`] after removal.
    pub(crate) doc_id: Option<u32>,
    /// Global object of the window.
    pub(crate) window: Handle,
    /// Realm of the window.
    pub(crate) realm: RealmId,
}

/// Proxy of the main window.
#[derive(Clone, Copy)]
struct RootWindowProxy(Handle);

/// Return the proxy of the main window.
pub(crate) fn root_window_proxy(vm: &Vm) -> JsValue {
    get_vm_data::<RootWindowProxy>(vm).map_or_else(js_undef, |p| JsValue::from_handle(p.0))
}

/// Return the proxy of the window that shows `doc_id`, or `null` when no window shows it.
pub(crate) fn window_proxy_for_doc(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<JsValue> {
    let Some(id) = doc_id else {
        return Ok(root_window_proxy(vm));
    };
    let generation = with_bridge(vm, |st| st.child_frames.get(&id).map(|c| c.generation))?;
    let Some(generation) = generation else {
        return Ok(js_null());
    };
    let _ = crate::js::iframe::get_or_create_child_window(vm, id, generation)?;
    match with_bridge(vm, |st| st.frame_tree.frame_id_for_doc(Some(id)))? {
        Some(frame_id) => crate::js::remote_window::get_or_create_remote_window(vm, frame_id),
        None => Ok(js_null()),
    }
}

/// Create the proxy of the main window.
pub(crate) fn create_root_window_proxy(vm: &mut Vm, window_obj: Handle) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", root_get)?;
    define_stateless_method(vm, handler, "set", root_set)?;
    define_stateless_method(vm, handler, "has", root_has)?;
    define_stateless_method(vm, handler, "defineProperty", root_define)?;
    define_stateless_method(vm, handler, "deleteProperty", root_delete)?;
    define_stateless_method(vm, handler, "getOwnPropertyDescriptor", root_own_desc)?;
    define_stateless_method(vm, handler, "getPrototypeOf", root_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", root_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", window_is_extensible)?;
    define_stateless_method(vm, handler, "preventExtensions", window_prevent_extensions)?;
    define_stateless_method(vm, handler, "ownKeys", root_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(window_obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    set_vm_data(vm, RootWindowProxy(proxy));
    Ok(proxy)
}

fn root_window(vm: &Vm, args: &[JsValue]) -> Option<LocalWindow> {
    let window = get_vm_data::<RootWindowRef>(vm)
        .map(|r| r.0)
        .or_else(|| arg(args, 0).as_handle())?;
    Some(LocalWindow {
        doc_id: None,
        window,
        realm: RealmId::ROOT,
    })
}

type WindowOp = fn(&mut Vm, &LocalWindow, &[JsValue]) -> EcmaResult<JsValue>;

fn on_root(vm: &mut Vm, args: &[JsValue], op: WindowOp) -> EcmaResult<JsValue> {
    match root_window(vm, args) {
        Some(window) => op(vm, &window, args),
        None => Ok(js_undef()),
    }
}

fn root_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_get)
}

fn root_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_set)
}

fn root_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_has)
}

fn root_define(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_define)
}

fn root_delete(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_delete)
}

fn root_own_desc(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_own_desc)
}

fn root_get_proto(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_get_proto)
}

fn root_set_proto(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_set_proto)
}

fn root_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    on_root(vm, args, window_own_keys)
}

/// Return `true` when the script that called the running trap is cross-origin with `window`.
fn caller_is_cross_origin(vm: &Vm, window: &LocalWindow) -> bool {
    if vm.caller_realm() == window.realm {
        return false;
    }
    let same_origin = if window.doc_id == Some(DETACHED_DOC_ID) {
        let target = with_bridge_in_realm(vm, window.realm, |st| {
            (!st.active_doc_is_opaque()).then(|| st.active_document_origin())
        });
        let caller = with_caller_bridge(vm, |st| {
            (!st.active_doc_is_opaque()).then(|| st.active_document_origin())
        });
        matches!((target, caller), (Ok(Some(t)), Ok(Some(c))) if t == c)
    } else {
        with_caller_bridge(vm, |st| {
            st.is_same_origin_docs(st.active_doc, window.doc_id)
        })
        .unwrap_or(false)
    };
    !same_origin
}

/// Run `f` in the realm of the script that called the running trap.
fn in_caller_realm<R>(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> EcmaResult<R>) -> EcmaResult<R> {
    let caller = vm.caller_realm();
    vm.with_retained_realm(caller, f)
}

/// Run `f` in the realm of `window`.
fn in_window_realm<R>(
    vm: &mut Vm,
    window: &LocalWindow,
    f: impl FnOnce(&mut Vm) -> EcmaResult<R>,
) -> EcmaResult<R> {
    if vm.current_realm() == window.realm {
        f(vm)
    } else {
        vm.with_retained_realm(window.realm, f)
    }
}

fn deny(vm: &mut Vm, window: &LocalWindow, key: &str) -> EcmaResult<JsValue> {
    Err(throw_cross_origin_security_error(vm, window.doc_id, key))
}

fn symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle().filter(|h| h.kind() == HeapKind::Symbol)?;
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

/// `[[Get]]` of a window: `args` is `(target, key, receiver)`.
pub(crate) fn window_get(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    let receiver = args
        .get(2)
        .copied()
        .unwrap_or_else(|| JsValue::from_handle(window.window));
    if caller_is_cross_origin(vm, window) {
        let key = arg_str(vm, args, 1);
        return in_caller_realm(vm, |vm| {
            if is_cross_origin_silent_key(vm, key_val, &key) {
                return Ok(js_undef());
            }
            if !is_allowed_cross_origin_window_key(vm, window.doc_id, &key) {
                return deny(vm, window, &key);
            }
            cross_origin_window_get_value(vm, window.doc_id, window.window, receiver, &key)
        });
    }
    in_window_realm(vm, window, |vm| {
        if let Some(sym_key) = symbol_key(vm, key_val) {
            return get_property_with_receiver(vm, window.window, &sym_key, receiver);
        }
        let key = arg_str(vm, args, 1);
        if key == "length" {
            let count = crate::js::cross_origin::connected_iframe_count(vm, window.doc_id)?;
            return Ok(js_num(count as f64));
        }
        if let Some(idx) = parse_frame_index(&key) {
            return crate::js::cross_origin::connected_iframe_window_at(vm, window.doc_id, idx);
        }
        let val = get_property_with_receiver(vm, window.window, &key, receiver)?;
        if !val.is_undefined() {
            return Ok(val);
        }
        if let Some(global) = vm.get_global(&key) {
            return Ok(global);
        }
        lookup_window_named_access(vm, &key)
    })
}

/// `[[Set]]` of a window: `args` is `(target, key, value)`.
pub(crate) fn window_set(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    let val = arg(args, 2);
    if caller_is_cross_origin(vm, window) {
        let key = arg_str(vm, args, 1);
        return in_caller_realm(vm, |vm| {
            if key != "location" {
                return deny(vm, window, &key);
            }
            let raw = vm.format_value(val);
            navigate_target_window_location(vm, window.doc_id, window.window, raw, false)?;
            Ok(js_bool(true))
        });
    }
    let key = symbol_key(vm, key_val).unwrap_or_else(|| arg_str(vm, args, 1));
    // A relative URL resolves against the document of the script that assigns it.
    let val = if key == "location" {
        let raw = vm.format_value(val);
        let url = crate::js::location::resolve_for_caller(vm, raw);
        crate::js::ecmar_rt::js_str(vm, &url)?
    } else {
        val
    };
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        vm.set_property(target, &key, val)?;
        let is_symbol = key_val
            .as_handle()
            .is_some_and(|h| h.kind() == HeapKind::Symbol);
        if !is_symbol
            && key != "location"
            && !key.starts_with("__axp_")
            && !is_accessor(vm, target, &key)
        {
            vm.set_global(key, val);
        }
        Ok(js_bool(true))
    })
}

/// `[[HasProperty]]` of a window: `args` is `(target, key)`.
pub(crate) fn window_has(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if caller_is_cross_origin(vm, window) {
        return in_caller_realm(vm, |vm| {
            if is_cross_origin_silent_key(vm, key_val, &key) {
                return Ok(js_bool(false));
            }
            if is_allowed_cross_origin_window_key(vm, window.doc_id, &key) {
                return Ok(js_bool(true));
            }
            deny(vm, window, &key)
        });
    }
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        if let Some(sym_key) = symbol_key(vm, key_val) {
            return Ok(js_bool(!vm.get_property(target, &sym_key)?.is_undefined()));
        }
        let is_defined = vm
            .heap
            .get_property_descriptor(window.window, &key, &vm.shapes)
            .is_some();
        if is_defined
            || !vm.get_property(target, &key)?.is_undefined()
            || vm.get_global(&key).is_some()
        {
            return Ok(js_bool(true));
        }
        Ok(js_bool(has_window_named_access(vm, &key)?))
    })
}

/// Return `true` when `target[key]` is a getter or setter, which a mirrored value must not hide.
fn is_accessor(vm: &Vm, target: JsValue, key: &str) -> bool {
    target
        .as_handle()
        .and_then(|h| vm.heap.get_property_descriptor(h, key, &vm.shapes))
        .is_some_and(|(_, desc)| matches!(desc.kind, ecmar::PropertyKind::Accessor { .. }))
}

/// Read the value of the own data property `key` that must also be visible as a bare global.
///
/// The VM resolves bare identifiers from its global table, not through the `window` proxy, so a
/// property created by `Object.defineProperty(window, ...)` needs an explicit mirror. Returns
/// `None` for accessors (their getter must run on every read) and for names the host owns.
fn defined_global_value(vm: &Vm, target: JsValue, key: &str) -> Option<JsValue> {
    if matches!(key, "location" | "globalThis") || key.starts_with("__axp_") {
        return None;
    }
    let (val, desc) = vm
        .heap
        .get_property_descriptor(target.as_handle()?, key, &vm.shapes)?;
    matches!(desc.kind, ecmar::PropertyKind::Data).then_some(val)
}

/// `[[DefineOwnProperty]]` of a window: `args` is `(target, key, descriptor)`.
pub(crate) fn window_define(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if caller_is_cross_origin(vm, window) {
        return in_caller_realm(vm, |vm| deny(vm, window, &key));
    }
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        let defined = call_reflect_method(vm, "defineProperty", &[target, key_val, arg(args, 2)])?;
        if defined.as_bool() == Some(true) && symbol_key(vm, key_val).is_none() {
            if let Some(val) = defined_global_value(vm, target, &key) {
                vm.set_global(key, val);
            } else if key != "Symbol" && is_accessor(vm, target, &key) {
                // An older mirrored value hides the getter from bare reads.
                vm.remove_global(&key);
            }
        }
        Ok(defined)
    })
}

/// `[[Delete]]` of a window: removes the property and its bare global mirror as one property.
pub(crate) fn window_delete(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if caller_is_cross_origin(vm, window) {
        return in_caller_realm(vm, |vm| deny(vm, window, &key));
    }
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        let deleted = call_reflect_method(vm, "deleteProperty", &[target, key_val])?;
        // The VM finds well-known symbols through the `Symbol` entry on every `toString` tag lookup.
        if deleted.as_bool() == Some(true)
            && symbol_key(vm, key_val).is_none()
            && key != "Symbol"
            && !key.starts_with("__axp_")
        {
            vm.remove_global(&key);
        }
        Ok(deleted)
    })
}

/// `[[GetOwnProperty]]` of a window: `args` is `(target, key)`.
pub(crate) fn window_own_desc(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key_val = arg(args, 1);
    if caller_is_cross_origin(vm, window) {
        let key = arg_str(vm, args, 1);
        return in_caller_realm(vm, |vm| {
            if is_cross_origin_silent_key(vm, key_val, &key) {
                return Ok(js_undef());
            }
            if !is_allowed_cross_origin_window_key(vm, window.doc_id, &key) {
                return deny(vm, window, &key);
            }
            if key == "location" {
                return make_cross_origin_window_location_desc(vm, window.doc_id, window.window);
            }
            let val =
                cross_origin_window_get_value(vm, window.doc_id, window.window, js_undef(), &key)?;
            make_data_desc(vm, val, false, false, true)
        });
    }
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        call_reflect_method(vm, "getOwnPropertyDescriptor", &[target, key_val])
    })
}

/// `[[GetPrototypeOf]]` of a window. A cross-origin caller gets `null`.
pub(crate) fn window_get_proto(
    vm: &mut Vm,
    window: &LocalWindow,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if caller_is_cross_origin(vm, window) {
        return Ok(js_null());
    }
    let target = JsValue::from_handle(window.window);
    call_reflect_method(vm, "getPrototypeOf", &[target])
}

/// `[[SetPrototypeOf]]` of a window: `args` is `(target, prototype)`.
pub(crate) fn window_set_proto(
    vm: &mut Vm,
    window: &LocalWindow,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let proto = arg(args, 1);
    if caller_is_cross_origin(vm, window) {
        return Ok(js_bool(proto.is_null()));
    }
    let target = JsValue::from_handle(window.window);
    call_reflect_method(vm, "setPrototypeOf", &[target, proto])
}

/// `[[OwnPropertyKeys]]` of a window.
pub(crate) fn window_own_keys(
    vm: &mut Vm,
    window: &LocalWindow,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if caller_is_cross_origin(vm, window) {
        return in_caller_realm(vm, |vm| cross_origin_window_own_keys(vm, window.doc_id));
    }
    in_window_realm(vm, window, |vm| {
        let target = JsValue::from_handle(window.window);
        call_reflect_method(vm, "ownKeys", &[target])
    })
}

/// `[[IsExtensible]]` of a window: always `true`.
pub(crate) fn window_is_extensible(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(true))
}

/// `[[PreventExtensions]]` of a window: always refused.
pub(crate) fn window_prevent_extensions(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}
