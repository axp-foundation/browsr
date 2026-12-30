//! Events that a page creates with `document.createEvent` and fills with `initEvent`.

use ecmar::{EcmaResult, Handle, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{arg_bool, arg_str, js_bool, js_null, js_num, js_str, js_undef};
use crate::js::event_ctors::{
    EventDispatchState, build_event_object, build_event_object_with_proto, event_proto_by_name,
    mark_untrusted,
};

/// Native `document.createEvent(type)` returning a mutable Event object with `initEvent`.
pub(crate) fn document_create_event(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let lower = kind.to_ascii_lowercase();
    let proto_name = match lower.as_str() {
        "uievent" | "uievents" => Some("UIEvent"),
        "customevent" => Some("CustomEvent"),
        "mouseevent" | "mouseevents" => Some("MouseEvent"),
        "keyboardevent" | "keyevents" => Some("KeyboardEvent"),
        _ => None,
    };
    let ev = if let Some(name) = proto_name {
        let proto = event_proto_by_name(vm, name).or_else(|| vm.object_proto());
        build_event_object_with_proto(vm, proto, &kind, false, false, None, js_null())?
    } else {
        build_event_object(vm, &kind, false, false, None, js_null())?
    };
    mark_untrusted(vm, ev)?;
    Ok(JsValue::from_handle(ev))
}

fn event_is_dispatching(vm: &Vm, obj: Handle) -> bool {
    vm.host_data::<EventDispatchState>(obj)
        .is_some_and(|s| s.dispatching.get())
}

pub(super) fn event_init_ui_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    event_init_event(vm, this, args)?;
    let view = args.get(3).copied().unwrap_or_else(js_null);
    let detail = args
        .get(4)
        .copied()
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "view", view, ro);
    let _ = vm.define_property(obj, "detail", js_num(detail), ro);
    Ok(js_undef())
}

pub(super) fn event_init_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    let ev_type = arg_str(vm, args, 0);
    let bubbles = arg_bool(vm, args, 1);
    let cancelable = arg_bool(vm, args, 2);
    if let Some(state) = vm.host_data::<EventDispatchState>(obj) {
        state.cancelable.set(cancelable);
    }
    let type_val = js_str(vm, &ev_type)?;
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "type", type_val, ro);
    let _ = vm.define_property(obj, "bubbles", js_bool(bubbles), ro);
    let _ = vm.define_property(obj, "cancelable", js_bool(cancelable), ro);
    Ok(js_undef())
}

pub(super) fn event_init_custom_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    event_init_event(vm, this, args)?;
    let detail = args.get(3).copied().unwrap_or_else(js_null);
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "detail", detail, ro);
    Ok(js_undef())
}
