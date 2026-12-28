//! Focus Manager (`FocusState`, `focus()`, `blur()`, `activeElement`, `hasFocus()`)
//! and Invoker Commands (`command` / `commandfor`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::attention::{focus_document, page_has_focus};
use super::dom_tools::{SelectionRoot, SelectionState};
use super::html_forms::tree_root_slot;
use crate::js::activation::is_focusable;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::show_element;
use crate::js::dom_ranges::read_range;
use crate::js::ecmar_rt::{
    arg, define_accessor, define_method, get_prop, get_vm_data, get_vm_data_mut, js_null, js_str,
    js_undef, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::event_ctors::build_event_object;
use crate::js::events::dispatch_event_with_options;
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::find_first_matching;

/// Per-document focus state stored in `Vm` host state.
#[derive(Debug, Default)]
pub(crate) struct FocusState {
    active: HashMap<Option<u32>, ElementHandle>,
    /// Element that receives key input.
    current: Option<ElementHandle>,
    /// The current element got its `focus` event.
    told: bool,
    /// Text control that the user changed since its last `change` event.
    edited: Option<ElementHandle>,
    change: FocusChange,
}

/// Focus change that a script turn reports to the engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum FocusChange {
    /// The focus stayed.
    #[default]
    Unchanged,
    /// No element has the focus.
    Cleared,
    /// This element has the focus.
    To {
        /// The element.
        element: ElementHandle,
        /// A script moved the focus and wants the user to see the element.
        shows: bool,
    },
}

const MAX_FRAME_DEPTH: usize = 64;

/// Who moved the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusCause {
    /// The user, or an agent that acts for the user.
    User,
    /// A script. Its element gets the `focus` event when the page has the focus.
    Script,
}

/// Remove focused element tracking for torn-down child iframe `doc_id`.
pub(crate) fn evict_doc_focus(vm: &mut Vm, doc_id: u32) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        state.active.remove(&Some(doc_id));
        for slot in [&mut state.current, &mut state.edited] {
            slot.take_if(|h| h.doc_id == Some(doc_id));
        }
    }
    super::interaction::evict_doc_interaction(vm, doc_id);
}

/// Return the currently focused element handle for `doc_id`, if any.
pub(super) fn active_element_for_doc(vm: &Vm, doc_id: Option<u32>) -> Option<ElementHandle> {
    get_vm_data::<FocusState>(vm).and_then(|s| s.active.get(&doc_id).cloned())
}

/// Return how many iframe documents have an active element.
#[cfg(test)]
pub(crate) fn focus_active_iframe_count(vm: &Vm) -> usize {
    get_vm_data::<FocusState>(vm).map_or(0, |s| s.active.keys().flatten().count())
}

/// Remove selection ranges belonging to torn-down child iframe `doc_id`.
pub(crate) fn evict_doc_selection(vm: &mut Vm, doc_id: u32) {
    let Some(root) = get_vm_data::<SelectionRoot>(vm).map(|r| r.0) else {
        return;
    };
    let keep: Vec<JsValue> = {
        let Some(st) = vm.host_data::<SelectionState>(root) else {
            return;
        };
        st.ranges
            .iter()
            .copied()
            .filter(|&r| {
                read_range(vm, r).map_or(true, |inner| {
                    inner.doc_id != Some(doc_id)
                        && inner
                            .start_container
                            .as_ref()
                            .is_none_or(|c| c.doc_id != Some(doc_id))
                        && inner
                            .end_container
                            .as_ref()
                            .is_none_or(|c| c.doc_id != Some(doc_id))
                })
            })
            .collect()
    };
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges = keep;
    }
}

