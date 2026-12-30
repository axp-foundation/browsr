//! Input events from the user or an agent, with the standard event order.

use browsr_proto::WireModifiers;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::click::{dispatch_user_event, has_default_action, has_key_action};
use super::focusable::focusable_ancestor;
use super::key_event::{KeyPhase, deliver_key, set_modifiers};
use super::submit::is_disabled;
use crate::dom::{NO_NODE, SlabDom};
use crate::js::ecmar_rt::{
    get_vm_data, get_vm_data_mut, init_vm_data, js_bool, js_null, js_num, js_str, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::event_ctors::{build_event_object_with_proto, event_proto_by_name, mark_untrusted};
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::focus_forms::{
    ClipboardKind, FocusCause, blur_document, copy_by_key, focus_document, focus_element,
    note_user_edit, offer_paste, run_attention_steps, select_by_user,
};
use crate::js::has_inline_handler;
use crate::js::iframe::with_doc_dom;
use crate::js::rich_edit::{EditCommand, InputChange, edit_by_user, fire_field_input};
use crate::js::selection_bridge::PageSelectionDto;
use crate::js::top_layer::{note_user_gesture, pointer_pressed, pointer_released};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Events that fire while the pointer moves.
const MOVE_EVENTS: &[&str] = &[
    "pointermove",
    "pointerover",
    "pointerenter",
    "pointerout",
    "pointerleave",
    "mousemove",
    "mouseover",
    "mouseenter",
    "mouseout",
    "mouseleave",
];

/// State of the mouse during one event.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mouse {
    /// Position in the viewport of the document.
    pub at: (f32, f32),
    /// Buttons that are down after the event, one bit for each as in `MouseEvent.buttons`.
    pub held: u8,
    /// Button that the event is about, as in `MouseEvent.button`. `None` is a move.
    pub button: Option<u8>,
    /// Keyboard modifiers held during the event.
    pub modifiers: WireModifiers,
    /// Number of presses at the same place. Zero is a click that a script makes.
    pub clicks: u8,
}

/// Input that a script turn delivers to one element.
#[derive(Debug, Clone, PartialEq)]
pub enum UserEvent {
    /// One event, followed by its default action.
    Event {
        /// DOM event type name.
        event_type: String,
        /// Whether the event bubbles.
        bubbles: bool,
        /// Whether listeners can cancel the event.
        cancelable: bool,
        /// Optional keyboard key value.
        key: Option<String>,
    },
    /// The pointer moves over the element. `from` is the element that it was over before, if it is
    /// in the same document.
    PointerMove {
        /// Pointer state snapshot.
        mouse: Mouse,
        /// Previous hovered `(slot, generation)` in the same document.
        from: Option<(u32, u32)>,
    },
    /// The pointer leaves the document. The element is the last one that it was over.
    PointerLeave {
        /// Pointer state snapshot.
        mouse: Mouse,
    },
    /// The wheel turns over the element by `by` CSS pixels.
    Wheel {
        /// Pointer state snapshot.
        mouse: Mouse,
        /// Wheel scroll delta `(dx, dy)` in CSS pixels.
        by: (f32, f32),
    },
    /// One step of a key stroke.
    Key {
        /// Key event phase.
        phase: KeyPhase,
        /// Key value string.
        key: String,
        /// Held modifier keys.
        modifiers: WireModifiers,
    },
    /// A button goes down.
    PointerDown {
        /// Pointer state snapshot.
        mouse: Mouse,
    },
    /// The user asks for a menu.
    ContextMenu {
        /// Pointer state snapshot.
        mouse: Mouse,
    },
    /// A button goes up. `down` is the element that it went down on, if it is in the
    /// same document.
    PointerUp {
        /// Pointer state snapshot.
        mouse: Mouse,
        /// Element `(slot, generation)` where the button went down.
        down: Option<(u32, u32)>,
    },
    /// The primary button goes down and up on the element.
    Click {
        /// Viewport X coordinate in CSS pixels.
        x: f32,
        /// Viewport Y coordinate in CSS pixels.
        y: f32,
    },
    /// The person copies or cuts the selection with the keyboard.
    Copy {
        /// Whether the action is a cut instead of a copy.
        is_cut: bool,
    },
    /// The person pastes `text`.
    Paste {
        /// Plain text clipboard payload.
        text: String,
    },
    /// The person changes the editable element around the target. `keeps_spaces` is set when it
    /// shows all white space.
    Edit {
        /// Editing command to apply.
        command: EditCommand,
        /// Whether whitespace is preserved in the editing host.
        keeps_spaces: bool,
    },
    /// The person changes a text field. The engine does the change after the first event.
    FieldInput {
        /// Whether this is the `beforeinput` phase.
        is_before: bool,
        /// Pending text-field edit description.
        change: InputChange,
    },
    /// The person selects text in the document. `starts` is set for the first step.
    Select {
        /// Updated selection range, or `None` to clear.
        selection: Option<PageSelectionDto>,
        /// Whether this is the start of a user selection gesture.
        starts: bool,
    },
    /// The element takes the focus.
    Focus,
    /// The document of the element loses the focus.
    Blur,
    /// The page moves to the entry `key` of its own session history.
    Traverse {
        /// Target history entry key.
        key: u32,
    },
    /// The person saves the file at `url`, which only the page has.
    HoldFile {
        /// URL to retain for download.
        url: String,
    },
}

