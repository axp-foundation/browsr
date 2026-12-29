//! Pure geometry, scroll, resize, and clipping bridge decoupling `src/js/` from `browsr-engine-layout`.

use std::sync::OnceLock;

use ecmar::{EcmaResult, Vm};

use crate::js::host_layout_queries::LayoutRect;

/// Pure mirror of `layout::ScrollArea` fields read by WebAPI scroll helpers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ScrollAreaDto {
    /// Current scroll offset `(x, y)` within `[min_x, max.0] x [0, max.1]`.
    pub(crate) offset: (f32, f32),
    /// Smallest horizontal offset (negative for RTL overflow).
    pub(crate) min_x: f32,
    /// Largest `(x, y)` scroll offset.
    pub(crate) max: (f32, f32),
    /// Padding box relative to border box.
    pub(crate) port: LayoutRect,
    /// Scrollable axes `(x, y)`.
    pub(crate) axes: (bool, bool),
}

impl ScrollAreaDto {
    /// Clamp `to` to `[min_x, max.0] x [0, max.1]`.
    pub(crate) fn clamp(self, to: (f32, f32)) -> (f32, f32) {
        (
            to.0.clamp(self.min_x, self.max.0),
            to.1.clamp(0.0, self.max.1),
        )
    }
}

/// Pure scroll-into-view plan returned from layout state.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct IntoViewPlan {
    /// Target element border box in document coordinates.
    pub(crate) bounds: LayoutRect,
    /// Enclosing scroll areas from inner to outer: `(slot, gen, area, port_origin)`.
    pub(crate) areas: Vec<(u32, u32, ScrollAreaDto, (f32, f32))>,
    /// Root scrolling element `(slot, gen)` unless `target` is fixed to the window.
    pub(crate) root: Option<(u32, u32)>,
}

/// Pure document scroll extent summary used to clamp window scrolling.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DocScrollExtent {
    /// Document horizontal reach in CSS pixels.
    pub(crate) max_w: f64,
    /// Document vertical reach in CSS pixels.
    pub(crate) max_h: f64,
    /// Maximum non-root child right edge in CSS pixels.
    pub(crate) child_max_w: f64,
    /// Maximum non-root child bottom edge in CSS pixels.
    pub(crate) child_max_h: f64,
    /// Root `html`/`body` `(slot, gen)` entries.
    pub(crate) roots: Vec<(u32, u32)>,
}

/// Pure element box size summary reported to `ResizeObserver`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ElementSizeInfo {
    /// Padding-box left offset in CSS pixels.
    pub(crate) left: f32,
    /// Padding-box top offset in CSS pixels.
    pub(crate) top: f32,
    /// Content-box `(width, height)` in CSS pixels.
    pub(crate) content: (f32, f32),
    /// Border-box `(width, height)` in CSS pixels.
    pub(crate) border: (f32, f32),
    /// Ancestor chain depth.
    pub(crate) depth: usize,
}

/// Pure clipped box result for `IntersectionObserver` geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ClippedBoxInfo {
    /// Target border box `[left, top, right, bottom]`.
    pub(crate) border_box: [f32; 4],
    /// Target padding box `[left, top, right, bottom]`.
    pub(crate) padding_box: [f32; 4],
    /// Visible clipped rect `[left, top, right, bottom]`, if non-empty.
    pub(crate) visible: Option<[f32; 4]>,
    /// Whether traversal stopped at the requested root element.
    pub(crate) met_stop: bool,
}

/// Callback-based bridge for scroll, resize, and intersection layout queries.
pub trait LayoutQueriesBridge: Send + Sync {
    /// Compute enclosing scroll containers for `scrollIntoView`.
    fn plan_scroll_into_view(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        target_slot: u32,
    ) -> Option<IntoViewPlan>;
    /// Return the scroll area of `slot`, if scrollable.
    fn scroll_area(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> Option<ScrollAreaDto>;
    /// Return document scroll reach and root element slots.
    fn doc_scroll_extent(&self, vm: &mut Vm, doc_id: Option<u32>) -> DocScrollExtent;
    /// Return `ResizeObserver` box sizes and depth for `(slot, generation)`.
    fn resize_observer_size(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        generation: u32,
    ) -> EcmaResult<ElementSizeInfo>;
    /// Compute clipped visibility bounds for `IntersectionObserver`.
    fn clipped_box_info(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        target: (u32, u32),
        part: Option<[f32; 4]>,
        stop: Option<(u32, u32)>,
    ) -> EcmaResult<Option<ClippedBoxInfo>>;
}

static LAYOUT_QUERIES_BRIDGE: OnceLock<&'static dyn LayoutQueriesBridge> = OnceLock::new();

/// Install the coordinator's [`LayoutQueriesBridge`] implementation.
pub fn register_layout_queries_bridge(bridge: &'static dyn LayoutQueriesBridge) {
    let _ = LAYOUT_QUERIES_BRIDGE.set(bridge);
}

fn bridge() -> Option<&'static dyn LayoutQueriesBridge> {
    LAYOUT_QUERIES_BRIDGE.get().copied()
}

/// Compute enclosing scroll containers for `scrollIntoView`.
pub(crate) fn into_view_plan(
    vm: &mut Vm,
    doc_id: Option<u32>,
    target_slot: u32,
) -> Option<IntoViewPlan> {
    bridge()?.plan_scroll_into_view(vm, doc_id, target_slot)
}

/// Return the scroll area of `slot`, if scrollable.
pub(crate) fn scroll_area(vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> Option<ScrollAreaDto> {
    bridge()?.scroll_area(vm, doc_id, slot)
}

/// Return document scroll reach and root element slots.
pub(crate) fn doc_scroll_extent(vm: &mut Vm, doc_id: Option<u32>) -> DocScrollExtent {
    match bridge() {
        Some(b) => b.doc_scroll_extent(vm, doc_id),
        None => DocScrollExtent::default(),
    }
}

/// Return `ResizeObserver` box sizes and depth for `(slot, generation)`.
pub(crate) fn resize_observer_size(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
) -> EcmaResult<ElementSizeInfo> {
    match bridge() {
        Some(b) => b.resize_observer_size(vm, doc_id, slot, generation),
        None => Ok(ElementSizeInfo::default()),
    }
}

/// Compute clipped visibility bounds for `IntersectionObserver`.
pub(crate) fn clipped_box_info(
    vm: &mut Vm,
    doc_id: Option<u32>,
    target: (u32, u32),
    part: Option<[f32; 4]>,
    stop: Option<(u32, u32)>,
) -> EcmaResult<Option<ClippedBoxInfo>> {
    match bridge() {
        Some(b) => b.clipped_box_info(vm, doc_id, target, part, stop),
        None => Ok(None),
    }
}
