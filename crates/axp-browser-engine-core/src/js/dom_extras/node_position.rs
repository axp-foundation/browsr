//! `Node.prototype.compareDocumentPosition` per DOM Standard §4.4.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{arg, js_num, type_error};
use crate::js::iframe::with_doc_dom;

use super::node_ops::root_to_node_chain;

const DOCUMENT_POSITION_DISCONNECTED: f64 = 1.0;
const DOCUMENT_POSITION_PRECEDING: f64 = 2.0;
const DOCUMENT_POSITION_FOLLOWING: f64 = 4.0;
const DOCUMENT_POSITION_CONTAINS: f64 = 8.0;
const DOCUMENT_POSITION_CONTAINED_BY: f64 = 16.0;
const DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: f64 = 32.0;

fn handle_hash_id(val: JsValue) -> u32 {
    use std::hash::{Hash, Hasher};
    let Some(h) = val.as_handle() else { return 0 };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    h.hash(&mut hasher);
    hasher.finish() as u32
}

fn disconnected_position_mask(a: (Option<u32>, u32, u32), b: (Option<u32>, u32, u32)) -> f64 {
    let dir = if a < b {
        DOCUMENT_POSITION_FOLLOWING
    } else {
        DOCUMENT_POSITION_PRECEDING
    };
    DOCUMENT_POSITION_DISCONNECTED + DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC + dir
}

/// Implementation of `node.compareDocumentPosition(other)` per DOM Standard §4.4.
pub(crate) fn el_compare_document_position(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(handle) = crate::js::focus_forms::resolve_node_handle(vm, this) else {
        if this.is_nullish() {
            return Err(type_error("Illegal invocation"));
        }
        return Ok(js_num(disconnected_position_mask(
            (None, 0, 0),
            (None, 1, 0),
        )));
    };
    let other_val = arg(args, 0);
    if this == other_val {
        return Ok(js_num(0.0));
    }
    let a_key = (handle.doc_id, handle.slot, handle.generation);
    let Some(other) = crate::js::focus_forms::resolve_node_handle(vm, other_val) else {
        return Ok(js_num(disconnected_position_mask(
            a_key,
            (Some(u32::MAX), handle_hash_id(other_val), 0),
        )));
    };
    let b_key = (other.doc_id, other.slot, other.generation);
    if handle.doc_id != other.doc_id {
        return Ok(js_num(disconnected_position_mask(a_key, b_key)));
    }
    if a_key == b_key {
        return Ok(js_num(0.0));
    }
    let mask = with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_none()
            || state
                .dom
                .get_checked(other.slot, other.generation)
                .is_none()
        {
            return disconnected_position_mask(a_key, b_key);
        }
        let (a_chain, b_chain) = (
            root_to_node_chain(&state.dom, handle.slot),
            root_to_node_chain(&state.dom, other.slot),
        );
        let (Some(&a_root), Some(&b_root)) = (a_chain.first(), b_chain.first()) else {
            return disconnected_position_mask(a_key, b_key);
        };
        if a_root != b_root {
            let (a_gen, b_gen) = (
                state.dom.get(a_root).map_or(0, |n| n.generation),
                state.dom.get(b_root).map_or(0, |n| n.generation),
            );
            return disconnected_position_mask(
                (handle.doc_id, a_root, a_gen),
                (other.doc_id, b_root, b_gen),
            );
        }
        let min_len = a_chain.len().min(b_chain.len());
        let diverge = (0..min_len)
            .find(|&i| a_chain[i] != b_chain[i])
            .unwrap_or(min_len);
        if diverge == a_chain.len() {
            return DOCUMENT_POSITION_CONTAINED_BY + DOCUMENT_POSITION_FOLLOWING;
        }
        if diverge == b_chain.len() {
            return DOCUMENT_POSITION_CONTAINS + DOCUMENT_POSITION_PRECEDING;
        }
        let Some(parent) = state.dom.get(a_chain[diverge - 1]) else {
            return disconnected_position_mask(a_key, b_key);
        };
        let pos_a = parent.children.iter().position(|&c| c == a_chain[diverge]);
        let pos_b = parent.children.iter().position(|&c| c == b_chain[diverge]);
        match (pos_a, pos_b) {
            (Some(pa), Some(pb)) if pa < pb => DOCUMENT_POSITION_FOLLOWING,
            (Some(pa), Some(pb)) if pb < pa => DOCUMENT_POSITION_PRECEDING,
            _ => disconnected_position_mask(a_key, b_key),
        }
    })?;
    Ok(js_num(mask))
}

pub(super) fn element_get_client_rects(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{alloc_array, get_prop};
    use crate::js::element::require_live_handle;
    use crate::js::iframe_lifecycle::is_callable;
    let handle = require_live_handle(vm, this)?;
    if super::outer_html::element_is_hidden_or_detached(vm, &handle) {
        return Ok(JsValue::from_handle(super::element::build_dom_rect_list(
            vm,
            Vec::new(),
        )?));
    }
    let (fragmented, (sx, sy)) = crate::js::doc_layout_cache::compute_client_layout(
        vm,
        &handle,
        |dom, tree, styles, scroll| {
            let rects = crate::layout::fragment_inline_rects_in_multicol(
                dom,
                styles,
                tree,
                None,
                handle.slot,
            );
            (rects, scroll)
        },
    )?;
    if let Some(rects) = fragmented {
        let mut out = Vec::with_capacity(rects.len());
        for r in rects {
            let obj = crate::js::dom_ranges::build_dom_rect(
                vm,
                f64::from(r.x - sx),
                f64::from(r.y - sy),
                f64::from(r.width),
                f64::from(r.height),
            )?;
            out.push(JsValue::from_handle(obj));
        }
        return Ok(JsValue::from_handle(alloc_array(vm, out)?));
    }
    if let Some(frags) = crate::js::cssom_sheet::el_client_rects_from_layout(vm, &handle)? {
        return Ok(JsValue::from_handle(super::element::build_dom_rect_list(
            vm, frags,
        )?));
    }
    let rect = match this
        .as_handle()
        .and_then(|h| get_prop(vm, h, "getBoundingClientRect").ok())
        .filter(|v| is_callable(*v))
    {
        Some(f) => vm.call_value(f, this, &[])?,
        None => super::element::element_get_bounding_client_rect(vm, this, args)?,
    };
    let rects = match super::element::inline_fragment_rects(vm, &handle, rect)? {
        Some(frags) => frags,
        None => vec![rect],
    };
    Ok(JsValue::from_handle(super::element::build_dom_rect_list(
        vm, rects,
    )?))
}