impl UserEvent {
    /// Return whether this event does anything in a document that ran no script yet.
    pub fn needs_realm(&self, dom: &SlabDom, slot: u32) -> bool {
        let any_handler = |types: &[&str]| types.iter().any(|t| has_inline_handler(dom, slot, t));
        match self {
            Self::Event { event_type, .. } => {
                any_handler(&[event_type]) || has_default_action(dom, slot, event_type)
            }
            Self::PointerMove { from, .. } => {
                let has_any = |slot| MOVE_EVENTS.iter().any(|t| has_inline_handler(dom, slot, t));
                has_any(slot) || from.is_some_and(|(slot, _)| has_any(slot))
            }
            Self::PointerLeave { .. } => any_handler(MOVE_EVENTS),
            Self::Wheel { .. } => any_handler(&["wheel"]),
            Self::Key { phase, key, .. } => {
                !dom.open_layers.is_empty()
                    || any_handler(&[phase.event_type()])
                    || (*phase == KeyPhase::Press && has_key_action(dom, slot, key))
            }
            Self::PointerDown { .. } => {
                !dom.open_layers.is_empty()
                    || any_handler(&["pointerdown", "mousedown", "focus", "focusin"])
            }
            Self::PointerUp { .. } => {
                !dom.open_layers.is_empty()
                    || any_handler(&["pointerup", "mouseup", "click", "dblclick", "auxclick"])
                    || has_default_action(dom, slot, "click")
            }
            Self::ContextMenu { .. } => any_handler(&["contextmenu"]),
            Self::Click { x, y } => {
                let mouse = Mouse {
                    at: (*x, *y),
                    ..Mouse::default()
                };
                Self::PointerDown { mouse }.needs_realm(dom, slot)
                    || Self::PointerUp { mouse, down: None }.needs_realm(dom, slot)
            }
            Self::Copy { is_cut } => any_handler(&[clipboard_kind(*is_cut).event_type()]),
            Self::Paste { .. } => any_handler(&[ClipboardKind::Paste.event_type()]),
            // The realm does the change itself.
            Self::Edit { .. } | Self::HoldFile { .. } => true,
            Self::FieldInput { is_before, .. } => {
                any_handler(&[if *is_before { "beforeinput" } else { "input" }])
            }
            Self::Select { starts, .. } => *starts && any_handler(&["selectstart"]),
            Self::Focus => any_handler(&["focus", "focusin"]),
            Self::Blur => any_handler(&["blur", "focusout", "change"]),
            Self::Traverse { .. } => false,
        }
    }
}

