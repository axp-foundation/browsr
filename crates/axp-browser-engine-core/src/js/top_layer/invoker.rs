//! Buttons that open and close dialogs and popovers without a script.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::{dialog, popover};
use crate::dom::{NodeSlot, SlabDom};
use crate::dom_top_layer::LayerKind;
use crate::js::activation::is_disabled;
use crate::js::dom_constructors::html_proto_for_ctor;
use crate::js::ecmar_rt::{
    arg, arg_str, define_stateless_accessor, get_vm_data, get_vm_data_mut, init_vm_data, js_null,
    js_str, js_undef, set_prop, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::event_ctors::build_event_object;
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::iframe::with_doc_dom;

const POPOVER_TARGET: &str = "popovertarget";
const COMMAND_TARGET: &str = "commandfor";

type LinkKey = (Option<u32>, u32, u32, &'static str);

/// Elements that a script gave to a button without an id.
#[derive(Default)]
struct DirectLinks(HashMap<LinkKey, ElementHandle>);

/// Install the members of buttons that name another element.
pub(crate) fn install_invoker_props(vm: &mut Vm) -> EcmaResult<()> {
    for ctor in ["HTMLButtonElement", "HTMLInputElement"] {
        let Some(proto) = html_proto_for_ctor(vm, ctor) else {
            continue;
        };
        define_stateless_accessor(
            vm,
            proto,
            "popoverTargetElement",
            Some(|vm, this, _| get_link(vm, this, POPOVER_TARGET)),
            Some(|vm, this, args| set_link(vm, this, args, POPOVER_TARGET)),
        )?;
        define_stateless_accessor(
            vm,
            proto,
            "popoverTargetAction",
            Some(get_popover_action),
            Some(|vm, this, args| set_text(vm, this, args, "popovertargetaction")),
        )?;
        if ctor == "HTMLButtonElement" {
            install_command_props(vm, proto)?;
        }
    }
    Ok(())
}

fn install_command_props(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(
        vm,
        proto,
        "commandForElement",
        Some(|vm, this, _| get_link(vm, this, COMMAND_TARGET)),
        Some(|vm, this, args| set_link(vm, this, args, COMMAND_TARGET)),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "command",
        Some(get_command),
        Some(|vm, this, args| set_text(vm, this, args, "command")),
    )
}

fn attribute(vm: &mut Vm, element: &ElementHandle, name: &str) -> EcmaResult<Option<String>> {
    with_doc_dom(vm, element.doc_id, |st| {
        let node = st.dom.get_checked(element.slot, element.generation)?;
        node.attr(name).map(str::to_owned)
    })
}

fn set_text(vm: &mut Vm, this: JsValue, args: &[JsValue], name: &str) -> EcmaResult<JsValue> {
    let element = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    with_doc_dom(vm, element.doc_id, |st| {
        if let Some(node) = st.dom.get_mut(element.slot) {
            node.set_attr(name, value);
            st.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn get_popover_action(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let button = require_live_handle(vm, this)?;
    let action = attribute(vm, &button, "popovertargetaction")?.unwrap_or_default();
    let name = ["show", "hide"]
        .into_iter()
        .find(|name| action.eq_ignore_ascii_case(name));
    js_str(vm, name.unwrap_or("toggle"))
}

fn get_command(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let button = require_live_handle(vm, this)?;
    let command = attribute(vm, &button, "command")?.unwrap_or_default();
    if command.starts_with("--") {
        return js_str(vm, &command);
    }
    let command = command.to_ascii_lowercase();
    let is_known = Command::named(&command).is_some();
    js_str(vm, if is_known { &command } else { "" })
}

fn get_link(vm: &mut Vm, this: JsValue, name: &'static str) -> EcmaResult<JsValue> {
    let button = require_live_handle(vm, this)?;
    match linked_element(vm, &button, name)? {
        Some(element) => make_element_object(element, vm).map(JsValue::from_handle),
        None => Ok(js_null()),
    }
}

fn set_link(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    name: &'static str,
) -> EcmaResult<JsValue> {
    let button = require_live_handle(vm, this)?;
    let value = arg(args, 0);
    let target = if value.is_null() || value.is_undefined() {
        None
    } else if value.as_handle().is_some() {
        Some(require_live_handle(vm, value)?)
    } else {
        return Err(type_error("The provided value is not of type 'Element'."));
    };
    let key = (button.doc_id, button.slot, button.generation, name);
    init_vm_data(vm, DirectLinks::default());
    if let Some(DirectLinks(links)) = get_vm_data_mut::<DirectLinks>(vm) {
        match &target {
            Some(target) => links.insert(key, target.clone()),
            None => links.remove(&key),
        };
    }
    with_doc_dom(vm, button.doc_id, |st| {
        if let Some(node) = st.dom.get_mut(button.slot) {
            if target.is_some() {
                node.set_attr(name, String::new());
            } else {
                node.remove_attr(name);
            }
            st.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

/// Return the element that the attribute `name` of `button` names.
fn linked_element(
    vm: &mut Vm,
    button: &ElementHandle,
    name: &'static str,
) -> EcmaResult<Option<ElementHandle>> {
    let Some(id) = attribute(vm, button, name)? else {
        return Ok(None);
    };
    if id.is_empty() {
        let key = (button.doc_id, button.slot, button.generation, name);
        let direct = get_vm_data::<DirectLinks>(vm).and_then(|links| links.0.get(&key).cloned());
        let Some(direct) = direct else {
            return Ok(None);
        };
        let is_live = with_doc_dom(vm, direct.doc_id, |st| {
            st.dom.get_checked(direct.slot, direct.generation).is_some()
        })?;
        return Ok(is_live.then_some(direct));
    }
    with_doc_dom(vm, button.doc_id, |st| {
        let node = element_with_id(&st.dom, &id)?;
        Some(ElementHandle {
            slot: node.slot_index,
            generation: node.generation,
            doc_id: button.doc_id,
        })
    })
}

fn element_with_id<'a>(dom: &'a SlabDom, id: &str) -> Option<&'a NodeSlot> {
    dom.iter_slots()
        .find(|node| node.attr("id") == Some(id) && dom.is_connected(node.slot_index))
}

/// Return the open popover of the button around `slot`.
pub(super) fn popover_of_button(dom: &SlabDom, slot: u32) -> Option<u32> {
    let id = dom.with_ancestors(slot).find_map(|node| {
        let value = node.attr(POPOVER_TARGET).or_else(|| {
            let command = node.attr("command")?;
            node.attr(COMMAND_TARGET)
                .filter(|_| command.to_ascii_lowercase().ends_with("-popover"))
        });
        value.filter(|_| !is_disabled(dom, node.slot_index))
    })?;
    let popover = element_with_id(dom, id)?.slot_index;
    let kind = dom.layer_kind(popover)?;
    kind.is_light_popover().then_some(popover)
}

/// Do what the `popovertarget` attribute of a pressed button asks for.
pub(crate) fn press_popover_button(vm: &mut Vm, button: &ElementHandle) -> EcmaResult<()> {
    let Some(target) = linked_element(vm, button, POPOVER_TARGET)? else {
        return Ok(());
    };
    if attribute(vm, &target, "popover")?.is_none() {
        return Ok(());
    }
    let action = attribute(vm, button, "popovertargetaction")?.unwrap_or_default();
    let is_shown = popover::is_shown(vm, &target)?;
    if is_shown && !action.eq_ignore_ascii_case("show") {
        popover::hide(vm, &target)
    } else if !is_shown && !action.eq_ignore_ascii_case("hide") {
        popover::show(vm, &target, Some(button))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    ShowModal,
    Close,
    RequestClose,
    ShowPopover,
    HidePopover,
    TogglePopover,
}

impl Command {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "show-modal" => Self::ShowModal,
            "close" => Self::Close,
            "request-close" => Self::RequestClose,
            "show-popover" => Self::ShowPopover,
            "hide-popover" => Self::HidePopover,
            "toggle-popover" => Self::TogglePopover,
            _ => return None,
        })
    }
}

/// Send the command of a pressed button to its element, then do it unless a listener cancels it.
///
/// Return whether the button has a command.
pub(crate) fn run_invoker_command(vm: &mut Vm, button: &ElementHandle) -> EcmaResult<bool> {
    let Some(name) = attribute(vm, button, "command")?.filter(|name| !name.is_empty()) else {
        return Ok(false);
    };
    let Some(target) = linked_element(vm, button, COMMAND_TARGET)? else {
        return Ok(false);
    };
    let command = Command::named(&name.to_ascii_lowercase());
    if command.is_none() && !name.starts_with("--") {
        return Ok(true);
    }
    let target_object = JsValue::from_handle(make_element_object(target.clone(), vm)?);
    let source = JsValue::from_handle(make_element_object(button.clone(), vm)?);
    let event = build_event_object(vm, "command", false, true, None, target_object)?;
    let name = js_str(vm, &name)?;
    set_prop(vm, event, "command", name)?;
    set_prop(vm, event, "source", source)?;
    let proceeds =
        dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)])?;
    if let Some(command) = command.filter(|_| vm.is_truthy(proceeds)) {
        do_command(vm, button, &target, command)?;
    }
    Ok(true)
}

fn do_command(
    vm: &mut Vm,
    button: &ElementHandle,
    target: &ElementHandle,
    command: Command,
) -> EcmaResult<()> {
    let (is_dialog, is_popover, is_connected) = with_doc_dom(vm, target.doc_id, |st| {
        let node = st.dom.get_checked(target.slot, target.generation);
        let tag = node.and_then(NodeSlot::tag);
        (
            tag.is_some_and(|tag| tag.eq_ignore_ascii_case("dialog")),
            node.is_some_and(|node| node.attr("popover").is_some()),
            st.dom.is_connected(target.slot),
        )
    })?;
    let value = attribute(vm, button, "value")?;
    let is_open = is_dialog && dialog::is_open(vm, target)?;
    let is_shown = is_popover && popover::is_shown(vm, target)?;
    match command {
        Command::ShowModal if is_dialog && is_connected && !is_open && !is_shown => {
            dialog::show(vm, target, LayerKind::Modal)
        }
        Command::Close if is_open => dialog::close(vm, target, value.as_deref()),
        Command::RequestClose if is_open => {
            dialog::request_close(vm, target, value.as_deref(), true)
        }
        Command::HidePopover | Command::TogglePopover if is_shown => popover::hide(vm, target),
        Command::ShowPopover | Command::TogglePopover
            if is_popover && is_connected && !is_shown && !is_open =>
        {
            popover::show(vm, target, Some(button))
        }
        _ => Ok(()),
    }
}
