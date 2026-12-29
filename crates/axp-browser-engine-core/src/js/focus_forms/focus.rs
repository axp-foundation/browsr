//! Focus Manager (`FocusState`, `focus()`, `blur()`, `activeElement`, `hasFocus()`)
//! and Invoker Commands (`command` / `commandfor`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::dom_tools::{SelectionRoot, SelectionState};
use crate::css::{Display, StyleMap};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::activation::is_focusable;
use crate::js::doc_layout_cache::compute_doc_layout_and_styles;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_ranges::read_range;
use crate::js::ecmar_rt::{
    define_accessor, define_method, get_vm_data, get_vm_data_mut, js_bool, js_null, js_str,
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
    has_focus: bool,
    /// Element that receives key input.
    current: Option<ElementHandle>,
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
    To(ElementHandle),
}

const MAX_FRAME_DEPTH: usize = 64;
const MAX_DISPLAY_HOPS: usize = 512;

impl FocusState {
    pub(crate) fn new() -> Self {
        Self {
            has_focus: true,
            ..Self::default()
        }
    }
}

/// Remove focused element tracking for torn-down child iframe `doc_id`.
pub(crate) fn evict_doc_focus(vm: &mut Vm, doc_id: u32) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        state.active.remove(&Some(doc_id));
        for slot in [&mut state.current, &mut state.edited] {
            slot.take_if(|h| h.doc_id == Some(doc_id));
        }
    }
    super::editing::evict_doc_input_selection(vm, doc_id);
    super::interaction::evict_doc_interaction(vm, doc_id);
}

/// Return the currently focused element handle for `doc_id`, if any.
pub(super) fn active_element_for_doc(vm: &Vm, doc_id: Option<u32>) -> Option<ElementHandle> {
    get_vm_data::<FocusState>(vm).and_then(|s| s.active.get(&doc_id).cloned())
}

/// Return `true` if `slot` or any ancestor (crossing shadow boundaries) has `display: none`.
fn is_display_none_chain(dom: &SlabDom, styles: &StyleMap, slot: u32) -> bool {
    let mut cur = slot;
    for _ in 0..MAX_DISPLAY_HOPS {
        if styles.get(&cur).is_some_and(|s| s.display == Display::None) {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        cur = if node.parent == NO_NODE {
            let Some(host) = node.shadow_host else {
                return false;
            };
            host
        } else {
            node.parent
        };
    }
    false
}

/// Clear focus for `doc_id` without firing `blur`/`focusout` (HTML focus fixup rule).
fn clear_focus_fixup(vm: &mut Vm, doc_id: Option<u32>, expected: &ElementHandle) {
    if let Some(state) = get_vm_data_mut::<FocusState>(vm) {
        if state.active.get(&doc_id) == Some(expected) {
            state.active.remove(&doc_id);
        }
        if state.current.as_ref() == Some(expected) {
            state.current = None;
        }
        state.change = FocusChange::Cleared;
    }
}

/// Return the active focused element handle for `doc_id`, running focus fixup if it is detached
/// or hidden by `display: none` (directly or via an ancestor).
pub(crate) fn active_focused_handle_for_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
) -> EcmaResult<Option<ElementHandle>> {
    let Some(handle) = active_element_for_doc(vm, doc_id) else {
        return Ok(None);
    };
    let is_live = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
            && state.dom.is_connected(handle.slot)
    })?;
    if !is_live {
        clear_focus_fixup(vm, doc_id, &handle);
        return Ok(None);
    }
    let hidden = compute_doc_layout_and_styles(vm, handle.doc_id, |dom, _, styles| {
        is_display_none_chain(dom, styles, handle.slot)
    })?;
    if hidden {
        clear_focus_fixup(vm, doc_id, &handle);
        return Ok(None);
    }
    Ok(Some(handle))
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
    crate::js::ecmar_rt::init_vm_data(vm, FocusState::new());
    define_method(vm, el_proto, "focus", Box::new(element_focus))?;
    define_method(vm, el_proto, "blur", Box::new(element_blur))?;
    define_accessor(
        vm,
        doc,
        "activeElement",
        Some(Box::new(document_get_active_element)),
        None,
    )?;
    define_method(vm, doc, "hasFocus", Box::new(document_has_focus))?;
    Ok(())
}

fn element_focus(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let focusable = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.is_connected(handle.slot) && is_focusable(&state.dom, handle.slot)
    })?;
    if focusable {
        let hidden = compute_doc_layout_and_styles(vm, handle.doc_id, |dom, _, styles| {
            is_display_none_chain(dom, styles, handle.slot)
        })?;
        if !hidden {
            focus_element(vm, &handle)?;
        }
    }
    Ok(js_undef())
}

fn element_blur(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if active_element_for_doc(vm, handle.doc_id).as_ref() == Some(&handle) {
        blur_document(vm, handle.doc_id)?;
    }
    Ok(js_undef())
}

