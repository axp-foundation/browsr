//! Emit `LayoutBox` rectangles for visible SVG child shapes inside `<svg>` elements.

use std::collections::HashMap;

use axp_browser_proto::{SvgPathSegment, SvgTransform};

use crate::css::{ComputedStyle, StyleMap, Visibility};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::layout::tree::{BoxPaintEffects, HitLayer, LayoutBox, Rect};
use crate::svg::{
    SvgClipChild, SvgClipRegion, compile_svg_clip_paths, compute_viewbox_transform,
    extract_svg_clip_id, parse_svg_path, parse_svg_transform, parse_viewbox,
    resolve_svg_clip_region,
};

const MAX_SVG_DEPTH: usize = 64;

#[derive(Clone, Copy)]
struct BoundsAccum {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    valid: bool,
}

impl BoundsAccum {
    const fn empty() -> Self {
        Self {
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
            valid: false,
        }
    }

    fn include_point(&mut self, x: f32, y: f32, ctm: &SvgTransform) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let (tx, ty) = ctm.apply_point(x, y);
        if !tx.is_finite() || !ty.is_finite() {
            return;
        }
        self.min_x = self.min_x.min(tx);
        self.min_y = self.min_y.min(ty);
        self.max_x = self.max_x.max(tx);
        self.max_y = self.max_y.max(ty);
        self.valid = true;
    }

    fn include_rect(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, ctm: &SvgTransform) {
        self.include_point(x1, y1, ctm);
        self.include_point(x2, y1, ctm);
        self.include_point(x1, y2, ctm);
        self.include_point(x2, y2, ctm);
    }

    fn union(&mut self, other: Self) {
        if !other.valid {
            return;
        }
        self.min_x = self.min_x.min(other.min_x);
        self.min_y = self.min_y.min(other.min_y);
        self.max_x = self.max_x.max(other.max_x);
        self.max_y = self.max_y.max(other.max_y);
        self.valid = true;
    }

    fn to_rect(self, ox: f32, oy: f32) -> Option<Rect> {
        if !self.valid {
            return None;
        }
        Some(Rect {
            x: ox + self.min_x,
            y: oy + self.min_y,
            width: (self.max_x - self.min_x).max(0.0),
            height: (self.max_y - self.min_y).max(0.0),
        })
    }
}

/// Parameters shared while emitting child shape boxes inside an `<svg>` element.
pub(super) struct SvgEmitCtx<'a> {
    pub(super) dom: &'a SlabDom,
    pub(super) styles: &'a StyleMap,
    pub(super) default_style: &'a ComputedStyle,
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) offset_parent: Option<u32>,
    pub(super) clip_rect: Option<Rect>,
    pub(super) layer: HitLayer,
    pub(super) z_index: i32,
    pub(super) inert: bool,
    pub(super) sensitive: bool,
}

/// Emit `LayoutBox` entries for all visible SVG shapes under `svg_slot`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_svg_for_frame(
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    svg_slot: u32,
    origin_x: f32,
    origin_y: f32,
    svg_w: f32,
    svg_h: f32,
    offset_parent: Option<u32>,
    clip_rect: Option<Rect>,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    let ctx = SvgEmitCtx {
        dom,
        styles,
        default_style,
        origin_x,
        origin_y,
        offset_parent,
        clip_rect,
        layer,
        z_index,
        inert,
        sensitive,
    };
    emit_svg_shape_boxes(&ctx, svg_slot, svg_w, svg_h, paint_order, boxes);
}

