//! Default actions of a click and of the Enter and Space keys.

use browsr_proto::WireModifiers;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::frame_nav::{
    base_url, first_base_attr, navigate_new_tab, navigate_target, scripts_allowed,
};
use super::gesture::{key_click_event, script_click_event};
use super::save_link::{obeys_download_attribute, save_link};
use super::submit::{form_entry_owner, is_disabled, is_submit_button, submit_form};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::make_toggle_event;
use crate::js::ecmar_rt::{get_prop, js_undef};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::events::{
    dispatch_event_args_on_handle, dispatch_event_with_key, dispatch_event_with_options,
    element_dispatch_event,
};
use crate::js::focus_forms::{
    collect_listed_form_controls, commit_user_edit, form_reset, radio_group, set_checkedness,
};
use crate::js::iframe::{read_doc_dom, with_doc_dom};
use crate::js::location::{
    compute_next_href, is_hash_only_change, navigate_to_fragment, validate_script_navigation_url,
};
use crate::js::top_layer::{press_popover_button, run_invoker_command};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Where the document of a link loads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LinkPlace {
    /// The frame that the link names.
    #[default]
    Frame,
    /// New tab in front.
    NewTab,
    /// New tab behind the page.
    BackgroundTab,
    /// File that the browser saves.
    Download,
}

impl LinkPlace {
    /// Return whether the new tab opens behind the page. `None` means that there is no new tab.
    pub(crate) const fn new_tab(self) -> Option<bool> {
        match self {
            Self::Frame | Self::Download => None,
            Self::NewTab => Some(false),
            Self::BackgroundTab => Some(true),
        }
    }
}

/// Return where the mouse button and the modifier keys of `event` send a link.
pub(crate) fn link_place(vm: &mut Vm, event: Handle) -> EcmaResult<LinkPlace> {
    let button = get_prop(vm, event, "button")?;
    let button = vm.to_number(button);
    let mut is_set = |name: &str| -> EcmaResult<bool> {
        let value = get_prop(vm, event, name)?;
        Ok(vm.is_truthy(value))
    };
    let command = if cfg!(target_os = "macos") {
        "metaKey"
    } else {
        "ctrlKey"
    };
    let (is_command, is_shift) = (is_set(command)?, is_set("shiftKey")?);
    if button > 1.0 {
        return Ok(LinkPlace::Frame);
    }
    let is_middle = button == 1.0;
    if is_set("altKey")? && !is_command && !is_shift && !is_middle {
        return Ok(LinkPlace::Download);
    }
    Ok(match (is_command || is_middle, is_shift) {
        (true, false) => LinkPlace::BackgroundTab,
        // A window of its own would hide the page, so the tab comes to the front.
        (true, true) | (false, true) => LinkPlace::NewTab,
        (false, false) => LinkPlace::Frame,
    })
}

/// Follow the link around `target` in a new tab. Do nothing without a link.
pub(crate) fn follow_link_in_tab(
    vm: &mut Vm,
    target: &ElementHandle,
    place: LinkPlace,
) -> EcmaResult<()> {
    let link = with_doc_dom(vm, target.doc_id, |st| {
        let (slot, generation) = link_around(&st.dom, target.slot)?;
        Some(ElementHandle {
            slot,
            generation,
            doc_id: target.doc_id,
        })
    })?;
    match link {
        Some(link) => follow_link(vm, &link, place),
        None => Ok(()),
    }
}

/// Return the link that a click on `slot` follows.
pub fn link_around(dom: &SlabDom, slot: u32) -> Option<(u32, u32)> {
    find_action(dom, slot)
        .filter(|(.., action)| *action == Action::Link)
        .map(|(slot, generation, _)| (slot, generation))
}

/// What a click on an element does when no listener cancels it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Link,
    Button,
    Checkbox,
    Radio,
    Label,
    Summary,
}

