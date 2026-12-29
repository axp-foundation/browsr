//! `HTMLOptionElement.prototype.text` and `HTMLTableElement.prototype.createTBody`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::ecmar_rt::{arg_str, js_str, js_undef};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;

fn has_tag_ci(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

pub(super) fn option_get_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let raw = with_doc_dom(vm, h.doc_id, |state| state.dom.text_content(h.slot))?;
    let collapsed = raw.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    js_str(vm, &collapsed)
}

pub(super) fn option_set_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = arg_str(vm, args, 0);
    with_doc_dom(vm, h.doc_id, |state| {
        state.dom.clear_children(h.slot);
        let text_slot = state.dom.alloc_slot(NodeKind::Text(val), Vec::new());
        state.dom.append_child(h.slot, text_slot);
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

pub(super) fn table_create_tbody(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let tbody = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "table") {
            return None;
        }
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "tbody".to_owned(),
            },
            Vec::new(),
        );
        let children = state
            .dom
            .get(h.slot)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        let last_tbody_pos = children
            .iter()
            .rposition(|&c| has_tag_ci(&state.dom, c, "tbody"));
        match last_tbody_pos.and_then(|p| children.get(p + 1).copied()) {
            Some(ref_slot) => {
                let _ = state.dom.insert_before(h.slot, slot, ref_slot);
            }
            None => state.dom.append_child(h.slot, slot),
        }
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some(ElementHandle {
            slot,
            generation,
            doc_id: h.doc_id,
        })
    })?;
    match tbody {
        Some(th) => Ok(JsValue::from_handle(make_element_object(th, vm)?)),
        None => Ok(js_undef()),
    }
}
