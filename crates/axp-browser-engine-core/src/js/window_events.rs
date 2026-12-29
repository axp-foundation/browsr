//! `window` as an event target.
//!
//! Window listeners live in the same store as element listeners, under a slot number that no DOM
//! node uses. A window is the last stop of the event path of its document.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::child_realm::{is_windowless_doc, with_doc_realm};
use crate::js::dom_bridge::{RootWindowRef, with_bridge};
use crate::js::ecmar_rt::{
    arg, define_readonly_prop, get_prop, get_vm_data, js_bool, js_num, js_str, js_undef,
    unwrap_proxy_handle,
};
use crate::js::element::ElementHandle;
use crate::js::event_ctors::{build_event_object_with_proto, event_proto_by_name};
use crate::js::events::{
    add_handle_listener, dispatch_event_args_on_handle, remove_handle_listener,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{ChildWindowHandle, child_window_store};
use crate::js::internal_roots::{get_realm_state, set_realm_state};
use crate::js::window_proxy::window_proxy_for_doc;

/// Slot number of a window. `NO_NODE` is `u32::MAX`, and a document never holds this many nodes.
const WINDOW_SLOT: u32 = u32::MAX - 1;

/// Global object of the realm of a child window.
#[derive(Clone, Copy)]
struct OwnWindow(Handle);

/// Value of `window.event` in a realm.
#[derive(Clone, Copy)]
struct CurrentEvent(JsValue);

/// Remember `window` as the global object of the current realm.
pub(crate) fn set_own_window(vm: &mut Vm, window: Handle) {
    set_realm_state(vm, OwnWindow(window));
}

/// Return the global object of the current realm when the realm belongs to a child window.
pub(crate) fn own_child_window(vm: &Vm) -> Option<Handle> {
    get_realm_state::<OwnWindow>(vm).map(|w| w.0)
}

/// Return `true` when `handle` stands for a window.
pub(crate) fn is_window_handle(handle: &ElementHandle) -> bool {
    handle.slot == WINDOW_SLOT
}

/// Return the event target of the window that shows `doc_id`, or `None` when no window shows it.
pub(crate) fn window_handle(vm: &Vm, doc_id: Option<u32>) -> Option<ElementHandle> {
    let generation = match doc_id {
        None => 0,
        Some(id) if is_windowless_doc(vm, id) => return None,
        Some(id) => with_bridge(vm, |st| st.child_frames.get(&id).map(|c| c.generation)).ok()??,
    };
    Some(ElementHandle {
        slot: WINDOW_SLOT,
        generation,
        doc_id,
    })
}

/// A window that script used as the receiver of an `EventTarget` method.
pub(crate) enum WindowTarget {
    /// The window shows its document.
    Live(ElementHandle),
    /// The frame of the window was removed or shows another document.
    Closed,
}

/// Return the window behind `this`, or `None` when `this` is another kind of object.
pub(crate) fn window_target(vm: &Vm, this: JsValue) -> Option<WindowTarget> {
    let object = if this.is_nullish() {
        own_child_window(vm).or_else(|| get_vm_data::<RootWindowRef>(vm).map(|r| r.0))?
    } else {
        unwrap_proxy_handle(vm, this)?
    };
    if get_vm_data::<RootWindowRef>(vm).is_some_and(|r| r.0 == object) {
        return window_handle(vm, None).map(WindowTarget::Live);
    }
    // A child `location` object carries the same data, but without a location of its own.
    let child = vm
        .host_data::<ChildWindowHandle>(object)
        .filter(|h| h.location.is_some())?;
    let is_live = child_window_store(vm)
        .and_then(|s| s.windows.get(&child.doc_id))
        .is_some_and(|(_, window)| *window == object);
    let handle = is_live.then(|| window_handle(vm, Some(child.doc_id)));
    Some(
        handle
            .flatten()
            .map_or(WindowTarget::Closed, WindowTarget::Live),
    )
}

/// Native `window.addEventListener(type, listener, options)`.
pub(crate) fn window_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match window_target(vm, this) {
        Some(WindowTarget::Live(handle)) => add_handle_listener(vm, handle, args),
        _ => Ok(js_undef()),
    }
}

/// Native `window.removeEventListener(type, listener, options)`.
pub(crate) fn window_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match window_target(vm, this) {
        Some(WindowTarget::Live(handle)) => remove_handle_listener(vm, handle, args),
        _ => Ok(js_undef()),
    }
}

/// Native `window.dispatchEvent(eventOrType)`.
pub(crate) fn window_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match window_target(vm, this) {
        Some(WindowTarget::Live(handle)) => dispatch_event_args_on_handle(vm, handle, args),
        _ => Ok(js_bool(true)),
    }
}

