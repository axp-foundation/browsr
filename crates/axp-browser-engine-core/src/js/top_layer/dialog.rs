//! Members of `HTMLDialogElement.prototype`.

use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};

use super::autofocus::{focus_dialog, remember_focus, return_focus};
use super::events::{fire_before_toggle, fire_cancel, queue_close, queue_toggle};
use super::popover::hide_popovers_around;
use crate::dom::SlabDom;
use crate::dom_top_layer::LayerKind;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg_bool, arg_str, define_stateless_accessor, define_stateless_method, get_prop, js_bool,
    js_str, js_undef, set_prop, string_of, throw_dom_exception,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;

const RETURN_VALUE: &str = "__axp_return_value";

/// Install `open`, `returnValue`, `closedBy`, and the methods that open and close a dialog.
pub(crate) fn install_dialog_proto(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(vm, proto, "open", Some(get_open), Some(set_open))?;
    define_stateless_accessor(
        vm,
        proto,
        "returnValue",
        Some(get_return_value),
        Some(set_return_value),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "closedBy",
        Some(get_closed_by),
        Some(set_closed_by),
    )?;
    define_stateless_method(vm, proto, "show", dialog_show)?;
    define_stateless_method(vm, proto, "showModal", dialog_show_modal)?;
    define_stateless_method(vm, proto, "close", dialog_close)?;
    define_stateless_method(vm, proto, "requestClose", dialog_request_close)
}

/// What the user can do to close a dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClosedBy {
    /// The Escape key and a click elsewhere.
    Any,
    /// The Escape key.
    CloseRequest,
    /// Nothing.
    None,
}

impl ClosedBy {
    /// Return what closes the dialog in `slot`.
    pub(super) fn of(dom: &SlabDom, slot: u32) -> Self {
        let value = dom.get(slot).and_then(|node| node.attr("closedby"));
        match value.map(str::to_ascii_lowercase).as_deref() {
            Some("any") => Self::Any,
            Some("closerequest") => Self::CloseRequest,
            Some("none") => Self::None,
            _ if dom.layer_kind(slot) == Some(LayerKind::Modal) => Self::CloseRequest,
            _ => Self::None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::CloseRequest => "closerequest",
            Self::None => "none",
        }
    }
}

fn get_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    is_open(vm, &handle).map(js_bool)
}

pub(super) fn is_open(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<bool> {
    with_doc_dom(vm, handle.doc_id, |st| {
        st.dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| node.attr("open").is_some())
    })
}

fn set_open(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let opens = arg_bool(vm, args, 0);
    if is_open(vm, &handle)? != opens {
        write_open(vm, &handle, opens)?;
    }
    Ok(js_undef())
}

fn write_open(vm: &mut Vm, handle: &ElementHandle, opens: bool) -> EcmaResult<()> {
    with_doc_dom(vm, handle.doc_id, |st| {
        if let Some(node) = st.dom.get_mut(handle.slot) {
            if opens {
                node.set_attr("open", String::new());
            } else {
                node.remove_attr("open");
            }
            st.dom_mutated = true;
        }
    })
}

fn get_closed_by(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let closed_by = with_doc_dom(vm, handle.doc_id, |st| ClosedBy::of(&st.dom, handle.slot))?;
    js_str(vm, closed_by.name())
}