fn is_tag(node: &NodeSlot, tag: &str) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn action_of(dom: &SlabDom, node: &NodeSlot) -> Option<Action> {
    let tag = node.tag()?.to_ascii_lowercase();
    match tag.as_str() {
        "a" | "area" => node.attr("href").map(|_| Action::Link),
        "button" => Some(Action::Button),
        "label" => Some(Action::Label),
        "input" => {
            let kind = node.attr("type").unwrap_or_default().trim();
            match kind.to_ascii_lowercase().as_str() {
                "checkbox" => Some(Action::Checkbox),
                "radio" => Some(Action::Radio),
                "submit" | "image" | "reset" | "button" => Some(Action::Button),
                // Other inputs only take the focus. They stop the search for an outer element.
                _ => None,
            }
        }
        "summary" => {
            let parent = dom.get(node.parent)?;
            let first = parent
                .children
                .iter()
                .find(|&&c| dom.get(c).is_some_and(|n| is_tag(n, "summary")));
            (is_tag(parent, "details") && first == Some(&node.slot_index))
                .then_some(Action::Summary)
        }
        _ => None,
    }
}

/// Return the nearest element at or above `slot` that acts on a click.
fn find_action(dom: &SlabDom, slot: u32) -> Option<(u32, u32, Action)> {
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let node = dom.get(cur)?;
        if let Some(action) = action_of(dom, node) {
            return Some((cur, node.generation, action));
        }
        let ends_label = ["input", "select", "textarea"]
            .iter()
            .any(|tag| is_tag(node, tag));
        if ends_label {
            return None;
        }
        cur = if node.parent == NO_NODE {
            node.shadow_host?
        } else {
            node.parent
        };
    }
    None
}

/// Return whether `event_type` on `slot` does something without any page script.
pub(crate) fn has_default_action(dom: &SlabDom, slot: u32, event_type: &str) -> bool {
    event_type == "click" && find_action(dom, slot).is_some()
}

/// Return whether pressing `key` on `slot` does something without any page script.
pub(crate) fn has_key_action(dom: &SlabDom, slot: u32, key: &str) -> bool {
    key_action(dom, slot, key).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    Click,
    ImplicitSubmit,
}

fn key_action(dom: &SlabDom, slot: u32, key: &str) -> Option<KeyAction> {
    let node = dom.get(slot)?;
    if is_disabled(dom, slot) {
        return None;
    }
    let action = action_of(dom, node);
    match (key, action) {
        ("Enter", Some(Action::Link | Action::Button | Action::Summary)) => Some(KeyAction::Click),
        (" ", Some(Action::Button | Action::Checkbox | Action::Radio | Action::Summary)) => {
            Some(KeyAction::Click)
        }
        ("Enter", _) if is_tag(node, "input") => Some(KeyAction::ImplicitSubmit),
        _ => None,
    }
}

/// Dispatch an event that comes from the user or an agent, then run its default action.
///
/// Return whether a listener canceled the event.
pub(crate) fn dispatch_user_event(
    vm: &mut Vm,
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
) -> EcmaResult<bool> {
    if event_type == "click" {
        let place = LinkPlace::default();
        let disabled = with_doc_dom(vm, handle.doc_id, |st| is_disabled(&st.dom, handle.slot))?;
        if disabled {
            return Ok(false);
        }
        let target = handle.clone();
        return click_with_event(vm, &handle, place, |vm| {
            dispatch_event_with_key(target, "click", bubbles, cancelable, key, vm)
        });
    }
    dispatch_event_with_key(handle, event_type, bubbles, cancelable, key, vm)
}

/// Run what pressing `key` on `handle` does when no listener cancels it.
pub(super) fn run_key_action(
    vm: &mut Vm,
    handle: &ElementHandle,
    key: &str,
    modifiers: WireModifiers,
) -> EcmaResult<()> {
    match with_doc_dom(vm, handle.doc_id, |st| {
        key_action(&st.dom, handle.slot, key)
    })? {
        Some(KeyAction::Click) if modifiers == WireModifiers::default() => {
            click_element(vm, handle).map(|_| ())
        }
        // The keys of the click choose where a link opens.
        Some(KeyAction::Click) => {
            let event = JsValue::from_handle(key_click_event(vm, modifiers)?);
            dispatch_event_args_on_handle(vm, handle.clone(), &[event]).map(|_| ())
        }
        Some(KeyAction::ImplicitSubmit) => implicit_submit(vm, handle),
        None => Ok(()),
    }
}

