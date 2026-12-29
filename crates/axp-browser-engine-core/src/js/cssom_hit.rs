//! CSSOM hit-testing and `offsetParent` helpers split out of `cssom_sheet`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::doc_layout_cache::{
    compute_doc_fragment_geom, compute_doc_fragment_geom_with_scroll,
    compute_doc_fragment_query_with_scroll, compute_doc_layout, compute_doc_layout_with_scroll,
};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::ancestor_scroll_offset;
use crate::js::ecmar_rt::{arg, js_null, js_num};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::read_doc_id;

pub(super) fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let scroll = if kind <= 3 {
        ancestor_scroll_offset(vm, handle.doc_id, handle.slot).unwrap_or((0.0, 0.0))
    } else {
        (0.0, 0.0)
    };
    let val = match kind {
        0 | 1 => {
            compute_doc_fragment_query_with_scroll(vm, handle.doc_id, scroll, |_dom, query| {
                let Some(g) = query(handle.slot) else {
                    return 0.0;
                };
                let (left, top) = if let Some(parent_slot) = g.offset_parent_slot
                    && let Some(op) = query(parent_slot)
                {
                    (
                        g.bounds.x - (op.bounds.x + op.border[3]),
                        g.bounds.y - (op.bounds.y + op.border[0]),
                    )
                } else {
                    (g.bounds.x, g.bounds.y)
                };
                if kind == 0 { top.round() } else { left.round() }
            })?
        }
        2..=7 => compute_doc_fragment_geom_with_scroll(
            vm,
            handle.doc_id,
            handle.slot,
            scroll,
            |_dom, geom| {
                let Some(g) = geom else {
                    return 0.0;
                };
                match kind {
                    2 => g.bounds.width.round(),
                    3 => g.bounds.height.round(),
                    4 => g.client_metrics().client_top,
                    5 => g.client_metrics().client_left,
                    6 => g.client_metrics().client_width,
                    _ => g.client_metrics().client_height,
                }
            },
        )?,
        _ => compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
            if kind == 8 {
                tree.scroll_metrics(handle.slot).map(|m| m.scroll_width)
            } else {
                tree.scroll_metrics(handle.slot).map(|m| m.scroll_height)
            }
            .unwrap_or(0.0)
        })?,
    };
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
    let parent = compute_doc_fragment_geom(vm, handle.doc_id, handle.slot, |dom, geom| {
        if is_null_offset_parent_element(dom, handle.slot) {
            return None;
        }
        let pslot = geom?.offset_parent_slot?;
        super::cssom_sheet::slot_to_el_handle(dom, pslot, handle.doc_id)
    })?;
    opt_handle_to_js(vm, parent)
}

pub(super) fn doc_element_from_point(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (x, y) = (
        vm.to_number(arg(args, 0)) as f32,
        vm.to_number(arg(args, 1)) as f32,
    );
    let hit =
        super::doc_layout_cache::compute_doc_layout_and_styles(vm, doc_id, |dom, tree, styles| {
            let slot = super::hit_test_3d::element_from_point_3d(dom, tree, styles, x, y)?;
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
    let (x, y) = (
        vm.to_number(arg(args, 0)) as f32,
        vm.to_number(arg(args, 1)) as f32,
    );
    let hits =
        super::doc_layout_cache::compute_doc_layout_and_styles(vm, doc_id, |dom, tree, styles| {
            super::hit_test_3d::elements_from_point_3d(dom, tree, styles, x, y)
                .into_iter()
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
    let (sx, sy) = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let frags = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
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

pub(super) fn el_get_bcr(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let win_scroll = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let el_scroll = ancestor_scroll_offset(vm, handle.doc_id, handle.slot);
    let layout_scroll = el_scroll.unwrap_or(win_scroll);
    let bcr_scroll = match el_scroll {
        Some((ex, ey)) => (win_scroll.0 + ex, win_scroll.1 + ey),
        None => win_scroll,
    };
    let rect_opt = compute_doc_fragment_geom_with_scroll(
        vm,
        handle.doc_id,
        handle.slot,
        layout_scroll,
        |dom, geom| {
            if let Some(g) = geom {
                let r = g.bounding_client_rect(bcr_scroll.0, bcr_scroll.1);
                return (
                    Some((
                        f64::from(r.x),
                        f64::from(r.y),
                        f64::from(r.width),
                        f64::from(r.height),
                    )),
                    false,
                );
            }
            let mut cur = dom.get(handle.slot).map(|n| n.parent);
            let mut is_svg_child = false;
            let mut steps = 0usize;
            while let Some(anc) = cur
                && anc != crate::dom::NO_NODE
                && steps < 64
            {
                let Some(node) = dom.get(anc) else { break };
                if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")) {
                    is_svg_child = true;
                    break;
                }
                cur = (node.parent != anc).then_some(node.parent);
                steps += 1;
            }
            (None, is_svg_child)
        },
    )?;
    let (x, y, w, h) = match rect_opt {
        (Some(rect), _) => rect,
        (None, true) => {
            compute_doc_layout_with_scroll(vm, handle.doc_id, layout_scroll, |_dom, tree| {
                tree.bounding_client_rect(handle.slot, bcr_scroll.0, bcr_scroll.1)
                    .map_or((0.0, 0.0, 0.0, 0.0), |r| {
                        (
                            f64::from(r.x),
                            f64::from(r.y),
                            f64::from(r.width),
                            f64::from(r.height),
                        )
                    })
            })?
        }
        (None, false) => (0.0, 0.0, 0.0, 0.0),
    };
    let obj = crate::js::dom_ranges::build_dom_rect(vm, x, y, w, h)?;
    Ok(JsValue::from_handle(obj))
}