/// Dispatch the event object `event_val` at the window that shows `doc_id`.
///
/// Returns `true` when a listener canceled the event.
pub(crate) fn dispatch_at_window(
    vm: &mut Vm,
    doc_id: Option<u32>,
    event_val: JsValue,
) -> EcmaResult<bool> {
    let Some(handle) = window_handle(vm, doc_id) else {
        return Ok(false);
    };
    let not_canceled = dispatch_event_args_on_handle(vm, handle, &[event_val])?;
    Ok(not_canceled.as_bool() == Some(false))
}

/// Create an event of interface `ctor_name` in the realm of `doc_id` and dispatch it at the window.
///
/// `props` are the read-only members of the event. Returns `true` when a listener canceled it.
pub(crate) fn fire_at_window(
    vm: &mut Vm,
    doc_id: Option<u32>,
    ctor_name: &str,
    event_type: &str,
    cancelable: bool,
    props: &[(&str, JsValue)],
) -> EcmaResult<bool> {
    if window_handle(vm, doc_id).is_none() {
        return Ok(false);
    }
    let mark = save_gc_roots(vm);
    for &(_, val) in props {
        push_gc_root(vm, val);
    }
    let res = with_doc_realm(vm, doc_id, |vm| {
        let target = window_proxy_for_doc(vm, doc_id)?;
        let proto = event_proto_by_name(vm, ctor_name)
            .or_else(|| event_proto_by_name(vm, "Event"))
            .or_else(|| vm.object_proto());
        let event =
            build_event_object_with_proto(vm, proto, event_type, false, cancelable, None, target)?;
        push_gc_root(vm, JsValue::from_handle(event));
        for &(name, val) in props {
            define_readonly_prop(vm, event, name, val)?;
        }
        dispatch_at_window(vm, doc_id, JsValue::from_handle(event))
    });
    restore_gc_roots(vm, mark);
    res
}

/// Fire an `error` event for an exception that no script caught.
pub(crate) fn fire_window_error(
    vm: &mut Vm,
    doc_id: Option<u32>,
    message: &str,
    error: Option<JsValue>,
) -> EcmaResult<bool> {
    let mark = save_gc_roots(vm);
    let res = (|| -> EcmaResult<bool> {
        let message = js_str(vm, message)?;
        push_gc_root(vm, message);
        let url = with_bridge(vm, |st| match doc_id {
            None => st.base_url.clone(),
            Some(id) => st.child_frames.get(&id).map(|c| c.url.clone()),
        })?
        .unwrap_or_default();
        let filename = js_str(vm, &url)?;
        let zero = js_num(0.0);
        fire_at_window(
            vm,
            doc_id,
            "ErrorEvent",
            "error",
            true,
            &[
                ("message", message),
                ("filename", filename),
                ("lineno", zero),
                ("colno", zero),
                ("error", error.unwrap_or_else(crate::js::ecmar_rt::js_null)),
            ],
        )
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Return the `window.on<event>` handler of `doc_id`, and whether an attribute of `<body>` set it.
pub(crate) fn window_on_handler(
    vm: &mut Vm,
    doc_id: Option<u32>,
    on_prop: &str,
) -> (Option<JsValue>, bool) {
    let window = window_proxy_for_doc(vm, doc_id)
        .ok()
        .and_then(JsValue::as_handle);
    let own = window
        .and_then(|window| get_prop(vm, window, on_prop).ok())
        .filter(|&val| crate::js::web_std::is_callable(vm, val));
    if own.is_some() {
        return (own, false);
    }
    let from_body = crate::js::inline_handlers::body_window_handler(vm, doc_id, on_prop);
    (from_body, true)
}

/// Return the arguments of `window.onerror` for an error event, or `None` for another event.
pub(crate) fn onerror_args(
    vm: &mut Vm,
    event_type: &str,
    event: Handle,
) -> EcmaResult<Option<[JsValue; 5]>> {
    if event_type != "error" || get_prop(vm, event, "message")?.is_undefined() {
        return Ok(None);
    }
    let mut out = [js_undef(); 5];
    for (slot, name) in out
        .iter_mut()
        .zip(["message", "filename", "lineno", "colno", "error"])
    {
        *slot = get_prop(vm, event, name)?;
    }
    Ok(Some(out))
}

/// Set `window.event` of the current realm and return the previous value.
pub(crate) fn replace_current_event(vm: &mut Vm, event: JsValue) -> JsValue {
    let previous = get_realm_state::<CurrentEvent>(vm).map_or_else(js_undef, |e| e.0);
    set_realm_state(vm, CurrentEvent(event));
    previous
}

/// Getter of `window.event`: the event that a listener of this window handles now.
pub(crate) fn window_get_event(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(get_realm_state::<CurrentEvent>(vm).map_or_else(js_undef, |e| e.0))
}

/// Setter of `window.event`: script can replace the property with a plain value.
pub(crate) fn window_set_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(window) = unwrap_proxy_handle(vm, this) {
        vm.define_property(
            window,
            "event",
            arg(args, 0),
            ecmar::PropertyAttributes::new(true, true, true),
        )?;
    }
    Ok(js_undef())
}
