//! Form submission: entry list, validation, `submit` event, and navigation.

use ecmar::{EcmaResult, JsValue, Vm};

use super::click::LinkPlace;
use super::encode::{Encoding, FormEntry, get_url, post_body};
use super::frame_nav::{
    base_url, first_base_attr, navigate_new_tab, navigate_target, sandbox_allows,
};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};
use crate::js::ecmar_rt::{alloc_object, arg, js_str, js_undef, set_prop, type_error};
use crate::js::element::{
    ElementHandle, collect_select_options, make_element_object, require_live_handle,
};
use crate::js::events::element_dispatch_event;
use crate::js::focus_forms::{find_form_owner_slot, node_value_string};
use crate::js::iframe::{read_doc_dom, with_doc_dom};
use crate::js::location::{compute_next_href, validate_script_navigation_url};

const MAX_SUBMITTED_FORMS: usize = 64;
const MAX_ANCESTOR_HOPS: usize = 512;

fn is_tag(node: &NodeSlot, tag: &str) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn input_type(node: &NodeSlot) -> String {
    node.attr("type")
        .map(|t| t.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Return whether a click on `node` submits its form.
pub(crate) fn is_submit_button(node: &NodeSlot) -> bool {
    let kind = input_type(node);
    if is_tag(node, "button") {
        // A button with a command does not send the form unless it says so.
        let has_command = node.attr("command").is_some() || node.attr("commandfor").is_some();
        if has_command && node.attr("type").is_none() {
            return false;
        }
        return kind != "button" && kind != "reset";
    }
    is_tag(node, "input") && (kind == "submit" || kind == "image")
}

/// Return the form that owns `control`.
pub(super) fn form_entry_owner(dom: &SlabDom, control: &ElementHandle) -> Option<ElementHandle> {
    let slot = find_form_owner_slot(dom, control.slot)?;
    Some(ElementHandle {
        slot,
        generation: dom.get(slot)?.generation,
        doc_id: control.doc_id,
    })
}

/// Return whether the control in `slot` is disabled, by itself or by a `<fieldset>`.
pub(crate) fn is_disabled(dom: &SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    let is_control = ["button", "input", "select", "textarea", "fieldset"]
        .iter()
        .any(|tag| is_tag(node, tag));
    if !is_control {
        return false;
    }
    if node.disabled {
        return true;
    }
    let (mut child, mut cur) = (slot, node.parent);
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(parent) = (cur != NO_NODE).then(|| dom.get(cur)).flatten() else {
            return false;
        };
        if is_tag(parent, "fieldset") && parent.disabled {
            let first_legend = parent
                .children
                .iter()
                .copied()
                .find(|&c| dom.get(c).is_some_and(|n| is_tag(n, "legend")));
            if first_legend != Some(child) {
                return true;
            }
        }
        (child, cur) = (cur, parent.parent);
    }
    false
}

/// Entry of one control. A custom element keeps its value outside the DOM.
enum Candidate {
    Entry(FormEntry),
    Custom(String, ElementHandle),
}

fn collect_control(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    node: &NodeSlot,
    is_submitter: bool,
    out: &mut Vec<Candidate>,
) {
    let Some(tag) = node.tag().map(str::to_ascii_lowercase) else {
        return;
    };
    if node.disabled || is_disabled(dom, node.slot_index) {
        return;
    }
    let name = node.attr("name").unwrap_or_default().to_owned();
    let handle = ElementHandle {
        slot: node.slot_index,
        generation: node.generation,
        doc_id,
    };
    let mut push = |name: String, value: String| {
        out.push(Candidate::Entry(FormEntry::Text(name, value)));
    };
    let kind = input_type(node);
    if tag == "input" && kind == "image" {
        if is_submitter {
            let prefix = if name.is_empty() {
                String::new()
            } else {
                format!("{name}.")
            };
            push(format!("{prefix}x"), "0".to_owned());
            push(format!("{prefix}y"), "0".to_owned());
        }
        return;
    }
    if name.is_empty() {
        return;
    }
    match tag.as_str() {
        "button" if is_submitter => push(name, node_value_string(dom, &handle)),
        "input" => match kind.as_str() {
            "submit" if is_submitter => push(name, node_value_string(dom, &handle)),
            "submit" | "button" | "reset" => {}
            "checkbox" | "radio" => {
                if node.is_checked() {
                    let value = node.value.as_deref().or_else(|| node.attr("value"));
                    push(name, value.unwrap_or("on").to_owned());
                }
            }
            "file" => out.push(Candidate::Entry(FormEntry::EmptyFile(name))),
            _ => push(name, node_value_string(dom, &handle)),
        },
        "textarea" => {
            let value = node
                .value
                .clone()
                .unwrap_or_else(|| dom.text_content(node.slot_index));
            push(name, value);
        }
        "select" => {
            for value in selected_values(vm, dom, &handle) {
                push(name.clone(), value);
            }
        }
        _ if tag.contains('-') => out.push(Candidate::Custom(name, handle)),
        _ => {}
    }
}

fn selected_values(vm: &Vm, dom: &SlabDom, select: &ElementHandle) -> Vec<String> {
    let options = collect_select_options(dom, select.slot, select.doc_id);
    let multiple = dom
        .get(select.slot)
        .is_some_and(|n| n.attr("multiple").is_some());
    let chosen: Vec<&ElementHandle> = if multiple {
        options
            .iter()
            .filter(|h| crate::js::select_proxy::is_option_selected(vm, dom, h))
            .collect()
    } else {
        let index =
            crate::js::select_proxy::resolve_select_selected_index(vm, dom, select, &options);
        usize::try_from(index)
            .ok()
            .and_then(|i| options.get(i))
            .into_iter()
            .collect()
    };
    chosen
        .into_iter()
        .filter(|h| dom.get(h.slot).is_some_and(|n| !n.disabled))
        .map(|h| node_value_string(dom, h))
        .collect()
}

/// Build the entry list of `form` in tree order.
pub(crate) fn form_entries(
    vm: &mut Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
) -> EcmaResult<Vec<FormEntry>> {
    let shared: &Vm = vm;
    let candidates = read_doc_dom(shared, form.doc_id, |state| {
        let dom = &state.dom;
        let mut out = Vec::new();
        if !dom
            .get_checked(form.slot, form.generation)
            .is_some_and(|n| is_tag(n, "form"))
        {
            return out;
        }
        let mut root = form.slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            match dom.get(root).map(|n| n.parent) {
                Some(parent) if parent != NO_NODE => root = parent,
                _ => break,
            }
        }
        let mut stack = vec![root];
        while let Some(slot) = stack.pop() {
            let Some(node) = dom.get(slot) else {
                continue;
            };
            if is_tag(node, "datalist") {
                continue;
            }
            if find_form_owner_slot(dom, slot) == Some(form.slot) {
                let is_submitter = submitter.is_some_and(|s| s.slot == slot);
                collect_control(shared, dom, form.doc_id, node, is_submitter, &mut out);
            }
            stack.extend(node.children.iter().rev().copied());
        }
        out
    })?;
    Ok(candidates
        .into_iter()
        .filter_map(|candidate| match candidate {
            Candidate::Entry(entry) => Some(entry),
            Candidate::Custom(name, handle) => {
                crate::js::dom_extras::form_associated_value(vm, &handle)
                    .map(|value| FormEntry::Text(name, value))
            }
        })
        .collect())
}

