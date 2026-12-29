//! W3C 3-phase DOM event propagation (capture -> target -> bubble).

use std::borrow::Cow;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, ShadowMode};
use crate::js::activation::{LinkPlace, click_with_event, follow_link_in_tab, link_place};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_bridge_doc_create::resolve_document_object;
use crate::js::ecmar_rt::{define_readonly_prop, get_prop, get_vm_data, js_bool, js_null, js_str};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, EventPathEntry, build_dispatched_event_object, clear_event_composed_path,
    event_flags, finalize_in_place_event, has_event_state, prepare_in_place_event,
    set_event_composed_path, set_event_cursor, set_event_dispatching,
    set_event_in_passive_listener, sync_source_event,
};
use crate::js::events_plain::plain_dispatch_event;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{get_or_create_child_document, read_doc_dom, with_doc_dom};
use crate::js::inline_handlers::element_handler;
use crate::js::uncaught::call_reported;
use crate::js::window_events::{
    is_window_handle, onerror_args, replace_current_event, window_dispatch_event, window_handle,
    window_on_handler, window_target,
};
use crate::js::window_proxy::window_proxy_for_doc;

use super::events::{
    EVENT_PHASE_AT_TARGET, ListenerStore, enter_dispatch, exit_dispatch, handle_key,
    invoke_event_listener, is_callable, parse_dispatch_event_args, remove_listener_by_id,
};

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
const EVENT_PHASE_BUBBLING: u8 = 3;

fn collect_ancestors_root_to_parent(
    handle: ElementHandle,
    bubbles: bool,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<Vec<ElementHandle>> {
    if get_vm_data::<ListenerStore>(vm).is_none_or(|store| !bubbles && store.capture_count == 0) {
        return Ok(Vec::new());
    }
    let next_parent = |parent: u32, shadow_host: Option<u32>| {
        if parent != NO_NODE {
            parent
        } else if composed {
            shadow_host.unwrap_or(NO_NODE)
        } else {
            NO_NODE
        }
    };
    read_doc_dom(vm, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| next_parent(node.parent, node.shadow_host));
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            ancestors.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id: handle.doc_id,
            });
            cur = next_parent(node.parent, node.shadow_host);
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

/// Copy of a listener. A handler can remove the original.
#[derive(Clone, Copy)]
struct Listener {
    id: u64,
    once: bool,
    passive: bool,
    is_after_handler: bool,
    callback: JsValue,
}

enum ListenerSnapshot {
    Empty,
    One(Listener),
    Many(Vec<Listener>),
}

impl ListenerSnapshot {
    fn as_slice(&self) -> &[Listener] {
        match self {
            Self::Empty => &[],
            Self::One(entry) => std::slice::from_ref(entry),
            Self::Many(list) => list,
        }
    }
}

pub(super) fn event_on_prop(event_type: &str) -> Cow<'static, str> {
    match event_type {
        "click" => Cow::Borrowed("onclick"),
        "input" => Cow::Borrowed("oninput"),
        "change" => Cow::Borrowed("onchange"),
        "keydown" => Cow::Borrowed("onkeydown"),
        "keyup" => Cow::Borrowed("onkeyup"),
        "keypress" => Cow::Borrowed("onkeypress"),
        "mousedown" => Cow::Borrowed("onmousedown"),
        "mouseup" => Cow::Borrowed("onmouseup"),
        "mousemove" => Cow::Borrowed("onmousemove"),
        "focus" => Cow::Borrowed("onfocus"),
        "blur" => Cow::Borrowed("onblur"),
        "submit" => Cow::Borrowed("onsubmit"),
        "dblclick" => Cow::Borrowed("ondblclick"),
        "load" => Cow::Borrowed("onload"),
        "error" => Cow::Borrowed("onerror"),
        _ => Cow::Owned(format!("on{event_type}")),
    }
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    vm: &Vm,
) -> ListenerSnapshot {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return ListenerSnapshot::Empty;
    };
    let Some(list) = store.by_handle.get(&handle_key(handle)) else {
        return ListenerSnapshot::Empty;
    };
    let mut out = ListenerSnapshot::Empty;
    for entry in list {
        if entry.event_type != event_type || capture_filter.is_some_and(|c| entry.capture != c) {
            continue;
        }
        let item = Listener {
            id: entry.id,
            once: entry.once,
            passive: entry.passive,
            is_after_handler: entry.is_after_handler,
            callback: entry.callback,
        };
        out = match out {
            ListenerSnapshot::Empty => ListenerSnapshot::One(item),
            ListenerSnapshot::One(first) => ListenerSnapshot::Many(vec![first, item]),
            ListenerSnapshot::Many(mut vec) => {
                vec.push(item);
                ListenerSnapshot::Many(vec)
            }
        };
    }
    out
}

