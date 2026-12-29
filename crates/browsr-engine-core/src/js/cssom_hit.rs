//! CSSOM hit-testing and `offsetParent` helpers routed through `HitStyleBridge`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{arg, js_null, js_num};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::hit_style_bridge;
use crate::js::iframe::read_doc_id;

pub(super) fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = hit_style_bridge::el_metric(vm, handle.doc_id, handle.slot, kind)?;
    Ok(js_num(f64::from(val)))
}

pub(super) fn opt_handle_to_js(vm: &mut Vm, hit: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match hit {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

#[cfg(test)]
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
    let parent = hit_style_bridge::el_offset_parent(vm, handle.doc_id, handle.slot)?.map(
        |(slot, generation)| ElementHandle {
            slot,
            generation,
            doc_id: handle.doc_id,
        },
    );
    opt_handle_to_js(vm, parent)
}

fn page_point(vm: &mut Vm, doc_id: Option<u32>, args: &[JsValue]) -> ((f32, f32), f32, f32) {
    let scroll = crate::js::page_scroll::doc_scroll(vm, doc_id);
    let x = vm.to_number(arg(args, 0)) as f32 + scroll.0;
    let y = vm.to_number(arg(args, 1)) as f32 + scroll.1;
    (scroll, x, y)
}

pub(super) fn doc_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (scroll, x, y) = page_point(vm, doc_id, args);
    let hit = hit_style_bridge::doc_element_from_point(vm, doc_id, scroll, x, y)?.map(
        |(slot, generation)| ElementHandle {
            slot,
            generation,
            doc_id,
        },
    );
    opt_handle_to_js(vm, hit)
}

pub(super) fn doc_elements_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (scroll, x, y) = page_point(vm, doc_id, args);
    let hits: Vec<ElementHandle> =
        hit_style_bridge::doc_elements_from_point(vm, doc_id, scroll, x, y)?
            .into_iter()
            .map(|(slot, generation)| ElementHandle {
                slot,
                generation,
                doc_id,
            })
            .collect();
    let mut vals = Vec::with_capacity(hits.len());
    for h in hits {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

pub(super) fn el_client_rects_from_layout(
    vm: &mut Vm,
    handle: &ElementHandle,
) -> EcmaResult<Option<Vec<JsValue>>> {
    let Some(frags) = hit_style_bridge::el_client_rects(vm, handle.doc_id, handle.slot)? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(frags.len());
    for [x, y, w, h] in frags {
        out.push(JsValue::from_handle(crate::js::dom_ranges::build_dom_rect(
            vm, x, y, w, h,
        )?));
    }
    Ok(Some(out))
}

pub(super) fn el_get_bcr(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let [x, y, w, h] = hit_style_bridge::el_bcr(vm, handle.doc_id, handle.slot)?.map(f64::from);
    let obj = crate::js::dom_ranges::build_dom_rect(vm, x, y, w, h)?;
    Ok(JsValue::from_handle(obj))
}