/// Move the focus to `handle` and fire `blur`, `focusout`, `focus`, and `focusin`.
pub(crate) fn focus_element(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<()> {
    let Some(state) = get_vm_data_mut::<FocusState>(vm) else {
        return Ok(());
    };
    if state.current.as_ref() == Some(handle) {
        return Ok(());
    }
    let previous = state.current.replace(handle.clone());
    state.active.insert(handle.doc_id, handle.clone());
    state.has_focus = true;
    state.change = FocusChange::To(handle.clone());
    if let Some(old) = previous {
        fire_blur(vm, &old)?;
    }
    if active_element_for_doc(vm, handle.doc_id).as_ref() != Some(handle) {
        // A `blur` listener moved the focus somewhere else.
        return Ok(());
    }
    mark_iframes_active(vm, handle.doc_id)?;
    dispatch_event_with_options(handle.clone(), "focus", false, false, vm)?;
    dispatch_event_with_options(handle.clone(), "focusin", true, false, vm)?;
    Ok(())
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
    match current.or(active) {
        Some(old) => fire_blur(vm, &old),
        None => Ok(()),
    }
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

fn document_get_active_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    if let Some(handle) = active_focused_handle_for_doc(vm, doc_id)? {
        return Ok(JsValue::from_handle(make_element_object(handle, vm)?));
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

fn document_has_focus(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let focused = get_vm_data::<FocusState>(vm).is_none_or(|s| s.has_focus);
    Ok(js_bool(focused))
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
            r##"<!doctype html><html><body><script>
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

    #[test]
    fn focus_matches_and_closest_track_active_element() {
        let mut dom = parse_html_chunked(
            r##"<!doctype html><html><body>
                <div id="outer"><div id="mid"><input id="field"></div></div>
                <div id="other"></div>
                <script>
                    var outer = document.getElementById("outer");
                    var mid = document.getElementById("mid");
                    var field = document.getElementById("field");
                    var other = document.getElementById("other");
                    field.focus();
                    console.log([
                        field.matches(":focus"),
                        field.matches(":focus-visible"),
                        field.matches(":focus-within"),
                        mid.matches(":focus-within"),
                        outer.matches(":focus-within"),
                        outer.webkitMatchesSelector(":focus-within"),
                        field.closest("#outer:focus-within") === outer,
                        other.matches(":focus-within"),
                        mid.matches(":focus")
                    ].join("|"));
                </script>
            </body></html>"##,
        );
        let out = crate::js::execute_document_scripts(&mut dom, JsLimits::default())
            .expect("focus matches");
        assert_eq!(
            out.console_logs,
            vec!["true|true|true|true|true|true|true|false|false"]
        );
    }

    #[test]
    fn focus_fixup_clears_focus_when_element_becomes_display_none() {
        let mut dom = parse_html_chunked(
            r##"<!doctype html><html><body>
                <div id="outer"><input id="field"></div>
                <script>
                    var outer = document.getElementById("outer");
                    var field = document.getElementById("field");
                    var blurs = 0;
                    field.addEventListener("blur", function() { blurs++; });
                    field.addEventListener("focusout", function() { blurs++; });
                    field.focus();
                    var before = outer.matches(":focus-within") && field.matches(":focus");
                    field.style.display = "none";
                    var afterHide = [
                        document.activeElement === document.body,
                        field.matches(":focus"),
                        field.matches(":focus-within"),
                        outer.matches(":focus-within"),
                        blurs
                    ].join("|");
                    field.style.display = "block";
                    var afterShow = outer.matches(":focus-within") || field.matches(":focus");
                    console.log([before, afterHide, afterShow].join("||"));
                </script>
            </body></html>"##,
        );
        let out = crate::js::execute_document_scripts(&mut dom, JsLimits::default())
            .expect("focus fixup self");
        assert_eq!(out.console_logs, vec!["true||true|false|false|false|0||false"]);
    }

    #[test]
    fn focus_fixup_clears_focus_when_ancestor_becomes_display_none() {
        let mut dom = parse_html_chunked(
            r##"<!doctype html><html><head><style>.hide { display: none; }</style></head><body>
                <div id="outer"><div id="mid"><input id="field"></div></div>
                <script>
                    var outer = document.getElementById("outer");
                    var mid = document.getElementById("mid");
                    var field = document.getElementById("field");
                    var blurs = 0;
                    field.addEventListener("blur", function() { blurs++; });
                    field.addEventListener("focusout", function() { blurs++; });
                    field.focus();
                    var before = outer.matches(":focus-within") && mid.matches(":focus-within");
                    outer.className = "hide";
                    var after = [
                        document.activeElement === document.body,
                        field.matches(":focus"),
                        field.matches(":focus-within"),
                        mid.matches(":focus-within"),
                        outer.matches(":focus-within"),
                        document.documentElement.matches(":focus-within"),
                        blurs
                    ].join("|");
                    console.log([before, after].join("||"));
                </script>
            </body></html>"##,
        );
        let out = crate::js::execute_document_scripts(&mut dom, JsLimits::default())
            .expect("focus fixup ancestor");
        assert_eq!(
            out.console_logs,
            vec!["true||true|false|false|false|false|false|0"]
        );
    }

    #[test]
    fn focus_ignores_display_none_element() {
        let mut dom = parse_html_chunked(
            r##"<!doctype html><html><body>
                <div id="outer"><input id="field" style="display: none"></div>
                <script>
                    var outer = document.getElementById("outer");
                    var field = document.getElementById("field");
                    field.focus();
                    console.log([
                        document.activeElement === document.body,
                        field.matches(":focus"),
                        outer.matches(":focus-within")
                    ].join("|"));
                </script>
            </body></html>"##,
        );
        let out = crate::js::execute_document_scripts(&mut dom, JsLimits::default())
            .expect("focus hidden");
        assert_eq!(out.console_logs, vec!["true|false|false"]);
    }
}
