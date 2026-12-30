//! `popover` members of `HTMLElement.prototype`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::autofocus::{focus_popover, remember_focus, return_focus};
use super::dialog::invalid_state;
use super::events::{fire_before_toggle, queue_toggle};
use crate::dom::SlabDom;
use crate::dom_top_layer::{LayerKind, OpenLayer};
use crate::js::ecmar_rt::{
    arg, define_stateless_method, get_prop, js_bool, js_undef, throw_dom_exception,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;

/// Install `showPopover`, `hidePopover`, and `togglePopover`.
pub(crate) fn install_popover_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_method(vm, proto, "showPopover", show_popover)?;
    define_stateless_method(vm, proto, "hidePopover", hide_popover)?;
    define_stateless_method(vm, proto, "togglePopover", toggle_popover)
}

fn show_popover(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let source = source_of(vm, arg(args, 0))?;
    show(vm, &handle, source.as_ref())?;
    Ok(js_undef())
}

fn hide_popover(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    check_has_attribute(vm, &handle)?;
    hide(vm, &handle)?;
    Ok(js_undef())
}

fn toggle_popover(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    check_has_attribute(vm, &handle)?;
    let given = arg(args, 0);
    let is_shown = is_shown(vm, &handle)?;
    let force = match given.as_handle() {
        Some(options) => get_prop(vm, options, "force")?,
        None => given,
    };
    let opens = if force.is_undefined() {
        !is_shown
    } else {
        vm.is_truthy(force)
    };
    let source = source_of(vm, given)?;
    if opens {
        show(vm, &handle, source.as_ref())?;
    } else {
        hide(vm, &handle)?;
    }
    self::is_shown(vm, &handle).map(js_bool)
}

/// Return the `source` element of the options of a call.
fn source_of(vm: &mut Vm, options: JsValue) -> EcmaResult<Option<ElementHandle>> {
    let Some(options) = options.as_handle() else {
        return Ok(None);
    };
    let source = get_prop(vm, options, "source")?;
    if source.as_handle().is_none() {
        return Ok(None);
    }
    require_live_handle(vm, source).map(Some)
}

/// Return whether the element is an open popover.
pub(super) fn is_shown(vm: &mut Vm, element: &ElementHandle) -> EcmaResult<bool> {
    with_doc_dom(vm, element.doc_id, |st| {
        let is_live = st
            .dom
            .get_checked(element.slot, element.generation)
            .is_some();
        is_live
            && st
                .dom
                .layer_kind(element.slot)
                .is_some_and(|kind| !kind.is_dialog())
    })
}

fn check_has_attribute(vm: &mut Vm, element: &ElementHandle) -> EcmaResult<LayerKind> {
    let kind = with_doc_dom(vm, element.doc_id, |st| {
        let node = st.dom.get_checked(element.slot, element.generation)?;
        node.attr("popover").map(LayerKind::of_popover)
    })?;
    kind.ok_or_else(|| {
        throw_dom_exception(
            vm,
            "NotSupportedError",
            "Not supported on elements that do not have a valid value for the 'popover' attribute.",
        )
    })
}

/// Return the kind of a popover that can open. `None` is an open one.
fn kind_to_show(vm: &mut Vm, element: &ElementHandle) -> EcmaResult<Option<LayerKind>> {
    let kind = check_has_attribute(vm, element)?;
    if is_shown(vm, element)? {
        return Ok(None);
    }
    let (is_connected, is_dialog) = with_doc_dom(vm, element.doc_id, |st| {
        let is_dialog = st.dom.layer_kind(element.slot).is_some();
        (st.dom.is_connected(element.slot), is_dialog)
    })?;
    if !is_connected {
        let message = "Invalid on disconnected popover elements.";
        return Err(invalid_state(vm, message));
    }
    if is_dialog {
        let message = "The dialog is already open, and therefore cannot be opened as a popover.";
        return Err(invalid_state(vm, message));
    }
    Ok(Some(kind))
}

