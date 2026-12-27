//! Authoritative CSSOM View scrolling implementation for `Element` and `Window`.
//!
//! Unifies `scrollTop`/`scrollLeft`, `scroll`/`scrollTo`/`scrollBy`, and
//! `scrollIntoView` (including `scroll-behavior`, `ScrollIntoViewOptions`
//! alignment, overflow clamping, and scroll completion promises).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::js::doc_layout_cache::compute_doc_layout;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, get_prop, get_vm_data, get_vm_data_mut, js_bool, js_num, js_undef,
    make_pending_promise, make_resolved_promise, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::{TimerEntry, push_host_timer};
use crate::layout::LayoutTree;

use super::computed_style::resolve_computed_style_data;
use super::media_query::active_viewport_size;
use super::window::sync_scroll_globals;

const MAX_SCROLL_COORD: f64 = 1_000_000.0;
const SMOOTH_SCROLL_DELAY_MS: u64 = 16;

type NodeKey = (Option<u32>, u32, u32);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollBehaviorKind {
    Auto,
    Instant,
    Smooth,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollLogicalPosition {
    Start,
    Center,
    End,
    Nearest,
}

struct PendingSmoothScroll {
    token: u64,
}

struct ScrollState {
    offsets: HashMap<NodeKey, (f64, f64)>,
    pending: HashMap<NodeKey, PendingSmoothScroll>,
    next_token: u64,
    resolvers_obj: Handle,
}

fn ensure_scroll_state(vm: &mut Vm) -> EcmaResult<()> {
    if get_vm_data::<ScrollState>(vm).is_some() {
        return Ok(());
    }
    let resolvers_obj = alloc_object(vm)?;
    pin_internal_gc_root(vm, resolvers_obj);
    set_vm_data(
        vm,
        ScrollState {
            offsets: HashMap::new(),
            pending: HashMap::new(),
            next_token: 1,
            resolvers_obj,
        },
    );
    Ok(())
}

fn node_key(h: &ElementHandle) -> NodeKey {
    (h.doc_id, h.slot, h.generation)
}

fn sanitize_coord(raw: f64) -> f64 {
    if raw.is_finite() { raw } else { 0.0 }
}

fn clamp_scroll_axis(val: f64, max_scroll: f64) -> f64 {
    let v = sanitize_coord(val);
    if max_scroll > 0.0 {
        v.clamp(0.0, max_scroll)
    } else {
        v.clamp(0.0, MAX_SCROLL_COORD)
    }
}

fn is_root_scrolling_element(vm: &Vm, handle: &ElementHandle) -> bool {
    with_doc_dom(vm, handle.doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let Some(doc) = state.dom.get(doc_slot) else {
            return false;
        };
        if let Some(html_slot) = doc.children.iter().copied().find(|&c| {
            state
                .dom
                .get(c)
                .and_then(|n| n.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("html"))
        }) {
            return html_slot == handle.slot;
        }
        doc.children.iter().copied().find(|&c| {
            state.dom.get(c).is_some_and(|n| {
                matches!(
                    &n.kind,
                    crate::dom::NodeKind::Element { tag } if tag != "#doctype" && tag != "#fragment"
                )
            })
        }) == Some(handle.slot)
    })
    .unwrap_or(false)
}

/// Read the authoritative `(scrollLeft, scrollTop)` offset for `handle`.
pub(super) fn read_element_scroll_offset(vm: &Vm, handle: &ElementHandle) -> (f64, f64) {
    if handle.doc_id.is_none() && is_root_scrolling_element(vm, handle) {
        return with_bridge(vm, |state| {
            let (x, y) = state.scroll_to.unwrap_or((0.0, 0.0));
            (f64::from(x), f64::from(y))
        })
        .unwrap_or((0.0, 0.0));
    }
    get_vm_data::<ScrollState>(vm)
        .and_then(|st| st.offsets.get(&node_key(handle)).copied())
        .unwrap_or((0.0, 0.0))
}