fn invoke_snapshot_entry(
    entry: Listener,
    doc_id: Option<u32>,
    current_target: JsValue,
    event_obj: Handle,
    event_val: JsValue,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let (_, stop_immediate, _) = event_flags(vm, event_obj);
    if stop_immediate {
        return Ok(false);
    }
    if entry.once {
        remove_listener_by_id(entry.id, vm);
    }
    let prev_passive = if entry.passive {
        set_event_in_passive_listener(vm, event_obj, true)
    } else {
        false
    };
    let res = invoke_event_listener(vm, doc_id, entry.callback, current_target, event_val);
    if entry.passive {
        let _ = set_event_in_passive_listener(vm, event_obj, prev_passive);
    }
    res?;
    Ok(true)
}

/// Call an `on<event>` handler. A `false` result cancels the event.
fn invoke_handler(
    vm: &mut Vm,
    doc_id: Option<u32>,
    handler: JsValue,
    current_target: JsValue,
    event_obj: Handle,
    error_args: Option<[JsValue; 5]>,
) -> EcmaResult<()> {
    let event_val = JsValue::from_handle(event_obj);
    let called = match error_args {
        Some(args) => call_reported(vm, doc_id, handler, current_target, &args)?,
        None => call_reported(vm, doc_id, handler, current_target, &[event_val])?,
    };
    let Some(ret) = called else {
        return Ok(());
    };
    // `window.onerror` cancels with `true`, every other handler with `false`.
    if ret.as_bool() == Some(error_args.is_some())
        && let Ok(pd) = get_prop(vm, event_obj, "preventDefault")
        && is_callable(pd)
    {
        let _ = vm.call_value(pd, event_val, &[]);
    }
    Ok(())
}

/// Return the `on<event>` handler of `handle`, and whether an attribute set it.
///
/// An attribute registers while the page parses, so its handler runs before the listeners.
pub(super) fn current_handler(
    vm: &mut Vm,
    handle: &ElementHandle,
    on_prop: &str,
) -> (Option<JsValue>, bool) {
    if is_window_handle(handle) {
        return window_on_handler(vm, handle.doc_id, on_prop);
    }
    if !is_document_handle(vm, handle) {
        return element_handler(vm, handle, on_prop);
    }
    let handler = resolve_document_object(vm, handle.doc_id)
        .and_then(|document| vm.get_property(document, on_prop))
        .ok()
        .filter(|value| is_callable(*value));
    (handler, false)
}

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    on_prop: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, vm);
    let (mut inline_handler, handler_first) = if capture_filter == Some(true) {
        (None, false)
    } else {
        current_handler(vm, node_handle, on_prop)
    };
    if inline_handler.is_some()
        && matches!(event_type, "load" | "error")
        && with_doc_dom(vm, node_handle.doc_id, |state| {
            state
                .dom
                .get_checked(node_handle.slot, node_handle.generation)
                .is_some_and(|node| node.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        })
        .unwrap_or(false)
    {
        inline_handler = None;
    }
    if listeners.as_slice().is_empty() && inline_handler.is_none() {
        return invoke_prefixed_listeners(
            node_handle,
            event_type,
            phase,
            capture_filter,
            event_obj,
            vm,
        );
    }
    let mark = save_gc_roots(vm);
    let event_val = JsValue::from_handle(event_obj);
    push_gc_root(vm, event_val);
    for entry in listeners.as_slice() {
        push_gc_root(vm, entry.callback);
    }
    if let Some(handler) = inline_handler {
        push_gc_root(vm, handler);
    }
    let previous_event = replace_current_event(vm, event_val);
    push_gc_root(vm, previous_event);
    let doc_id = node_handle.doc_id;
    let res = (|| -> EcmaResult<()> {
        let current_target = event_target_object(vm, node_handle)?;
        push_gc_root(vm, current_target);
        set_event_cursor(vm, event_obj, phase, current_target);
        let error_args = if is_window_handle(node_handle) {
            onerror_args(vm, event_type, event_obj)?
        } else {
            None
        };
        for &entry in listeners.as_slice() {
            if (handler_first || entry.is_after_handler)
                && !event_flags(vm, event_obj).1
                && let Some(handler) = inline_handler.take()
            {
                invoke_handler(vm, doc_id, handler, current_target, event_obj, error_args)?;
            }
            if !invoke_snapshot_entry(entry, doc_id, current_target, event_obj, event_val, vm)? {
                break;
            }
        }
        if let Some(handler) = inline_handler {
            let (_, stop_immediate, _) = event_flags(vm, event_obj);
            if !stop_immediate {
                invoke_handler(vm, doc_id, handler, current_target, event_obj, error_args)?;
            }
        }
        Ok(())
    })();
    replace_current_event(vm, previous_event);
    restore_gc_roots(vm, mark);
    res
}