/// Emit `LayoutBox` entries for all visible SVG shapes under `svg_slot`.
pub(super) fn emit_svg_shape_boxes(
    ctx: &SvgEmitCtx<'_>,
    svg_slot: u32,
    svg_w: f32,
    svg_h: f32,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    let Some(root) = ctx.dom.get(svg_slot) else {
        return;
    };
    let view_box = root
        .attr("viewbox")
        .or_else(|| root.attr("viewBox"))
        .and_then(parse_viewbox);
    let vb_transform = compute_viewbox_transform(
        view_box,
        svg_w,
        svg_h,
        root.attr("preserveaspectratio")
            .or_else(|| root.attr("preserveAspectRatio")),
    );
    let vb_rect = view_box.map_or((0.0, 0.0, svg_w, svg_h), |vb| {
        (vb.min_x, vb.min_y, vb.width, vb.height)
    });
    let clip_defs = compile_svg_clip_paths(ctx.dom, root, ctx.styles, vb_rect);
    let mut id_map = HashMap::new();
    collect_ids(ctx.dom, root, &mut id_map, 0);
    for &cid in &root.children {
        let _ = emit_svg_node(
            ctx,
            cid,
            svg_slot,
            &vb_transform,
            &id_map,
            &clip_defs,
            paint_order,
            boxes,
            0,
        );
    }
}

