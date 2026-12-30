//! Pure hit-testing bridge decoupling `js/cssom_hit` and `js/focus_forms` from `hit_test_3d`.

use std::sync::OnceLock;

use ecmar::{EcmaResult, Vm};

use crate::css::MediaEnv;

/// Pure layout metrics for `getComputedStyle` resolution.
pub struct ComputedLayoutRaw {
    /// Element border-box bounds `[x, y, width, height]`.
    pub bounds: [f32; 4],
    /// Resolved `calc-size()` width in px, if any.
    pub calc_size_w: Option<f32>,
    /// Resolved `calc-size()` height in px, if any.
    pub calc_size_h: Option<f32>,
    /// Maximum child border-box `(width, height)` for grid track resolution.
    pub grid_child_max: (f32, f32),
    /// Inline `style` attribute value on the element.
    pub inline_style: String,
    /// Containing-block box `(slot, [x, y, width, height], fallback_border_width)`.
    pub cb_box: Option<(u32, [f32; 4], f32)>,
    /// Parent `(slot, [x, y, width, height])` for auto-margin resolution.
    pub parent_box: Option<(u32, [f32; 4])>,
}

/// Callback-based bridge for 3D-aware DOM hit testing.
pub trait HitStyleBridge: Send + Sync {
    /// Return `(slot, generation)` of the topmost hit element at document point `(x, y)`.
    fn element_from_point_3d(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        x: f32,
        y: f32,
    ) -> EcmaResult<Option<(u32, u32)>>;
    /// Viewport-clipped `document.elementFromPoint(x, y)` returning `(slot, generation)`.
    fn doc_element_from_point(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        scroll: (f32, f32),
        x: f32,
        y: f32,
    ) -> EcmaResult<Option<(u32, u32)>>;
    /// Viewport-clipped `document.elementsFromPoint(x, y)` returning `(slot, generation)` entries.
    fn doc_elements_from_point(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        scroll: (f32, f32),
        x: f32,
        y: f32,
    ) -> EcmaResult<Vec<(u32, u32)>>;
    /// Compute element box metric (`0=offsetTop..=7=clientHeight, 8=scrollW, 9=scrollH`).
    fn el_metric(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32, kind: u8) -> EcmaResult<f32>;
    /// Compute `offsetParent` `(slot, generation)` for `slot`, or `None`.
    fn el_offset_parent(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<(u32, u32)>>;
    /// Return viewport-relative inline fragment rects `[x, y, w, h]` for `slot`, if any.
    fn el_client_rects(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<Vec<[f64; 4]>>>;
    /// Return viewport-relative border box `[x, y, w, h]` for `slot`.
    fn el_bcr(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> EcmaResult<[f32; 4]>;
    /// Return textarea caret metrics `(origin_x, origin_y, content_w, font_size, line_h)`.
    fn textarea_caret_metrics(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> Option<(f64, f64, f64, f64, f64)>;
    /// Return border-box origin `(x, y)` for `slot`, if laid out.
    fn el_box_origin(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<(f64, f64)>>;
    /// Return pseudo-element border-box origin `(x, y)` for `slot` and `pseudo_type`.
    fn pseudo_box_origin(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        pseudo_type: &str,
        env: &MediaEnv,
    ) -> EcmaResult<Option<(f64, f64)>>;
    /// Return pseudo-element box quad points (`0=content, 1=padding, 2=border, 3=margin`).
    fn pseudo_box_quad(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        pseudo_type: &str,
        box_kind: u8,
        env: &MediaEnv,
    ) -> EcmaResult<Option<[(f64, f64); 4]>>;
    /// Return layout metrics for `getComputedStyle` (`cb_mode`: `0=fixed, 1=rel/sticky, 2=abs`).
    fn computed_layout_raw(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        cb_mode: u8,
    ) -> EcmaResult<Option<ComputedLayoutRaw>>;
    /// Return element border-box width in px, if laid out.
    fn el_border_box_width(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<f32>>;
}

static HIT_STYLE_BRIDGE: OnceLock<&'static dyn HitStyleBridge> = OnceLock::new();

/// Install the coordinator's [`HitStyleBridge`] implementation.
pub fn register_hit_style_bridge(bridge: &'static dyn HitStyleBridge) {
    let _ = HIT_STYLE_BRIDGE.set(bridge);
}

fn bridge() -> Option<&'static dyn HitStyleBridge> {
    HIT_STYLE_BRIDGE.get().copied()
}

/// Return `(slot, generation)` of the topmost hit element at document point `(x, y)`.
pub(crate) fn element_from_point_3d(
    vm: &mut Vm,
    doc_id: Option<u32>,
    x: f32,
    y: f32,
) -> EcmaResult<Option<(u32, u32)>> {
    match bridge() {
        Some(b) => b.element_from_point_3d(vm, doc_id, x, y),
        None => Ok(None),
    }
}

/// Viewport-clipped `document.elementFromPoint(x, y)` returning `(slot, generation)`.
pub(crate) fn doc_element_from_point(
    vm: &mut Vm,
    doc_id: Option<u32>,
    scroll: (f32, f32),
    x: f32,
    y: f32,
) -> EcmaResult<Option<(u32, u32)>> {
    match bridge() {
        Some(b) => b.doc_element_from_point(vm, doc_id, scroll, x, y),
        None => Ok(None),
    }
}

/// Viewport-clipped `document.elementsFromPoint(x, y)` returning `(slot, generation)` entries.
pub(crate) fn doc_elements_from_point(
    vm: &mut Vm,
    doc_id: Option<u32>,
    scroll: (f32, f32),
    x: f32,
    y: f32,
) -> EcmaResult<Vec<(u32, u32)>> {
    match bridge() {
        Some(b) => b.doc_elements_from_point(vm, doc_id, scroll, x, y),
        None => Ok(Vec::new()),
    }
}

/// Compute element box metric (`0=offsetTop..=7=clientHeight, 8=scrollW, 9=scrollH`).
pub(crate) fn el_metric(vm: &mut Vm, doc_id: Option<u32>, slot: u32, kind: u8) -> EcmaResult<f32> {
    match bridge() {
        Some(b) => b.el_metric(vm, doc_id, slot, kind),
        None => Ok(0.0),
    }
}

/// Compute `offsetParent` `(slot, generation)` for `slot`, or `None`.
pub(crate) fn el_offset_parent(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<(u32, u32)>> {
    match bridge() {
        Some(b) => b.el_offset_parent(vm, doc_id, slot),
        None => Ok(None),
    }
}

/// Return viewport-relative inline fragment rects `[x, y, w, h]` for `slot`, if any.
pub(crate) fn el_client_rects(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<Vec<[f64; 4]>>> {
    match bridge() {
        Some(b) => b.el_client_rects(vm, doc_id, slot),
        None => Ok(None),
    }
}

/// Return viewport-relative border box `[x, y, w, h]` for `slot`.
pub(crate) fn el_bcr(vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> EcmaResult<[f32; 4]> {
    match bridge() {
        Some(b) => b.el_bcr(vm, doc_id, slot),
        None => Ok([0.0; 4]),
    }
}

/// Return textarea caret metrics `(origin_x, origin_y, content_w, font_size, line_h)`.
pub(crate) fn textarea_caret_metrics(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> Option<(f64, f64, f64, f64, f64)> {
    bridge()?.textarea_caret_metrics(vm, doc_id, slot)
}

/// Return border-box origin `(x, y)` for `slot`, if laid out.
pub(crate) fn el_box_origin(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<(f64, f64)>> {
    match bridge() {
        Some(b) => b.el_box_origin(vm, doc_id, slot),
        None => Ok(None),
    }
}

/// Return pseudo-element border-box origin `(x, y)` for `slot` and `pseudo_type`.
pub(crate) fn pseudo_box_origin(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    pseudo_type: &str,
    env: &MediaEnv,
) -> EcmaResult<Option<(f64, f64)>> {
    match bridge() {
        Some(b) => b.pseudo_box_origin(vm, doc_id, slot, pseudo_type, env),
        None => Ok(None),
    }
}

/// Return pseudo-element box quad points (`0=content, 1=padding, 2=border, 3=margin`).
pub(crate) fn pseudo_box_quad(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    pseudo_type: &str,
    box_kind: u8,
    env: &MediaEnv,
) -> EcmaResult<Option<[(f64, f64); 4]>> {
    match bridge() {
        Some(b) => b.pseudo_box_quad(vm, doc_id, slot, pseudo_type, box_kind, env),
        None => Ok(None),
    }
}

/// Return layout metrics for `getComputedStyle` (`cb_mode`: `0=fixed, 1=rel/sticky, 2=abs`).
pub(crate) fn computed_layout_raw(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    cb_mode: u8,
) -> EcmaResult<Option<ComputedLayoutRaw>> {
    match bridge() {
        Some(b) => b.computed_layout_raw(vm, doc_id, slot, cb_mode),
        None => Ok(None),
    }
}

/// Return element border-box width in px, if laid out.
pub(crate) fn el_border_box_width(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<f32>> {
    match bridge() {
        Some(b) => b.el_border_box_width(vm, doc_id, slot),
        None => Ok(None),
    }
}
