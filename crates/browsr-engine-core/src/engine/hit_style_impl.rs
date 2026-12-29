//! Concrete [`HitStyleBridge`] implementation backed by `engine::hit_test_3d` and `doc_layout_cache`.

use ecmar::{EcmaResult, Vm};

use crate::css::{
    ComputedStyle, Display, InteractionState, MediaEnv, PseudoElementKind, StyleMap, Transform2D,
    compute_pseudo_styles,
};
use crate::dom::{NO_NODE, SlabDom};
use crate::dom_predicates::root_slot;
use crate::js::doc_layout_cache::{
    compute_client_geom, compute_doc_geom, compute_doc_layout, compute_doc_layout_and_styles,
    compute_doc_layout_at,
};
use crate::js::element::ElementHandle;
use crate::js::hit_style_bridge::{ComputedLayoutRaw, HitStyleBridge};
use crate::layout::{FragmentBoxGeom, LayoutBox, LayoutTree, Rect};

/// Coordinator implementation of [`HitStyleBridge`].
pub(super) struct EngineHitStyleBridge;

fn offset_position(
    geom: &FragmentBoxGeom,
    query: &dyn Fn(u32) -> Option<FragmentBoxGeom>,
) -> (f32, f32) {
    let (x, y) = geom
        .offset_parent_slot
        .and_then(query)
        .map_or((0.0, 0.0), |parent| {
            (
                parent.bounds.x + parent.border[3],
                parent.bounds.y + parent.border[0],
            )
        });
    (
        (geom.bounds.x - x + geom.scrolled.0).round(),
        (geom.bounds.y - y + geom.scrolled.1).round(),
    )
}

fn is_null_offset_parent_element(dom: &SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return true;
    };
    let Some(tag) = node.element_tag() else {
        return true;
    };
    if tag.eq_ignore_ascii_case("body") {
        return true;
    }
    tag.eq_ignore_ascii_case("html") && dom.get(node.parent).is_none_or(|p| !p.is_real_element())
}

fn is_in_svg(dom: &SlabDom, slot: u32) -> bool {
    let mut next = dom.get(slot).map(|node| node.parent);
    while let Some(node) = next.and_then(|slot| dom.get(slot)) {
        if node
            .tag()
            .is_some_and(|tag| tag.eq_ignore_ascii_case("svg"))
        {
            return true;
        }
        next = Some(node.parent);
    }
    false
}

fn in_viewport(tree: &LayoutTree, scroll: (f32, f32), point: (f32, f32)) -> bool {
    let vp = tree.viewport();
    (0.0..=vp.width).contains(&(point.0 - scroll.0))
        && (0.0..=vp.height).contains(&(point.1 - scroll.1))
}

fn pseudo_kind_for_type(pseudo_type: &str) -> Option<PseudoElementKind> {
    match pseudo_type {
        "::before" => Some(PseudoElementKind::Before),
        "::after" => Some(PseudoElementKind::After),
        "::marker" => Some(PseudoElementKind::Marker),
        _ => None,
    }
}

fn find_pseudo_layout_box<'a>(
    layout: &'a LayoutTree,
    dom: &SlabDom,
    styles: &StyleMap,
    env: &MediaEnv,
    slot: u32,
    pseudo_type: &str,
) -> Option<(&'a LayoutBox, ComputedStyle)> {
    let want_kind = pseudo_kind_for_type(pseudo_type)?;
    let pseudo_styles = compute_pseudo_styles(dom, styles, env, &InteractionState::default());
    let target_style = pseudo_styles
        .get(&(slot, want_kind))
        .filter(|s| s.display != Display::None)?
        .clone();

    let mut active_kinds = Vec::with_capacity(3);
    for kind in [
        PseudoElementKind::Marker,
        PseudoElementKind::Before,
        PseudoElementKind::After,
    ] {
        if pseudo_styles
            .get(&(slot, kind))
            .is_some_and(|s| s.display != Display::None)
        {
            active_kinds.push(kind);
        }
    }
    let kind_idx = active_kinds.iter().position(|&k| k == want_kind)?;
    let mut matching_boxes = layout
        .boxes()
        .iter()
        .filter(|b| b.is_pseudo && !b.is_text && b.slot_index == slot);
    let chosen = matching_boxes.nth(kind_idx).or_else(|| {
        layout
            .boxes()
            .iter()
            .find(|b| b.is_pseudo && !b.is_text && b.slot_index == slot)
    })?;
    Some((chosen, target_style))
}

