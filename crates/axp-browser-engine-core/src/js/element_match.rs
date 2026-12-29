//! Selector matching (`matches`, `closest`), `click()`, and select-option helpers for [`super::element`].

use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::{
    InteractionState, selector_list_matches_with_scope_and_state, selector_list_uses_focus,
};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg_str, js_bool, throw_dom_exception};
use crate::js::focus_forms::active_focused_handle_for_doc;
use crate::js::web_apis::parse_selector_cached;

use super::element::{
    ElementHandle, MAX_PARENT_HOPS, make_element_object, require_live_handle, with_live_node,
};

fn parse_element_selector(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<crate::css::SelectorList> {
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_cached(&selector)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))
}

fn interaction_state_for_selector(
    vm: &mut Vm,
    this: JsValue,
    list: &crate::css::SelectorList,
) -> EcmaResult<InteractionState> {
    let handle = require_live_handle(vm, this)?;
    let focused_slot = if selector_list_uses_focus(list) {
        active_focused_handle_for_doc(vm, handle.doc_id)?.map(|h| h.slot)
    } else {
        None
    };
    Ok(InteractionState {
        focused_slot,
        ..InteractionState::default()
    })
}

pub(super) fn element_matches(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    let state = interaction_state_for_selector(vm, this, &list)?;
    Ok(js_bool(with_live_node(vm, this, |dom, h, _| {
        selector_list_matches_with_scope_and_state(dom, h.slot, &list, Some(h.slot), &state)
    })?))
}

pub(super) fn element_closest(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    let state = interaction_state_for_selector(vm, this, &list)?;
    let found = with_live_node(vm, this, |dom, handle, _node| {
        let (mut cur, mut hops) = (handle.slot, 0usize);
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let node = dom.get(cur)?;
            if !matches!(node.kind, NodeKind::Element { .. }) {
                return None;
            }
            if selector_list_matches_with_scope_and_state(
                dom,
                cur,
                &list,
                Some(handle.slot),
                &state,
            ) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        None
    })?;
    found.map_or_else(
        || Ok(JsValue::null()),
        |h| Ok(JsValue::from_handle(make_element_object(h, vm)?)),
    )
}

pub(super) fn has_tag(node: &NodeSlot, tag: &str) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

pub(super) fn collect_select_options(
    dom: &SlabDom,
    root: u32,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    while let Some(idx) = stack.pop() {
        let Some(node) = dom.get(idx) else { continue };
        if has_tag(node, "option") {
            out.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            });
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}