/// Write the authoritative `(scrollLeft, scrollTop)` offset for `handle`.
pub(super) fn write_element_scroll_offset(
    vm: &mut Vm,
    handle: &ElementHandle,
    x: f64,
    y: f64,
) -> EcmaResult<()> {
    ensure_scroll_state(vm)?;
    let (max_x, max_y) = max_scroll_for_element(vm, handle);
    let cx = clamp_scroll_axis(x, max_x);
    let cy = clamp_scroll_axis(y, max_y);
    if let Some(st) = get_vm_data_mut::<ScrollState>(vm) {
        st.offsets.insert(node_key(handle), (cx, cy));
    }
    if handle.doc_id.is_none() && is_root_scrolling_element(vm, handle) {
        let pos = (cx as f32, cy as f32);
        with_bridge(vm, |state| state.scroll_to = Some(pos))?;
        sync_scroll_globals(vm, pos.0, pos.1);
    }
    Ok(())
}

/// Read element `scrollTop` property.
pub(super) fn el_get_scroll_top(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(read_element_scroll_offset(vm, &handle).1))
}

/// Write element `scrollTop` property, respecting CSS `scroll-behavior`.
pub(super) fn el_set_scroll_top(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle);
    let y = vm.to_number(arg(args, 0));
    let _ = perform_element_scroll(vm, &handle, cur.0, y, ScrollBehaviorKind::Auto)?;
    Ok(js_undef())
}

/// Read element `scrollLeft` property.
pub(super) fn el_get_scroll_left(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(read_element_scroll_offset(vm, &handle).0))
}

/// Write element `scrollLeft` property, respecting CSS `scroll-behavior`.
pub(super) fn el_set_scroll_left(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle);
    let x = vm.to_number(arg(args, 0));
    let _ = perform_element_scroll(vm, &handle, x, cur.1, ScrollBehaviorKind::Auto)?;
    Ok(js_undef())
}

