//! Places of text on the page for `Range` and `caretPositionFromPoint`.

use std::sync::Arc;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::StyleMap;
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::js::doc_layout_cache::{compute_client_layout, compute_doc_layout_and_styles};
use crate::js::dom_extras::build_dom_rect_list;
use crate::js::dom_ranges::{RangeInner, build_dom_rect, read_range};
use crate::js::element::ElementHandle;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::read_doc_dom;
use crate::layout::{LayoutTree, Rect};
use crate::selection::{
    SelectedText, TextPoint, caret_rect, run_font, selected_rects, text_point_at,
};

fn page_fonts(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<Arc<FontFaceRegistry>> {
    read_doc_dom(vm, doc_id, |state| {
        state
            .layout_resources
            .font_faces
            .clone()
            .unwrap_or_default()
    })
}

fn point_of(container: Option<&ElementHandle>, offset: usize) -> Option<TextPoint> {
    container.map(|node| TextPoint {
        slot: node.slot,
        generation: node.generation,
        offset,
    })
}

/// Return the boxes of the children that a range inside one element covers.
fn covered_boxes(
    dom: &SlabDom,
    layout: &LayoutTree,
    start: TextPoint,
    end: TextPoint,
) -> Vec<Rect> {
    if start.slot != end.slot {
        return Vec::new();
    }
    let children = dom.get(start.slot).map_or(&[][..], |node| &node.children);
    children
        .get(start.offset..end.offset.max(start.offset))
        .unwrap_or_default()
        .iter()
        .filter_map(|&child| layout.get(child).filter(|b| !b.is_text))
        .map(|b| b.bounds)
        .collect()
}

/// Return the parts of the viewport that `range` covers.
fn range_rects(vm: &mut Vm, range: &RangeInner) -> EcmaResult<Vec<Rect>> {
    let (Some(node), Some(start), Some(end)) = (
        range.start_container.as_ref(),
        point_of(range.start_container.as_ref(), range.start_offset),
        point_of(range.end_container.as_ref(), range.end_offset),
    ) else {
        return Ok(Vec::new());
    };
    let faces = page_fonts(vm, node.doc_id)?;
    compute_client_layout(vm, node, |dom, layout, styles, scroll| {
        let fonts = |run: &_| run_font(&faces, styles, run);
        let mut rects = if start == end {
            caret_rect(dom, layout, styles, &fonts, start)
                .into_iter()
                .collect()
        } else {
            SelectedText::between(dom, None, start, end)
                .map(|text| selected_rects(dom, layout, styles, &text, &fonts))
                .unwrap_or_default()
        };
        if start != end {
            rects.extend(covered_boxes(dom, layout, start, end));
        }
        for rect in &mut rects {
            rect.x -= scroll.0;
            rect.y -= scroll.1;
        }
        rects
    })
}

/// Native `range.getClientRects()`.
pub(crate) fn range_client_rects(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let range = read_range(vm, this)?;
    let rects = range_rects(vm, &range)?;
    let mark = save_gc_roots(vm);
    let list = (|| {
        let mut items = Vec::with_capacity(rects.len());
        for rect in rects {
            let [x, y, width, height] = rect.to_array().map(f64::from);
            let item = JsValue::from_handle(build_dom_rect(vm, x, y, width, height)?);
            push_gc_root(vm, item);
            items.push(item);
        }
        build_dom_rect_list(vm, items)
    })();
    restore_gc_roots(vm, mark);
    list.map(JsValue::from_handle)
}

/// Native `range.getBoundingClientRect()`.
pub(crate) fn range_bounding_client_rect(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let range = read_range(vm, this)?;
    let rects = range_rects(vm, &range)?;
    let all = rects.into_iter().reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect {
            x,
            y,
            width: (a.x + a.width).max(b.x + b.width) - x,
            height: (a.y + a.height).max(b.y + b.height) - y,
        }
    });
    let [x, y, width, height] = all.unwrap_or_default().to_array().map(f64::from);
    build_dom_rect(vm, x, y, width, height).map(JsValue::from_handle)
}

/// Return the place in the text next to the point `(x, y)` of the viewport, inside `element`.
pub(crate) fn text_position(
    vm: &mut Vm,
    element: &ElementHandle,
    (x, y): (f32, f32),
) -> EcmaResult<Option<(ElementHandle, usize)>> {
    let doc_id = element.doc_id;
    let faces = page_fonts(vm, doc_id)?;
    let scroll = crate::js::page_scroll::doc_scroll(vm, doc_id);
    let find = |dom: &SlabDom, layout: &LayoutTree, styles: &StyleMap| {
        let fonts = |run: &_| run_font(&faces, styles, run);
        let at = (x + scroll.0, y + scroll.1);
        text_point_at(dom, layout, styles, &fonts, element.slot, at)
    };
    let point = compute_doc_layout_and_styles(vm, doc_id, find)?;
    Ok(point.map(|point| {
        let node = ElementHandle {
            slot: point.slot,
            generation: point.generation,
            doc_id,
        };
        (node, point.offset)
    }))
}