fn read_form(vm: &Vm, this: JsValue) -> EcmaResult<ElementHandle> {
    let handle = require_live_handle(vm, this)?;
    let is_form = read_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| is_tag(n, "form"))
    })?;
    if is_form {
        Ok(handle)
    } else {
        Err(type_error("Illegal invocation"))
    }
}

/// Implementation of `form.submit()`: no validation and no `submit` event.
pub(crate) fn form_submit(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let form = read_form(vm, this)?;
    navigate_form(vm, &form, None, LinkPlace::Frame)?;
    Ok(js_undef())
}

/// Implementation of `form.requestSubmit(submitter)`.
pub(crate) fn form_request_submit(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let form = read_form(vm, this)?;
    let submitter = crate::js::web_std::validate_submitter(vm, Some(&form), arg(args, 0))?;
    submit_form(vm, &form, submitter.as_ref(), LinkPlace::Frame)?;
    Ok(js_undef())
}

/// Submit `form` for the user: check it, fire `submit`, and load the result at `place`.
pub(super) fn submit_form(
    vm: &mut Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
    place: LinkPlace,
) -> EcmaResult<()> {
    if !sandbox_allows(vm, form.doc_id, "allow-forms")? {
        return Ok(());
    }
    let skip_validation = with_doc_dom(vm, form.doc_id, |state| {
        let has = |h: &ElementHandle, attr: &str| {
            state
                .dom
                .get(h.slot)
                .is_some_and(|n| n.attr(attr).is_some())
        };
        has(form, "novalidate") || submitter.is_some_and(|s| has(s, "formnovalidate"))
    })?;
    if !skip_validation && !crate::js::focus_forms::form_is_valid(vm, form)? {
        return Ok(());
    }
    if fire_submit_event(vm, form, submitter)? {
        navigate_form(vm, form, submitter, place)?;
    }
    Ok(())
}

/// Fire `submit`. Return `false` when a listener canceled it.
fn fire_submit_event(
    vm: &mut Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
) -> EcmaResult<bool> {
    let target = JsValue::from_handle(make_element_object(form.clone(), vm)?);
    let submitter = match submitter {
        Some(h) => JsValue::from_handle(make_element_object(h.clone(), vm)?),
        None => JsValue::null(),
    };
    let init = alloc_object(vm)?;
    set_prop(vm, init, "bubbles", JsValue::from_bool(true))?;
    set_prop(vm, init, "cancelable", JsValue::from_bool(true))?;
    set_prop(vm, init, "submitter", submitter)?;
    let ctor = vm
        .get_global("SubmitEvent")
        .ok_or_else(|| type_error("SubmitEvent is not available"))?;
    let kind = js_str(vm, "submit")?;
    let event = crate::js::dom_extras::construct_js(vm, ctor, &[kind, JsValue::from_handle(init)])?;
    let proceed = element_dispatch_event(vm, target, &[event])?;
    Ok(vm.is_truthy(proceed))
}