fn parse_behavior(raw: &str) -> ScrollBehaviorKind {
    match raw {
        "instant" => ScrollBehaviorKind::Instant,
        "smooth" => ScrollBehaviorKind::Smooth,
        _ => ScrollBehaviorKind::Auto,
    }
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

fn parse_scroll_args(
    vm: &mut Vm,
    args: &[JsValue],
) -> (Option<f64>, Option<f64>, ScrollBehaviorKind) {
    if let Some(obj) = args.first().copied().and_then(|v| v.as_handle())
        && matches!(obj.kind(), HeapKind::Object | HeapKind::Proxy)
    {
        let left = get_prop(vm, obj, "left")
            .ok()
            .filter(|v| !v.is_undefined())
            .map(|v| sanitize_coord(vm.to_number(v)));
        let top = get_prop(vm, obj, "top")
            .ok()
            .filter(|v| !v.is_undefined())
            .map(|v| sanitize_coord(vm.to_number(v)));
        let behavior = get_prop(vm, obj, "behavior")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(ScrollBehaviorKind::Auto, |v| {
                parse_behavior(&vm.format_value(v))
            });
        return (left, top, behavior);
    }
    let x = args
        .first()
        .copied()
        .map(|v| sanitize_coord(vm.to_number(v)));
    let y = args
        .get(1)
        .copied()
        .map(|v| sanitize_coord(vm.to_number(v)));
    (x, y, ScrollBehaviorKind::Auto)
}

fn effective_is_smooth(vm: &mut Vm, handle: &ElementHandle, behavior: ScrollBehaviorKind) -> bool {
    match behavior {
        ScrollBehaviorKind::Instant => false,
        ScrollBehaviorKind::Smooth => true,
        ScrollBehaviorKind::Auto => {
            let data = resolve_computed_style_data(vm, handle);
            data.props
                .get("scroll-behavior")
                .is_some_and(|v| v.eq_ignore_ascii_case("smooth"))
        }
    }
}

fn subtree_scroll_extents(tree: &LayoutTree, root_slot: u32) -> Option<(f64, f64, f64, f64)> {
    let root = tree.get(root_slot)?;
    let origin_x = f64::from(root.bounds.x);
    let origin_y = f64::from(root.bounds.y);
    let client_w = f64::from(root.bounds.width).max(0.0);
    let client_h = f64::from(root.bounds.height).max(0.0);
    let mut max_right = origin_x + client_w;
    let mut max_bottom = origin_y + client_h;
    for b in tree.boxes() {
        if b.slot_index == root_slot {
            continue;
        }
        let mut cur = b.parent_slot;
        let mut hops = 0usize;
        let mut inside = false;
        while let Some(p) = cur {
            if p == root_slot {
                inside = true;
                break;
            }
            if hops >= 512 {
                break;
            }
            cur = tree.get(p).and_then(|pb| pb.parent_slot);
            hops = hops.saturating_add(1);
        }
        if inside {
            max_right = max_right.max(f64::from(b.bounds.x + b.bounds.width));
            max_bottom = max_bottom.max(f64::from(b.bounds.y + b.bounds.height));
        }
    }
    Some((
        (max_right - origin_x).max(client_w),
        (max_bottom - origin_y).max(client_h),
        client_w,
        client_h,
    ))
}

fn parse_iframe_dim_attr(raw: Option<&str>) -> Option<f64> {
    let v = raw?
        .trim()
        .trim_end_matches("px")
        .trim()
        .parse::<f64>()
        .ok()?;
    (v.is_finite() && v >= 1.0).then_some(v)
}

fn viewport_size_for_doc(vm: &Vm, doc_id: Option<u32>) -> (f64, f64) {
    if let Some(id) = doc_id {
        let (parent_doc_id, iframe_slot) = crate::js::iframe::lookup_frame_origin(vm, id);
        let dims = with_doc_dom(vm, parent_doc_id, |state| {
            let slot = state.dom.get(iframe_slot)?;
            let w = parse_iframe_dim_attr(slot.attr("width")).unwrap_or(300.0);
            let h = parse_iframe_dim_attr(slot.attr("height")).unwrap_or(150.0);
            Some((w, h))
        })
        .ok()
        .flatten();
        if let Some(d) = dims {
            return d;
        }
    }
    active_viewport_size(vm)
}

fn parse_computed_px(raw: &str) -> Option<f64> {
    let px = raw.trim().strip_suffix("px")?.trim().parse::<f64>().ok()?;
    px.is_finite().then_some(px.max(0.0))
}

fn doc_padding_end_overflow(
    vm: &mut Vm,
    doc_id: Option<u32>,
    root_slots: &[(u32, u32)],
) -> (f64, f64) {
    let mut pad_r = 0.0_f64;
    let mut pad_b = 0.0_f64;
    for &(slot, generation) in root_slots {
        let handle = ElementHandle {
            slot,
            generation,
            doc_id,
        };
        let data = resolve_computed_style_data(vm, &handle);
        if let Some(px) = data
            .props
            .get("padding-right")
            .and_then(|s| parse_computed_px(s))
        {
            pad_r = pad_r.max(px);
        }
        if let Some(px) = data
            .props
            .get("padding-bottom")
            .and_then(|s| parse_computed_px(s))
        {
            pad_b = pad_b.max(px);
        }
    }
    (pad_r, pad_b)
}

fn max_scroll_for_doc(vm: &mut Vm, doc_id: Option<u32>) -> (f64, f64) {
    let (vp_w, vp_h) = viewport_size_for_doc(vm, doc_id);
    let (max_w, max_h, child_max_w, child_max_h, root_slots) =
        compute_doc_layout(vm, doc_id, |dom, tree| {
            let mut max_w = 0.0_f64;
            let mut max_h = 0.0_f64;
            let mut child_max_w = 0.0_f64;
            let mut child_max_h = 0.0_f64;
            let mut roots = Vec::new();
            for node in dom.iter_slots() {
                if let Some(tag) = node.tag()
                    && (tag.eq_ignore_ascii_case("html") || tag.eq_ignore_ascii_case("body"))
                {
                    roots.push((node.slot_index, node.generation));
                }
            }
            for b in tree.boxes() {
                if b.is_text {
                    continue;
                }
                let right = f64::from(b.bounds.x + b.bounds.width);
                let bottom = f64::from(b.bounds.y + b.bounds.height);
                max_w = max_w.max(right);
                max_h = max_h.max(bottom);
                if !roots.iter().any(|&(s, _)| s == b.slot_index) {
                    child_max_w = child_max_w.max(right);
                    child_max_h = child_max_h.max(bottom);
                }
            }
            (max_w, max_h, child_max_w, child_max_h, roots)
        })
        .unwrap_or((0.0, 0.0, 0.0, 0.0, Vec::new()));
    let (pad_r, pad_b) = doc_padding_end_overflow(vm, doc_id, &root_slots);
    let total_w = max_w.max(child_max_w + pad_r);
    let total_h = max_h.max(child_max_h + pad_b);
    ((total_w - vp_w).max(0.0), (total_h - vp_h).max(0.0))
}

fn max_scroll_for_element(vm: &mut Vm, handle: &ElementHandle) -> (f64, f64) {
    if is_root_scrolling_element(vm, handle) {
        return max_scroll_for_doc(vm, handle.doc_id);
    }
    let extents = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        subtree_scroll_extents(tree, handle.slot)
    })
    .ok()
    .flatten();
    match extents {
        Some((sw, sh, cw, ch)) => ((sw - cw).max(0.0), (sh - ch).max(0.0)),
        None => (0.0, 0.0),
    }
}