/// Deliver `event` to `target`. Return whether a listener canceled it.
pub(crate) fn deliver(vm: &mut Vm, target: ElementHandle, event: &UserEvent) -> EcmaResult<bool> {
    // The window gets the focus before the page sees the press that gave it.
    run_attention_steps(vm)?;
    match event {
        UserEvent::Event {
            event_type,
            bubbles,
            cancelable,
            key,
        } => {
            note_user_edit(vm, &target, event_type);
            let loaded = matches!(event_type.as_str(), "load" | "error").then(|| target.clone());
            let sent = dispatch_user_event(
                vm,
                target,
                event_type,
                *bubbles,
                *cancelable,
                key.as_deref(),
            );
            if let Some(image) = loaded {
                crate::js::focus_forms::release_image(vm, &image);
            }
            sent
        }
        UserEvent::PointerMove { mouse, from } => {
            let to = nearest_element(vm, target)?;
            let from = match from {
                Some((slot, generation)) => live_element(vm, to.doc_id, *slot, *generation)?,
                None => None,
            };
            pointer_moved(vm, from.as_ref(), Some(&to), mouse).map(|()| false)
        }
        UserEvent::PointerLeave { mouse } => {
            let from = nearest_element(vm, target)?;
            pointer_moved(vm, Some(&from), None, mouse).map(|()| false)
        }
        UserEvent::Wheel { mouse, by } => {
            let target = nearest_element(vm, target)?;
            wheel_turned(vm, &target, mouse, *by)
        }
        UserEvent::Key {
            phase,
            key,
            modifiers,
        } => deliver_key(vm, &target, *phase, key, *modifiers),
        UserEvent::PointerDown { mouse } => {
            let target = nearest_element(vm, target)?;
            pointer_down(vm, &target, mouse)
        }
        UserEvent::PointerUp { mouse, down } => {
            let target = nearest_element(vm, target)?;
            pointer_up(vm, &target, mouse, *down)
        }
        UserEvent::ContextMenu { mouse } => {
            let target = nearest_element(vm, target)?;
            fire(vm, &target, "contextmenu", mouse)
        }
        UserEvent::Click { x, y } => {
            let target = nearest_element(vm, target)?;
            let mouse = Mouse {
                at: (*x, *y),
                button: Some(0),
                clicks: 1,
                ..Mouse::default()
            };
            pointer_down(vm, &target, &Mouse { held: 1, ..mouse })?;
            let down = Some((target.slot, target.generation));
            pointer_up(vm, &target, &mouse, down)
        }
        UserEvent::Copy { is_cut } => copy_by_key(vm, &target, clipboard_kind(*is_cut)),
        UserEvent::Paste { text } => offer_paste(vm, &target, text),
        UserEvent::Edit {
            command,
            keeps_spaces,
        } => edit_by_user(vm, &target, command, *keeps_spaces),
        UserEvent::FieldInput { is_before, change } => {
            fire_field_input(vm, &target, *is_before, change)
        }
        UserEvent::Select { selection, starts } => select_by_user(vm, &target, *selection, *starts),
        UserEvent::Focus => focus_element(vm, &target, FocusCause::User).map(|()| false),
        UserEvent::Blur => blur_document(vm, target.doc_id).map(|()| false),
        UserEvent::Traverse { key } => {
            crate::js::history::traverse_to_key(vm, *key).map(|()| false)
        }
        UserEvent::HoldFile { url } => super::save_link::hold_file(vm, url).map(|_| false),
    }
}

const fn clipboard_kind(is_cut: bool) -> ClipboardKind {
    if is_cut {
        ClipboardKind::Cut
    } else {
        ClipboardKind::Copy
    }
}

/// Return `target`, or the element around it when it is a text node.
fn nearest_element(vm: &mut Vm, target: ElementHandle) -> EcmaResult<ElementHandle> {
    let element = live_element(vm, target.doc_id, target.slot, target.generation)?;
    Ok(element.unwrap_or(target))
}

/// Return the element at or around a node. Return `None` when the node is gone.
fn live_element(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
) -> EcmaResult<Option<ElementHandle>> {
    with_doc_dom(vm, doc_id, |st| {
        st.dom.get_checked(slot, generation)?;
        let slot = ancestors(&st.dom, slot).find(|&slot| is_element(&st.dom, slot))?;
        Some(ElementHandle {
            slot,
            generation: st.dom.get(slot)?.generation,
            doc_id,
        })
    })
}

/// Return the elements at or above `element`, from inner to outer.
fn element_chain(vm: &mut Vm, element: Option<&ElementHandle>) -> EcmaResult<Vec<ElementHandle>> {
    let Some(element) = element else {
        return Ok(Vec::new());
    };
    with_doc_dom(vm, element.doc_id, |st| {
        ancestors(&st.dom, element.slot)
            .filter(|&slot| is_element(&st.dom, slot))
            .filter_map(|slot| {
                Some(ElementHandle {
                    slot,
                    generation: st.dom.get(slot)?.generation,
                    doc_id: element.doc_id,
                })
            })
            .collect()
    })
}