fn adjusted_pseudo_rect(lbox: &LayoutBox, style: &ComputedStyle, box_kind: u8) -> Rect {
    let rect = lbox.bounds;
    let (bt, br, bb, bl) = match lbox.effects.as_deref() {
        Some(e) => (
            e.border_sides.top.width,
            e.border_sides.right.width,
            e.border_sides.bottom.width,
            e.border_sides.left.width,
        ),
        None => (
            style.border_width,
            style.border_width,
            style.border_width,
            style.border_width,
        ),
    };
    let (pt, pr, pb, pl) = (
        style.padding.top,
        style.padding.right,
        style.padding.bottom,
        style.padding.left,
    );
    match box_kind {
        0 => Rect {
            x: rect.x + bl + pl,
            y: rect.y + bt + pt,
            width: (rect.width - bl - br - pl - pr).max(0.0),
            height: (rect.height - bt - bb - pt - pb).max(0.0),
        },
        1 => Rect {
            x: rect.x + bl,
            y: rect.y + bt,
            width: (rect.width - bl - br).max(0.0),
            height: (rect.height - bt - bb).max(0.0),
        },
        3 => Rect {
            x: rect.x - style.margin.left,
            y: rect.y - style.margin.top,
            width: (rect.width + style.margin.left + style.margin.right).max(0.0),
            height: (rect.height + style.margin.top + style.margin.bottom).max(0.0),
        },
        _ => rect,
    }
}

fn transform_rect_to_quad(rect: Rect, transform: Option<Transform2D>) -> [(f64, f64); 4] {
    let (x, y, w, h) = (
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
    );
    let Some(t) = transform else {
        return [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    };
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let tx = f64::from(t.translate_x) + w * f64::from(t.translate_pct_x) / 100.0;
    let ty = f64::from(t.translate_y) + h * f64::from(t.translate_pct_y) / 100.0;
    let sx = f64::from(t.scale_x);
    let sy = f64::from(t.scale_y);
    let apply = |px: f64, py: f64| ((px - cx) * sx + cx + tx, (py - cy) * sy + cy + ty);
    [
        apply(x, y),
        apply(x + w, y),
        apply(x + w, y + h),
        apply(x, y + h),
    ]
}

fn rect_arr(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.width, r.height]
}

fn grid_child_max_sizes(dom: &SlabDom, tree: &LayoutTree, slot: u32) -> (f32, f32) {
    let Some(node) = dom.get(slot) else {
        return (0.0, 0.0);
    };
    let (mut mw, mut mh) = (0.0_f32, 0.0_f32);
    for &child in &node.children {
        if let Some(cb) = tree.get(child) {
            mw = mw.max(cb.bounds.width);
            mh = mh.max(cb.bounds.height);
        }
    }
    (mw, mh)
}

impl HitStyleBridge for EngineHitStyleBridge {
    fn element_from_point_3d(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        x: f32,
        y: f32,
    ) -> EcmaResult<Option<(u32, u32)>> {
        compute_doc_layout_and_styles(vm, doc_id, |dom, tree, styles| {
            let slot = super::hit_test_3d::element_from_point_3d(dom, tree, styles, x, y)?;
            let node = dom.get(slot)?;
            Some((slot, node.generation))
        })
    }

    fn doc_element_from_point(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        scroll: (f32, f32),
        x: f32,
        y: f32,
    ) -> EcmaResult<Option<(u32, u32)>> {
        compute_doc_layout_at(vm, doc_id, Some(scroll), |dom, tree, styles| {
            if !in_viewport(tree, scroll, (x, y)) {
                return None;
            }
            let slot = super::hit_test_3d::element_from_point_3d(dom, tree, styles, x, y)
                .filter(|&slot| dom.get(slot).is_some_and(|node| node.is_real_element()))
                .or_else(|| root_slot(dom))?;
            let node = dom.get(slot)?;
            Some((slot, node.generation))
        })
    }