fn resolve_promise_with_interrupted(
    vm: &mut Vm,
    resolve: JsValue,
    interrupted: bool,
) -> EcmaResult<()> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "interrupted", js_bool(interrupted))?;
    let _ = vm.call_value(resolve, js_undef(), &[JsValue::from_handle(obj)])?;
    Ok(())
}

fn cancel_pending_scroll(vm: &mut Vm, key: NodeKey) -> EcmaResult<()> {
    let taken = get_vm_data_mut::<ScrollState>(vm).and_then(|st| {
        let entry = st.pending.remove(&key)?;
        Some((entry.token, st.resolvers_obj))
    });
    if let Some((token, resolvers_obj)) = taken {
        let tkey = token.to_string();
        let resolve = get_prop(vm, resolvers_obj, &tkey).ok();
        let _ = set_prop(vm, resolvers_obj, &tkey, js_undef());
        if let Some(res_fn) = resolve
            && !res_fn.is_undefined()
        {
            resolve_promise_with_interrupted(vm, res_fn, true)?;
        }
    }
    Ok(())
}

fn perform_element_scroll(
    vm: &mut Vm,
    handle: &ElementHandle,
    target_x: f64,
    target_y: f64,
    behavior: ScrollBehaviorKind,
) -> EcmaResult<JsValue> {
    ensure_scroll_state(vm)?;
    let key = node_key(handle);
    cancel_pending_scroll(vm, key)?;
    let (max_x, max_y) = max_scroll_for_element(vm, handle);
    let tx = clamp_scroll_axis(target_x, max_x);
    let ty = clamp_scroll_axis(target_y, max_y);
    let smooth = effective_is_smooth(vm, handle, behavior);
    if !smooth {
        write_element_scroll_offset(vm, handle, tx, ty)?;
        let obj = alloc_object(vm)?;
        set_prop(vm, obj, "interrupted", js_bool(false))?;
        return make_resolved_promise(vm, JsValue::from_handle(obj));
    }

    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    let Some((token, resolvers_obj)) = get_vm_data_mut::<ScrollState>(vm).map(|st| {
        let t = st.next_token;
        st.next_token = st.next_token.saturating_add(1);
        st.pending.insert(key, PendingSmoothScroll { token: t });
        (t, st.resolvers_obj)
    }) else {
        let obj = alloc_object(vm)?;
        set_prop(vm, obj, "interrupted", js_bool(false))?;
        return make_resolved_promise(vm, JsValue::from_handle(obj));
    };
    let tkey = token.to_string();
    set_prop(vm, resolvers_obj, &tkey, resolve)?;

    let (timer_id, max_timers) = with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    })?;
    let h_clone = handle.clone();
    let cb = vm.alloc_host_fn(Box::new(move |vm, _args| {
        let active = get_vm_data_mut::<ScrollState>(vm).and_then(|st| {
            let cur = st.pending.get(&key)?;
            if cur.token != token {
                return None;
            }
            let _ = st.pending.remove(&key);
            Some(st.resolvers_obj)
        });
        let Some(robj) = active else {
            return Ok(js_undef());
        };
        let tk = token.to_string();
        let res_fn = get_prop(vm, robj, &tk).ok();
        let _ = set_prop(vm, robj, &tk, js_undef());
        write_element_scroll_offset(vm, &h_clone, tx, ty)?;
        if let Some(rf) = res_fn
            && !rf.is_undefined()
        {
            resolve_promise_with_interrupted(vm, rf, false)?;
        }
        Ok(js_undef())
    }))?;
    let _ = push_host_timer(
        vm,
        TimerEntry {
            id: timer_id,
            delay_ms: SMOOTH_SCROLL_DELAY_MS,
            interval_ms: None,
            nesting_level: 0,
            doc_id: handle.doc_id,
            callback: cb,
        },
        max_timers,
    );
    Ok(JsValue::from_handle(promise))
}

