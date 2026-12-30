//! Pure `DocLayoutRuntime` trait and hooks decoupling `src/js/` callers from `doc_layout_cache`.

use std::any::Any;
use std::sync::{Arc, OnceLock};

use ecmar::{EcmaResult, Vm};

use crate::css::StyleMap;
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::js::paint_bridge::OpaqueImageCache;

/// Shared read-only resource snapshot passed from the engine into the JS realm
/// so script layout reads match the exact images and `@font-face` entries used by drawing.
#[derive(Clone, Default)]
pub struct LayoutResources {
    /// Opaque decoded image cache snapshot.
    pub images: Option<OpaqueImageCache>,
    /// Loaded `@font-face` registry snapshot.
    pub font_faces: Option<Arc<FontFaceRegistry>>,
    /// Monotonic resource snapshot epoch.
    pub resource_epoch: u64,
}

impl std::fmt::Debug for LayoutResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutResources")
            .field("has_images", &self.images.is_some())
            .field("has_font_faces", &self.font_faces.is_some())
            .field("resource_epoch", &self.resource_epoch)
            .finish()
    }
}

/// Opaque completed top-document layout snapshot exported back to `FrameState`.
#[derive(Clone)]
pub struct SharedLayoutSnapshot(Arc<dyn Any + Send + Sync>);

impl SharedLayoutSnapshot {
    /// Wrap a concrete engine layout snapshot.
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Arc::new(value))
    }

    /// Borrow the underlying concrete engine layout snapshot if it matches `T`.
    pub fn downcast_ref<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }
}

impl std::fmt::Debug for SharedLayoutSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedLayoutSnapshot").finish()
    }
}

/// Minimal decoded image metadata and pixels exposed to JS APIs through [`DocLayoutRuntime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveImageInfo {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Packed RGBA8 pixel bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Callback-based runtime surface for document layout cache lifecycle, resources, and style reads.
pub trait DocLayoutRuntime: Send + Sync {
    /// Invalidate cached style/layout state for `doc_id`.
    fn invalidate_doc_layout_cache(&self, vm: &mut Vm, doc_id: u32);
    /// Flush pending `content-visibility: auto` intrinsic sizes before rendering if dirty.
    fn flush_cis_for_rendering_if_needed(&self, vm: &mut Vm);
    /// Sync active `@font-face` registry snapshot onto `vm`.
    fn set_vm_font_faces(&self, vm: &mut Vm, epoch: u64, registry: Arc<FontFaceRegistry>);
    /// Sync active opaque decoded image cache snapshot onto `vm`.
    fn set_vm_images(&self, vm: &mut Vm, epoch: u64, cache: OpaqueImageCache);
    /// Look up a cached decoded image by `src` resolved against `base_url`.
    fn lookup_active_image(
        &self,
        vm: &Vm,
        base_url: Option<&str>,
        src: &str,
    ) -> Option<ActiveImageInfo>;
    /// Invoke `f` with up-to-date DOM and computed styles for `doc_id`.
    fn with_doc_styles(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        f: &mut dyn FnMut(&SlabDom, &StyleMap),
    ) -> EcmaResult<()>;
    /// Return the viewport-relative padding-edge origin `(left, top)` of `slot`.
    fn padding_edge_origin(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<(f32, f32)>>;
    /// Return the first slot in `slots` that has a rendered layout box.
    fn first_rendered_slot(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slots: &[u32],
    ) -> EcmaResult<Option<u32>>;
    /// Return whether viewport point `(x, y)` lies outside `slot`'s layout box.
    fn is_point_outside_box(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        x: f32,
        y: f32,
    ) -> EcmaResult<bool>;
    /// Return a single element layout metric (`0=offsetW, 1=offsetH, 2=clientW, 3=clientH, _=scrollH`).
    fn element_layout_metric(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        kind: u8,
    ) -> EcmaResult<f32>;
    /// Return viewport-relative fragmented inline rects inside a multicol container, if any.
    fn fragment_inline_rects_in_multicol(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<Vec<crate::js::host_layout_queries::LayoutRect>>>;
    /// Export a fresh top-document layout snapshot if script layout recomputed during this turn.
    fn take_top_doc_shared_layout(
        &self,
        vm: &mut Vm,
        dom: &SlabDom,
    ) -> Option<SharedLayoutSnapshot>;
    /// Return whether the main document still has pending image loads.
    fn main_document_has_pending_images(&self, vm: &mut Vm) -> EcmaResult<bool>;
}

static DOC_LAYOUT_RUNTIME: OnceLock<&'static dyn DocLayoutRuntime> = OnceLock::new();

/// Install the coordinator's [`DocLayoutRuntime`] implementation.
pub fn register_doc_layout_runtime(runtime: &'static dyn DocLayoutRuntime) {
    let _ = DOC_LAYOUT_RUNTIME.set(runtime);
}

fn runtime() -> Option<&'static dyn DocLayoutRuntime> {
    DOC_LAYOUT_RUNTIME.get().copied()
}

/// Invalidate cached style/layout state for `doc_id` via the registered runtime.
pub(crate) fn invalidate_doc_layout_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(rt) = runtime() {
        rt.invalidate_doc_layout_cache(vm, doc_id);
    }
}

