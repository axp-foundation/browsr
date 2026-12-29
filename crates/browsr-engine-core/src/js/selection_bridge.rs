//! Pure selection and range-geometry bridge decoupling `src/js/` from `selection` and `layout`.

use std::sync::{Arc, OnceLock};

use ecmar::{EcmaResult, Vm};

use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;

/// Pure DOM text boundary point `(slot, generation, offset)` mirrored from `selection::TextPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextPointDto {
    /// DOM slab slot index.
    pub(crate) slot: u32,
    /// Node generation counter.
    pub(crate) generation: u32,
    /// UTF-16 code-unit or child index offset.
    pub(crate) offset: usize,
}

/// Pure anchor/focus selection pair mirrored from `selection::PageSelection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageSelectionDto {
    /// Anchor boundary point.
    pub(crate) anchor: TextPointDto,
    /// Focus boundary point.
    pub(crate) focus: TextPointDto,
}

/// Callback-based bridge for DOM selection state and range/caret layout queries.
pub trait SelectionBridge: Send + Sync {
    /// Read the page selection stored on `dom`.
    fn page_selection(&self, dom: &SlabDom) -> Option<PageSelectionDto>;
    /// Write the page selection stored on `dom`.
    fn set_page_selection(&self, dom: &mut SlabDom, selection: Option<PageSelectionDto>);
    /// Return the visible selected text for `doc_id`, or `None` when empty.
    fn visible_selection(&self, vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Option<String>>;
    /// Return viewport-relative client rects `[x, y, width, height]` covering `span`.
    fn range_client_rects(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        node_slot: u32,
        node_gen: u32,
        span: (TextPointDto, TextPointDto),
        faces: Arc<FontFaceRegistry>,
    ) -> EcmaResult<Vec<[f32; 4]>>;
    /// Return the text point inside `within_slot` nearest to viewport point `(x, y)`.
    fn text_position_at(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        within_slot: u32,
        point: (f32, f32),
        faces: Arc<FontFaceRegistry>,
    ) -> EcmaResult<Option<TextPointDto>>;
}

static SELECTION_BRIDGE: OnceLock<&'static dyn SelectionBridge> = OnceLock::new();

/// Install the coordinator's [`SelectionBridge`] implementation.
pub fn register_selection_bridge(bridge: &'static dyn SelectionBridge) {
    let _ = SELECTION_BRIDGE.set(bridge);
}

fn bridge() -> Option<&'static dyn SelectionBridge> {
    SELECTION_BRIDGE.get().copied()
}

/// Read the page selection stored on `dom`.
pub(crate) fn page_selection(dom: &SlabDom) -> Option<PageSelectionDto> {
    bridge()?.page_selection(dom)
}

/// Write the page selection stored on `dom`.
pub(crate) fn set_page_selection(dom: &mut SlabDom, selection: Option<PageSelectionDto>) {
    if let Some(b) = bridge() {
        b.set_page_selection(dom, selection);
    }
}

/// Return the visible selected text for `doc_id`, or `None` when empty.
pub(crate) fn visible_selection(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Option<String>> {
    match bridge() {
        Some(b) => b.visible_selection(vm, doc_id),
        None => Ok(None),
    }
}

/// Return viewport-relative client rects `[x, y, width, height]` covering `span`.
pub(crate) fn range_client_rects(
    vm: &mut Vm,
    doc_id: Option<u32>,
    node_slot: u32,
    node_gen: u32,
    span: (TextPointDto, TextPointDto),
    faces: Arc<FontFaceRegistry>,
) -> EcmaResult<Vec<[f32; 4]>> {
    match bridge() {
        Some(b) => b.range_client_rects(vm, doc_id, node_slot, node_gen, span, faces),
        None => Ok(Vec::new()),
    }
}

/// Return the text point inside `within_slot` nearest to viewport point `(x, y)`.
pub(crate) fn text_position_at(
    vm: &mut Vm,
    doc_id: Option<u32>,
    within_slot: u32,
    point: (f32, f32),
    faces: Arc<FontFaceRegistry>,
) -> EcmaResult<Option<TextPointDto>> {
    match bridge() {
        Some(b) => b.text_position_at(vm, doc_id, within_slot, point, faces),
        None => Ok(None),
    }
}
