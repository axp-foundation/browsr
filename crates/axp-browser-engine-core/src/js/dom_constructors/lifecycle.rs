//! `document` event listener methods and the document lifecycle events.

use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom_readiness::DocumentReadiness;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::DomBridgeState;
use crate::js::ecmar_rt::{js_bool, js_str, js_undef};
use crate::js::element::ElementHandle;
use crate::js::events::{
    add_handle_listener, dispatch_event_args_on_handle, dispatch_event_with_options,
    remove_handle_listener,
};
use crate::js::iframe::{read_doc_dom, read_doc_id, with_doc_dom};
use crate::js::runtime::drain_all_microtasks_watched;
use crate::js::web_apis::{dispatch_document_load_event, fire_load_unless_delayed};

/// Return the event target of the document `doc_id`.
pub(crate) fn document_handle(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<Option<ElementHandle>> {
    read_doc_dom(vm, doc_id, |state| {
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

/// Return the loading progress of the document `doc_id`.
pub(crate) fn document_readiness(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<DocumentReadiness> {
    read_doc_dom(vm, doc_id, |state| state.dom.readiness)
}

/// Mark the document `doc_id` as loading without firing an event.
pub(crate) fn begin_document_load(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    read_doc_dom(vm, doc_id, |state| {
        state.dom.readiness = DocumentReadiness::Loading;
    })
}

/// Advance the document `doc_id` to `next` and fire `readystatechange` when `readyState` changes.
///
/// A document that already got that far stays as it is.
pub(crate) fn advance_readiness(
    vm: &mut Vm,
    doc_id: Option<u32>,
    next: DocumentReadiness,
) -> EcmaResult<()> {
    let prev = with_doc_dom(vm, doc_id, |state| {
        let prev = state.dom.readiness;
        state.dom.readiness = prev.max(next);
        prev
    })?;
    if prev < next
        && prev.as_str() != next.as_str()
        && let Some(handle) = document_handle(vm, doc_id)?
    {
        dispatch_event_with_options(handle, "readystatechange", false, false, vm)?;
    }
    Ok(())
}

/// Fire `DOMContentLoaded` at the document `doc_id`. The event bubbles to the window.
pub(crate) fn dispatch_dom_content_loaded(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    advance_readiness(vm, doc_id, DocumentReadiness::Interactive)?;
    if let Some(handle) = document_handle(vm, doc_id)? {
        dispatch_event_with_options(handle, "DOMContentLoaded", true, false, vm)?;
    }
    advance_readiness(vm, doc_id, DocumentReadiness::ContentLoaded)
}

/// Fire the event `name` at the document `doc_id`. It bubbles to the window.
pub(crate) fn fire_at_document(vm: &mut Vm, doc_id: Option<u32>, name: &str) -> EcmaResult<()> {
    if let Some(handle) = document_handle(vm, doc_id)? {
        dispatch_event_with_options(handle, name, true, false, vm)?;
    }
    Ok(())
}

/// Return whether a part of the main document can still load.
///
/// The engine knows the images and style sheets that wait. It fires `load` when there are none.
pub(crate) fn main_document_still_loads(vm: &Vm) -> EcmaResult<bool> {
    read_doc_dom(vm, None, |state| {
        let iframes = state.dom.load_delaying_iframes();
        state.dom.has_load_delaying_resources()
            || iframes.into_iter().any(|(slot, generation)| {
                !state
                    .child_frames
                    .get(&slot)
                    .is_some_and(|c| c.loaded && c.generation == generation)
            })
    })
}

/// Fire the lifecycle events that the main document has not fired yet.
pub(crate) fn fire_pending_lifecycle(
    shared: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    watchdog: &WatchdogTimer,
    frames_settled: bool,
) -> Result<(), CoreEngineError> {
    let script_error = |e: ecmar::EcmaError| CoreEngineError::Script(e.to_string());
    if document_readiness(vm, None).map_err(script_error)? < DocumentReadiness::ContentLoaded {
        dispatch_dom_content_loaded(vm, None).map_err(script_error)?;
        drain_all_microtasks_watched(shared, vm, Some(watchdog))?;
    }
    if document_readiness(vm, None).map_err(script_error)? == DocumentReadiness::Complete {
        return Ok(());
    }
    if frames_settled {
        dispatch_document_load_event(vm).map_err(script_error)
    } else {
        fire_load_unless_delayed(vm).map_err(script_error)
    }
}

/// Native getter for `document.readyState`.
pub(crate) fn document_get_ready_state(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let keyword = document_readiness(vm, doc_id)?.as_str();
    js_str(vm, keyword)
}
