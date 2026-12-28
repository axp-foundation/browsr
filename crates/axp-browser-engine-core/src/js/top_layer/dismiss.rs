//! Escape key and clicks elsewhere, which close dialogs and popovers.

use ecmar::{EcmaResult, Vm};

use super::dialog::{ClosedBy, request_close};
use super::invoker::popover_of_button;
use super::popover::{self, hide_popovers_above, higher, popover_around};
use crate::dom_top_layer::OpenLayer;
use crate::js::doc_layout_cache::compute_client_layout;
use crate::js::ecmar_rt::{get_vm_data_mut, init_vm_data};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;

/// Popover and dialog that the mouse went down on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pressed {
    popover: Option<u32>,
    dialog: Option<u32>,
}

#[derive(Default)]
struct DismissState {
    pressed: Option<(Option<u32>, Pressed)>,
    /// The user did something since the page last kept a dialog open.
    page_can_cancel: bool,
}

fn state(vm: &mut Vm) -> Option<&mut DismissState> {
    init_vm_data(vm, DismissState::default());
    get_vm_data_mut::<DismissState>(vm)
}

/// Remember that the user clicked or typed. The page can then keep one dialog open.
pub(crate) fn note_user_gesture(vm: &mut Vm) {
    if let Some(state) = state(vm) {
        state.page_can_cancel = true;
    }
}

/// Close the last open element of `doc_id` that the Escape key closes.
pub(crate) fn close_by_escape(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    let top = with_doc_dom(vm, doc_id, |st| {
        let mut layers = st.dom.live_layers().rev();
        layers.find(|layer| {
            if layer.kind.is_dialog() {
                ClosedBy::of(&st.dom, layer.slot) != ClosedBy::None
            } else {
                layer.kind.is_light_popover()
            }
        })
    })?;
    let Some(layer) = top else {
        return Ok(());
    };
    let element = element_of(layer, doc_id);
    if !layer.kind.is_dialog() {
        return popover::hide(vm, &element);
    }
    // A page cannot hold the user in a dialog: a second Escape in a row always closes it.
    let cancelable = state(vm).is_some_and(|state| std::mem::take(&mut state.page_can_cancel));
    request_close(vm, &element, None, cancelable)
}

const fn element_of(layer: OpenLayer, doc_id: Option<u32>) -> ElementHandle {
    ElementHandle {
        slot: layer.slot,
        generation: layer.generation,
        doc_id,
    }
}

/// Remember where the mouse went down.
pub(crate) fn pointer_pressed(
    vm: &mut Vm,
    target: &ElementHandle,
    at: (f32, f32),
) -> EcmaResult<()> {
    let pressed = what_is_at(vm, target, at)?;
    if let Some(state) = state(vm) {
        state.pressed = Some((target.doc_id, pressed));
    }
    Ok(())
}

/// Close what the user clicked away from: the mouse went down and up at the same place outside.
pub(crate) fn pointer_released(
    vm: &mut Vm,
    target: &ElementHandle,
    at: (f32, f32),
) -> EcmaResult<()> {
    let Some((doc_id, pressed)) = state(vm).and_then(|state| state.pressed.take()) else {
        return Ok(());
    };
    let released = what_is_at(vm, target, at)?;
    if doc_id != target.doc_id {
        return Ok(());
    }
    if pressed.popover == released.popover {
        hide_popovers_above(vm, doc_id, released.popover, false)?;
    }
    if pressed.dialog != released.dialog {
        return Ok(());
    }
    let top = with_doc_dom(vm, doc_id, |st| {
        let mut dialogs = st.dom.live_layers().rev();
        let top = dialogs.find(|layer| layer.kind.is_dialog())?;
        let closes =
            Some(top.slot) != released.dialog && ClosedBy::of(&st.dom, top.slot) == ClosedBy::Any;
        closes.then_some(top)
    })?;
    match top {
        Some(top) => request_close(vm, &element_of(top, doc_id), None, true),
        None => Ok(()),
    }
}

/// Return the open popover and the open dialog that `target` belongs to.
fn what_is_at(vm: &mut Vm, target: &ElementHandle, at: (f32, f32)) -> EcmaResult<Pressed> {
    let (popover, dialog) = with_doc_dom(vm, target.doc_id, |st| {
        let dom = &st.dom;
        if dom.open_layers.is_empty() {
            return (None, None);
        }
        // The button of an open popover closes it itself.
        let of_button = popover_of_button(dom, target.slot);
        let popover = higher(dom, popover_around(dom, target.slot), of_button);
        let around = dom.with_ancestors(target.slot).find(|node| {
            let kind = dom.layer_kind(node.slot_index);
            kind.is_some_and(|kind| kind.is_dialog())
        });
        (popover, around.map(|node| node.slot_index))
    })?;
    // A click around a modal dialog also goes to the dialog.
    let is_outside = dialog == Some(target.slot)
        && compute_client_layout(vm, target, |_, layout, _, scroll| {
            let rect = layout.get(target.slot).map(|b| b.bounds);
            rect.is_none_or(|rect| !rect.contains(at.0 + scroll.0, at.1 + scroll.1))
        })?;
    Ok(Pressed {
        popover,
        dialog: dialog.filter(|_| !is_outside),
    })
}