/// Return the `webkit` name of an event type and of its handler property.
fn prefixed_event_type(event_type: &str) -> Option<(&'static str, &'static str)> {
    Some(match event_type {
        "animationstart" => ("webkitAnimationStart", "onwebkitanimationstart"),
        "animationiteration" => ("webkitAnimationIteration", "onwebkitanimationiteration"),
        "animationend" => ("webkitAnimationEnd", "onwebkitanimationend"),
        "transitionend" => ("webkitTransitionEnd", "onwebkittransitionend"),
        _ => return None,
    })
}

/// Call the listeners for the `webkit` name of a browser event.
///
/// Only a node without a listener for the standard name gets here.
fn invoke_prefixed_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let Some((prefixed, on_prop)) = prefixed_event_type(event_type) else {
        return Ok(());
    };
    let is_trusted = get_prop(vm, event_obj, "isTrusted")?;
    if is_trusted.as_bool() != Some(true) {
        return Ok(());
    }
    let name = js_str(vm, prefixed)?;
    define_readonly_prop(vm, event_obj, "type", name)?;
    let called = invoke_node_listeners(
        node_handle,
        prefixed,
        on_prop,
        phase,
        capture_filter,
        event_obj,
        vm,
    );
    let name = js_str(vm, event_type)?;
    define_readonly_prop(vm, event_obj, "type", name)?;
    called
}

/// Return whether `handle` is the document node of a document that still exists.
fn is_document_handle(vm: &Vm, handle: &ElementHandle) -> bool {
    with_bridge(vm, |state| {
        handle
            .doc_id
            .is_none_or(|id| state.child_frames.contains_key(&id))
    })
    .unwrap_or(false)
        && read_doc_dom(vm, handle.doc_id, |state| {
            state.dom.document_slot() == handle.slot
        })
        .unwrap_or(false)
}

/// Return the object that listeners of `handle` see as their target.
fn event_target_object(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<JsValue> {
    if is_window_handle(handle) {
        window_proxy_for_doc(vm, handle.doc_id)
    } else if is_document_handle(vm, handle) {
        resolve_document_object(vm, handle.doc_id)
    } else {
        make_element_object(handle.clone(), vm).map(JsValue::from_handle)
    }
}

/// Return the window that follows the document in the event path of `handle`.
///
/// A `load` event of a node stops at the document, as the window has a `load` event of its own.
fn window_ancestor(
    vm: &Vm,
    ancestors: &[ElementHandle],
    handle: &ElementHandle,
    event_type: &str,
) -> EcmaResult<Option<ElementHandle>> {
    let top = ancestors.first().unwrap_or(handle);
    if event_type == "load" || is_window_handle(top) {
        return Ok(None);
    }
    let reaches_document = read_doc_dom(vm, top.doc_id, |state| {
        state.dom.document_slot() == top.slot
    })?;
    Ok(if reaches_document {
        window_handle(vm, top.doc_id)
    } else {
        None
    })
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation and optional `event.key`.
///
/// Returns `Ok(true)` if any listener called `preventDefault()` on a cancelable event.
pub(crate) fn dispatch_event_with_key(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, true, key, None, vm);
    exit_dispatch(vm);
    result
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation (capture -> target -> bubble).
pub(crate) fn dispatch_event_with_options(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    let default_prevented =
        dispatch_event_with_key(handle, event_type, bubbles, cancelable, None, vm)?;
    Ok(js_bool(!default_prevented))
}

enum RawPathNode {
    Element(ElementHandle),
    Document,
}

fn collect_composed_path_nodes(
    handle: &ElementHandle,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<(Vec<(RawPathNode, usize)>, bool)> {
    read_doc_dom(vm, handle.doc_id, |state| {
        let Some(start) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (Vec::new(), false);
        };
        let doc_slot = state.dom.document_slot();
        let mut chain: Vec<(RawPathNode, bool)> = Vec::new();
        let mut cur = start.slot_index;
        let mut reached_doc = false;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if node.slot_index == doc_slot || matches!(node.kind, NodeKind::Document) {
                chain.push((RawPathNode::Document, false));
                reached_doc = true;
                break;
            }
            let is_closed_root = matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed));
            chain.push((
                RawPathNode::Element(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                }),
                is_closed_root,
            ));
            cur = if node.parent != NO_NODE {
                node.parent
            } else if composed {
                node.shadow_host.unwrap_or(NO_NODE)
            } else {
                NO_NODE
            };
            hops = hops.saturating_add(1);
        }
        chain.reverse();
        let mut closed_depth = 0usize;
        let mut out = Vec::with_capacity(chain.len());
        for (raw, is_closed_root) in chain {
            if is_closed_root {
                closed_depth = closed_depth.saturating_add(1);
            }
            out.push((raw, closed_depth));
        }
        out.reverse();
        (out, reached_doc)
    })
}

