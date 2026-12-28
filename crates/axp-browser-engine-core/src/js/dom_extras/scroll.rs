//! Authoritative CSSOM View scrolling implementation for `Element` and `Window`.
//!
//! Unifies `scrollTop`/`scrollLeft`, `scroll`/`scrollTo`/`scrollBy`, and
//! `scrollIntoView` (including `scroll-behavior`, `ScrollIntoViewOptions`
//! alignment, overflow clamping, and scroll completion promises).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, Vm};

use crate::js::doc_layout_cache::compute_doc_layout;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, get_prop, get_vm_data, get_vm_data_mut, js_bool, js_num, js_undef,
    make_pending_promise, make_resolved_promise, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::page_scroll::{doc_scroll, set_doc_scroll};
use crate::js::web_apis::{TimerEntry, push_host_timer};
use crate::layout::ScrollArea;

use super::computed_style::resolve_computed_style_data;
use super::media_query::viewport_size_of;
use super::scroll_bounds::{doc_padding_end_overflow, read_own_scroll_bounds, scrollable_axes};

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

#[derive(Clone, Copy, PartialEq, Eq)]
struct ScrollAxes {
    vertical: bool,
    x_reversed: bool,
}

impl ScrollAxes {
    fn from_writing_mode(wm: Option<&str>) -> Self {
        let lower = wm.map(|s| s.trim().to_ascii_lowercase());
        let vertical = matches!(
            lower.as_deref(),
            Some("vertical-rl" | "sideways-rl" | "vertical-lr" | "sideways-lr")
        );
        let x_reversed = matches!(lower.as_deref(), Some("vertical-rl" | "sideways-rl"));
        Self {
            vertical,
            x_reversed,
        }
    }
}

fn scroll_axes_for_element(vm: &mut Vm, handle: &ElementHandle) -> ScrollAxes {
    let data = resolve_computed_style_data(vm, handle);
    ScrollAxes::from_writing_mode(data.props.get("writing-mode").map(String::as_str))
}

fn clamp_scroll_axis(val: f64, max_scroll: f64) -> f64 {
    clamp_scroll_axis_signed(val, max_scroll, false)
}

fn clamp_scroll_axis_signed(val: f64, max_scroll: f64, reversed: bool) -> f64 {
    let v = sanitize_coord(val);
    let lim = if max_scroll > 0.0 {
        max_scroll
    } else {
        MAX_SCROLL_COORD
    };
    if reversed {
        v.clamp(-lim, 0.0)
    } else {
        v.clamp(0.0, lim)
    }
}

pub(super) fn is_root_scrolling_element(vm: &Vm, handle: &ElementHandle) -> bool {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(doc) = state.dom.get(state.dom.document_slot()) else {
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
                matches!(&n.kind, crate::dom::NodeKind::Element { tag } if tag != "#doctype" && tag != "#fragment")
            })
        }) == Some(handle.slot)
    })
    .unwrap_or(false)
}

/// Read the authoritative `(scrollLeft, scrollTop)` offset for `handle`.
///
/// `this` is the object of the element when a script asks. Its own size properties win.
fn read_element_scroll_offset(
    vm: &mut Vm,
    handle: &ElementHandle,
    this: Option<JsValue>,
) -> (f64, f64) {
    if is_root_scrolling_element(vm, handle) {
        let (x, y) = doc_scroll(vm, handle.doc_id);
        return (f64::from(x), f64::from(y));
    }
    let wanted = with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.element_scroll(handle.slot)
    })
    .unwrap_or_default();
    if wanted == (0.0, 0.0) {
        return (0.0, 0.0);
    }
    let (x, y) = if this.is_some_and(|this| read_own_scroll_bounds(vm, this).is_some()) {
        wanted
    } else {
        // The content can shrink after the scroll.
        scroll_area(vm, handle).map_or((0.0, 0.0), |area| area.offset)
    };
    (f64::from(x), f64::from(y))
}