/// Fire the events for a pointer that moves from one element to another.
///
/// The pointer events come first, then the mouse events.
fn pointer_moved(
    vm: &mut Vm,
    from: Option<&ElementHandle>,
    to: Option<&ElementHandle>,
    mouse: &Mouse,
) -> EcmaResult<()> {
    let same =
        |a: &ElementHandle, b: &ElementHandle| (a.slot, a.generation) == (b.slot, b.generation);
    let crosses = match (from, to) {
        (Some(from), Some(to)) => !same(from, to),
        _ => true,
    };
    let (left, entered) = if crosses {
        let (old, new) = (element_chain(vm, from)?, element_chain(vm, to)?);
        let only_in = |a: &[ElementHandle], b: &[ElementHandle]| -> Vec<ElementHandle> {
            a.iter()
                .filter(|x| !b.iter().any(|y| same(x, y)))
                .cloned()
                .collect()
        };
        let mut entered = only_in(&new, &old);
        entered.reverse();
        (only_in(&old, &new), entered)
    } else {
        (Vec::new(), Vec::new())
    };
    // The document of an iframe gets the moves inside it.
    let is_iframe = match to {
        Some(to) => with_doc_dom(vm, to.doc_id, |st| {
            let tag = st.dom.get(to.slot).and_then(|n| n.tag());
            tag.is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
        })?,
        None => true,
    };
    for prefix in ["pointer", "mouse"] {
        if crosses {
            if let Some(from) = from {
                fire_related(vm, from, prefix, "out", mouse, to)?;
            }
            for element in &left {
                fire_related(vm, element, prefix, "leave", mouse, to)?;
            }
            if let Some(to) = to {
                fire_related(vm, to, prefix, "over", mouse, from)?;
            }
            for element in &entered {
                fire_related(vm, element, prefix, "enter", mouse, from)?;
            }
        }
        let is_silent = prefix == "mouse" && mouse_is_silent(vm);
        if let Some(to) = to.filter(|_| !is_iframe && !is_silent) {
            fire(vm, to, &format!("{prefix}move"), mouse)?;
        }
    }
    Ok(())
}

/// Fire `wheel` at `target`. Return whether a listener canceled it.
fn wheel_turned(
    vm: &mut Vm,
    target: &ElementHandle,
    mouse: &Mouse,
    (dx, dy): (f32, f32),
) -> EcmaResult<bool> {
    let event = make_event(vm, "wheel", mouse, js_null())?;
    // Mode zero means that the distances are pixels.
    for (name, value) in [
        ("deltaX", f64::from(dx)),
        ("deltaY", f64::from(dy)),
        ("deltaZ", 0.0),
        ("deltaMode", 0.0),
    ] {
        set_prop(vm, event, name, js_num(value))?;
    }
    let proceed =
        dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)])?;
    Ok(!vm.is_truthy(proceed))
}

/// Fire one event for a pointer that crosses the edge of `target`.
fn fire_related(
    vm: &mut Vm,
    target: &ElementHandle,
    prefix: &str,
    suffix: &str,
    mouse: &Mouse,
    related: Option<&ElementHandle>,
) -> EcmaResult<()> {
    let related = match related {
        Some(related) => JsValue::from_handle(make_element_object(related.clone(), vm)?),
        None => js_null(),
    };
    let event = make_event(vm, &format!("{prefix}{suffix}"), mouse, related)?;
    dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)]).map(|_| ())
}

fn is_element(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot).is_some_and(|n| n.tag().is_some())
}

/// Set while a canceled `pointerdown` keeps the mouse events away from the page.
struct SilentMouse(bool);

fn mouse_is_silent(vm: &Vm) -> bool {
    get_vm_data::<SilentMouse>(vm).is_some_and(|state| state.0)
}

fn silence_mouse(vm: &mut Vm, is_silent: bool) {
    init_vm_data(vm, SilentMouse(false));
    if let Some(state) = get_vm_data_mut::<SilentMouse>(vm) {
        state.0 = is_silent;
    }
}

fn pointer_down(vm: &mut Vm, target: &ElementHandle, mouse: &Mouse) -> EcmaResult<bool> {
    if with_doc_dom(vm, target.doc_id, |st| is_disabled(&st.dom, target.slot))? {
        return Ok(false);
    }
    // The pointer is down with the first button. More buttons only change it.
    if mouse.held.count_ones() <= 1 {
        note_user_gesture(vm);
        pointer_pressed(vm, target, mouse.at)?;
        let is_silent = fire(vm, target, "pointerdown", mouse)?;
        silence_mouse(vm, is_silent);
    } else {
        fire(vm, target, "pointermove", mouse)?;
    }
    // A canceled `pointerdown` also stops the mouse events, and the focus still moves.
    let prevented = !mouse_is_silent(vm) && fire(vm, target, "mousedown", mouse)?;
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
        Some(element) => focus_element(vm, &element, FocusCause::User)?,
        None => {
            blur_document(vm, target.doc_id)?;
            focus_document(vm, target.doc_id)?;
        }
    }
    Ok(false)
}