fn resolve_doc_and_window(
    vm: &mut Vm,
    doc_id: Option<u32>,
) -> EcmaResult<(Option<JsValue>, Option<JsValue>)> {
    let Some(id) = doc_id else {
        return Ok((
            Some(crate::js::child_realm::main_document(vm)),
            Some(crate::js::window_proxy::root_window_proxy(vm)),
        ));
    };
    let frame_gen =
        with_bridge(vm, |s| s.child_frames.get(&id).map(|c| c.generation))?.unwrap_or(0);
    let doc = JsValue::from_handle(get_or_create_child_document(vm, id, frame_gen)?);
    if crate::js::child_realm::is_windowless_doc(vm, id) {
        return Ok((Some(doc), None));
    }
    let window = crate::js::window_proxy::window_proxy_for_doc(vm, Some(id))?;
    Ok((Some(doc), Some(window)))
}

fn build_composed_path(
    handle: &ElementHandle,
    composed: bool,
    vm: &mut Vm,
) -> EcmaResult<Vec<EventPathEntry>> {
    if is_window_handle(handle) {
        return Ok(vec![EventPathEntry {
            target: event_target_object(vm, handle)?,
            closed_depth: 0,
        }]);
    }
    let (raw_nodes, reached_doc) = collect_composed_path_nodes(handle, composed, vm)?;
    if raw_nodes.is_empty() {
        return Ok(Vec::new());
    }
    let mark = save_gc_roots(vm);
    let result = (|| -> EcmaResult<Vec<EventPathEntry>> {
        let (doc_val, win_val) = if reached_doc {
            resolve_doc_and_window(vm, handle.doc_id)?
        } else {
            (None, None)
        };
        if let Some(d) = doc_val {
            push_gc_root(vm, d);
        }
        if let Some(w) = win_val {
            push_gc_root(vm, w);
        }
        let mut path = Vec::with_capacity(raw_nodes.len() + usize::from(win_val.is_some()));
        for (raw, closed_depth) in raw_nodes {
            let target = match raw {
                RawPathNode::Element(h) => JsValue::from_handle(make_element_object(h, vm)?),
                RawPathNode::Document => match doc_val {
                    Some(d) => d,
                    None => continue,
                },
            };
            push_gc_root(vm, target);
            path.push(EventPathEntry {
                target,
                closed_depth,
            });
        }
        if reached_doc && let Some(win) = win_val {
            path.push(EventPathEntry {
                target: win,
                closed_depth: 0,
            });
        }
        Ok(path)
    })();
    restore_gc_roots(vm, mark);
    result
}

