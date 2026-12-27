//! `document` event listener methods and `DOMContentLoaded`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{js_bool, js_undef};
use crate::js::element::ElementHandle;
use crate::js::events::{
    add_handle_listener, dispatch_event_args_on_handle, dispatch_event_with_options,
    remove_handle_listener,
};
use crate::js::iframe::{read_doc_id, with_doc_dom};

/// Return the event target of the document `doc_id`.
pub(crate) fn document_handle(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<Option<ElementHandle>> {
    with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.document_slot();
        state.dom.get(slot).map(|node| ElementHandle {
            slot,
            generation: node.generation,
            doc_id,
        })
    })
}

/// Native `document.addEventListener(type, listener, options)`.
pub(crate) fn document_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match document_handle(vm, read_doc_id(vm, this))? {
        Some(handle) => add_handle_listener(vm, handle, args),
        None => Ok(js_undef()),
    }
}

/// Native `document.removeEventListener(type, listener, options)`.
pub(crate) fn document_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match document_handle(vm, read_doc_id(vm, this))? {
        Some(handle) => remove_handle_listener(vm, handle, args),
        None => Ok(js_undef()),
    }
}

/// Native `document.dispatchEvent(eventOrType)`.
pub(crate) fn document_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    match document_handle(vm, read_doc_id(vm, this))? {
        Some(handle) => dispatch_event_args_on_handle(vm, handle, args),
        None => Ok(js_bool(true)),
    }
}

/// Fire `DOMContentLoaded` at the document `doc_id`. The event bubbles to the window.
pub(crate) fn dispatch_dom_content_loaded(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    if let Some(handle) = document_handle(vm, doc_id)? {
        dispatch_event_with_options(handle, "DOMContentLoaded", true, false, vm)?;
    }
    Ok(())
}