fn scroll_area(vm: &mut Vm, handle: &ElementHandle) -> Option<ScrollArea> {
    compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        tree.scroll_area(handle.slot).copied()
    })
    .ok()
    .flatten()
}

/// Write the `(scrollLeft, scrollTop)` offset for `handle`. It is within the limits already.
fn write_element_scroll_offset(
    vm: &mut Vm,
    handle: &ElementHandle,
    x: f64,
    y: f64,
) -> EcmaResult<()> {
    let to = (x as f32, y as f32);
    if is_root_scrolling_element(vm, handle) {
        return set_doc_scroll(vm, handle.doc_id, to);
    }
    with_doc_dom(vm, handle.doc_id, |state| {
        if state.dom.set_element_scroll(handle.slot, to) {
            state.dom_mutated = true;
        }
    })
}

/// Read element `scrollTop` property.
pub(super) fn el_get_scroll_top(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(
        read_element_scroll_offset(vm, &handle, Some(this)).1,
    ))
}

/// Write element `scrollTop` property, respecting CSS `scroll-behavior`.
pub(super) fn el_set_scroll_top(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle, Some(this));
    let y = vm.to_number(arg(args, 0));
    let _ = perform_element_scroll(vm, &handle, Some(this), cur.0, y, ScrollBehaviorKind::Auto)?;
    Ok(js_undef())
}

/// Read element `scrollLeft` property.
pub(super) fn el_get_scroll_left(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(
        read_element_scroll_offset(vm, &handle, Some(this)).0,
    ))
}

/// Write element `scrollLeft` property, respecting CSS `scroll-behavior`.
pub(super) fn el_set_scroll_left(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle, Some(this));
    let x = vm.to_number(arg(args, 0));
    let _ = perform_element_scroll(vm, &handle, Some(this), x, cur.1, ScrollBehaviorKind::Auto)?;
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

fn max_scroll_for_doc(vm: &mut Vm, doc_id: Option<u32>) -> (f64, f64) {
    let (vp_w, vp_h) = viewport_size_of(vm, doc_id);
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
            let (reach_x, reach_y) = tree.reach();
            max_w = max_w.max(f64::from(reach_x));
            max_h = max_h.max(f64::from(reach_y));
            for b in tree.boxes() {
                if b.is_text || roots.iter().any(|&(s, _)| s == b.slot_index) {
                    continue;
                }
                let (mut right, mut bottom) =
                    (b.bounds.x + b.bounds.width, b.bounds.y + b.bounds.height);
                if let Some(clip) = b.clip_rect {
                    right = right.min(clip.x + clip.width);
                    bottom = bottom.min(clip.y + clip.height);
                }
                child_max_w = child_max_w.max(f64::from(right.min(reach_x)));
                child_max_h = child_max_h.max(f64::from(bottom.min(reach_y)));
            }
            (max_w, max_h, child_max_w, child_max_h, roots)
        })
        .unwrap_or((0.0, 0.0, 0.0, 0.0, Vec::new()));
    let (pad_r, pad_b) = doc_padding_end_overflow(vm, doc_id, &root_slots);
    let total_w = max_w.max(child_max_w + pad_r);
    let total_h = max_h.max(child_max_h + pad_b);
    ((total_w - vp_w).max(0.0), (total_h - vp_h).max(0.0))
}

