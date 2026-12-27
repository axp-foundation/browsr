//! Constraint validation of form controls.

use ecmar::{EcmaResult, JsValue, Vm};

use super::forms::{FormControlState, key_of};
use crate::dom::{NodeSlot, SlabDom};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_readonly_prop, get_vm_data, get_vm_data_mut, js_bool, js_str,
    js_undef,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::events::dispatch_event_with_options;
use crate::js::iframe::with_doc_dom;

#[derive(Default)]
struct ValidityFlags {
    value_missing: bool,
    type_mismatch: bool,
    pattern_mismatch: bool,
    too_long: bool,
    too_short: bool,
    range_underflow: bool,
    range_overflow: bool,
    custom_error: bool,
}

impl ValidityFlags {
    fn is_valid(&self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.too_long
            || self.too_short
            || self.range_underflow
            || self.range_overflow
            || self.custom_error)
    }

    fn default_message(&self, custom: &str) -> String {
        if self.custom_error {
            return custom.to_owned();
        }
        if self.value_missing {
            return "Please fill out this field.".to_owned();
        }
        if self.type_mismatch {
            return "Please enter a valid value.".to_owned();
        }
        if self.pattern_mismatch {
            return "Please match the requested format.".to_owned();
        }
        if self.too_long {
            return "Value exceeds maximum length.".to_owned();
        }
        if self.too_short {
            return "Value is shorter than minimum length.".to_owned();
        }
        if self.range_underflow {
            return "Value is below the minimum.".to_owned();
        }
        if self.range_overflow {
            return "Value exceeds the maximum.".to_owned();
        }
        String::new()
    }
}

fn check_pattern_matches(vm: &mut Vm, pattern: &str, value: &str) -> bool {
    let Some(ctor) = vm.get_global("RegExp") else {
        return true;
    };
    let wrapped = format!("^(?:{pattern})$");
    let Ok(pat_val) = js_str(vm, &wrapped) else {
        return true;
    };
    let Ok(re) = vm.call_value(ctor, js_undef(), &[pat_val]) else {
        return true;
    };
    let Ok(test_fn) = vm.get_property(re, "test") else {
        return true;
    };
    let Ok(val_js) = js_str(vm, value) else {
        return true;
    };
    vm.call_value(test_fn, re, &[val_js])
        .map_or(true, |r| vm.is_truthy(r))
}

/// Constraint attributes and live value of one control.
struct ControlState {
    value: String,
    input_type: String,
    missing: bool,
    pattern: Option<String>,
    max_len: Option<usize>,
    min_len: Option<usize>,
    min_num: Option<f64>,
    max_num: Option<f64>,
}

/// Return whether the browser checks the constraints of `node`.
fn is_validated(dom: &SlabDom, node: &NodeSlot) -> bool {
    let Some(tag) = node.tag() else {
        return false;
    };
    if crate::js::activation::is_disabled(dom, node.slot_index) {
        return false;
    }
    if tag.eq_ignore_ascii_case("select") {
        return true;
    }
    if node.attr("readonly").is_some() {
        return false;
    }
    tag.eq_ignore_ascii_case("textarea")
        || (tag.eq_ignore_ascii_case("input")
            && !node.attr("type").is_some_and(|t| {
                ["hidden", "button", "reset", "submit", "image"]
                    .iter()
                    .any(|barred| t.eq_ignore_ascii_case(barred))
            }))
}

fn read_control(dom: &SlabDom, handle: &ElementHandle) -> Option<ControlState> {
    let node = dom.get_checked(handle.slot, handle.generation)?;
    if !is_validated(dom, node) {
        return None;
    }
    let value = crate::js::focus_forms::node_value_string(dom, handle);
    let input_type = node.attr("type").unwrap_or("text").to_ascii_lowercase();
    let is_input = node.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"));
    let missing = match input_type.as_str() {
        "checkbox" if is_input => node.attr("required").is_some() && !node.is_checked(),
        "radio" if is_input => {
            let group = super::radio_group(dom, handle.slot);
            let members = || group.iter().filter_map(|&slot| dom.get(slot));
            members().any(|n| n.attr("required").is_some()) && !members().any(NodeSlot::is_checked)
        }
        _ => node.attr("required").is_some() && value.is_empty(),
    };
    let len = |name: &str| node.attr(name).and_then(|s| s.trim().parse::<usize>().ok());
    let num = |name: &str| node.attr(name).and_then(|s| s.trim().parse::<f64>().ok());
    Some(ControlState {
        value,
        missing,
        pattern: node.attr("pattern").map(str::to_owned),
        max_len: len("maxlength"),
        min_len: len("minlength"),
        min_num: num("min"),
        max_num: num("max"),
        input_type,
    })
}

