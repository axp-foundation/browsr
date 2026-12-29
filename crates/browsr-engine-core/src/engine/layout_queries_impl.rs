//! Concrete [`LayoutQueriesBridge`] implementation over `browsr-engine-layout` and `doc_layout_cache`.

use ecmar::{EcmaResult, Vm};

use crate::css::{Display, Overflow, StyleMap};
use crate::dom::SlabDom;
use crate::js::LayoutRect;
use crate::js::doc_layout_cache::{
    compute_doc_layout, compute_doc_layout_and_styles, compute_doc_layout_at,
};
use crate::js::layout_queries_bridge::{
    ClippedBoxInfo, DocScrollExtent, ElementSizeInfo, IntoViewPlan, LayoutQueriesBridge,
    ScrollAreaDto,
};
use crate::layout::{LayoutTree, ScrollArea};

const MAX_OBSERVER_DEPTH: usize = 512;

/// Coordinator implementation of [`LayoutQueriesBridge`].
pub(super) struct EngineLayoutQueriesBridge;

fn rect_to_dto(r: crate::layout::Rect) -> LayoutRect {
    LayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

fn scroll_area_to_dto(a: ScrollArea) -> ScrollAreaDto {
    ScrollAreaDto {
        offset: a.offset,
        min_x: a.min_x,
        max: a.max,
        port: rect_to_dto(a.port),
        axes: a.axes,
    }
}

fn intersect_rect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let left = a[0].max(b[0]);
    let top = a[1].max(b[1]);
    let right = a[2].min(b[2]);
    let bottom = a[3].min(b[3]);
    (right > left && bottom > top).then_some([left, top, right, bottom])
}

fn depth_of(dom: &SlabDom, slot: u32) -> usize {
    std::iter::successors(dom.get(slot), |node| {
        dom.get(node.shadow_host.unwrap_or(node.parent))
    })
    .take(MAX_OBSERVER_DEPTH)
    .count()
}

fn size_of(dom: &SlabDom, layout: &LayoutTree, styles: &StyleMap, slot: u32) -> ElementSizeInfo {
    let (Some(layout_box), Some(style), Some(node)) =
        (layout.get(slot), styles.get(&slot), dom.get(slot))
    else {
        return ElementSizeInfo::default();
    };
    let (width, height) = (layout_box.bounds.width, layout_box.bounds.height);
    let is_flex_item = styles
        .get(&node.parent)
        .is_some_and(|parent| matches!(parent.display, Display::Flex | Display::Grid));
    let is_replaced = node.tag().is_some_and(|tag| {
        [
            "img", "svg", "canvas", "video", "audio", "iframe", "embed", "object", "input",
            "button", "select", "textarea",
        ]
        .iter()
        .any(|known| tag.eq_ignore_ascii_case(known))
    });
    if style.display == Display::Inline && !is_flex_item && !is_replaced {
        return ElementSizeInfo::default();
    }
    let [top, right, bottom, left] = style.border_sides.used_widths();
    let p = &style.padding;
    let [pad_top, pad_right, pad_bottom, pad_left] =
        [p.top, p.right, p.bottom, p.left].map(|side| side.max(0.0));
    ElementSizeInfo {
        left: pad_left,
        top: pad_top,
        content: (
            (width - left - right - pad_left - pad_right).max(0.0),
            (height - top - bottom - pad_top - pad_bottom).max(0.0),
        ),
        border: (width, height),
        depth: depth_of(dom, slot),
    }
}

impl LayoutQueriesBridge for EngineLayoutQueriesBridge {
    fn plan_scroll_into_view(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        target_slot: u32,
    ) -> Option<IntoViewPlan> {
        compute_doc_layout(vm, doc_id, |dom, tree| {
            let bounds = rect_to_dto(tree.get(target_slot)?.bounds);
            let mut areas = Vec::new();
            for (slot, area) in tree.scroll_areas_around(target_slot) {
                if slot == target_slot {
                    continue;
                }
                let (b, generation) = (tree.get(slot)?.bounds, dom.get(slot)?.generation);
                areas.push((
                    slot,
                    generation,
                    scroll_area_to_dto(area),
                    (b.x + area.port.x, b.y + area.port.y),
                ));
            }
            let html = &dom.get(dom.document_slot())?.children;
            let root = html
                .iter()
                .filter_map(|&slot| dom.get(slot))
                .find(|node| node.tag().is_some_and(|t| t != "#doctype"))
                .map(|node| (node.slot_index, node.generation))
                .filter(|_| !tree.is_fixed_to_window(target_slot));
            Some(IntoViewPlan {
                bounds,
                areas,
                root,
            })
        })
        .ok()
        .flatten()
    }

