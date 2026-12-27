//! Own-property scroll bounds overrides and overflow-axis checks for CSSOM View scrolling.

use ecmar::{JsValue, Vm};

use crate::js::element::ElementHandle;

use super::computed_style::resolve_computed_style_data;
use super::scroll::is_root_scrolling_element;

/// Read explicit own-property `clientWidth`/`scrollWidth`/`clientHeight`/`scrollHeight` overrides.
pub(super) fn read_own_scroll_bounds(vm: &mut Vm, this: JsValue) -> Option<(f64, f64)> {
    let obj = this.as_handle()?;
    let read_own_num = |vm: &mut Vm, name: &str| -> Option<f64> {
        let val = vm.heap.get_own_property(obj, name, &vm.shapes)?;
        if val.is_undefined() || val.is_null() {
            return None;
        }
        let n = vm.to_number(val);
        n.is_finite().then_some(n)
    };
    let cw = read_own_num(vm, "clientWidth");
    let sw = read_own_num(vm, "scrollWidth");
    let ch = read_own_num(vm, "clientHeight");
    let sh = read_own_num(vm, "scrollHeight");
    if cw.is_none() && sw.is_none() && ch.is_none() && sh.is_none() {
        return None;
    }
    let cw = cw.unwrap_or(0.0);
    let sw = sw.unwrap_or(cw);
    let ch = ch.unwrap_or(0.0);
    let sh = sh.unwrap_or(ch);
    Some(((sw - cw).max(0.0), (sh - ch).max(0.0)))
}

/// Return `(can_scroll_x, can_scroll_y)` for `handle` based on root status, `display`, and `overflow`.
pub(super) fn scrollable_axes(vm: &mut Vm, handle: &ElementHandle) -> (bool, bool) {
    if is_root_scrolling_element(vm, handle) {
        return (true, true);
    }
    let data = resolve_computed_style_data(vm, handle);
    if data
        .props
        .get("display")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    {
        return (false, false);
    }
    let is_scrolling = |v: &str| !v.trim().eq_ignore_ascii_case("visible");
    let can_x = data
        .props
        .get("overflow-x")
        .is_some_and(|v| is_scrolling(v));
    let can_y = data
        .props
        .get("overflow-y")
        .is_some_and(|v| is_scrolling(v));
    (can_x, can_y)
}

fn parse_computed_px(raw: &str) -> Option<f64> {
    let px = raw.trim().strip_suffix("px")?.trim().parse::<f64>().ok()?;
    px.is_finite().then_some(px.max(0.0))
}

/// Compute end-edge padding overflow `(padding-right, padding-bottom)` across document roots.
pub(super) fn doc_padding_end_overflow(
    vm: &mut Vm,
    doc_id: Option<u32>,
    root_slots: &[(u32, u32)],
) -> (f64, f64) {
    let (mut pad_r, mut pad_b) = (0.0_f64, 0.0_f64);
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
