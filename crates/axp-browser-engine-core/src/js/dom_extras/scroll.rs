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
use super::media_query::viewport_size_of;
use super::scroll_bounds::{doc_padding_end_overflow, read_own_scroll_bounds, scrollable_axes};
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

/// Read per-axis scroll offsets combined from the nearest scrolling ancestor on each axis.
pub(crate) fn ancestor_scroll_offset(
    vm: &Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(f32, f32)> {
    let st = get_vm_data::<ScrollState>(vm)?;
    if st.offsets.is_empty() {
        return None;
    }
    with_doc_dom(vm, doc_id, |state| {
        let (mut ancestors, mut has_nonzero, mut cur) = (Vec::new(), false, slot);
        for _ in 0..256 {
            let Some(node) = (cur != NO_NODE).then(|| state.dom.get(cur)).flatten() else {
                break;
            };
            let off = st.offsets.get(&(doc_id, cur, node.generation)).copied();
            has_nonzero |= off.is_some_and(|(sx, sy)| sx != 0.0 || sy != 0.0);
            ancestors.push((cur, off));
            cur = node.parent;
        }
        if !has_nonzero {
            return None;
        }
        use crate::css::{Overflow, compute_styles};
        let styles = compute_styles(&state.dom);
        let is_scroll = |o| !matches!(o, Overflow::Visible | Overflow::Clip);
        let (mut sx, mut sy) = (None, None);
        for (anc, off) in ancestors {
            if let Some(s) = styles.get(&anc) {
                if sx.is_none() && is_scroll(s.overflow_x) {
                    sx = Some(off.map_or(0.0, |(x, _)| x as f32));
                }
                if sy.is_none() && is_scroll(s.overflow_y) {
                    sy = Some(off.map_or(0.0, |(_, y)| y as f32));
                }
            }
            if sx.is_some() && sy.is_some() {
                break;
            }
        }
        let (rx, ry) = (sx.unwrap_or(0.0), sy.unwrap_or(0.0));
        (rx != 0.0 || ry != 0.0).then_some((rx, ry))
    })
    .ok()
    .flatten()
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
    let axes = scroll_axes_for_element(vm, handle);
    let cx = clamp_scroll_axis_signed(x, max_x, axes.x_reversed);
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
    let (min_l, max_r, max_b, cw, ch) = subtree_scroll_bounds(tree, root_slot)?;
    let origin_y = f64::from(tree.get(root_slot)?.bounds.y);
    Some(((max_r - min_l).max(cw), (max_b - origin_y).max(ch), cw, ch))
}

fn subtree_scroll_bounds(tree: &LayoutTree, root_slot: u32) -> Option<(f64, f64, f64, f64, f64)> {
    let root = tree.get(root_slot)?;
    let (ox, oy) = (f64::from(root.bounds.x), f64::from(root.bounds.y));
    let (cw, ch) = (
        f64::from(root.bounds.width).max(0.0),
        f64::from(root.bounds.height).max(0.0),
    );
    let (mut min_l, mut max_r, mut max_b) = (ox, ox + cw, oy + ch);
    for b in tree.boxes() {
        if b.slot_index == root_slot {
            continue;
        }
        let (mut cur, mut hops, mut inside) = (b.parent_slot, 0usize, false);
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
            min_l = min_l.min(f64::from(b.bounds.x));
            max_r = max_r.max(f64::from(b.bounds.x + b.bounds.width));
            max_b = max_b.max(f64::from(b.bounds.y + b.bounds.height));
        }
    }
    Some((min_l, max_r, max_b, cw, ch))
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
    target_x: f64,
    target_y: f64,
    behavior: ScrollBehaviorKind,
) -> EcmaResult<JsValue> {
    perform_element_scroll_for(vm, handle, None, target_x, target_y, behavior)
}

fn perform_element_scroll_for(
    vm: &mut Vm,
    handle: &ElementHandle,
    this_obj: Option<JsValue>,
    target_x: f64,
    target_y: f64,
    behavior: ScrollBehaviorKind,
) -> EcmaResult<JsValue> {
    ensure_scroll_state(vm)?;
    let key = node_key(handle);
    cancel_pending_scroll(vm, key)?;
    let own_bounds = this_obj.and_then(|v| read_own_scroll_bounds(vm, v));
    let (raw_max_x, raw_max_y) = own_bounds.unwrap_or_else(|| max_scroll_for_element(vm, handle));
    let axes = scroll_axes_for_element(vm, handle);
    let (tx, ty) = if own_bounds.is_some() {
        let (can_x, can_y) = scrollable_axes(vm, handle);
        let max_x = if can_x { raw_max_x } else { 0.0 };
        let max_y = if can_y { raw_max_y } else { 0.0 };
        (
            if axes.x_reversed {
                sanitize_coord(target_x).clamp(-max_x, 0.0)
            } else {
                sanitize_coord(target_x).clamp(0.0, max_x)
            },
            sanitize_coord(target_y).clamp(0.0, max_y),
        )
    } else {
        (
            clamp_scroll_axis_signed(target_x, raw_max_x, axes.x_reversed),
            clamp_scroll_axis(target_y, raw_max_y),
        )
    };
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
    let cur = read_element_scroll_offset(vm, &handle);
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll_for(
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
    let cur = read_element_scroll_offset(vm, &handle);
    let (left, top, behavior) = parse_scroll_args(vm, args);
    perform_element_scroll_for(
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
        let obj = resolved_obj(vm, false)?;
        return make_resolved_promise(vm, obj);
    };

    let Some(scroll_el) = container else {
        let obj = resolved_obj(vm, false)?;
        return make_resolved_promise(vm, obj);
    };

    let is_root = is_root_scrolling_element(vm, &scroll_el);
    let (cur_x, cur_y) = read_element_scroll_offset(vm, &scroll_el);
    let (rel_x, rel_y, vp_w, vp_h) = if is_root {
        let (vw, vh) = viewport_size_of(vm, handle.doc_id);
        (f64::from(t_bounds.x), f64::from(t_bounds.y), vw, vh)
    } else if let Some(cb) = c_bounds {
        (
            f64::from(t_bounds.x - cb.x),
            f64::from(t_bounds.y - cb.y),
            f64::from(cb.width),
            f64::from(cb.height),
        )
    } else {
        let (vw, vh) = viewport_size_of(vm, handle.doc_id);
        (f64::from(t_bounds.x), f64::from(t_bounds.y), vw, vh)
    };

    let axes = scroll_axes_for_element(vm, &scroll_el);
    let (x_align, y_align) = if axes.vertical {
        (block, inline)
    } else {
        (inline, block)
    };
    let next_x = if axes.x_reversed {
        let content_right = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
            subtree_scroll_bounds(tree, scroll_el.slot).map(|(_, max_r, _, _, _)| max_r)
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| c_bounds.map_or(vp_w, |cb| f64::from(cb.x + cb.width)));
        let start_from_right = content_right - f64::from(t_bounds.x + t_bounds.width);
        -align_axis(
            start_from_right,
            f64::from(t_bounds.width),
            -cur_x,
            vp_w,
            x_align,
        )
    } else {
        align_axis(rel_x, f64::from(t_bounds.width), cur_x, vp_w, x_align)
    };
    let next_y = align_axis(rel_y, f64::from(t_bounds.height), cur_y, vp_h, y_align);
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