fn set_closed_by(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    with_doc_dom(vm, handle.doc_id, |st| {
        if let Some(node) = st.dom.get_mut(handle.slot) {
            node.set_attr("closedby", value);
            st.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn get_return_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(object) = this.as_handle() else {
        return js_str(vm, "");
    };
    let value = get_prop(vm, object, RETURN_VALUE)?;
    if value.is_undefined() {
        return js_str(vm, "");
    }
    let text = string_of(vm, value);
    js_str(vm, &text)
}

fn set_return_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = arg_str(vm, args, 0);
    store_return_value(vm, this, &value)?;
    Ok(js_undef())
}

fn store_return_value(vm: &mut Vm, dialog: JsValue, value: &str) -> EcmaResult<()> {
    let Some(object) = dialog.as_handle() else {
        return Ok(());
    };
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(value, max_bytes, "dialog returnValue")?;
    let value = js_str(vm, value)?;
    set_prop(vm, object, RETURN_VALUE, value)
}

fn dialog_show(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    show(vm, &handle, LayerKind::Dialog)?;
    Ok(js_undef())
}

fn dialog_show_modal(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    show(vm, &handle, LayerKind::Modal)?;
    Ok(js_undef())
}

/// Open the dialog as `kind`.
pub(super) fn show(vm: &mut Vm, dialog: &ElementHandle, kind: LayerKind) -> EcmaResult<()> {
    if !can_show(vm, dialog, kind)? || !fire_before_toggle(vm, dialog, true)? {
        return Ok(());
    }
    // A listener can open or remove the dialog.
    if !can_show(vm, dialog, kind)? {
        return Ok(());
    }
    remember_focus(vm, dialog);
    with_doc_dom(vm, dialog.doc_id, |st| {
        if let Some(node) = st.dom.get_mut(dialog.slot) {
            node.set_attr("open", String::new());
        }
        st.dom.open_layer(dialog.slot, kind);
        st.dom_mutated = true;
    })?;
    queue_toggle(vm, dialog, true)?;
    hide_popovers_around(vm, dialog)?;
    focus_dialog(vm, dialog)
}

/// Return whether the dialog is closed and can open. An error is a call that makes no sense.
fn can_show(vm: &mut Vm, dialog: &ElementHandle, kind: LayerKind) -> EcmaResult<bool> {
    let (is_open, open_kind, is_connected, is_popover) = with_doc_dom(vm, dialog.doc_id, |st| {
        let node = st.dom.get_checked(dialog.slot, dialog.generation);
        (
            node.is_some_and(|node| node.attr("open").is_some()),
            st.dom.layer_kind(dialog.slot),
            st.dom.is_connected(dialog.slot),
            node.is_some_and(|node| node.popover_open),
        )
    })?;
    let is_modal = open_kind == Some(LayerKind::Modal);
    if is_open && is_modal == (kind == LayerKind::Modal) {
        return Ok(false);
    }
    let error = if is_open && is_modal {
        "The dialog is already open as modal, and therefore cannot be opened as non-modal."
    } else if is_open {
        "The dialog is already open as non-modal, and therefore cannot be opened as modal."
    } else if kind == LayerKind::Modal && !is_connected {
        "The element is not in a Document."
    } else if kind == LayerKind::Modal && is_popover {
        "The dialog is already open as a Popover, and therefore cannot be opened as modal."
    } else {
        return Ok(true);
    };
    Err(invalid_state(vm, error))
}

pub(super) fn invalid_state(vm: &mut Vm, message: &str) -> EcmaError {
    throw_dom_exception(vm, "InvalidStateError", message)
}

fn dialog_close(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = given_value(vm, args);
    close(vm, &handle, value.as_deref())?;
    Ok(js_undef())
}

fn dialog_request_close(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = given_value(vm, args);
    request_close(vm, &handle, value.as_deref(), true)?;
    Ok(js_undef())
}

fn given_value(vm: &mut Vm, args: &[JsValue]) -> Option<String> {
    let value = args
        .first()
        .copied()
        .filter(|value| !value.is_undefined())?;
    Some(string_of(vm, value))
}

/// Close the dialog when no `cancel` listener stops it.
pub(super) fn request_close(
    vm: &mut Vm,
    dialog: &ElementHandle,
    value: Option<&str>,
    cancelable: bool,
) -> EcmaResult<()> {
    if is_open(vm, dialog)? && fire_cancel(vm, dialog, cancelable)? {
        close(vm, dialog, value)?;
    }
    Ok(())
}

/// Close the dialog with `value` and give the focus back.
pub(super) fn close(vm: &mut Vm, dialog: &ElementHandle, value: Option<&str>) -> EcmaResult<()> {
    if !is_open(vm, dialog)? {
        return Ok(());
    }
    fire_before_toggle(vm, dialog, false)?;
    // A listener can close the dialog first.
    if !is_open(vm, dialog)? {
        return Ok(());
    }
    queue_toggle(vm, dialog, false)?;
    write_open(vm, dialog, false)?;
    let kind = with_doc_dom(vm, dialog.doc_id, |st| st.dom.close_layer(dialog.slot))?;
    if let Some(value) = value {
        let object = JsValue::from_handle(make_element_object(dialog.clone(), vm)?);
        store_return_value(vm, object, value)?;
    }
    return_focus(vm, dialog, kind == Some(LayerKind::Modal))?;
    queue_close(vm, dialog)
}