    fn doc_elements_from_point(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        scroll: (f32, f32),
        x: f32,
        y: f32,
    ) -> EcmaResult<Vec<(u32, u32)>> {
        compute_doc_layout_at(vm, doc_id, Some(scroll), |dom, tree, styles| {
            if !in_viewport(tree, scroll, (x, y)) {
                return Vec::new();
            }
            let mut slots = super::hit_test_3d::elements_from_point_3d(dom, tree, styles, x, y);
            if let Some(root) = root_slot(dom).filter(|root| !slots.contains(root)) {
                slots.push(root);
            }
            slots
                .into_iter()
                .filter_map(|slot| {
                    let node = dom.get(slot)?;
                    node.is_real_element().then_some((slot, node.generation))
                })
                .collect()
        })
    }

    fn el_metric(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32, kind: u8) -> EcmaResult<f32> {
        if kind >= 8 {
            return compute_doc_layout(vm, doc_id, |_dom, tree| {
                tree.scroll_metrics(slot).map_or(0.0, |m| {
                    if kind == 8 {
                        m.scroll_width
                    } else {
                        m.scroll_height
                    }
                })
            });
        }
        compute_doc_geom(vm, doc_id, |_dom, query| {
            let Some(g) = query(slot) else {
                return 0.0;
            };
            let client = g.client_metrics();
            match kind {
                0 | 1 => {
                    let (left, top) = offset_position(&g, query);
                    if kind == 0 { top.round() } else { left.round() }
                }
                2 => g.bounds.width.round(),
                3 => g.bounds.height.round(),
                4 => client.client_top,
                5 => client.client_left,
                6 => client.client_width,
                _ => client.client_height,
            }
        })
    }

