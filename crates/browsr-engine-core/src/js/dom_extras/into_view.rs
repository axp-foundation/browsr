//! `scrollIntoView`, and scrolling that shows a focused element.

use ecmar::{EcmaResult, HeapKind, JsValue, Vm};

use crate::js::doc_layout_cache::compute_doc_layout;
use crate::js::ecmar_rt::{get_prop, make_resolved_promise};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;

use super::media_query::viewport_size_of;
use super::scroll::{
    ScrollBehaviorKind, clamp_to_element, parse_behavior, perform_element_scroll,
    read_element_scroll_offset, resolved_obj, scroll_axes_for_element,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollLogicalPosition {
    Start,
    Center,
    End,
    Nearest,
    /// Stay when it is visible.
    IfHidden,
}

fn parse_logical_position(raw: &str, default: ScrollLogicalPosition) -> ScrollLogicalPosition {
    match raw {
        "start" => ScrollLogicalPosition::Start,
        "center" => ScrollLogicalPosition::Center,
        "end" => ScrollLogicalPosition::End,
        "nearest" => ScrollLogicalPosition::Nearest,
        _ => default,
    }
}

fn align_axis(
    elem_start: f64,
    elem_size: f64,
    scroll_pos: f64,
    vp_size: f64,
    align: ScrollLogicalPosition,
) -> f64 {
    match align {
        ScrollLogicalPosition::Start => elem_start,
        ScrollLogicalPosition::End => elem_start + elem_size - vp_size,
        ScrollLogicalPosition::Center => elem_start + (elem_size - vp_size) * 0.5,
        ScrollLogicalPosition::Nearest => {
            let elem_end = elem_start + elem_size;
            let vp_end = scroll_pos + vp_size;
            if elem_start < scroll_pos && elem_end > vp_end {
                scroll_pos
            } else if elem_start < scroll_pos || (elem_end > vp_end && elem_size > vp_size) {
                elem_start
            } else if elem_end > vp_end {
                elem_end - vp_size
            } else {
                scroll_pos
            }
        }
        ScrollLogicalPosition::IfHidden => {
            let [start, size, view_start, view_size] =
                [elem_start, elem_size, scroll_pos, vp_size].map(|v| v as f32);
            let to_center = (start + size * 0.5) - (view_start + view_size * 0.5);
            let (before, after) = (start - view_start, start + size - view_start - view_size);
            let delta = if (before >= 0.0 && after <= 0.0) || (before <= 0.0 && after >= 0.0) {
                0.0
            } else if start + size <= view_start || start >= view_start + view_size {
                if size > view_size { before } else { to_center }
            } else if (before < 0.0) == (size <= view_size) {
                before
            } else {
                after
            };
            scroll_pos + f64::from(delta)
        }
    }
}

fn parse_scroll_into_view_opts(
    vm: &mut Vm,
    args: &[JsValue],
) -> (
    ScrollLogicalPosition,
    ScrollLogicalPosition,
    ScrollBehaviorKind,
) {
    use ScrollLogicalPosition as P;
    let default = (P::Start, P::Nearest, ScrollBehaviorKind::Auto);
    let Some(first) = args
        .first()
        .copied()
        .filter(|v| !v.is_undefined() && !v.is_null())
    else {
        return default;
    };
    if let Some(obj) = first
        .as_handle()
        .filter(|o| matches!(o.kind(), HeapKind::Object | HeapKind::Proxy))
    {
        let mut opt_str = |k: &str| {
            get_prop(vm, obj, k)
                .ok()
                .filter(|v| !v.is_undefined())
                .map(|v| vm.format_value(v))
        };
        let block = opt_str("block").map_or(P::Start, |s| parse_logical_position(&s, P::Start));
        let inline =
            opt_str("inline").map_or(P::Nearest, |s| parse_logical_position(&s, P::Nearest));
        let behavior = opt_str("behavior").map_or(ScrollBehaviorKind::Auto, |s| parse_behavior(&s));
        return (block, inline, behavior);
    }
    if vm.is_truthy(first) {
        default
    } else {
        (P::End, P::Nearest, ScrollBehaviorKind::Auto)
    }
}

/// An element or the page that `scrollIntoView` moves.
struct IntoViewStep {
    handle: ElementHandle,
    /// Offset at which the target stands in the asked place.
    to: (f64, f64),
    from: (f64, f64),
}

/// Return what moves to bring `target` into view, from inner to outer.
fn into_view_steps(
    vm: &mut Vm,
    target: &ElementHandle,
    (block, inline): (ScrollLogicalPosition, ScrollLogicalPosition),
) -> Option<Vec<IntoViewStep>> {
    let doc_id = target.doc_id;
    let (bounds, areas, root) = compute_doc_layout(vm, doc_id, |dom, tree| {
        let bounds = tree.get(target.slot)?.bounds;
        let mut areas = Vec::new();
        for (slot, area) in tree.scroll_areas_around(target.slot) {
            if slot == target.slot {
                continue;
            }
            let (b, generation) = (tree.get(slot)?.bounds, dom.get(slot)?.generation);
            areas.push((
                slot,
                generation,
                area,
                (b.x + area.port.x, b.y + area.port.y),
            ));
        }
        let html = &dom.get(dom.document_slot())?.children;
        let root = html
            .iter()
            .filter_map(|&slot| dom.get(slot))
            .find(|node| node.tag().is_some_and(|t| t != "#doctype"))
            .map(|node| (node.slot_index, node.generation))
            .filter(|_| !tree.is_fixed_to_window(target.slot));
        Some((bounds, areas, root))
    })
    .ok()
    .flatten()?;
    let (width, height) = (f64::from(bounds.width), f64::from(bounds.height));
    // The areas inside move the target before the areas around them do.
    let (mut x, mut y) = (f64::from(bounds.x), f64::from(bounds.y));
    let mut steps = Vec::with_capacity(areas.len().saturating_add(1));
    for (slot, generation, area, (port_x, port_y)) in areas {
        let handle = ElementHandle {
            slot,
            generation,
            doc_id,
        };
        let axes = scroll_axes_for_element(vm, &handle);
        let (x_align, y_align) = if axes.vertical {
            (block, inline)
        } else {
            (inline, block)
        };
        let from = (f64::from(area.offset.0), f64::from(area.offset.1));
        let (port_w, port_h) = (f64::from(area.port.width), f64::from(area.port.height));
        let to_x = if axes.x_reversed {
            let from_right = f64::from(port_x) + port_w - (x + width) - from.0;
            -align_axis(from_right, width, -from.0, port_w, x_align)
        } else {
            align_axis(
                x - f64::from(port_x) + from.0,
                width,
                from.0,
                port_w,
                x_align,
            )
        };
        let to_y = align_axis(
            y - f64::from(port_y) + from.1,
            height,
            from.1,
            port_h,
            y_align,
        );
        let to = clamp_to_element(vm, &handle, None, (to_x, to_y));
        x -= to.0 - from.0;
        y -= to.1 - from.1;
        steps.push(IntoViewStep { handle, to, from });
    }
    if let Some((slot, generation)) = root {
        let handle = ElementHandle {
            slot,
            generation,
            doc_id,
        };
        let from = read_element_scroll_offset(vm, &handle, None);
        let (view_w, view_h) = viewport_size_of(vm, doc_id);
        let to = (
            align_axis(x, width, from.0, view_w, inline),
            align_axis(y, height, from.1, view_h, block),
        );
        let to = clamp_to_element(vm, &handle, None, to);
        steps.push(IntoViewStep { handle, to, from });
    }
    Some(steps)
}

/// Implementation of `Element.prototype.scrollIntoView()`.
pub(super) fn el_scroll_into_view(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (block, inline, behavior) = parse_scroll_into_view_opts(vm, args);
    let steps = into_view_steps(vm, &handle, (block, inline)).unwrap_or_default();
    let mut done = None;
    let last = steps.len().saturating_sub(1);
    for (index, step) in steps.into_iter().enumerate() {
        if step.to != step.from || index == last {
            let (x, y) = step.to;
            let promise = perform_element_scroll(vm, &step.handle, None, x, y, behavior)?;
            done = Some(promise);
        }
    }
    if let Some(promise) = done {
        return Ok(promise);
    }
    let obj = resolved_obj(vm, false)?;
    make_resolved_promise(vm, obj)
}

/// Scroll what is around `handle` when the user cannot see all of it.
pub(crate) fn show_element(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<()> {
    let is_root = with_doc_dom(vm, handle.doc_id, |state| {
        let tag = state.dom.get(handle.slot).and_then(|node| node.tag());
        tag.is_some_and(|t| t.eq_ignore_ascii_case("html") || t.eq_ignore_ascii_case("body"))
    })?;
    if is_root {
        return Ok(());
    }
    let place = ScrollLogicalPosition::IfHidden;
    let steps = into_view_steps(vm, handle, (place, place)).unwrap_or_default();
    for step in steps.into_iter().filter(|step| step.to != step.from) {
        let (x, y) = step.to;
        perform_element_scroll(vm, &step.handle, None, x, y, ScrollBehaviorKind::Auto)?;
    }
    Ok(())
}