/// Request fields of a submission.
struct Request {
    action: String,
    method: String,
    encoding: Encoding,
    target: String,
}

fn read_request(
    vm: &Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
) -> EcmaResult<Option<Request>> {
    read_doc_dom(vm, form.doc_id, |state| {
        let node = state.dom.get_checked(form.slot, form.generation)?;
        if !state.dom.is_connected(form.slot) {
            return None;
        }
        let button = submitter.and_then(|s| state.dom.get(s.slot));
        let field = |on_button: &str, on_form: &str| {
            button
                .and_then(|b| b.attr(on_button))
                .or_else(|| node.attr(on_form))
        };
        let raw_action = field("formaction", "action").unwrap_or_default().trim();
        let action = if raw_action.is_empty() {
            state
                .document_base_url_for(form.doc_id)
                .unwrap_or_default()
                .to_owned()
        } else {
            compute_next_href(&base_url(state, form.doc_id), raw_action.to_owned())
        };
        Some(Request {
            action,
            method: field("formmethod", "method")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase(),
            encoding: Encoding::from_attr(field("formenctype", "enctype")),
            target: field("formtarget", "target")
                .map(str::to_owned)
                .or_else(|| first_base_attr(&state.dom, "target"))
                .unwrap_or_default(),
        })
    })
}

fn navigate_form(
    vm: &mut Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
    place: LinkPlace,
) -> EcmaResult<()> {
    if !sandbox_allows(vm, form.doc_id, "allow-forms")? {
        return Ok(());
    }
    let Some(request) = read_request(vm, form, submitter)? else {
        return Ok(());
    };
    if request.method == "dialog" {
        return close_dialog(vm, form, submitter);
    }
    with_doc_dom(vm, form.doc_id, |state| {
        if state.submitted_forms.len() < MAX_SUBMITTED_FORMS {
            let key = state
                .dom
                .get(form.slot)
                .and_then(|n| n.attr("id"))
                .filter(|id| !id.is_empty())
                .map_or_else(|| format!("slot:{}", form.slot), str::to_owned);
            state.submitted_forms.push(key);
        }
    })?;
    let entries = form_entries(vm, form, submitter)?;
    let Some(action) = validate_script_navigation_url(&request.action, &request.action) else {
        return Ok(());
    };
    let (url, post) = if request.method == "post" {
        let Some(post) = post_body(&entries, request.encoding) else {
            return Err(type_error("The form data is larger than 8 MiB."));
        };
        (action, Some(post))
    } else {
        let Some(url) = get_url(&action, &entries) else {
            return Ok(());
        };
        (url, None)
    };
    let (referrer_policy, rel) = with_doc_dom(vm, form.doc_id, |st| {
        let rel = st.dom.get(form.slot).and_then(|node| node.attr("rel"));
        (
            crate::js::referrer::element_referrer_policy(&st.dom, form.slot),
            rel.unwrap_or_default().to_owned(),
        )
    })?;
    if let Some(in_background) = place.new_tab() {
        return navigate_new_tab(vm, form.doc_id, url, post, referrer_policy, in_background);
    }
    navigate_target(
        vm,
        form.doc_id,
        &request.target,
        url,
        post,
        referrer_policy,
        &rel,
    )
}

/// Close the `<dialog>` around `form` with the value of `submitter`.
fn close_dialog(
    vm: &mut Vm,
    form: &ElementHandle,
    submitter: Option<&ElementHandle>,
) -> EcmaResult<()> {
    let found = with_doc_dom(vm, form.doc_id, |state| {
        let mut cur = state.dom.get(form.slot)?.parent;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let node = state.dom.get(cur)?;
            if is_tag(node, "dialog") {
                node.attr("open")?;
                let value = submitter
                    .and_then(|s| state.dom.get(s.slot))
                    .and_then(|n| n.attr("value"))
                    .map(str::to_owned);
                let dialog = ElementHandle {
                    slot: cur,
                    generation: node.generation,
                    doc_id: form.doc_id,
                };
                return Some((dialog, value));
            }
            cur = node.parent;
        }
        None
    })?;
    let Some((dialog, value)) = found else {
        return Ok(());
    };
    let dialog = JsValue::from_handle(make_element_object(dialog, vm)?);
    let close = vm.get_property(dialog, "close")?;
    let args = match value {
        Some(value) => vec![js_str(vm, &value)?],
        None => Vec::new(),
    };
    vm.call_value(close, dialog, &args)?;
    Ok(())
}
