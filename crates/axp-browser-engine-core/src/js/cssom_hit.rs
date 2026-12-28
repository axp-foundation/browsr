//! CSSOM hit-testing and `offsetParent` helpers split out of `cssom_sheet`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::engine::root_slot;
use crate::js::doc_layout_cache::{
    compute_client_layout, compute_doc_layout, compute_doc_layout_at,
};
use crate::js::ecmar_rt::{arg, js_null, js_num};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::read_doc_id;
use crate::layout::LayoutTree;

pub(super) fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = compute_client_layout(vm, &handle, |_dom, tree, _, _| {
        match kind {
            0 => tree.offset_metrics(handle.slot).map(|m| m.offset_top),
            1 => tree.offset_metrics(handle.slot).map(|m| m.offset_left),
            2 => tree.offset_metrics(handle.slot).map(|m| m.offset_width),
            3 => tree.offset_metrics(handle.slot).map(|m| m.offset_height),
            4 => tree.client_metrics(handle.slot).map(|m| m.client_top),
            5 => tree.client_metrics(handle.slot).map(|m| m.client_left),
            6 => tree.client_metrics(handle.slot).map(|m| m.client_width),
            7 => tree.client_metrics(handle.slot).map(|m| m.client_height),
            8 => tree.scroll_metrics(handle.slot).map(|m| m.scroll_width),
            _ => tree.scroll_metrics(handle.slot).map(|m| m.scroll_height),
        }
        .unwrap_or(0.0)
    })?;
    Ok(js_num(f64::from(val)))
}

pub(super) fn opt_handle_to_js(vm: &mut Vm, hit: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match hit {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn is_null_offset_parent_element(dom: &crate::dom::SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return true;
    };
    let Some(tag) = node.element_tag() else {
        return true;
    };
    if tag.eq_ignore_ascii_case("body") {
        return true;
    }
    tag.eq_ignore_ascii_case("html") && dom.get(node.parent).is_none_or(|p| !p.is_real_element())
}

pub(super) fn el_offset_parent(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let parent = compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        if is_null_offset_parent_element(dom, handle.slot) {
            return None;
        }
        let pslot = tree.offset_metrics(handle.slot)?.offset_parent_slot?;
        super::cssom_sheet::slot_to_el_handle(dom, pslot, handle.doc_id)
    })?;
    opt_handle_to_js(vm, parent)
}

/// Return the scroll position of `doc_id`, and the point `args` of its viewport in the page.
fn page_point(vm: &mut Vm, doc_id: Option<u32>, args: &[JsValue]) -> ((f32, f32), f32, f32) {
    let scroll = crate::js::page_scroll::doc_scroll(vm, doc_id);
    let x = vm.to_number(arg(args, 0)) as f32 + scroll.0;
    let y = vm.to_number(arg(args, 1)) as f32 + scroll.1;
    (scroll, x, y)
}

/// Return whether the point `(x, y)` of the page is in the viewport.
fn in_viewport(tree: &LayoutTree, scroll: (f32, f32), (x, y): (f32, f32)) -> bool {
    let viewport = tree.viewport();
    (0.0..=viewport.width).contains(&(x - scroll.0))
        && (0.0..=viewport.height).contains(&(y - scroll.1))
}

pub(super) fn doc_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (scroll, x, y) = page_point(vm, doc_id, args);
    let hit = compute_doc_layout_at(vm, doc_id, Some(scroll), |dom, tree, styles| {
        if !in_viewport(tree, scroll, (x, y)) {
            return None;
        }
        let slot = super::hit_test_3d::element_from_point_3d(dom, tree, styles, x, y)
            .filter(|&slot| dom.get(slot).is_some_and(|node| node.is_real_element()))
            .or_else(|| root_slot(dom))?;
        super::cssom_sheet::slot_to_el_handle(dom, slot, doc_id)
    })?;
    opt_handle_to_js(vm, hit)
}

pub(super) fn doc_elements_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (scroll, x, y) = page_point(vm, doc_id, args);
    let hits = compute_doc_layout_at(vm, doc_id, Some(scroll), |dom, tree, styles| {
        if !in_viewport(tree, scroll, (x, y)) {
            return Vec::new();
        }
        let mut slots = super::hit_test_3d::elements_from_point_3d(dom, tree, styles, x, y);
        if let Some(root) = root_slot(dom).filter(|root| !slots.contains(root)) {
            slots.push(root);
        }
        slots
            .into_iter()
            // The document has a box too.
            .filter(|&slot| dom.get(slot).is_some_and(|node| node.is_real_element()))
            .filter_map(|slot| super::cssom_sheet::slot_to_el_handle(dom, slot, doc_id))
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(hits.len());
    for h in hits {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}