/// Fire the events of a button that goes up. Return whether a listener canceled its action.
fn pointer_up(
    vm: &mut Vm,
    target: &ElementHandle,
    mouse: &Mouse,
    down: Option<(u32, u32)>,
) -> EcmaResult<bool> {
    let is_last = mouse.held == 0;
    let is_silent = mouse_is_silent(vm);
    if is_last {
        silence_mouse(vm, false);
    }
    if with_doc_dom(vm, target.doc_id, |st| is_disabled(&st.dom, target.slot))? {
        return Ok(false);
    }
    let kind = if is_last { "pointerup" } else { "pointermove" };
    fire(vm, target, kind, mouse)?;
    if is_last {
        pointer_released(vm, target, mouse.at)?;
    }
    let is_canceled = !is_silent && fire(vm, target, "mouseup", mouse)?;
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
        Some(element) if mouse.button.is_some_and(|button| button != 0) => {
            Ok(fire(vm, &element, "auxclick", mouse)? || is_canceled)
        }
        Some(element) => {
            let prevented = fire(vm, &element, "click", mouse)?;
            if mouse.clicks == 2 {
                fire(vm, &element, "dblclick", mouse)?;
            }
            Ok(prevented)
        }
        None => Ok(is_canceled),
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
fn fire(vm: &mut Vm, target: &ElementHandle, kind: &str, mouse: &Mouse) -> EcmaResult<bool> {
    let event = make_event(vm, kind, mouse, js_null())?;
    let proceed =
        dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)])?;
    Ok(!vm.is_truthy(proceed))
}

/// Return the event of a click that a script makes with `element.click()`.
pub(super) fn script_click_event(vm: &mut Vm) -> EcmaResult<Handle> {
    let mouse = Mouse {
        button: Some(0),
        ..Mouse::default()
    };
    let event = make_event(vm, "click", &mouse, js_null())?;
    mark_untrusted(vm, event)?;
    Ok(event)
}

/// Return the click that a key makes while `modifiers` are down.
pub(super) fn key_click_event(vm: &mut Vm, modifiers: WireModifiers) -> EcmaResult<Handle> {
    let mouse = Mouse {
        button: Some(0),
        modifiers,
        ..Mouse::default()
    };
    make_event(vm, "click", &mouse, js_null())
}

fn make_event(vm: &mut Vm, kind: &str, mouse: &Mouse, related: JsValue) -> EcmaResult<Handle> {
    let (x, y) = mouse.at;
    let held = mouse.held;
    // `enter` and `leave` events go to one element only.
    let bubbles = !kind.ends_with("enter") && !kind.ends_with("leave");
    let is_pointer =
        matches!(kind, "click" | "auxclick" | "contextmenu") || kind.starts_with("pointer");
    let interface = if kind == "wheel" {
        "WheelEvent"
    } else if is_pointer {
        "PointerEvent"
    } else {
        "MouseEvent"
    };
    let proto = event_proto_by_name(vm, interface).or_else(|| vm.object_proto());
    let event = build_event_object_with_proto(vm, proto, kind, bubbles, bubbles, None, js_null())?;
    set_prop(vm, event, "composed", js_bool(bubbles))?;
    let detail = if mouse.button.is_some() && !kind.starts_with("pointer") && kind != "contextmenu"
    {
        f64::from(mouse.clicks)
    } else {
        0.0
    };
    // `-1` means that no button changed. Mouse events have no such value.
    let button = match mouse.button {
        Some(button) => f64::from(button),
        None if is_pointer => -1.0,
        None => 0.0,
    };
    let numbers = [
        ("clientX", f64::from(x)),
        ("clientY", f64::from(y)),
        ("screenX", f64::from(x)),
        ("screenY", f64::from(y)),
        ("button", button),
        ("buttons", f64::from(held)),
        ("detail", detail),
    ];
    for (name, value) in numbers {
        set_prop(vm, event, name, js_num(value))?;
    }
    set_modifiers(vm, event, mouse.modifiers)?;
    set_prop(vm, event, "relatedTarget", related)?;
    if is_pointer {
        let mouse = js_str(vm, "mouse")?;
        set_prop(vm, event, "pointerType", mouse)?;
        set_prop(vm, event, "pointerId", js_num(1.0))?;
        set_prop(vm, event, "isPrimary", js_bool(true))?;
        let pressure = if held != 0 { 0.5 } else { 0.0 };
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