/// Open the popover. `source` is the button that opens it.
pub(super) fn show(
    vm: &mut Vm,
    popover: &ElementHandle,
    source: Option<&ElementHandle>,
) -> EcmaResult<()> {
    if kind_to_show(vm, popover)?.is_none() || !fire_before_toggle(vm, popover, true)? {
        return Ok(());
    }
    // A listener can open, remove, or change the popover.
    let Some(kind) = kind_to_show(vm, popover)? else {
        return Ok(());
    };
    if kind.is_light_popover() {
        let source = source.filter(|source| source.doc_id == popover.doc_id);
        let base = with_doc_dom(vm, popover.doc_id, |st| {
            let around = popover_around(&st.dom, popover.slot);
            let around_source = source.and_then(|source| popover_around(&st.dom, source.slot));
            higher(&st.dom, around, around_source)
        })?;
        // A hint leaves the menus open.
        hide_popovers_above(vm, popover.doc_id, base, kind == LayerKind::HintPopover)?;
        if kind_to_show(vm, popover)?.is_none() {
            return Ok(());
        }
    }
    remember_focus(vm, popover);
    with_doc_dom(vm, popover.doc_id, |st| {
        st.dom.open_layer(popover.slot, kind);
        st.dom_mutated = true;
    })?;
    queue_toggle(vm, popover, true)?;
    focus_popover(vm, popover)
}

/// Close the popover and the ones that opened from it.
pub(super) fn hide(vm: &mut Vm, popover: &ElementHandle) -> EcmaResult<()> {
    if !is_shown(vm, popover)? {
        return Ok(());
    }
    let is_light = with_doc_dom(vm, popover.doc_id, |st| {
        let kind = st.dom.layer_kind(popover.slot);
        kind.is_some_and(LayerKind::is_light_popover)
    })?;
    if is_light {
        hide_popovers_above(vm, popover.doc_id, Some(popover.slot), false)?;
    }
    hide_one(vm, popover)
}

fn hide_one(vm: &mut Vm, popover: &ElementHandle) -> EcmaResult<()> {
    if !is_shown(vm, popover)? {
        return Ok(());
    }
    fire_before_toggle(vm, popover, false)?;
    // A listener can close the popover first.
    if !is_shown(vm, popover)? {
        return Ok(());
    }
    with_doc_dom(vm, popover.doc_id, |st| {
        st.dom.close_layer(popover.slot);
        st.dom_mutated = true;
    })?;
    queue_toggle(vm, popover, false)?;
    // The focus goes back only when the popover has it.
    return_focus(vm, popover, false)
}

/// Close the popovers that a new dialog is not a part of.
pub(super) fn hide_popovers_around(vm: &mut Vm, dialog: &ElementHandle) -> EcmaResult<()> {
    let base = with_doc_dom(vm, dialog.doc_id, |st| popover_around(&st.dom, dialog.slot))?;
    hide_popovers_above(vm, dialog.doc_id, base, false)
}

/// Close the popovers that opened after `base`, from the last one on. `None` closes all.
pub(super) fn hide_popovers_above(
    vm: &mut Vm,
    doc_id: Option<u32>,
    base: Option<u32>,
    only_hints: bool,
) -> EcmaResult<()> {
    let above = with_doc_dom(vm, doc_id, |st| {
        let light = st.dom.live_layers().rev();
        light
            .filter(|layer| layer.kind.is_light_popover())
            .take_while(|layer| Some(layer.slot) != base)
            .filter(|layer| !only_hints || layer.kind == LayerKind::HintPopover)
            .collect::<Vec<OpenLayer>>()
    })?;
    for layer in above {
        let popover = ElementHandle {
            slot: layer.slot,
            generation: layer.generation,
            doc_id,
        };
        hide_one(vm, &popover)?;
    }
    Ok(())
}

/// Return the last popover that `slot` is in and that a click elsewhere closes.
pub(super) fn popover_around(dom: &SlabDom, slot: u32) -> Option<u32> {
    let mut layers = dom.live_layers().rev();
    layers
        .find(|layer| layer.kind.is_light_popover() && dom.is_within(slot, layer.slot))
        .map(|layer| layer.slot)
}

/// Return the popover that opened later.
pub(super) fn higher(dom: &SlabDom, a: Option<u32>, b: Option<u32>) -> Option<u32> {
    let place = |slot: Option<u32>| slot.and_then(|slot| dom.top_layer_place(slot));
    if place(b) > place(a) { b } else { a }
}
