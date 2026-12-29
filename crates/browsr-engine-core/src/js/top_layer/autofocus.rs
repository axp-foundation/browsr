//! Focus of dialogs and popovers that open and close.

use std::collections::HashMap;

use ecmar::{EcmaResult, Vm};

use crate::dom::SlabDom;
use crate::js::activation::{is_focusable, is_tab_stop};
use crate::js::doc_layout_runtime::first_rendered_slot;
use crate::js::ecmar_rt::{get_vm_data_mut, init_vm_data};
use crate::js::element::ElementHandle;
use crate::js::focus_forms::{
    FocusCause, active_element_for_doc, blur_document, focus_element, show_focused,
};
use crate::js::iframe::with_doc_dom;

type NodeKey = (Option<u32>, u32, u32);

/// Elements that had the focus when a dialog or popover opened.
#[derive(Default)]
struct EarlierFocus(HashMap<NodeKey, ElementHandle>);

const fn key_of(element: &ElementHandle) -> NodeKey {
    (element.doc_id, element.slot, element.generation)
}

/// Remember the element with the focus until `layer` closes.
pub(super) fn remember_focus(vm: &mut Vm, layer: &ElementHandle) {
    let earlier = active_element_for_doc(vm, layer.doc_id);
    init_vm_data(vm, EarlierFocus::default());
    if let Some(store) = get_vm_data_mut::<EarlierFocus>(vm) {
        match earlier {
            Some(earlier) => store.0.insert(key_of(layer), earlier),
            None => store.0.remove(&key_of(layer)),
        };
    }
}

/// Give the focus back when `layer` closed. A `returns` of `false` only forgets the element.
pub(super) fn return_focus(vm: &mut Vm, layer: &ElementHandle, returns: bool) -> EcmaResult<()> {
    let earlier = get_vm_data_mut::<EarlierFocus>(vm).and_then(|s| s.0.remove(&key_of(layer)));
    let has_focus = holds_focus(vm, layer)?;
    if !returns && !has_focus {
        return Ok(());
    }
    if let Some(earlier) = earlier {
        let takes_focus = with_doc_dom(vm, earlier.doc_id, |st| {
            let dom = &st.dom;
            dom.get_checked(earlier.slot, earlier.generation).is_some()
                && dom.is_connected(earlier.slot)
                && is_focusable(dom, earlier.slot)
        })?;
        if takes_focus {
            return focus_element(vm, &earlier, FocusCause::Script);
        }
    }
    // A closed element keeps no focus.
    if has_focus {
        blur_document(vm, layer.doc_id)?;
    }
    Ok(())
}

/// Return whether `layer` or something inside it has the focus.
pub(super) fn holds_focus(vm: &mut Vm, layer: &ElementHandle) -> EcmaResult<bool> {
    let Some(active) = active_element_for_doc(vm, layer.doc_id) else {
        return Ok(false);
    };
    with_doc_dom(vm, layer.doc_id, |st| {
        st.dom.is_within(active.slot, layer.slot)
    })
}

/// Focus the part of a dialog that opened: the `autofocus` element, else the first one that the
/// Tab key goes to, else the dialog itself.
pub(super) fn focus_dialog(vm: &mut Vm, dialog: &ElementHandle) -> EcmaResult<()> {
    let target = match autofocus_target(vm, dialog)? {
        Some(target) => target,
        None => first_visible(vm, dialog, is_tab_stop)?.unwrap_or_else(|| dialog.clone()),
    };
    give_focus(vm, &target)
}

/// Focus the `autofocus` element of a popover that opened. Without one the focus stays.
pub(super) fn focus_popover(vm: &mut Vm, popover: &ElementHandle) -> EcmaResult<()> {
    match autofocus_target(vm, popover)? {
        Some(target) => give_focus(vm, &target),
        None => Ok(()),
    }
}

fn give_focus(vm: &mut Vm, target: &ElementHandle) -> EcmaResult<()> {
    focus_element(vm, target, FocusCause::Script)?;
    show_focused(vm, target)
}

fn autofocus_target(vm: &mut Vm, layer: &ElementHandle) -> EcmaResult<Option<ElementHandle>> {
    let has_autofocus =
        |dom: &SlabDom, slot| dom.get(slot).is_some_and(|n| n.attr("autofocus").is_some());
    if with_doc_dom(vm, layer.doc_id, |st| has_autofocus(&st.dom, layer.slot))? {
        return Ok(Some(layer.clone()));
    }
    first_visible(vm, layer, |dom, slot| {
        has_autofocus(dom, slot) && is_focusable(dom, slot)
    })
}

/// Return the first element inside `layer` that shows and that `accepts` takes.
fn first_visible(
    vm: &mut Vm,
    layer: &ElementHandle,
    accepts: impl Fn(&SlabDom, u32) -> bool,
) -> EcmaResult<Option<ElementHandle>> {
    let candidates = with_doc_dom(vm, layer.doc_id, |st| {
        let dom = &st.dom;
        let mut found = Vec::new();
        let mut stack = vec![layer.slot];
        while let Some(slot) = stack.pop() {
            let Some(node) = dom.get(slot) else {
                continue;
            };
            if node.attr("inert").is_some() {
                continue;
            }
            if slot != layer.slot && accepts(dom, slot) {
                found.push(ElementHandle {
                    slot,
                    generation: node.generation,
                    doc_id: layer.doc_id,
                });
            }
            stack.extend(node.children.iter().rev());
            stack.extend(node.shadow_root);
        }
        found
    })?;
    if candidates.is_empty() {
        return Ok(None);
    }
    let slots: Vec<u32> = candidates.iter().map(|c| c.slot).collect();
    let found = first_rendered_slot(vm, layer.doc_id, &slots)?;
    Ok(found.and_then(|slot| candidates.into_iter().find(|c| c.slot == slot)))
}