/// Return the point nearest to `to` that `handle` can scroll to.
fn clamp_to_element(
    vm: &mut Vm,
    handle: &ElementHandle,
    this: Option<JsValue>,
    to: (f64, f64),
) -> (f64, f64) {
    if is_root_scrolling_element(vm, handle) {
        let (max_x, max_y) = max_scroll_for_doc(vm, handle.doc_id);
        return (
            clamp_scroll_axis(to.0, max_x),
            clamp_scroll_axis(to.1, max_y),
        );
    }
    let (x, y) = (sanitize_coord(to.0), sanitize_coord(to.1));
    if let Some((max_x, max_y)) = this.and_then(|this| read_own_scroll_bounds(vm, this)) {
        let (can_x, can_y) = scrollable_axes(vm, handle);
        let max_x = if can_x { max_x } else { 0.0 };
        let max_y = if can_y { max_y } else { 0.0 };
        let x = if scroll_axes_for_element(vm, handle).x_reversed {
            x.clamp(-max_x, 0.0)
        } else {
            x.clamp(0.0, max_x)
        };
        return (x, y.clamp(0.0, max_y));
    }
    scroll_area(vm, handle).map_or((0.0, 0.0), |area| {
        let (x, y) = area.clamp((x as f32, y as f32));
        (f64::from(x), f64::from(y))
    })
}

fn resolved_obj(vm: &mut Vm, interrupted: bool) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    set_prop(vm, obj, "interrupted", js_bool(interrupted))?;
    Ok(JsValue::from_handle(obj))
}

fn resolve_promise_with_interrupted(
    vm: &mut Vm,
    resolve: JsValue,
    interrupted: bool,
) -> EcmaResult<()> {
    let obj = resolved_obj(vm, interrupted)?;
    let _ = vm.call_value(resolve, js_undef(), &[obj])?;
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
    this: Option<JsValue>,
    target_x: f64,
    target_y: f64,
    behavior: ScrollBehaviorKind,
) -> EcmaResult<JsValue> {
    ensure_scroll_state(vm)?;
    let key = node_key(handle);
    cancel_pending_scroll(vm, key)?;
    let (tx, ty) = clamp_to_element(vm, handle, this, (target_x, target_y));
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
        let obj = resolved_obj(vm, false)?;
        return make_resolved_promise(vm, obj);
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
    let cur = read_element_scroll_offset(vm, &handle, Some(this));
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll(
        vm,
        &handle,
        Some(this),
        left.unwrap_or(cur.0),
        top.unwrap_or(cur.1),
        behavior,
    )
}

/// Implementation of `Element.prototype.scrollBy()`.
pub(super) fn el_scroll_by(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let cur = read_element_scroll_offset(vm, &handle, Some(this));
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll(
        vm,
        &handle,
        Some(this),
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
            .map(|node| (node.slot_index, node.generation));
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
            done = Some(perform_element_scroll(
                vm,
                &step.handle,
                None,
                x,
                y,
                behavior,
            )?);
        }
    }
    if let Some(promise) = done {
        return Ok(promise);
    }
    let obj = resolved_obj(vm, false)?;
    make_resolved_promise(vm, obj)
}

/// Clamp window scroll coordinates against the scrollable overflow of `doc_id`.
pub(super) fn clamp_window_scroll(vm: &mut Vm, doc_id: Option<u32>, x: f32, y: f32) -> (f32, f32) {
    let (max_x, max_y) = max_scroll_for_doc(vm, doc_id);
    (
        clamp_scroll_axis(f64::from(x), max_x) as f32,
        clamp_scroll_axis(f64::from(y), max_y) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sideways_rl_axes_and_clamping() {
        let rl = ScrollAxes::from_writing_mode(Some("sideways-rl"));
        assert!(rl.vertical && rl.x_reversed);
        let lr = ScrollAxes::from_writing_mode(Some("vertical-lr"));
        assert!(lr.vertical && !lr.x_reversed);
        let h = ScrollAxes::from_writing_mode(Some("horizontal-tb"));
        assert!(!h.vertical && !h.x_reversed);
        assert_eq!(clamp_scroll_axis_signed(-200.0, 300.0, true), -200.0);
        assert_eq!(clamp_scroll_axis_signed(50.0, 300.0, true), 0.0);
        assert_eq!(clamp_scroll_axis_signed(-500.0, 300.0, true), -300.0);
        assert_eq!(clamp_scroll_axis_signed(-50.0, 300.0, false), 0.0);
        assert_eq!(clamp_scroll_axis_signed(200.0, 300.0, false), 200.0);
    }
}