    fn el_offset_parent(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<(u32, u32)>> {
        compute_doc_geom(vm, doc_id, |dom, query| {
            if is_null_offset_parent_element(dom, slot) {
                return None;
            }
            let pslot = query(slot)?.offset_parent_slot?;
            let node = dom.get(pslot)?;
            node.is_real_element().then_some((pslot, node.generation))
        })
    }

    fn el_client_rects(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<Vec<[f64; 4]>>> {
        let (sx, sy) = crate::js::page_scroll::doc_scroll(vm, doc_id);
        compute_doc_layout_at(vm, doc_id, Some((sx, sy)), |_dom, tree, _| {
            let frags = tree.inline_fragments(slot);
            if frags.is_empty() {
                None
            } else {
                Some(
                    frags
                        .iter()
                        .map(|r| {
                            [
                                f64::from(r.x - sx),
                                f64::from(r.y - sy),
                                f64::from(r.width),
                                f64::from(r.height),
                            ]
                        })
                        .collect(),
                )
            }
        })
    }

    fn el_bcr(&self, vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> EcmaResult<[f32; 4]> {
        let handle = ElementHandle {
            slot,
            generation: 0,
            doc_id,
        };
        let (found, sx, sy) = compute_client_geom(vm, &handle, |dom, query, (sx, sy)| {
            let r = query(slot)
                .map(|geom| geom.bounding_client_rect(sx, sy))
                .ok_or_else(|| is_in_svg(dom, slot));
            (r, sx, sy)
        })?;
        let rect = match found {
            Ok(r) => r,
            Err(true) => compute_doc_layout_at(vm, doc_id, Some((sx, sy)), |_dom, tree, _| {
                tree.bounding_client_rect(slot, sx, sy).unwrap_or_default()
            })?,
            Err(false) => Rect::default(),
        };
        Ok([rect.x, rect.y, rect.width, rect.height])
    }

    fn textarea_caret_metrics(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> Option<(f64, f64, f64, f64, f64)> {
        compute_doc_layout_and_styles(vm, doc_id, |_dom, tree, styles| {
            let rect = tree.bounding_client_rect(slot, 0.0, 0.0)?;
            let style = styles.get(&slot)?;
            let pad_l = f64::from(style.padding.left.max(0.0));
            let pad_t = f64::from(style.padding.top.max(0.0));
            let pad_r = f64::from(style.padding.right.max(0.0));
            let borders = style.border_sides.used_widths();
            let font_size = f64::from(style.font_size.max(1.0));
            let line_h = f64::from(
                style
                    .line_height
                    .resolve_px(style.font_size, style.font_size * 1.2),
            )
            .max(1.0);
            Some((
                f64::from(rect.x) + f64::from(borders[3]) + pad_l,
                f64::from(rect.y) + f64::from(borders[0]) + pad_t,
                (f64::from(rect.width) - f64::from(borders[3] + borders[1]) - pad_l - pad_r)
                    .max(1.0),
                font_size,
                line_h,
            ))
        })
        .ok()
        .flatten()
    }

    fn el_box_origin(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<(f64, f64)>> {
        compute_doc_layout_and_styles(vm, doc_id, |_d, layout, _s| {
            layout
                .box_for_slot(slot)
                .map(|b| (f64::from(b.bounds.x), f64::from(b.bounds.y)))
        })
    }

    fn pseudo_box_origin(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        pseudo_type: &str,
        env: &MediaEnv,
    ) -> EcmaResult<Option<(f64, f64)>> {
        compute_doc_layout_and_styles(vm, doc_id, |dom, layout, styles| {
            find_pseudo_layout_box(layout, dom, styles, env, slot, pseudo_type)
                .map(|(b, _)| (f64::from(b.bounds.x), f64::from(b.bounds.y)))
        })
    }

    fn pseudo_box_quad(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        pseudo_type: &str,
        box_kind: u8,
        env: &MediaEnv,
    ) -> EcmaResult<Option<[(f64, f64); 4]>> {
        compute_doc_layout_and_styles(vm, doc_id, |dom, layout, styles| {
            let (lbox, pstyle) =
                find_pseudo_layout_box(layout, dom, styles, env, slot, pseudo_type)?;
            let rect = adjusted_pseudo_rect(lbox, &pstyle, box_kind);
            let transform = lbox.effects.as_deref().map(|e| e.transform);
            Some(transform_rect_to_quad(rect, transform))
        })
    }

    fn computed_layout_raw(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
        cb_mode: u8,
    ) -> EcmaResult<Option<ComputedLayoutRaw>> {
        compute_doc_layout(vm, doc_id, |dom, tree| {
            let b = tree.get(slot)?;
            let parent_slot = dom.get(slot).map(|n| n.parent).filter(|&p| p != NO_NODE);
            let cb_slot = match cb_mode {
                1 => parent_slot,
                2 => b.offset_parent_slot,
                _ => None,
            };
            let cb_box = cb_slot.and_then(|sid| {
                let cb = tree.get(sid)?;
                Some((sid, rect_arr(cb.bounds), cb.border_width))
            });
            let parent_box = parent_slot.and_then(|psid| {
                let pb = tree.get(psid)?;
                Some((psid, rect_arr(pb.bounds)))
            });
            let inline_style = dom
                .get(slot)
                .and_then(|n| n.attr("style"))
                .unwrap_or("")
                .to_owned();
            Some(ComputedLayoutRaw {
                bounds: rect_arr(b.bounds),
                calc_size_w: tree.calc_size_px(slot, true),
                calc_size_h: tree.calc_size_px(slot, false),
                grid_child_max: grid_child_max_sizes(dom, tree, slot),
                inline_style,
                cb_box,
                parent_box,
            })
        })
    }

    fn el_border_box_width(
        &self,
        vm: &mut Vm,
        doc_id: Option<u32>,
        slot: u32,
    ) -> EcmaResult<Option<f32>> {
        compute_doc_layout(vm, doc_id, |_dom, tree| {
            tree.get(slot).map(|b| b.bounds.width)
        })
    }
}
