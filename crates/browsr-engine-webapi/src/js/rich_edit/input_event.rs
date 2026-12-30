//! The events `beforeinput` and `input`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::dom_ranges::RangeInner;
use crate::js::ecmar_rt::{alloc_array, js_bool, js_null, js_str, set_prop};
use crate::js::element::ElementHandle;
use crate::js::event_ctors::{TARGET_RANGES, build_event_object_with_proto, event_proto_by_name};
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::focus_forms::{new_data_transfer, new_static_range, note_user_edit};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};

/// What an `InputEvent` says about a change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputChange {
    /// The name of the change, such as `insertText`.
    pub input_type: &'static str,
    /// Inserted plain text data, if any.
    pub data: Option<String>,
    /// Text that comes in a `DataTransfer`, because the place has more than plain text.
    pub transfer: Option<String>,
    /// Places that the change replaces.
    pub(crate) ranges: Vec<RangeInner>,
}

impl InputChange {
    /// Construct an empty `InputChange` with the given `inputType`.
    #[must_use]
    pub fn of_type(input_type: &'static str) -> Self {
        Self {
            input_type,
            ..Self::default()
        }
    }
}

/// Fire `beforeinput`, or `input` after the change. Return whether a listener canceled it.
pub(super) fn fire(
    vm: &mut Vm,
    target: &ElementHandle,
    is_before: bool,
    change: &InputChange,
) -> EcmaResult<bool> {
    let mark = save_gc_roots(vm);
    let result = (|| {
        let proto = event_proto_by_name(vm, "InputEvent").or_else(|| vm.object_proto());
        let name = if is_before { "beforeinput" } else { "input" };
        let event =
            build_event_object_with_proto(vm, proto, name, true, is_before, None, js_null())?;
        push_gc_root(vm, JsValue::from_handle(event));
        set_prop(vm, event, "composed", js_bool(true))?;
        set_prop(vm, event, "isComposing", js_bool(false))?;
        let input_type = js_str(vm, change.input_type)?;
        set_prop(vm, event, "inputType", input_type)?;
        let data = match &change.data {
            Some(data) => js_str(vm, data)?,
            None => js_null(),
        };
        set_prop(vm, event, "data", data)?;
        let transfer = match &change.transfer {
            Some(text) => JsValue::from_handle(new_data_transfer(vm, Some(("text/plain", text)))?),
            None => js_null(),
        };
        set_prop(vm, event, "dataTransfer", transfer)?;
        if is_before && !change.ranges.is_empty() {
            let mut ranges = Vec::with_capacity(change.ranges.len());
            for range in &change.ranges {
                let range = JsValue::from_handle(new_static_range(vm, range.clone())?);
                push_gc_root(vm, range);
                ranges.push(range);
            }
            let list = alloc_array(vm, ranges)?;
            set_prop(vm, event, TARGET_RANGES, JsValue::from_handle(list))?;
        }
        let args = [JsValue::from_handle(event)];
        let proceed = dispatch_event_args_on_handle(vm, target.clone(), &args)?;
        Ok(!vm.is_truthy(proceed))
    })();
    restore_gc_roots(vm, mark);
    result
}

/// Fire the event for a change that the user makes in a text field.
///
/// Return whether a listener canceled it.
pub(crate) fn fire_field_input(
    vm: &mut Vm,
    field: &ElementHandle,
    is_before: bool,
    change: &InputChange,
) -> EcmaResult<bool> {
    if !is_before {
        note_user_edit(vm, field, "input");
    }
    fire(vm, field, is_before, change)
}
