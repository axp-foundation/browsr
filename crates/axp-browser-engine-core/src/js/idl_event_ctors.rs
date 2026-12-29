//! Constructors of event interfaces that only add plain fields to `Event`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_str, define_readonly_prop, js_bool, js_null, js_num, js_str, type_error,
};
use crate::js::idl_core_ctors::{build_core_event, init_prop};

/// Value of a field that the caller leaves out. It also sets the type of the field.
enum Field {
    Text,
    Number,
    Flag,
    Any,
}

fn plain_event(
    vm: &mut Vm,
    args: &[JsValue],
    interface: &str,
    fields: &[(&str, Field)],
) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error(&format!(
            "{interface} requires 1 argument (type)"
        )));
    }
    let event_type = arg_str(vm, args, 0);
    let init = arg(args, 1).as_handle();
    let event = build_core_event(vm, &event_type, init, interface)?;
    for (name, field) in fields {
        let given = init_prop(vm, init, name, JsValue::undefined());
        let value = match field {
            Field::Text if given.is_undefined() => js_str(vm, "")?,
            Field::Text => {
                let text = vm.format_value(given);
                js_str(vm, &text)?
            }
            Field::Number if given.is_undefined() => js_num(0.0),
            Field::Number => {
                let number = vm.to_number(given);
                if !number.is_finite() {
                    return Err(type_error(&format!("{interface} {name} must be finite")));
                }
                js_num(number)
            }
            Field::Flag => js_bool(vm.is_truthy(given)),
            Field::Any if given.is_undefined() => js_null(),
            Field::Any => given,
        };
        define_readonly_prop(vm, event, name, value)?;
    }
    Ok(JsValue::from_handle(event))
}

/// Construct a `TransitionEvent`.
pub(super) fn transition_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let fields = [
        ("propertyName", Field::Text),
        ("elapsedTime", Field::Number),
        ("pseudoElement", Field::Text),
    ];
    plain_event(vm, args, "TransitionEvent", &fields)
}

/// Construct an `AnimationPlaybackEvent`.
pub(super) fn animation_playback_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let fields = [("currentTime", Field::Any), ("timelineTime", Field::Any)];
    plain_event(vm, args, "AnimationPlaybackEvent", &fields)
}

/// Construct a `ProgressEvent`.
pub(super) fn progress_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let fields = [
        ("lengthComputable", Field::Flag),
        ("loaded", Field::Number),
        ("total", Field::Number),
    ];
    plain_event(vm, args, "ProgressEvent", &fields)
}

/// Construct a `CloseEvent`.
pub(super) fn close_event_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let fields = [
        ("wasClean", Field::Flag),
        ("code", Field::Number),
        ("reason", Field::Text),
    ];
    plain_event(vm, args, "CloseEvent", &fields)
}
