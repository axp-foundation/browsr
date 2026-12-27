//! Input events from the user or an agent, with the standard event order.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::click::{dispatch_user_event, has_default_action};
use super::focusable::focusable_ancestor;
use super::submit::is_disabled;
use crate::dom::{NO_NODE, SlabDom};
use crate::js::ecmar_rt::{js_bool, js_null, js_num, js_str, set_prop};
use crate::js::element::ElementHandle;
use crate::js::event_ctors::{build_event_object_with_proto, event_proto_by_name};
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::focus_forms::{blur_document, focus_element, note_user_edit};
use crate::js::has_inline_handler;
use crate::js::iframe::with_doc_dom;

const MAX_ANCESTOR_HOPS: usize = 512;

/// Input that a script turn delivers to one element.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum UserEvent {
    /// One event, followed by its default action.
    Event {
        event_type: String,
        bubbles: bool,
        cancelable: bool,
        key: Option<String>,
    },
    /// The primary button goes down at `(x, y)` in the viewport of the document.
    PointerDown { x: f32, y: f32 },
    /// The primary button goes up. `down` is the element that it went down on, if it is in the
    /// same document.
    PointerUp {
        x: f32,
        y: f32,
        down: Option<(u32, u32)>,
    },
    /// The primary button goes down and up on the element.
    Click { x: f32, y: f32 },
    /// The element takes the focus.
    Focus,
    /// The document of the element loses the focus.
    Blur,
}

impl UserEvent {
    /// Return whether this event does anything in a document that ran no script yet.
    pub(crate) fn needs_realm(&self, dom: &SlabDom, slot: u32) -> bool {
        let any_handler = |types: &[&str]| types.iter().any(|t| has_inline_handler(dom, slot, t));
        match self {
            Self::Event {
                event_type, key, ..
            } => {
                any_handler(&[event_type])
                    || has_default_action(dom, slot, event_type, key.as_deref())
            }
            Self::PointerDown { .. } => {
                any_handler(&["pointerdown", "mousedown", "focus", "focusin"])
            }
            Self::PointerUp { .. } => {
                any_handler(&["pointerup", "mouseup", "click"])
                    || has_default_action(dom, slot, "click", None)
            }
            Self::Click { x, y } => {
                Self::PointerDown { x: *x, y: *y }.needs_realm(dom, slot)
                    || Self::PointerUp {
                        x: *x,
                        y: *y,
                        down: None,
                    }
                    .needs_realm(dom, slot)
            }
            Self::Focus => any_handler(&["focus", "focusin"]),
            Self::Blur => any_handler(&["blur", "focusout", "change"]),
        }
    }
}

/// Deliver `event` to `target`. Return whether a listener canceled it.
pub(crate) fn deliver(vm: &mut Vm, target: ElementHandle, event: &UserEvent) -> EcmaResult<bool> {
    match event {
        UserEvent::Event {
            event_type,
            bubbles,
            cancelable,
            key,
        } => {
            note_user_edit(vm, &target, event_type);
            dispatch_user_event(
                vm,
                target,
                event_type,
                *bubbles,
                *cancelable,
                key.as_deref(),
            )
        }
        UserEvent::PointerDown { x, y } => {
            let target = nearest_element(vm, target)?;
            pointer_down(vm, &target, (*x, *y))
        }
        UserEvent::PointerUp { x, y, down } => {
            let target = nearest_element(vm, target)?;
            pointer_up(vm, &target, (*x, *y), *down)
        }
        UserEvent::Click { x, y } => {
            let target = nearest_element(vm, target)?;
            pointer_down(vm, &target, (*x, *y))?;
            let down = Some((target.slot, target.generation));
            pointer_up(vm, &target, (*x, *y), down)
        }
        UserEvent::Focus => focus_element(vm, &target).map(|()| false),
        UserEvent::Blur => blur_document(vm, target.doc_id).map(|()| false),
    }
}

/// Return `target`, or the element around it when it is a text node.
fn nearest_element(vm: &mut Vm, target: ElementHandle) -> EcmaResult<ElementHandle> {
    let element = with_doc_dom(vm, target.doc_id, |st| {
        st.dom.get_checked(target.slot, target.generation)?;
        let slot = ancestors(&st.dom, target.slot).find(|&slot| is_element(&st.dom, slot))?;
        Some((slot, st.dom.get(slot)?.generation))
    })?;
    Ok(match element {
        Some((slot, generation)) => ElementHandle {
            slot,
            generation,
            doc_id: target.doc_id,
        },
        None => target,
    })
}

fn is_element(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot).is_some_and(|n| n.tag().is_some())
}