/// Implementation of `Element.prototype.scroll()` and `Element.prototype.scrollTo()`.
pub(super) fn el_scroll_to(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle);
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll(
        vm,
        &handle,
        left.unwrap_or(cur.0),
        top.unwrap_or(cur.1),
        behavior,
    )
}

/// Implementation of `Element.prototype.scrollBy()`.
pub(super) fn el_scroll_by(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle);
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll(
        vm,
        &handle,
        cur.0 + left.unwrap_or(0.0),
        cur.1 + top.unwrap_or(0.0),
        behavior,
    )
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
    let Some(first) = args.first().copied() else {
        return (
            ScrollLogicalPosition::Start,
            ScrollLogicalPosition::Nearest,
            ScrollBehaviorKind::Auto,
        );
    };
    if first.is_undefined() || first.is_null() {
        return (
            ScrollLogicalPosition::Start,
            ScrollLogicalPosition::Nearest,
            ScrollBehaviorKind::Auto,
        );
    }
    if let Some(obj) = first.as_handle()
        && matches!(obj.kind(), HeapKind::Object | HeapKind::Proxy)
    {
        let block = get_prop(vm, obj, "block")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(ScrollLogicalPosition::Start, |v| {
                parse_logical_position(&vm.format_value(v), ScrollLogicalPosition::Start)
            });
        let inline = get_prop(vm, obj, "inline")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(ScrollLogicalPosition::Nearest, |v| {
                parse_logical_position(&vm.format_value(v), ScrollLogicalPosition::Nearest)
            });
        let behavior = get_prop(vm, obj, "behavior")
            .ok()
            .filter(|v| !v.is_undefined())
            .map_or(ScrollBehaviorKind::Auto, |v| {
                parse_behavior(&vm.format_value(v))
            });
        return (block, inline, behavior);
    }
    if vm.is_truthy(first) {
        (
            ScrollLogicalPosition::Start,
            ScrollLogicalPosition::Nearest,
            ScrollBehaviorKind::Auto,
        )
    } else {
        (
            ScrollLogicalPosition::End,
            ScrollLogicalPosition::Nearest,
            ScrollBehaviorKind::Auto,
        )
    }
}