/// Install `el.focus()`, `el.blur()`, `document.activeElement`, `document.hasFocus()`,
/// and invoker-command-aware `el.click()`.
pub(crate) fn install_focus_and_invoker_apis(
    vm: &mut Vm,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    crate::js::ecmar_rt::init_vm_data(vm, FocusState::default());
    define_method(vm, el_proto, "focus", Box::new(element_focus))?;
    define_method(vm, el_proto, "blur", Box::new(element_blur))?;
    define_accessor(
        vm,
        doc,
        "activeElement",
        Some(Box::new(document_get_active_element)),
        None,
    )?;
    Ok(())
}

fn element_focus(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let focusable = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.is_connected(handle.slot) && is_focusable(&state.dom, handle.slot)
    })?;
    if focusable {
        focus_element(vm, &handle, FocusCause::Script)?;
        let stays = arg(args, 0)
            .as_handle()
            .and_then(|options| get_prop(vm, options, "preventScroll").ok())
            .is_some_and(|value| vm.is_truthy(value));
        if !stays {
            show_focused(vm, &handle)?;
        }
    }
    Ok(js_undef())
}

/// Scroll `handle` into view when a listener did not move the focus away from it.
fn show_focused(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<()> {
    let is_live = with_doc_dom(vm, handle.doc_id, |state| {
        let dom = &state.dom;
        dom.get_checked(handle.slot, handle.generation).is_some() && dom.is_connected(handle.slot)
    })?;
    let Some(state) = get_vm_data_mut::<FocusState>(vm).filter(|_| is_live) else {
        return Ok(());
    };
    if state.current.as_ref() != Some(handle) {
        return Ok(());
    }
    state.change = FocusChange::To {
        element: handle.clone(),
        shows: true,
    };
    show_element(vm, handle)
}

fn element_blur(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if active_element_for_doc(vm, handle.doc_id).as_ref() == Some(&handle) {
        blur_document(vm, handle.doc_id)?;
    }
    Ok(js_undef())
}

/// Move the focus to `handle` and fire `blur`, `focusout`, `focus`, and `focusin`.
pub(crate) fn focus_element(
    vm: &mut Vm,
    handle: &ElementHandle,
    cause: FocusCause,
) -> EcmaResult<()> {
    let Some(state) = get_vm_data_mut::<FocusState>(vm) else {
        return Ok(());
    };
    if state.current.as_ref() == Some(handle) {
        return Ok(());
    }
    let was_told = std::mem::take(&mut state.told);
    let previous = state.current.replace(handle.clone()).filter(|_| was_told);
    state.active.insert(handle.doc_id, handle.clone());
    state.change = FocusChange::To {
        element: handle.clone(),
        shows: false,
    };
    if let Some(old) = previous {
        fire_blur(vm, &old)?;
    }
    if active_element_for_doc(vm, handle.doc_id).as_ref() != Some(handle) {
        // A `blur` listener moved the focus somewhere else.
        return Ok(());
    }
    mark_iframes_active(vm, handle.doc_id)?;
    focus_document(vm, handle.doc_id)?;
    if cause == FocusCause::Script && !page_has_focus(vm) {
        return Ok(());
    }
    tell_page_focus(vm)
}

/// Fire `focus` and `focusin` at the current element when it did not get them.
pub(super) fn tell_page_focus(vm: &mut Vm) -> EcmaResult<()> {
    let current = get_vm_data_mut::<FocusState>(vm).and_then(|state| {
        let current = state.current.clone().filter(|_| !state.told)?;
        state.told = true;
        Some(current)
    });
    let Some(element) = current else {
        return Ok(());
    };
    dispatch_event_with_options(element.clone(), "focus", false, false, vm)?;
    dispatch_event_with_options(element, "focusin", true, false, vm)?;
    Ok(())
}

/// Fire `blur` and `focusout` at the current element. It stays the active element.
pub(super) fn tell_page_blur(vm: &mut Vm) -> EcmaResult<()> {
    let current = get_vm_data_mut::<FocusState>(vm).and_then(|state| {
        std::mem::take(&mut state.told)
            .then(|| state.current.clone())
            .flatten()
    });
    current.map_or(Ok(()), |old| fire_blur(vm, &old))
}

/// Remove the focus from the active element of `doc_id`.
pub(crate) fn blur_document(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    let Some(state) = get_vm_data_mut::<FocusState>(vm) else {
        return Ok(());
    };
    let active = state.active.remove(&doc_id);
    let current = state.current.take();
    if active.is_some() || current.is_some() {
        state.change = FocusChange::Cleared;
    }
    let was_told = std::mem::take(&mut state.told);
    let old = match current {
        Some(current) => was_told.then_some(current),
        None => active,
    };
    old.map_or(Ok(()), |old| fire_blur(vm, &old))
}

/// Make each `<iframe>` around `doc_id` the active element of its document.
fn mark_iframes_active(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    let mut cur = doc_id;
    for _ in 0..MAX_FRAME_DEPTH {
        let Some(id) = cur else {
            return Ok(());
        };
        let (parent, slot) = with_bridge(vm, |st| st.frame_tree.lookup_parent_and_slot(id))?;
        if parent == cur {
            return Ok(());
        }
        let iframe = with_doc_dom(vm, parent, |st| {
            st.dom.get(slot).map(|node| ElementHandle {
                slot,
                generation: node.generation,
                doc_id: parent,
            })
        })?;
        if let (Some(iframe), Some(state)) = (iframe, get_vm_data_mut::<FocusState>(vm)) {
            state.active.insert(parent, iframe);
        }
        cur = parent;
    }
    Ok(())
}

fn fire_blur(vm: &mut Vm, old: &ElementHandle) -> EcmaResult<()> {
    let alive = with_doc_dom(vm, old.doc_id, |state| {
        state.dom.get_checked(old.slot, old.generation).is_some()
    })
    .unwrap_or(false);
    if !alive {
        return Ok(());
    }
    commit_user_edit(vm, old)?;
    dispatch_event_with_options(old.clone(), "blur", false, false, vm)?;
    dispatch_event_with_options(old.clone(), "focusout", true, false, vm)?;
    Ok(())
}

/// Remember that the user typed into `target`, so that leaving it fires `change`.
pub(crate) fn note_user_edit(vm: &mut Vm, target: &ElementHandle, event_type: &str) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        match event_type {
            "input" => state.edited = Some(target.clone()),
            "change" => state.edited = None,
            _ => {}
        }
    }
}