fn collect_ids(dom: &SlabDom, node: &NodeSlot, ids: &mut HashMap<String, u32>, depth: usize) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    if let Some(id) = node.attr("id") {
        ids.insert(id.to_owned(), node.slot_index);
    }
    for &cid in &node.children {
        if let Some(child) = dom.get(cid) {
            collect_ids(dom, child, ids, depth + 1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_svg_node(
    ctx: &SvgEmitCtx<'_>,
    slot_idx: u32,
    parent_slot: u32,
    parent_ctm: &SvgTransform,
    id_map: &HashMap<String, u32>,
    clip_defs: &HashMap<String, Vec<SvgClipChild>>,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
    depth: usize,
) -> BoundsAccum {
    if depth > MAX_SVG_DEPTH {
        return BoundsAccum::empty();
    }
    let Some(slot) = ctx.dom.get(slot_idx) else {
        return BoundsAccum::empty();
    };
    let NodeKind::Element { tag } = &slot.kind else {
        return BoundsAccum::empty();
    };
    let lower = tag.to_ascii_lowercase();
    if is_non_rendered_svg_tag(&lower) {
        return BoundsAccum::empty();
    }
    let style = ctx.styles.get(&slot_idx).unwrap_or(ctx.default_style);
    if style.display == crate::css::Display::None {
        return BoundsAccum::empty();
    }
    let local_tf = slot
        .attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    let ctm = parent_ctm.multiply(&local_tf);

    let mut acc = match lower.as_str() {
        "g" | "a" | "svg" => {
            let mut group = BoundsAccum::empty();
            for &cid in &slot.children {
                group.union(emit_svg_node(
                    ctx,
                    cid,
                    slot_idx,
                    &ctm,
                    id_map,
                    clip_defs,
                    paint_order,
                    boxes,
                    depth + 1,
                ));
            }
            group
        }
        "use" => use_shape_bounds(ctx.dom, slot, &ctm, id_map, depth + 1),
        _ => primitive_bounds(ctx.dom, slot, &lower, style, &ctm),
    };

    if !acc.valid && matches!(lower.as_str(), "text" | "tspan") {
        acc = text_bounds(ctx.dom, slot, style, &ctm);
    }

    if let Some(rect) = acc.to_rect(ctx.origin_x, ctx.origin_y)
        && is_emittable_svg_tag(&lower)
    {
        let clip_shapes: Option<SvgClipRegion> =
            extract_svg_clip_id(slot.attr("clip-path"), &style.clip_path)
                .and_then(|id| clip_defs.get(id))
                .map(|children| {
                    let doc_from_user =
                        SvgTransform::translate(ctx.origin_x, ctx.origin_y).multiply(&ctm);
                    resolve_svg_clip_region(children, &doc_from_user)
                });
        let effects = clip_shapes.map(|cs| {
            Box::new(BoxPaintEffects {
                clip_shapes: Some(cs),
                ..BoxPaintEffects::default()
            })
        });
        boxes.push(LayoutBox {
            slot_index: slot_idx,
            slot_generation: slot.generation,
            parent_slot: Some(parent_slot),
            offset_parent_slot: ctx.offset_parent,
            bounds: rect,
            clip_rect: ctx.clip_rect,
            layer: ctx.layer,
            z_index: ctx.z_index,
            paint_order: *paint_order,
            visible: style.visibility == Visibility::Visible,
            pointer_events_none: style.pointer_events_none,
            is_text: false,
            is_pseudo: false,
            inert_or_disabled: ctx.inert,
            is_sensitive: ctx.sensitive,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: style.color,
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: style.font_size,
            opacity: style.opacity,
            effects,
        });
        *paint_order = paint_order.saturating_add(1);
    }
    acc
}

fn is_non_rendered_svg_tag(tag: &str) -> bool {
    matches!(
        tag,
        "defs"
            | "clippath"
            | "mask"
            | "lineargradient"
            | "radialgradient"
            | "pattern"
            | "symbol"
            | "style"
            | "title"
            | "desc"
            | "metadata"
            | "filter"
            | "marker"
    )
}

fn is_emittable_svg_tag(tag: &str) -> bool {
    matches!(
        tag,
        "path"
            | "g"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "use"
            | "text"
            | "tspan"
            | "a"
            | "svg"
    )
}

fn use_shape_bounds(
    dom: &SlabDom,
    slot: &NodeSlot,
    ctm: &SvgTransform,
    id_map: &HashMap<String, u32>,
    depth: usize,
) -> BoundsAccum {
    let x = parse_num(slot.attr("x")).unwrap_or(0.0);
    let y = parse_num(slot.attr("y")).unwrap_or(0.0);
    let shifted = ctm.multiply(&SvgTransform::translate(x, y));
    if let (Some(w), Some(h)) = (
        parse_num(slot.attr("width")),
        parse_num(slot.attr("height")),
    ) && w > 0.0
        && h > 0.0
    {
        let mut acc = BoundsAccum::empty();
        acc.include_rect(0.0, 0.0, w, h, &shifted);
        return acc;
    }
    let href = slot
        .attr("href")
        .or_else(|| slot.attr("xlink:href"))
        .and_then(|h| h.strip_prefix('#'));
    let Some(target_id) = href.and_then(|id| {
        id_map.get(id).copied().or_else(|| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
        })
    }) else {
        return BoundsAccum::empty();
    };
    if depth > MAX_SVG_DEPTH {
        return BoundsAccum::empty();
    }
    let Some(target) = dom.get(target_id) else {
        return BoundsAccum::empty();
    };
    let mut acc = BoundsAccum::empty();
    accumulate_referenced_bounds(dom, target, &shifted, &mut acc, depth);
    acc
}

fn accumulate_referenced_bounds(
    dom: &SlabDom,
    slot: &NodeSlot,
    parent_ctm: &SvgTransform,
    out: &mut BoundsAccum,
    depth: usize,
) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    let Some(tag) = slot.tag() else {
        return;
    };
    let lower = tag.to_ascii_lowercase();
    let local = slot
        .attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    let ctm = parent_ctm.multiply(&local);
    if matches!(lower.as_str(), "g" | "symbol" | "svg") {
        for &cid in &slot.children {
            if let Some(child) = dom.get(cid) {
                accumulate_referenced_bounds(dom, child, &ctm, out, depth + 1);
            }
        }
        return;
    }
    out.union(primitive_bounds(
        dom,
        slot,
        &lower,
        &ComputedStyle::default(),
        &ctm,
    ));
}

fn primitive_bounds(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    style: &ComputedStyle,
    ctm: &SvgTransform,
) -> BoundsAccum {
    let mut acc = BoundsAccum::empty();
    match tag {
        "rect" => {
            let x = parse_num(slot.attr("x")).unwrap_or(0.0);
            let y = parse_num(slot.attr("y")).unwrap_or(0.0);
            let w = parse_num(slot.attr("width")).unwrap_or(0.0).max(0.0);
            let h = parse_num(slot.attr("height")).unwrap_or(0.0).max(0.0);
            if w > 0.0 || h > 0.0 {
                acc.include_rect(x, y, x + w, y + h, ctm);
            }
        }
        "circle" => {
            let cx = parse_num(slot.attr("cx")).unwrap_or(0.0);
            let cy = parse_num(slot.attr("cy")).unwrap_or(0.0);
            let r = parse_num(slot.attr("r")).unwrap_or(0.0).max(0.0);
            if r > 0.0 {
                acc.include_rect(cx - r, cy - r, cx + r, cy + r, ctm);
            }
        }
        "ellipse" => {
            let cx = parse_num(slot.attr("cx")).unwrap_or(0.0);
            let cy = parse_num(slot.attr("cy")).unwrap_or(0.0);
            let rx = parse_num(slot.attr("rx")).unwrap_or(0.0).max(0.0);
            let ry = parse_num(slot.attr("ry")).unwrap_or(0.0).max(0.0);
            if rx > 0.0 || ry > 0.0 {
                acc.include_rect(cx - rx, cy - ry, cx + rx, cy + ry, ctm);
            }
        }
        "line" => {
            let x1 = parse_num(slot.attr("x1")).unwrap_or(0.0);
            let y1 = parse_num(slot.attr("y1")).unwrap_or(0.0);
            let x2 = parse_num(slot.attr("x2")).unwrap_or(0.0);
            let y2 = parse_num(slot.attr("y2")).unwrap_or(0.0);
            acc.include_point(x1, y1, ctm);
            acc.include_point(x2, y2, ctm);
        }
        "polyline" | "polygon" => {
            if let Some(pts) = slot.attr("points") {
                let nums = parse_num_list(pts);
                let mut i = 0;
                while i + 1 < nums.len() {
                    acc.include_point(nums[i], nums[i + 1], ctm);
                    i += 2;
                }
            }
        }
        "path" => {
            if let Some(d) = slot.attr("d") {
                for seg in parse_svg_path(d) {
                    match seg {
                        SvgPathSegment::MoveTo { x, y } | SvgPathSegment::LineTo { x, y } => {
                            acc.include_point(x, y, ctm);
                        }
                        SvgPathSegment::QuadTo { x1, y1, x, y } => {
                            acc.include_point(x1, y1, ctm);
                            acc.include_point(x, y, ctm);
                        }
                        SvgPathSegment::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => {
                            acc.include_point(x1, y1, ctm);
                            acc.include_point(x2, y2, ctm);
                            acc.include_point(x, y, ctm);
                        }
                        SvgPathSegment::Close => {}
                    }
                }
            }
        }
        "text" | "tspan" => return text_bounds(dom, slot, style, ctm),
        _ => {}
    }
    acc
}

fn text_bounds(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctm: &SvgTransform,
) -> BoundsAccum {
    let mut acc = BoundsAccum::empty();
    let text = dom.text_content(slot.slot_index);
    if text.is_empty() {
        return acc;
    }
    let x = parse_num(slot.attr("x")).unwrap_or(0.0);
    let y = parse_num(slot.attr("y")).unwrap_or(0.0);
    let fs = parse_num(slot.attr("font-size"))
        .unwrap_or(style.font_size)
        .max(1.0);
    let w = (text.chars().count() as f32) * fs * 0.6;
    acc.include_rect(x, y - fs, x + w, y, ctm);
    acc
}

fn parse_num(raw: Option<&str>) -> Option<f32> {
    let s = raw?.trim();
    let trimmed = s.strip_suffix("px").unwrap_or(s);
    trimmed.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_num_list(s: &str) -> Vec<f32> {
    s.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|tok| !tok.is_empty())
        .filter_map(|tok| tok.parse::<f32>().ok().filter(|v| v.is_finite()))
        .collect()
}