fn find_scroll_container(vm: &mut Vm, target: &ElementHandle) -> Option<ElementHandle> {
    let ancestors = with_doc_dom(vm, target.doc_id, |state| {
        let mut out = Vec::new();
        let mut cur = state.dom.get(target.slot)?.parent;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < 256 {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if matches!(node.kind, crate::dom::NodeKind::Element { ref tag } if tag != "#doctype" && tag != "#fragment")
            {
                out.push(ElementHandle {
                    slot: cur,
                    generation: node.generation,
                    doc_id: target.doc_id,
                });
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        Some(out)
    })
    .ok()
    .flatten()?;

    for anc in &ancestors {
        let data = resolve_computed_style_data(vm, anc);
        let ox = data.props.get("overflow-x").map(String::as_str);
        let oy = data.props.get("overflow-y").map(String::as_str);
        let scrollable_style =
            matches!(ox, Some("auto" | "scroll")) || matches!(oy, Some("auto" | "scroll"));
        if scrollable_style {
            return Some(anc.clone());
        }
    }
    ancestors.into_iter().last()
}

/// Implementation of `Element.prototype.scrollIntoView()`.
pub(super) fn el_scroll_into_view(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (block, inline, behavior) = parse_scroll_into_view_opts(vm, args);
    let container = find_scroll_container(vm, &handle);
    let target_rect = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        let t = tree.get(handle.slot)?.bounds;
        let c = container
            .as_ref()
            .and_then(|ch| tree.get(ch.slot))
            .map(|cb| cb.bounds);
        Some((t, c))
    })
    .ok()
    .flatten();

    let Some((t_bounds, c_bounds)) = target_rect else {
        let obj = alloc_object(vm)?;
        set_prop(vm, obj, "interrupted", js_bool(false))?;
        return make_resolved_promise(vm, JsValue::from_handle(obj));
    };

    let Some(scroll_el) = container else {
        let obj = alloc_object(vm)?;
        set_prop(vm, obj, "interrupted", js_bool(false))?;
        return make_resolved_promise(vm, JsValue::from_handle(obj));
    };

    let is_root = is_root_scrolling_element(vm, &scroll_el);
    let (cur_x, cur_y) = read_element_scroll_offset(vm, &scroll_el);
    let (rel_x, rel_y, vp_w, vp_h) = if is_root {
        let (vw, vh) = viewport_size_for_doc(vm, handle.doc_id);
        (f64::from(t_bounds.x), f64::from(t_bounds.y), vw, vh)
    } else if let Some(cb) = c_bounds {
        (
            f64::from(t_bounds.x - cb.x),
            f64::from(t_bounds.y - cb.y),
            f64::from(cb.width),
            f64::from(cb.height),
        )
    } else {
        let (vw, vh) = viewport_size_for_doc(vm, handle.doc_id);
        (f64::from(t_bounds.x), f64::from(t_bounds.y), vw, vh)
    };

    let next_x = align_axis(rel_x, f64::from(t_bounds.width), cur_x, vp_w, inline);
    let next_y = align_axis(rel_y, f64::from(t_bounds.height), cur_y, vp_h, block);
    perform_element_scroll(vm, &scroll_el, next_x, next_y, behavior)
}

/// Clamp window scroll coordinates against the main document's scrollable overflow.
pub(super) fn clamp_window_scroll(vm: &mut Vm, x: f32, y: f32) -> (f32, f32) {
    let (max_x, max_y) = max_scroll_for_doc(vm, None);
    (
        clamp_scroll_axis(f64::from(x), max_x) as f32,
        clamp_scroll_axis(f64::from(y), max_y) as f32,
    )
}