/// Fire `change` on `element` when the user typed into it since the last `change`.
pub(crate) fn commit_user_edit(vm: &mut Vm, element: &ElementHandle) -> EcmaResult<()> {
    let edited = get_vm_data_mut::<FocusState>(vm)
        .is_some_and(|state| state.edited.take_if(|e| e == element).is_some());
    let has_value = edited
        && with_doc_dom(vm, element.doc_id, |state| {
            state
                .dom
                .get(element.slot)
                .and_then(|n| n.tag())
                .is_some_and(|t| {
                    t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea")
                })
        })?;
    if has_value {
        dispatch_event_with_options(element.clone(), "change", true, false, vm)?;
    }
    Ok(())
}

/// Return the focus change since the last call.
pub(crate) fn take_focus_change(vm: &mut Vm) -> FocusChange {
    get_vm_data_mut::<FocusState>(vm)
        .map(|state| std::mem::take(&mut state.change))
        .unwrap_or_default()
}

/// Record that `element` got the focus before the first script ran.
pub(crate) fn start_with_focus(vm: &mut Vm, element: &ElementHandle) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        state.active.insert(element.doc_id, element.clone());
        state.current = Some(element.clone());
        state.told = true;
    }
    // The page still runs its script when a frame around the element is gone.
    let _ = mark_iframes_active(vm, element.doc_id);
}

