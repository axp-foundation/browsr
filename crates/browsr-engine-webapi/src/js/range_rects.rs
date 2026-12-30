//! Places of text on the page for `Range` and `caretPositionFromPoint`.

use std::sync::Arc;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::font_face::FontFaceRegistry;
use crate::js::dom_extras::build_dom_rect_list;
use crate::js::dom_ranges::{RangeInner, build_dom_rect, read_range};
use crate::js::element::ElementHandle;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::read_doc_dom;
use crate::js::selection_bridge::{self, TextPointDto};

fn page_fonts(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<Arc<FontFaceRegistry>> {
    read_doc_dom(vm, doc_id, |state| {
        state
            .layout_resources
            .font_faces
            .clone()
            .unwrap_or_default()
    })
}

fn point_of(container: Option<&ElementHandle>, offset: usize) -> Option<TextPointDto> {
    container.map(|node| TextPointDto {
        slot: node.slot,
        generation: node.generation,
        offset,
    })
}

/// Return the parts of the viewport that `range` covers.
fn range_rects(vm: &mut Vm, range: &RangeInner) -> EcmaResult<Vec<[f32; 4]>> {
    let (Some(node), Some(start), Some(end)) = (
        range.start_container.as_ref(),
        point_of(range.start_container.as_ref(), range.start_offset),
        point_of(range.end_container.as_ref(), range.end_offset),
    ) else {
        return Ok(Vec::new());
    };
    let faces = page_fonts(vm, node.doc_id)?;
    selection_bridge::range_client_rects(
        vm,
        node.doc_id,
        node.slot,
        node.generation,
        (start, end),
        faces,
    )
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
            let [x, y, width, height] = rect.map(f64::from);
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
        let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
        [
            x,
            y,
            (a[0] + a[2]).max(b[0] + b[2]) - x,
            (a[1] + a[3]).max(b[1] + b[3]) - y,
        ]
    });
    let [x, y, width, height] = all.unwrap_or([0.0; 4]).map(f64::from);
    build_dom_rect(vm, x, y, width, height).map(JsValue::from_handle)
}

/// Return the place in the text next to the point `(x, y)` of the viewport, inside `element`.
pub(crate) fn text_position(
    vm: &mut Vm,
    element: &ElementHandle,
    point: (f32, f32),
) -> EcmaResult<Option<(ElementHandle, usize)>> {
    let doc_id = element.doc_id;
    let faces = page_fonts(vm, doc_id)?;
    let found = selection_bridge::text_position_at(vm, doc_id, element.slot, point, faces)?;
    Ok(found.map(|p| {
        let node = ElementHandle {
            slot: p.slot,
            generation: p.generation,
            doc_id,
        };
        (node, p.offset)
    }))
}
