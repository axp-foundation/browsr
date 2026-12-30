//! `location` of a window in another agent.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, HostData, JsValue, Vm};

use crate::js::cross_origin::{is_cross_origin_silent_key, make_accessor_desc, make_data_desc};
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_str, define_stateless_method, get_this_data, install_host_data_object,
    js_bool, js_str, js_undef,
};
use crate::js::related_window;
use crate::js::remote_window::{
    queue_cross_agent_navigation, remote_get_proto, remote_is_extensible,
    remote_prevent_extensions, remote_set_proto, throw_remote_security_error,
};

#[derive(Clone, Copy)]
struct RemoteLocationTarget {
    frame_id: u64,
}

impl HostData for RemoteLocationTarget {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, _visitor: &mut dyn FnMut(JsValue)) {}
}

/// Throw a `SecurityError` when `this` is the `Location` of a frame in another agent.
pub(crate) fn deny_remote_location_receiver(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<()> {
    let target = this
        .as_handle()
        .and_then(|h| vm.heap.proxy(h)?.handler.as_handle())
        .and_then(|h| vm.host_data::<RemoteLocationTarget>(h))
        .copied();
    match target {
        Some(target) => Err(throw_remote_security_error(
            vm,
            target.frame_id,
            &format!("location.{prop}"),
        )),
        None => Ok(()),
    }
}

/// Build the `location` object of the window `frame_id` in another agent.
pub(super) fn make_remote_location_proxy(vm: &mut Vm, frame_id: u64) -> EcmaResult<JsValue> {
    let target = vm.heap.alloc_object(vm.object_proto())?;
    let handler =
        install_host_data_object(vm, vm.object_proto(), RemoteLocationTarget { frame_id })?;
    define_stateless_method(vm, handler, "get", remote_loc_get)?;
    define_stateless_method(vm, handler, "set", remote_loc_set)?;
    define_stateless_method(vm, handler, "has", remote_loc_has)?;
    define_stateless_method(vm, handler, "getOwnPropertyDescriptor", remote_loc_desc)?;
    define_stateless_method(vm, handler, "defineProperty", remote_loc_deny)?;
    define_stateless_method(vm, handler, "deleteProperty", remote_loc_deny)?;
    define_stateless_method(vm, handler, "getPrototypeOf", remote_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", remote_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", remote_is_extensible)?;
    define_stateless_method(vm, handler, "preventExtensions", remote_prevent_extensions)?;
    define_stateless_method(vm, handler, "ownKeys", remote_loc_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn make_remote_loc_replace_fn(vm: &mut Vm, frame_id: u64) -> EcmaResult<JsValue> {
    vm.alloc_host_method(Box::new(move |vm, _, call_args| {
        let raw = arg_str(vm, call_args, 0);
        queue_cross_agent_navigation(vm, frame_id, raw, true)?;
        Ok(js_undef())
    }))
}

fn remote_loc_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    if key == "replace" {
        return make_remote_loc_replace_fn(vm, target.frame_id);
    }
    if related_window::is_same_origin_window(vm, target.frame_id)? {
        return related_window::location_value(vm, target.frame_id, &key);
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if key == "href" {
        let raw = arg_str(vm, args, 2);
        queue_cross_agent_navigation(vm, target.frame_id, raw, false)?;
        return Ok(js_bool(true));
    }
    if related_window::is_same_origin_window(vm, target.frame_id)? {
        let raw = arg_str(vm, args, 2);
        related_window::set_location_part(vm, target.frame_id, &key, &raw)?;
        return Ok(js_bool(true));
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_bool(false));
    }
    if matches!(key.as_str(), "href" | "replace") {
        return Ok(js_bool(true));
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    match key.as_str() {
        "href" => {
            let fid = target.frame_id;
            let setter = vm.alloc_host_method(Box::new(move |vm, _, call_args| {
                let raw = arg_str(vm, call_args, 0);
                queue_cross_agent_navigation(vm, fid, raw, false)?;
                Ok(js_undef())
            }))?;
            make_accessor_desc(vm, js_undef(), setter, false, true)
        }
        "replace" => {
            let f = make_remote_loc_replace_fn(vm, target.frame_id)?;
            make_data_desc(vm, f, false, false, true)
        }
        _ => Err(throw_remote_security_error(
            vm,
            target.frame_id,
            &format!("location.{key}"),
        )),
    }
}

fn remote_loc_deny(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let fid = get_this_data::<RemoteLocationTarget>(vm, this)
        .map(|t| t.frame_id)
        .unwrap_or(0);
    let key = arg_str(vm, args, 1);
    Err(throw_remote_security_error(
        vm,
        fid,
        &format!("location.{key}"),
    ))
}

fn remote_loc_own_keys(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let k1 = js_str(vm, "href")?;
    let k2 = js_str(vm, "replace")?;
    Ok(JsValue::from_handle(alloc_array(vm, vec![k1, k2])?))
}