/// Flush pending `content-visibility: auto` intrinsic sizes via the registered runtime.
pub(crate) fn flush_cis_for_rendering_if_needed(vm: &mut Vm) {
    if let Some(rt) = runtime() {
        rt.flush_cis_for_rendering_if_needed(vm);
    }
}

/// Sync the active `@font-face` registry onto `vm` via the registered runtime.
pub(crate) fn set_vm_font_faces(vm: &mut Vm, epoch: u64, registry: Arc<FontFaceRegistry>) {
    if let Some(rt) = runtime() {
        rt.set_vm_font_faces(vm, epoch, registry);
    }
}

/// Sync the active opaque decoded image cache onto `vm` via the registered runtime.
pub(crate) fn set_vm_images(vm: &mut Vm, epoch: u64, cache: OpaqueImageCache) {
    if let Some(rt) = runtime() {
        rt.set_vm_images(vm, epoch, cache);
    }
}

/// Look up a cached decoded image by `src` resolved against `base_url`.
pub(crate) fn lookup_active_image(
    vm: &Vm,
    base_url: Option<&str>,
    src: &str,
) -> Option<ActiveImageInfo> {
    runtime()?.lookup_active_image(vm, base_url, src)
}

/// Run `f` against up-to-date DOM and computed styles for `doc_id`.
pub fn with_doc_styles<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    mut f: impl FnMut(&SlabDom, &StyleMap) -> R,
) -> EcmaResult<Option<R>> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    let mut out = None;
    rt.with_doc_styles(vm, doc_id, &mut |dom, styles| {
        out = Some(f(dom, styles));
    })?;
    Ok(out)
}

/// Return the viewport-relative padding-edge origin `(left, top)` of `slot`.
pub(crate) fn padding_edge_origin(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<(f32, f32)>> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    rt.padding_edge_origin(vm, doc_id, slot)
}

/// Return the first slot in `slots` that has a rendered layout box.
pub(crate) fn first_rendered_slot(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slots: &[u32],
) -> EcmaResult<Option<u32>> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    rt.first_rendered_slot(vm, doc_id, slots)
}

/// Return whether viewport point `(x, y)` lies outside `slot`'s layout box.
pub(crate) fn is_point_outside_box(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    x: f32,
    y: f32,
) -> EcmaResult<bool> {
    let Some(rt) = runtime() else {
        return Ok(true);
    };
    rt.is_point_outside_box(vm, doc_id, slot, x, y)
}

/// Return a single element layout metric (`0=offsetW, 1=offsetH, 2=clientW, 3=clientH, _=scrollH`).
pub(crate) fn element_layout_metric(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    kind: u8,
) -> EcmaResult<f32> {
    let Some(rt) = runtime() else {
        return Ok(0.0);
    };
    rt.element_layout_metric(vm, doc_id, slot, kind)
}

/// Return viewport-relative fragmented inline rects inside a multicol container, if any.
pub(crate) fn fragment_inline_rects_in_multicol(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
) -> EcmaResult<Option<Vec<crate::js::host_layout_queries::LayoutRect>>> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    rt.fragment_inline_rects_in_multicol(vm, doc_id, slot)
}

/// Export a fresh top-document layout snapshot if script layout recomputed during this turn.
pub(crate) fn take_top_doc_shared_layout(
    vm: &mut Vm,
    dom: &SlabDom,
) -> Option<SharedLayoutSnapshot> {
    runtime()?.take_top_doc_shared_layout(vm, dom)
}

/// Return whether the main document still has pending image loads.
pub(crate) fn main_document_has_pending_images(vm: &mut Vm) -> EcmaResult<bool> {
    match runtime() {
        Some(rt) => rt.main_document_has_pending_images(vm),
        None => Ok(false),
    }
}