/// Dispatch an event to a node in the realm of the node's document.
#[allow(clippy::too_many_arguments)]
fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let doc_id = handle.doc_id;
    crate::js::child_realm::with_doc_realm(vm, doc_id, |vm| {
        dispatch_in_document_realm(
            handle, event_type, bubbles, cancelable, composed, key, source_obj, vm,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn dispatch_in_document_realm(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let mut ancestors = collect_ancestors_root_to_parent(handle.clone(), bubbles, composed, vm)?;
    if let Some(window) = window_ancestor(vm, &ancestors, &handle, event_type)? {
        ancestors.insert(0, window);
    }
    let composed_path = build_composed_path(&handle, composed, vm)?;
    let target_obj = event_target_object(vm, &handle)?;
    let (event_obj, in_place) = match source_obj.filter(|&s| has_event_state(vm, s)) {
        Some(src) => {
            prepare_in_place_event(vm, src, target_obj, cancelable);
            (src, true)
        }
        None => (
            build_dispatched_event_object(
                vm, event_type, bubbles, cancelable, key, target_obj, source_obj,
            )?,
            false,
        ),
    };
    set_event_composed_path(vm, event_obj, composed_path);

    let mark = save_gc_roots(vm);
    push_gc_root(vm, target_obj);
    push_gc_root(vm, JsValue::from_handle(event_obj));
    if let Some(src) = source_obj {
        push_gc_root(vm, JsValue::from_handle(src));
    }
    let result = {
        if !in_place {
            set_event_dispatching(vm, event_obj, true);
        }
        let result = run_three_phases(vm, &ancestors, &handle, event_type, bubbles, event_obj);
        if in_place {
            finalize_in_place_event(vm, event_obj);
        } else {
            clear_event_composed_path(vm, event_obj);
            set_event_dispatching(vm, event_obj, false);
            set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
            sync_source_event(vm, source_obj, event_obj, target_obj);
        }
        result
    };
    restore_gc_roots(vm, mark);
    result
}

fn run_three_phases(
    vm: &mut Vm,
    ancestors: &[ElementHandle],
    handle: &ElementHandle,
    event_type: &str,
    bubbles: bool,
    event_obj: Handle,
) -> EcmaResult<bool> {
    let on_prop = event_on_prop(event_type);
    for anc in ancestors {
        invoke_node_listeners(
            anc,
            event_type,
            &on_prop,
            EVENT_PHASE_CAPTURING,
            Some(true),
            event_obj,
            vm,
        )?;
        let (stopped, _, prevented) = event_flags(vm, event_obj);
        if stopped {
            return Ok(prevented);
        }
    }
    invoke_node_listeners(
        handle,
        event_type,
        &on_prop,
        EVENT_PHASE_AT_TARGET,
        None,
        event_obj,
        vm,
    )?;
    if bubbles && !event_flags(vm, event_obj).0 {
        for anc in ancestors.iter().rev() {
            invoke_node_listeners(
                anc,
                event_type,
                &on_prop,
                EVENT_PHASE_BUBBLING,
                Some(false),
                event_obj,
                vm,
            )?;
            if event_flags(vm, event_obj).0 {
                break;
            }
        }
    }
    Ok(event_flags(vm, event_obj).2)
}

/// Dispatch a bubbling, cancelable event on `handle` (used by `click()` / `submit()`).
pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    dispatch_event_with_options(handle, event_type, true, true, vm)
}

/// Native `element.dispatchEvent(eventOrType)` implementation.
pub(crate) fn element_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        if window_target(vm, this).is_some() {
            return window_dispatch_event(vm, this, args);
        }
        return plain_dispatch_event(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    dispatch_event_args_on_handle(vm, handle, args)
}

/// Dispatch the event in `args[0]` on `handle`. Returns `false` when a listener canceled it.
pub(crate) fn dispatch_event_args_on_handle(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (event_type, bubbles, cancelable, composed, source_obj) =
        parse_dispatch_event_args(vm, args)?;
    let mouse_event = source_obj
        .filter(|_| matches!(event_type.as_str(), "click" | "auxclick"))
        .filter(|&event| crate::js::event_ctors::is_mouse_event(vm, event));
    let place = match mouse_event {
        Some(event) => link_place(vm, event)?,
        None => LinkPlace::default(),
    };
    let target = handle.clone();
    let dispatch = |vm: &mut Vm| {
        enter_dispatch(vm)?;
        let result = dispatch_three_phase(
            target,
            &event_type,
            bubbles,
            cancelable,
            composed,
            None,
            source_obj,
            vm,
        );
        exit_dispatch(vm);
        result
    };
    let prevented = match mouse_event {
        Some(_) if event_type == "click" => click_with_event(vm, &handle, place, dispatch)?,
        Some(_) => {
            let prevented = dispatch(vm)?;
            // Only the middle button follows a link. Such a link always opens a tab.
            if !prevented && place.new_tab().is_some() {
                follow_link_in_tab(vm, &handle, place)?;
            }
            prevented
        }
        None => dispatch(vm)?,
    };
    Ok(js_bool(!prevented))
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    fn run_script(dom: &mut SlabDom, script: &str) {
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
    }

    #[test]
    fn composed_path_exists_on_event_ctors_and_click() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const protoOk = typeof Event.prototype.composedPath === 'function';
            const evOk = typeof new Event('x').composedPath === 'function';
            const mouseOk = typeof new MouseEvent('x').composedPath === 'function';
            const customOk = typeof new CustomEvent('x').composedPath === 'function';
            const d = document.getElementById('d');
            let clickOk = false;
            d.addEventListener('click', e => {
                clickOk = typeof e.composedPath === 'function' && e.composedPath().length === 5;
            });
            d.click();
            document.getElementById('out').textContent =
                [protoOk, evOk, mouseOk, customOk, clickOk].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "true,true,true,true,true");
    }

    #[test]
    fn composed_path_empty_before_and_after_dispatch() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const d = document.getElementById('d');
            const ev = new Event('q', { bubbles: true });
            const beforeLen = ev.composedPath().length;
            let duringLen = -1;
            d.addEventListener('q', e => {
                const p1 = e.composedPath();
                const p2 = e.composedPath();
                duringLen = (p1 !== p2) ? p1.length : -2;
            });
            d.dispatchEvent(ev);
            const afterLen = ev.composedPath().length;
            document.getElementById('out').textContent = [beforeLen, duringLen, afterLen].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "0,5,0");
    }

    #[test]
    fn composed_path_div_and_form_proxy_match_five_node_chain() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><form id="f"><input name="a"></form><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const d = document.getElementById('d');
            const f = document.getElementById('f');
            let dRes = '';
            let fRes = '';
            d.addEventListener('q', e => {
                const p = e.composedPath();
                dRes = [
                    p.length,
                    p[0] === d,
                    p[1] === document.body,
                    p[2] === document.documentElement,
                    p[3] === document,
                    p[4] === window,
                ].join(':');
            });
            f.addEventListener('q', e => {
                const p = e.composedPath();
                fRes = [
                    p.length,
                    p[0] === f,
                    p[1] === document.body,
                    p[2] === document.documentElement,
                    p[3] === document,
                    p[4] === window,
                ].join(':');
            });
            d.dispatchEvent(new Event('q', { bubbles: true }));
            f.dispatchEvent(new Event('q', { bubbles: true }));
            document.getElementById('out').textContent = dRes + '|' + fRes;
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "5:true:true:true:true:true|5:true:true:true:true:true"
        );
    }

    #[test]
    fn composed_path_open_shadow_root_respects_composed_flag() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const root = host.attachShadow({ mode: 'open' });
            const inner = document.createElement('span');
            inner.id = 'inner';
            root.appendChild(inner);

            let innerTrue = '';
            let hostTrue = '';
            let innerFalse = '';
            let hostFalseCount = 0;

            inner.addEventListener('open-true', e => {
                const p = e.composedPath();
                innerTrue = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            host.addEventListener('open-true', e => {
                const p = e.composedPath();
                hostTrue = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            inner.addEventListener('open-false', e => {
                const p = e.composedPath();
                innerFalse = [p.length, p[0] === inner, p[1] === root].join(':');
            });
            host.addEventListener('open-false', () => { hostFalseCount++; });

            inner.dispatchEvent(new Event('open-true', { bubbles: true, composed: true }));
            inner.dispatchEvent(new Event('open-false', { bubbles: true, composed: false }));
            document.getElementById('out').textContent = [innerTrue, hostTrue, innerFalse, hostFalseCount].join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "7:true:true:true:true:true|7:true:true:true:true:true|2:true:true|0"
        );
    }

    #[test]
    fn composed_path_closed_shadow_root_hides_shadow_nodes_outside() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const root = host.attachShadow({ mode: 'closed' });
            const inner = document.createElement('span');
            inner.id = 'inner';
            root.appendChild(inner);

            let innerRes = '';
            let rootRes = '';
            let hostRes = '';
            let bodyRes = '';

            inner.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                innerRes = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            root.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                rootRes = [p.length, p[0] === inner, p[1] === root, p[2] === host].join(':');
            });
            host.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                hostRes = [p.length, p[0] === host, p[1] === document.body, p[3] === document, p[4] === window].join(':');
            });
            document.body.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                bodyRes = [p.length, p[0] === host, p[1] === document.body].join(':');
            });

            inner.dispatchEvent(new Event('closed-ev', { bubbles: true, composed: true }));
            document.getElementById('out').textContent = [innerRes, rootRes, hostRes, bodyRes].join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "7:true:true:true:true:true|7:true:true:true|5:true:true:true:true|5:true:true"
        );
    }
}
