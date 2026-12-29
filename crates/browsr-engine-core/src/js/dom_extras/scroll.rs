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
use crate::js::iframe::{read_doc_dom, with_doc_dom};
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
pub(super) enum ScrollBehaviorKind {
    Auto,
    Instant,
    Smooth,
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
pub(super) struct ScrollAxes {
    pub(super) vertical: bool,
    pub(super) x_reversed: bool,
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

pub(super) fn scroll_axes_for_element(vm: &mut Vm, handle: &ElementHandle) -> ScrollAxes {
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
    read_doc_dom(vm, handle.doc_id, |state| {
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
pub(super) fn read_element_scroll_offset(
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

pub(super) fn parse_behavior(raw: &str) -> ScrollBehaviorKind {
    match raw {
        "instant" => ScrollBehaviorKind::Instant,
        "smooth" => ScrollBehaviorKind::Smooth,
        _ => ScrollBehaviorKind::Auto,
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
pub(super) fn clamp_to_element(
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

pub(super) fn resolved_obj(vm: &mut Vm, interrupted: bool) -> EcmaResult<JsValue> {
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

pub(super) fn perform_element_scroll(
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