    fn scroll_area(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> Option<ScrollAreaDto> {
        compute_doc_layout(vm, doc_id, |_dom, tree| {
            tree.scroll_area(slot).copied().map(scroll_area_to_dto)
        })
        .ok()
        .flatten()
    }

    fn doc_scroll_extent(&self, vm: &mut Vm, doc_id: Option<u32>) -> DocScrollExtent {
        compute_doc_layout(vm, doc_id, |dom, tree| {
            let mut roots = Vec::new();
            for node in dom.iter_slots() {
                if let Some(tag) = node.tag()
                    && (tag.eq_ignore_ascii_case("html") || tag.eq_ignore_ascii_case("body"))
                {
                    roots.push((node.slot_index, node.generation));
                }
            }
            let (reach_x, reach_y) = tree.reach();
            let (mut child_max_w, mut child_max_h) = (0.0_f64, 0.0_f64);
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
            DocScrollExtent {
                max_w: f64::from(reach_x),
                max_h: f64::from(reach_y),
                child_max_w,
                child_max_h,
                roots,
            }
        })
        .unwrap_or_default()
    }

    fn resize_observer_size(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        generation: u32,
    ) -> EcmaResult<ElementSizeInfo> {
        compute_doc_layout_and_styles(vm, doc_id, |dom, layout, styles| {
            if dom.get_checked(slot, generation).is_none() {
                return ElementSizeInfo::default();
            }
            size_of(dom, layout, styles, slot)
        })
    }

    fn clipped_box_info(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        target: (u32, u32),
        part: Option<[f32; 4]>,
        stop: Option<(u32, u32)>,
    ) -> EcmaResult<Option<ClippedBoxInfo>> {
        let (sx, sy) = crate::js::page_scroll::doc_scroll(vm, doc_id);
        compute_doc_layout_at(vm, doc_id, Some((sx, sy)), |dom, tree, styles| {
            let edges = |slot: u32| {
                let r = tree.bounding_client_rect(slot, sx, sy)?;
                Some([r.x, r.y, r.x + r.width, r.y + r.height])
            };
            let padding_edges = |slot: u32| {
                let b = edges(slot)?;
                let i = tree.client_metrics(slot)?;
                let (l, t) = (b[0] + i.client_left, b[1] + i.client_top);
                Some([l, t, l + i.client_width, t + i.client_height])
            };
            dom.get_checked(target.0, target.1)?;
            let border_box = edges(target.0)?;
            let padding_box = padding_edges(target.0)?;
            let mut visible = Some(part.map_or(border_box, |p| {
                [
                    p[0] + padding_box[0],
                    p[1] + padding_box[1],
                    p[2] + padding_box[0],
                    p[3] + padding_box[1],
                ]
            }));
            let mut met_stop = false;
            let mut is_fixed = tree.get(target.0).is_some_and(|b| b.is_fixed);
            let mut slot = dom.get(target.0)?.parent;
            while let Some(node) = dom.get(slot) {
                let is_stop = stop == Some((slot, node.generation));
                let is_page = node.tag().is_none_or(|t| {
                    t.eq_ignore_ascii_case("html") || t.eq_ignore_ascii_case("body")
                });
                if !is_fixed && !is_page {
                    let clips = styles.get(&slot).is_some_and(|s| {
                        s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible
                    });
                    if clips
                        && !is_stop
                        && let Some(clip) = padding_edges(slot)
                    {
                        visible = visible.and_then(|v| intersect_rect(v, clip));
                    }
                }
                if is_stop {
                    met_stop = true;
                    break;
                }
                is_fixed |= tree.get(slot).is_some_and(|b| b.is_fixed);
                slot = node.parent;
            }
            Some(ClippedBoxInfo {
                border_box,
                padding_box,
                visible,
                met_stop,
            })
        })
    }
}
