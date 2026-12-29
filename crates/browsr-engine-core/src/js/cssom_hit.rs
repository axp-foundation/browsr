//! CSSOM hit-testing and `offsetParent` helpers split out of `cssom_sheet`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::SlabDom;
use crate::dom_predicates::root_slot;
use crate::js::doc_layout_cache::{
    compute_client_geom, compute_client_layout, compute_doc_geom, compute_doc_layout,
    compute_doc_layout_at,
};
use crate::js::ecmar_rt::{arg, js_null, js_num};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::read_doc_id;
use crate::layout::{FragmentBoxGeom, LayoutTree, Rect};

pub(super) fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = if kind >= 8 {
        compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
            tree.scroll_metrics(handle.slot).map_or(0.0, |m| {
                if kind == 8 {
                    m.scroll_width
                } else {
                    m.scroll_height
                }
            })
        })?
    } else {
        compute_client_geom(vm, &handle, |_dom, query, _| {
            let Some(g) = query(handle.slot) else {
                return 0.0;
            };
            let client = g.client_metrics();
            match kind {
                0 | 1 => {
                    let (left, top) = offset_position(&g, query);
                    if kind == 0 { top.round() } else { left.round() }
                }
                2 => g.bounds.width.round(),
                3 => g.bounds.height.round(),
                4 => client.client_top,
                5 => client.client_left,
                6 => client.client_width,
                _ => client.client_height,
            }
        })?
    };
    Ok(js_num(f64::from(val)))
}

/// Return `offsetLeft` and `offsetTop`. The elements around the box do not scroll them.
fn offset_position(
    geom: &FragmentBoxGeom,
    query: &dyn Fn(u32) -> Option<FragmentBoxGeom>,
) -> (f32, f32) {
    let (x, y) = geom
        .offset_parent_slot
        .and_then(query)
        .map_or((0.0, 0.0), |parent| {
            (
                parent.bounds.x + parent.border[3],
                parent.bounds.y + parent.border[0],
            )
        });
    (
        (geom.bounds.x - x + geom.scrolled.0).round(),
        (geom.bounds.y - y + geom.scrolled.1).round(),
    )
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
    let parent = compute_doc_geom(vm, handle.doc_id, |dom, query| {
        if is_null_offset_parent_element(dom, handle.slot) {
            return None;
        }
        let pslot = query(handle.slot)?.offset_parent_slot?;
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

pub(super) fn el_client_rects_from_layout(
    vm: &mut Vm,
    handle: &ElementHandle,
) -> EcmaResult<Option<Vec<JsValue>>> {
    let frags = compute_client_layout(vm, handle, |_dom, tree, _, (sx, sy)| {
        let frags = tree.inline_fragments(handle.slot);
        if frags.is_empty() {
            None
        } else {
            Some(
                frags
                    .iter()
                    .map(|r| {
                        (
                            f64::from(r.x - sx),
                            f64::from(r.y - sy),
                            f64::from(r.width),
                            f64::from(r.height),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        }
    })?;
    let Some(frags) = frags else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(frags.len());
    for (x, y, w, h) in frags {
        out.push(JsValue::from_handle(crate::js::dom_ranges::build_dom_rect(
            vm, x, y, w, h,
        )?));
    }
    Ok(Some(out))
}

fn is_in_svg(dom: &SlabDom, slot: u32) -> bool {
    let mut next = dom.get(slot).map(|node| node.parent);
    while let Some(node) = next.and_then(|slot| dom.get(slot)) {
        if node
            .tag()
            .is_some_and(|tag| tag.eq_ignore_ascii_case("svg"))
        {
            return true;
        }
        next = Some(node.parent);
    }
    false
}

pub(super) fn el_get_bcr(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = compute_client_geom(vm, &handle, |dom, query, (sx, sy)| {
        query(handle.slot)
            .map(|geom| geom.bounding_client_rect(sx, sy))
            .ok_or_else(|| is_in_svg(dom, handle.slot))
    })?;
    let rect = match found {
        Ok(rect) => rect,
        // The parts of a drawing have no box of their own.
        Err(true) => compute_client_layout(vm, &handle, |_dom, tree, _, (sx, sy)| {
            tree.bounding_client_rect(handle.slot, sx, sy)
                .unwrap_or_default()
        })?,
        Err(false) => Rect::default(),
    };
    let [x, y, w, h] = [rect.x, rect.y, rect.width, rect.height].map(f64::from);
    let obj = crate::js::dom_ranges::build_dom_rect(vm, x, y, w, h)?;
    Ok(JsValue::from_handle(obj))
}