fn pointer_down(vm: &mut Vm, target: &ElementHandle, at: (f32, f32)) -> EcmaResult<bool> {
    if with_doc_dom(vm, target.doc_id, |st| is_disabled(&st.dom, target.slot))? {
        return Ok(false);
    }
    // A canceled `pointerdown` also stops the mouse event, and the focus still moves.
    let prevented = !fire(vm, target, "pointerdown", at)? && fire(vm, target, "mousedown", at)?;
    if prevented {
        return Ok(true);
    }
    let focusable = with_doc_dom(vm, target.doc_id, |st| {
        let slot = focusable_ancestor(&st.dom, target.slot)?;
        Some(ElementHandle {
            slot,
            generation: st.dom.get(slot)?.generation,
            doc_id: target.doc_id,
        })
    })?;
    match focusable {
        Some(element) => focus_element(vm, &element)?,
        None => blur_document(vm, target.doc_id)?,
    }
    Ok(false)
}

fn pointer_up(
    vm: &mut Vm,
    target: &ElementHandle,
    at: (f32, f32),
    down: Option<(u32, u32)>,
) -> EcmaResult<bool> {
    if with_doc_dom(vm, target.doc_id, |st| is_disabled(&st.dom, target.slot))? {
        return Ok(false);
    }
    fire(vm, target, "pointerup", at)?;
    fire(vm, target, "mouseup", at)?;
    // The click goes to the nearest element around both places.
    let clicked = with_doc_dom(vm, target.doc_id, |st| {
        let (down_slot, down_generation) = down?;
        st.dom.get_checked(down_slot, down_generation)?;
        st.dom.get_checked(target.slot, target.generation)?;
        let slot = common_ancestor(&st.dom, down_slot, target.slot)?;
        (!is_disabled(&st.dom, slot)).then_some(())?;
        Some(ElementHandle {
            slot,
            generation: st.dom.get(slot)?.generation,
            doc_id: target.doc_id,
        })
    })?;
    match clicked {
        Some(element) => fire(vm, &element, "click", at),
        None => Ok(false),
    }
}

fn ancestors(dom: &SlabDom, slot: u32) -> impl Iterator<Item = u32> + '_ {
    std::iter::successors(Some(slot), move |&cur| {
        let node = dom.get(cur)?;
        if node.parent == NO_NODE {
            node.shadow_host
        } else {
            Some(node.parent)
        }
    })
    .take(MAX_ANCESTOR_HOPS)
}

/// Return the nearest element that contains both `a` and `b`.
fn common_ancestor(dom: &SlabDom, a: u32, b: u32) -> Option<u32> {
    let around_a: Vec<u32> = ancestors(dom, a).collect();
    ancestors(dom, b).find(|slot| is_element(dom, *slot) && around_a.contains(slot))
}

/// Fire one mouse or pointer event. Return whether a listener canceled it.
fn fire(vm: &mut Vm, target: &ElementHandle, kind: &str, at: (f32, f32)) -> EcmaResult<bool> {
    let event = make_event(vm, kind, at)?;
    let proceed =
        dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)])?;
    Ok(!vm.is_truthy(proceed))
}

fn make_event(vm: &mut Vm, kind: &str, (x, y): (f32, f32)) -> EcmaResult<Handle> {
    let is_pointer = kind == "click" || kind.starts_with("pointer");
    let interface = if is_pointer {
        "PointerEvent"
    } else {
        "MouseEvent"
    };
    let proto = event_proto_by_name(vm, interface).or_else(|| vm.object_proto());
    let event = build_event_object_with_proto(vm, proto, kind, true, true, None, js_null())?;
    set_prop(vm, event, "composed", js_bool(true))?;
    let is_down = kind.ends_with("down");
    let detail = f64::from(u8::from(!kind.starts_with("pointer")));
    let numbers = [
        ("clientX", f64::from(x)),
        ("clientY", f64::from(y)),
        ("screenX", f64::from(x)),
        ("screenY", f64::from(y)),
        ("button", 0.0),
        ("buttons", f64::from(u8::from(is_down))),
        ("detail", detail),
    ];
    for (name, value) in numbers {
        set_prop(vm, event, name, js_num(value))?;
    }
    for name in ["ctrlKey", "shiftKey", "altKey", "metaKey"] {
        set_prop(vm, event, name, js_bool(false))?;
    }
    set_prop(vm, event, "relatedTarget", js_null())?;
    if is_pointer {
        let mouse = js_str(vm, "mouse")?;
        set_prop(vm, event, "pointerType", mouse)?;
        set_prop(vm, event, "pointerId", js_num(1.0))?;
        set_prop(vm, event, "isPrimary", js_bool(true))?;
        let pressure = if is_down { 0.5 } else { 0.0 };
        set_prop(vm, event, "pressure", js_num(pressure))?;
        for (name, value) in [
            ("width", 1.0),
            ("height", 1.0),
            ("tiltX", 0.0),
            ("tiltY", 0.0),
        ] {
            set_prop(vm, event, name, js_num(value))?;
        }
    }
    Ok(event)
}