/// Return the element with the focus as the tree with the root `scope` sees it.
///
/// An element in a shadow tree shows as the host of that tree. `None` is no element of the tree.
fn active_in_tree(vm: &Vm, doc_id: Option<u32>, scope: u32) -> EcmaResult<Option<ElementHandle>> {
    let Some(active) = active_element_for_doc(vm, doc_id) else {
        return Ok(None);
    };
    with_doc_dom(vm, doc_id, |state| {
        let dom = &state.dom;
        dom.get_checked(active.slot, active.generation)?;
        if !dom.is_connected(active.slot) {
            return None;
        }
        let mut slot = active.slot;
        for _ in 0..MAX_FRAME_DEPTH {
            let root = tree_root_slot(dom, slot);
            if root == scope {
                return Some(ElementHandle {
                    slot,
                    generation: dom.get(slot)?.generation,
                    doc_id,
                });
            }
            slot = dom.get(root)?.shadow_host?;
        }
        None
    })
}

/// Getter for `shadowRoot.activeElement`.
pub(crate) fn shadow_get_active_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let root = require_live_handle(vm, this)?;
    match active_in_tree(vm, root.doc_id, root.slot)? {
        Some(element) => Ok(JsValue::from_handle(make_element_object(element, vm)?)),
        None => Ok(js_null()),
    }
}

fn document_get_active_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let document = with_doc_dom(vm, doc_id, |state| state.dom.document_slot())?;
    if let Some(element) = active_in_tree(vm, doc_id, document)? {
        return Ok(JsValue::from_handle(make_element_object(element, vm)?));
    }
    let body = with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
    })?;
    match body {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Fire `command` on the element with id `target_id` and run the built-in dialog commands.
pub(crate) fn dispatch_invoker_command(
    vm: &mut Vm,
    source: &ElementHandle,
    command: &str,
    target_id: &str,
) -> EcmaResult<()> {
    let target = with_bridge(vm, |state| {
        state
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(target_id))
            .map(|s| ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id: source.doc_id,
            })
    })?;
    let Some(target_handle) = target else {
        return Ok(());
    };
    let target_obj = JsValue::from_handle(make_element_object(target_handle.clone(), vm)?);
    let source_obj = JsValue::from_handle(make_element_object(source.clone(), vm)?);
    let ev = build_event_object(vm, "command", false, true, None, target_obj)?;
    let cmd_val = js_str(vm, command)?;
    set_prop(vm, ev, "command", cmd_val)?;
    set_prop(vm, ev, "source", source_obj)?;
    let dispatch_fn = vm.get_property(target_obj, "dispatchEvent")?;
    let _ = vm.call_value(dispatch_fn, target_obj, &[JsValue::from_handle(ev)])?;

    let cmd_lower = command.to_ascii_lowercase();
    if cmd_lower == "show-modal" || cmd_lower == "close" {
        with_doc_dom(vm, target_handle.doc_id, |state| {
            if let Some(node) = state.dom.get_mut(target_handle.slot)
                && node.generation == target_handle.generation
                && node.tag().is_some_and(|t| t.eq_ignore_ascii_case("dialog"))
            {
                if cmd_lower == "show-modal" {
                    node.set_attr("open", String::new());
                } else {
                    node.remove_attr("open");
                }
                state.dom_mutated = true;
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;

    #[test]
    fn document_active_element_is_configurable_and_redefinable() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><script>
                var protoDesc = Object.getOwnPropertyDescriptor(Document.prototype, "activeElement");
                var ownDesc = Object.getOwnPropertyDescriptor(document, "activeElement");
                Object.defineProperty(document, "activeElement", {
                    get() { return protoDesc.get.call(this); }
                });
                console.log([
                    !!(protoDesc && protoDesc.configurable),
                    !ownDesc || !!ownDesc.configurable,
                    document.activeElement === document.body
                ].join("|"));
            </script></body></html>"#,
        );
        let out = crate::js::execute_document_scripts(&mut dom, JsLimits::default())
            .expect("activeElement redefine");
        assert_eq!(out.console_logs, vec!["true|true|true"]);
    }
}