/// Implementation of `element.click()`.
pub(crate) fn element_click(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    if with_doc_dom(vm, handle.doc_id, |st| is_disabled(&st.dom, handle.slot))? {
        return Ok(js_undef());
    }
    let event = script_click_event(vm)?;
    // why: a listener can click its own element, and the web standard ignores that click.
    let is_running = with_bridge(vm, |state| {
        let is_running = state.running_clicks.contains(&handle);
        if !is_running {
            state.running_clicks.push(handle.clone());
        }
        is_running
    })?;
    if is_running {
        return Ok(js_undef());
    }
    let result = dispatch_event_args_on_handle(vm, handle.clone(), &[JsValue::from_handle(event)]);
    with_bridge(vm, |state| {
        state.running_clicks.retain(|running| *running != handle);
    })?;
    result.map(|_| js_undef())
}

/// Click `handle`. Return whether a listener canceled the click.
pub(crate) fn click_element(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<bool> {
    dispatch_user_event(vm, handle.clone(), "click", true, true, None)
}

/// Dispatch a click on `target` through `dispatch`, then run the default action of the click.
///
/// `dispatch` returns whether a listener canceled the event.
pub(crate) fn click_with_event(
    vm: &mut Vm,
    target: &ElementHandle,
    place: LinkPlace,
    dispatch: impl FnOnce(&mut Vm) -> EcmaResult<bool>,
) -> EcmaResult<bool> {
    let found = with_doc_dom(vm, target.doc_id, |st| {
        let (slot, generation, action) = find_action(&st.dom, target.slot)?;
        (!is_disabled(&st.dom, slot)).then_some((
            ElementHandle {
                slot,
                generation,
                doc_id: target.doc_id,
            },
            action,
        ))
    })?;
    let Some((element, action)) = found else {
        return dispatch(vm);
    };
    // A checkbox changes before the listeners run, so they read the new state.
    let previous = toggle(vm, &element, action)?;
    let prevented = match dispatch(vm) {
        Ok(prevented) => prevented,
        Err(err) => {
            restore(vm, &element, previous)?;
            return Err(err);
        }
    };
    if prevented {
        restore(vm, &element, previous)?;
        return Ok(true);
    }
    let alive = with_doc_dom(vm, element.doc_id, |st| {
        st.dom
            .get_checked(element.slot, element.generation)
            .is_some()
    })?;
    if alive {
        match action {
            Action::Link => follow_link(vm, &element, place)?,
            _ => run_action(vm, &element, target, action, place, !previous.is_empty())?,
        }
    }
    Ok(false)
}

/// Checked states before a click: `(slot, generation, state)`.
type CheckedStates = Vec<(u32, u32, Option<bool>)>;

/// Change the checked state for a click. Return the old states, or nothing when none changed.
fn toggle(vm: &mut Vm, element: &ElementHandle, action: Action) -> EcmaResult<CheckedStates> {
    let next = match action {
        Action::Checkbox | Action::Radio => with_doc_dom(vm, element.doc_id, |st| {
            let node = st.dom.get(element.slot)?;
            let checked = node.is_checked();
            if action == Action::Radio && checked {
                return None;
            }
            let slots = if action == Action::Radio {
                radio_group(&st.dom, element.slot)
            } else {
                vec![element.slot]
            };
            let states = slots
                .into_iter()
                .filter_map(|slot| st.dom.get(slot).map(|n| (slot, n.generation, n.checked)))
                .collect::<Vec<_>>();
            Some((states, !checked))
        })?,
        _ => None,
    };
    let Some((states, checked)) = next else {
        return Ok(Vec::new());
    };
    set_checkedness(vm, element, checked)?;
    Ok(states)
}

fn restore(vm: &mut Vm, element: &ElementHandle, states: CheckedStates) -> EcmaResult<()> {
    if states.is_empty() {
        return Ok(());
    }
    with_doc_dom(vm, element.doc_id, |st| {
        for (slot, generation, checked) in states {
            if let Some(node) = st.dom.get_mut(slot)
                && node.generation == generation
            {
                node.checked = checked;
            }
        }
        st.dom.bump_mutation_epoch();
        st.dom_mutated = true;
    })
}

fn run_action(
    vm: &mut Vm,
    element: &ElementHandle,
    target: &ElementHandle,
    action: Action,
    place: LinkPlace,
    checked_changed: bool,
) -> EcmaResult<()> {
    match action {
        Action::Link => follow_link(vm, element, place),
        Action::Button => press_button(vm, element, place),
        Action::Checkbox | Action::Radio => {
            let connected =
                with_doc_dom(vm, element.doc_id, |st| st.dom.is_connected(element.slot))?;
            if checked_changed && connected {
                dispatch_event_with_options(element.clone(), "input", true, false, vm)?;
                dispatch_event_with_options(element.clone(), "change", true, false, vm)?;
            }
            Ok(())
        }
        Action::Label => match labeled_control(vm, element)? {
            Some(control) if control.slot != target.slot => click_element(vm, &control).map(|_| ()),
            _ => Ok(()),
        },
        Action::Summary => toggle_details(vm, element),
    }
}

/// Return the control that `label` names in `for`, or its first control inside.
fn labeled_control(vm: &Vm, label: &ElementHandle) -> EcmaResult<Option<ElementHandle>> {
    let is_labelable = |n: &NodeSlot| {
        [
            "button", "input", "meter", "output", "progress", "select", "textarea",
        ]
        .iter()
        .any(|tag| is_tag(n, tag))
            && !n
                .attr("type")
                .is_some_and(|t| is_tag(n, "input") && t.eq_ignore_ascii_case("hidden"))
    };
    read_doc_dom(vm, label.doc_id, |st| {
        let node = st.dom.get(label.slot)?;
        let found = if let Some(id) = node.attr("for") {
            st.dom.iter_slots().find(|n| {
                !id.is_empty() && n.attr("id") == Some(id) && st.dom.is_connected(n.slot_index)
            })
        } else {
            let mut stack: Vec<u32> = node.children.iter().rev().copied().collect();
            let mut found = None;
            while let Some(slot) = stack.pop() {
                let Some(child) = st.dom.get(slot) else {
                    continue;
                };
                if is_labelable(child) {
                    found = Some(child);
                    break;
                }
                stack.extend(child.children.iter().rev().copied());
            }
            found
        };
        found.filter(|n| is_labelable(n)).map(|n| ElementHandle {
            slot: n.slot_index,
            generation: n.generation,
            doc_id: label.doc_id,
        })
    })
}

fn toggle_details(vm: &mut Vm, summary: &ElementHandle) -> EcmaResult<()> {
    let toggled = with_doc_dom(vm, summary.doc_id, |st| {
        let details = st.dom.get(summary.slot)?.parent;
        let node = st.dom.get_mut(details)?;
        let was_open = node.attr("open").is_some();
        if was_open {
            node.remove_attr("open");
        } else {
            node.set_attr("open", String::new());
        }
        let generation = node.generation;
        st.dom.bump_mutation_epoch();
        st.dom_mutated = true;
        let handle = ElementHandle {
            slot: details,
            generation,
            doc_id: summary.doc_id,
        };
        Some((handle, was_open))
    })?;
    let Some((details, was_open)) = toggled else {
        return Ok(());
    };
    let (old, new) = if was_open {
        ("open", "closed")
    } else {
        ("closed", "open")
    };
    let event = make_toggle_event(vm, "toggle", old, new, false)?;
    let target = JsValue::from_handle(make_element_object(details, vm)?);
    element_dispatch_event(vm, target, &[event])?;
    Ok(())
}

fn press_button(vm: &mut Vm, button: &ElementHandle, place: LinkPlace) -> EcmaResult<()> {
    let info = with_doc_dom(vm, button.doc_id, |st| {
        let node = st.dom.get(button.slot)?;
        let form = form_entry_owner(&st.dom, button);
        let resets = node
            .attr("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("reset"));
        Some((form, is_submit_button(node), resets))
    })?;
    let Some((form, submits, resets)) = info else {
        return Ok(());
    };
    match form {
        Some(form) if resets => form_reset(vm, &form),
        Some(form) if submits => submit_form(vm, &form, Some(button), place),
        _ if run_invoker_command(vm, button)? => Ok(()),
        _ => press_popover_button(vm, button),
    }
}

fn follow_link(vm: &mut Vm, link: &ElementHandle, place: LinkPlace) -> EcmaResult<()> {
    let Some((href, base, document_url, target, referrer_policy, rel, name)) =
        with_doc_dom(vm, link.doc_id, |st| {
            let node = st.dom.get(link.slot)?;
            let href = node.attr("href")?.trim().to_owned();
            let target = node
                .attr("target")
                .map(str::to_owned)
                .or_else(|| first_base_attr(&st.dom, "target"))
                .unwrap_or_default();
            let document_url = st
                .document_base_url_for(link.doc_id)
                .unwrap_or("about:blank")
                .to_owned();
            let referrer_policy = crate::js::referrer::element_referrer_policy(&st.dom, link.slot);
            Some((
                href,
                base_url(st, link.doc_id),
                document_url,
                target,
                referrer_policy,
                node.attr("rel").unwrap_or_default().to_owned(),
                node.attr("download").map(str::to_owned),
            ))
        })?
    else {
        return Ok(());
    };
    if let Some(script) = crate::js::realm_ops::extract_javascript_href(&href) {
        return run_script_link(vm, link.doc_id, &script);
    }
    let next = compute_next_href(&base, href);
    let obeys = name.is_some() && {
        let origin = with_bridge(vm, |st| st.document_origin_for(link.doc_id))?;
        obeys_download_attribute(&origin, &next)
    };
    if place == LinkPlace::Download || obeys {
        return save_link(
            vm,
            link.doc_id,
            next,
            name.filter(|_| obeys),
            referrer_policy,
        );
    }
    let own_frame = place == LinkPlace::Frame && {
        let target = target.trim();
        target.is_empty() || target.eq_ignore_ascii_case("_self")
    };
    if own_frame && next.contains('#') && is_hash_only_change(&document_url, &next) {
        return crate::js::child_realm::with_doc_realm(vm, link.doc_id, |vm| {
            navigate_to_fragment(vm, next, false)
        });
    }
    let Some(url) = validate_script_navigation_url(&base, &next) else {
        return Ok(());
    };
    let Some(in_background) = place.new_tab() else {
        return navigate_target(vm, link.doc_id, &target, url, None, referrer_policy, &rel);
    };
    let policy = if rel
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case("noreferrer"))
    {
        "no-referrer"
    } else {
        referrer_policy
    };
    navigate_new_tab(vm, link.doc_id, url, None, policy, in_background)
}

/// Run the script of a `javascript:` link. An error goes to `window.onerror`.
fn run_script_link(vm: &mut Vm, doc_id: Option<u32>, script: &str) -> EcmaResult<()> {
    if !scripts_allowed(vm, doc_id)? {
        return Ok(());
    }
    crate::js::child_realm::with_doc_realm(vm, doc_id, |vm| {
        let result = vm.eval_source(script);
        crate::js::uncaught::or_report(vm, doc_id, result).map(|_| ())
    })
}

/// Submit the form of `input` for the Enter key.
fn implicit_submit(vm: &mut Vm, input: &ElementHandle) -> EcmaResult<()> {
    commit_user_edit(vm, input)?;
    let found = with_doc_dom(vm, input.doc_id, |st| {
        let form = form_entry_owner(&st.dom, input)?;
        let button = st
            .dom
            .iter_slots()
            .filter(|n| is_submit_button(n))
            .map(|n| n.slot_index)
            .collect::<Vec<_>>();
        let controls = collect_listed_form_controls(&st.dom, form.slot, form.doc_id);
        let default = controls
            .iter()
            .map(|(h, _, _)| h.clone())
            .find(|h| button.contains(&h.slot));
        let text_fields = controls
            .iter()
            .filter_map(|(h, _, _)| st.dom.get(h.slot))
            .filter(|n| is_tag(n, "input") && blocks_implicit_submit(n))
            .count();
        let default_disabled = default
            .as_ref()
            .is_some_and(|h| is_disabled(&st.dom, h.slot));
        Some((form, default, default_disabled, text_fields))
    })?;
    let Some((form, default, default_disabled, text_fields)) = found else {
        return Ok(());
    };
    match default {
        Some(_) if default_disabled => Ok(()),
        Some(button) => click_element(vm, &button).map(|_| ()),
        None if text_fields <= 1 => submit_form(vm, &form, None, LinkPlace::Frame),
        None => Ok(()),
    }
}

/// Return whether two inputs of this kind stop Enter from submitting a form without a button.
fn blocks_implicit_submit(node: &NodeSlot) -> bool {
    const OTHER_KINDS: [&str; 10] = [
        "checkbox", "radio", "hidden", "file", "range", "color", "button", "submit", "reset",
        "image",
    ];
    let kind = node.attr("type").unwrap_or_default().trim();
    !OTHER_KINDS.iter().any(|k| kind.eq_ignore_ascii_case(k))
}
