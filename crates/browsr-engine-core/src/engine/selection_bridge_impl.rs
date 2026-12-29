//! Concrete [`SelectionBridge`] implementation backed by `browsr-engine-layout` and `doc_layout_cache`.

use std::sync::Arc;

use ecmar::{EcmaResult, Vm};

use crate::dom::SlabDom;
use crate::engine::doc_layout_cache::{compute_client_layout, compute_doc_layout_and_styles};
use crate::font_face::FontFaceRegistry;
use crate::js::element::ElementHandle;
use crate::js::selection_bridge::{PageSelectionDto, SelectionBridge, TextPointDto};
use crate::layout::{LayoutTree, Rect};
use crate::selection::{
    PageSelection, SelectedText, SlabDomSelectionExt, TextPoint, caret_rect, run_font,
    selected_rects, text_point_at,
};

/// Coordinator implementation of [`SelectionBridge`].
pub(super) struct EngineSelectionBridge;

fn to_point(dto: TextPointDto) -> TextPoint {
    TextPoint {
        slot: dto.slot,
        generation: dto.generation,
        offset: dto.offset,
    }
}

fn from_point(p: TextPoint) -> TextPointDto {
    TextPointDto {
        slot: p.slot,
        generation: p.generation,
        offset: p.offset,
    }
}

fn covered_boxes(
    dom: &SlabDom,
    layout: &LayoutTree,
    start: TextPoint,
    end: TextPoint,
) -> Vec<Rect> {
    if start.slot != end.slot {
        return Vec::new();
    }
    let children = dom.get(start.slot).map_or(&[][..], |node| &node.children);
    children
        .get(start.offset..end.offset.max(start.offset))
        .unwrap_or_default()
        .iter()
        .filter_map(|&child| layout.get(child).filter(|b| !b.is_text))
        .map(|b| b.bounds)
        .collect()
}

impl SelectionBridge for EngineSelectionBridge {
    fn page_selection(&self, dom: &SlabDom) -> Option<PageSelectionDto> {
        dom.page_selection().map(|sel| PageSelectionDto {
            anchor: from_point(sel.anchor),
            focus: from_point(sel.focus),
        })
    }

    fn set_page_selection(&self, dom: &mut SlabDom, selection: Option<PageSelectionDto>) {
        let converted = selection.map(|sel| PageSelection {
            anchor: to_point(sel.anchor),
            focus: to_point(sel.focus),
        });
        dom.set_page_selection(converted);
    }

    fn visible_selection(&self, vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Option<String>> {
        compute_doc_layout_and_styles(vm, doc_id, |dom, _, styles| {
            SelectedText::of(dom, Some(styles)).map(|text| text.visible_text(dom, styles))
        })
    }

    fn range_client_rects(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        node_slot: u32,
        node_gen: u32,
        span: (TextPointDto, TextPointDto),
        faces: Arc<FontFaceRegistry>,
    ) -> EcmaResult<Vec<[f32; 4]>> {
        let node = ElementHandle {
            slot: node_slot,
            generation: node_gen,
            doc_id,
        };
        let (s, e) = (to_point(span.0), to_point(span.1));
        compute_client_layout(vm, &node, |dom, layout, styles, scroll| {
            let fonts = |run: &_| run_font(&faces, styles, run);
            let mut rects = if s == e {
                caret_rect(dom, layout, styles, &fonts, s)
                    .into_iter()
                    .collect()
            } else {
                SelectedText::between(dom, None, s, e)
                    .map(|text| selected_rects(dom, layout, styles, &text, &fonts))
                    .unwrap_or_default()
            };
            if s != e {
                rects.extend(covered_boxes(dom, layout, s, e));
            }
            rects
                .into_iter()
                .map(|r| [r.x - scroll.0, r.y - scroll.1, r.width, r.height])
                .collect()
        })
    }

    fn text_position_at(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        within_slot: u32,
        point: (f32, f32),
        faces: Arc<FontFaceRegistry>,
    ) -> EcmaResult<Option<TextPointDto>> {
        let scroll = crate::js::page_scroll::doc_scroll(vm, doc_id);
        compute_doc_layout_and_styles(vm, doc_id, |dom, layout, styles| {
            let fonts = |run: &_| run_font(&faces, styles, run);
            let at = (point.0 + scroll.0, point.1 + scroll.1);
            text_point_at(dom, layout, styles, &fonts, within_slot, at).map(from_point)
        })
    }
}