fn compute_validity(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<(ValidityFlags, String)> {
    let custom = get_vm_data::<FormControlState>(vm)
        .and_then(|s| s.custom_validity.get(&key_of(handle)).cloned())
        .unwrap_or_default();
    let control = with_doc_dom(vm, handle.doc_id, |state| read_control(&state.dom, handle))?;
    let mut flags = ValidityFlags {
        custom_error: !custom.is_empty(),
        ..ValidityFlags::default()
    };
    let Some(ControlState {
        value: val,
        input_type,
        missing,
        pattern,
        max_len,
        min_len,
        min_num,
        max_num,
    }) = control
    else {
        return Ok((ValidityFlags::default(), String::new()));
    };
    flags.value_missing = missing;
    if !val.is_empty() {
        flags.type_mismatch = match input_type.as_str() {
            "email" => !val
                .split_once('@')
                .is_some_and(|(u, d)| !u.is_empty() && d.contains('.') && !d.starts_with('.')),
            "url" => !val.contains("://"),
            _ => false,
        };
        if let Some(pat) = pattern {
            flags.pattern_mismatch = !check_pattern_matches(vm, &pat, &val);
        }
        let len = val.chars().count();
        if let Some(max) = max_len
            && len > max
        {
            flags.too_long = true;
        }
        if let Some(min) = min_len
            && len < min
        {
            flags.too_short = true;
        }
        if matches!(input_type.as_str(), "number" | "range")
            && let Ok(num) = val.trim().parse::<f64>()
        {
            if let Some(min) = min_num
                && num < min
            {
                flags.range_underflow = true;
            }
            if let Some(max) = max_num
                && num > max
            {
                flags.range_overflow = true;
            }
        }
    }
    Ok((flags, custom))
}

pub(super) fn element_set_custom_validity(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let msg = arg_str(vm, args, 0);
    if let Some(st) = get_vm_data_mut::<FormControlState>(vm) {
        if msg.is_empty() {
            st.custom_validity.remove(&key_of(&handle));
        } else {
            st.custom_validity.insert(key_of(&handle), msg);
        }
    }
    Ok(js_undef())
}

pub(super) fn element_get_will_validate(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let will = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| is_validated(&state.dom, node))
    })?;
    Ok(js_bool(will))
}

pub(super) fn element_get_validity(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (f, _) = compute_validity(vm, &handle)?;
    let obj = alloc_object(vm)?;
    for (k, v) in [
        ("valueMissing", f.value_missing),
        ("typeMismatch", f.type_mismatch),
        ("patternMismatch", f.pattern_mismatch),
        ("tooLong", f.too_long),
        ("tooShort", f.too_short),
        ("rangeUnderflow", f.range_underflow),
        ("rangeOverflow", f.range_overflow),
        ("customError", f.custom_error),
        ("valid", f.is_valid()),
    ] {
        define_readonly_prop(vm, obj, k, js_bool(v))?;
    }
    Ok(JsValue::from_handle(obj))
}

pub(super) fn element_get_validation_message(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (f, custom) = compute_validity(vm, &handle)?;
    let msg = f.default_message(&custom);
    js_str(vm, &msg)
}

pub(super) fn element_check_validity(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_form = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("form"))
    })?;
    if is_form {
        return Ok(js_bool(form_is_valid(vm, &handle)?));
    }
    let (f, _) = compute_validity(vm, &handle)?;
    let valid = f.is_valid();
    if !valid {
        let _ = dispatch_event_with_options(handle, "invalid", false, true, vm)?;
    }
    Ok(js_bool(valid))
}

pub(super) fn element_report_validity(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    element_check_validity(vm, this, args)
}

/// Check every control of `form`. Fire `invalid` on each control that breaks a constraint.
pub(crate) fn form_is_valid(vm: &mut Vm, form: &ElementHandle) -> EcmaResult<bool> {
    let controls = with_doc_dom(vm, form.doc_id, |state| {
        super::collect_listed_form_controls(&state.dom, form.slot, form.doc_id)
    })?;
    let mut all_valid = true;
    for (control, _, _) in controls {
        let (flags, _) = compute_validity(vm, &control)?;
        if !flags.is_valid() {
            all_valid = false;
            let _ = dispatch_event_with_options(control, "invalid", false, true, vm)?;
        }
    }
    Ok(all_valid)
}
