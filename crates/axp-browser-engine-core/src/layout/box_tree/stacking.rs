//! CSS 2.1 Appendix E stacking context tree and paint-order flattening.

use crate::css::{ComputedStyle, Float, Isolation, MixBlendMode, Position};
use crate::dom::{NO_NODE, SlabDom};
use crate::layout::{HitLayer, LayoutBox};

/// Paint order buckets within a single stacking context (CSS 2.1 Appendix E).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PaintBucket {
    /// Background/border of the stacking context's own box.
    OwnBox = 0,
    /// In-flow, non-inline-level, non-positioned descendants.
    InFlowBlock = 1,
    /// Non-positioned floating descendants.
    Float = 2,
    /// In-flow, inline-level, non-positioned descendants.
    Inline = 3,
    /// Positioned `z-index: auto`/`0` descendants and zero-z stacking contexts.
    PositionedOrZeroZ = 4,
}

/// Stacking-context metadata recorded for a single emitted [`LayoutBox`].
#[derive(Debug, Clone, Copy)]
pub(super) struct BoxPaintMeta {
    pub(super) sc_id: usize,
    pub(super) bucket: PaintBucket,
    pub(super) dom_rank: u32,
    pub(super) walk_seq: u32,
}

/// Single stacking context node in the flat arena.
#[derive(Debug)]
pub(super) struct StackingContext {
    pub(super) parent: Option<usize>,
    pub(super) layer: HitLayer,
    pub(super) z_index: i32,
    pub(super) dom_rank: u32,
    pub(super) walk_seq: u32,
    pub(super) entries: Vec<usize>,
    pub(super) neg_children: Vec<usize>,
    pub(super) zero_children: Vec<usize>,
    pub(super) pos_children: Vec<usize>,
}

/// Compute iterative DFS pre-order DOM rank for every slot in `dom`.
#[must_use]
pub(super) fn compute_dom_ranks(dom: &SlabDom) -> Vec<u32> {
    let cap = dom.slot_capacity();
    let mut ranks = vec![u32::MAX; cap];
    let mut next_rank = 0u32;
    let mut stack = Vec::new();
    for slot in dom.iter_slots() {
        if slot.parent == NO_NODE {
            stack.push(slot.slot_index);
        }
    }
    stack.reverse();
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if let Some(r) = ranks.get_mut(idx as usize) {
            if *r != u32::MAX {
                continue;
            }
            *r = next_rank;
            next_rank = next_rank.saturating_add(1);
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    ranks
}

/// Return whether `style` establishes a new CSS stacking context.
#[must_use]
pub(super) fn creates_stacking_context(
    style: &ComputedStyle,
    is_root: bool,
    is_top_layer: bool,
) -> (bool, i32) {
    if is_root {
        return (true, 0);
    }
    if is_top_layer {
        return (true, style.z_index.unwrap_or(0));
    }
    if matches!(style.position, Position::Fixed | Position::Sticky) {
        return (true, style.z_index.unwrap_or(0));
    }
    if style.z_index.is_some() && style.position != Position::Static {
        return (true, style.z_index.unwrap_or(0));
    }
    if style.position != Position::Static {
        return (true, 0);
    }
    let visual_sc = style.opacity < 1.0
        || !style.transform.is_identity()
        || !style.transform_ops.is_empty()
        || style.has_filter
        || !style.backdrop_filters.is_empty()
        || style.isolation_isolate
        || style.isolation == Isolation::Isolate
        || style.mix_blend_mode != MixBlendMode::Normal
        || style.has_clip_path
        || style.mask_image.is_some();
    if visual_sc {
        return (true, style.z_index.unwrap_or(0));
    }
    (false, 0)
}

/// Classify a non-stacking-context box into its CSS 2.1 Appendix E bucket.
#[must_use]
pub(super) fn classify_paint_bucket(style: &ComputedStyle, is_inline: bool) -> PaintBucket {
    if style.position != Position::Static {
        PaintBucket::PositionedOrZeroZ
    } else if style.float != Float::None {
        PaintBucket::Float
    } else if is_inline {
        PaintBucket::Inline
    } else {
        PaintBucket::InFlowBlock
    }
}

/// Enter or create the stacking context for a walked node and return `(sc_id, own_bucket)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn enter_node_stacking_context(
    contexts: &mut Vec<StackingContext>,
    parent_sc_id: usize,
    node_layer: HitLayer,
    is_root: bool,
    enters_top_layer: bool,
    dom_slot: Option<u32>,
    dom_ranks: &[u32],
    node_style: &ComputedStyle,
    is_inline: bool,
    walk_seq: u32,
) -> (usize, PaintBucket) {
    if is_root {
        return (0, PaintBucket::OwnBox);
    }
    let dom_rank = dom_slot
        .and_then(|s| dom_ranks.get(s as usize).copied())
        .unwrap_or(u32::MAX);
    let (creates_sc, sc_z) = creates_stacking_context(node_style, false, enters_top_layer);
    if creates_sc {
        let new_id = contexts.len();
        contexts.push(StackingContext {
            parent: Some(parent_sc_id),
            layer: node_layer,
            z_index: sc_z,
            dom_rank,
            walk_seq,
            entries: Vec::new(),
            neg_children: Vec::new(),
            zero_children: Vec::new(),
            pos_children: Vec::new(),
        });
        (new_id, PaintBucket::OwnBox)
    } else {
        (parent_sc_id, classify_paint_bucket(node_style, is_inline))
    }
}

/// Record [`BoxPaintMeta`] entries for all boxes appended since `start`.
pub(super) fn record_paint_metas(
    boxes: &[LayoutBox],
    start: usize,
    after_node: usize,
    dom_ranks: &[u32],
    sc_id: usize,
    own_bucket: PaintBucket,
    metas: &mut Vec<BoxPaintMeta>,
) {
    for (i, lb) in boxes.iter().enumerate().skip(start) {
        let dom_rank = dom_ranks
            .get(lb.slot_index as usize)
            .copied()
            .unwrap_or(u32::MAX);
        let bucket = if i < after_node {
            own_bucket
        } else {
            PaintBucket::Inline
        };
        metas.push(BoxPaintMeta {
            sc_id,
            bucket,
            dom_rank,
            walk_seq: lb.paint_order,
        });
    }
}

/// Build the stacking context arena and reorder `boxes` in CSS 2.1 Appendix E paint order.
///
/// Updates every box's `paint_order` to its final sequential index `0..boxes.len()`.
pub(super) fn sort_boxes_by_stacking_order(
    boxes: &mut Vec<LayoutBox>,
    metas: &[BoxPaintMeta],
    mut contexts: Vec<StackingContext>,
) {
    if boxes.is_empty() || contexts.is_empty() {
        return;
    }
    for (box_idx, meta) in metas.iter().enumerate() {
        if let Some(sc) = contexts.get_mut(meta.sc_id) {
            sc.entries.push(box_idx);
        }
    }
    let mut top_layer_roots = Vec::new();
    for sc_id in 1..contexts.len() {
        let (parent, layer, z_index) = (
            contexts[sc_id].parent,
            contexts[sc_id].layer,
            contexts[sc_id].z_index,
        );
        if layer == HitLayer::TopLayer
            && parent.is_none_or(|p| contexts[p].layer != HitLayer::TopLayer)
        {
            top_layer_roots.push(sc_id);
            continue;
        }
        let Some(p) = parent else {
            continue;
        };
        if z_index < 0 {
            contexts[p].neg_children.push(sc_id);
        } else if z_index > 0 {
            contexts[p].pos_children.push(sc_id);
        } else {
            contexts[p].zero_children.push(sc_id);
        }
    }
    for sc_id in 0..contexts.len() {
        let mut neg = std::mem::take(&mut contexts[sc_id].neg_children);
        neg.sort_by_key(|&id| {
            let c = &contexts[id];
            (c.z_index, c.dom_rank, c.walk_seq)
        });
        contexts[sc_id].neg_children = neg;

        let mut pos = std::mem::take(&mut contexts[sc_id].pos_children);
        pos.sort_by_key(|&id| {
            let c = &contexts[id];
            (c.z_index, c.dom_rank, c.walk_seq)
        });
        contexts[sc_id].pos_children = pos;
    }
    top_layer_roots.sort_by_key(|&id| {
        let c = &contexts[id];
        (c.z_index, c.dom_rank, c.walk_seq)
    });

    let mut ordered_indices = Vec::with_capacity(boxes.len());
    emit_stacking_context(0, &contexts, metas, &mut ordered_indices);
    for sc_id in top_layer_roots {
        emit_stacking_context(sc_id, &contexts, metas, &mut ordered_indices);
    }

    if ordered_indices.len() == boxes.len() {
        let mut slots: Vec<Option<LayoutBox>> = boxes.drain(..).map(Some).collect();
        for (new_order, old_idx) in ordered_indices.into_iter().enumerate() {
            if let Some(mut lb) = slots.get_mut(old_idx).and_then(Option::take) {
                lb.paint_order = new_order as u32;
                boxes.push(lb);
            }
        }
    }
}

enum FlattenStep {
    EnterSc(usize),
    EmitBox(usize),
}

fn emit_stacking_context(
    root_sc: usize,
    contexts: &[StackingContext],
    metas: &[BoxPaintMeta],
    out: &mut Vec<usize>,
) {
    let mut stack = vec![FlattenStep::EnterSc(root_sc)];
    while let Some(step) = stack.pop() {
        match step {
            FlattenStep::EmitBox(box_idx) => out.push(box_idx),
            FlattenStep::EnterSc(sc_id) => push_sc_steps(sc_id, contexts, metas, &mut stack),
        }
    }
}

fn push_sc_steps(
    sc_id: usize,
    contexts: &[StackingContext],
    metas: &[BoxPaintMeta],
    stack: &mut Vec<FlattenStep>,
) {
    let Some(sc) = contexts.get(sc_id) else {
        return;
    };
    let mut own = Vec::new();
    let mut blocks = Vec::new();
    let mut floats = Vec::new();
    let mut inlines = Vec::new();
    let mut pos_zero: Vec<(u32, u32, FlattenStep)> = Vec::new();

    for &idx in &sc.entries {
        let m = metas[idx];
        match m.bucket {
            PaintBucket::OwnBox => own.push((m.dom_rank, m.walk_seq, idx)),
            PaintBucket::InFlowBlock => blocks.push((m.dom_rank, m.walk_seq, idx)),
            PaintBucket::Float => floats.push((m.dom_rank, m.walk_seq, idx)),
            PaintBucket::Inline => inlines.push((m.dom_rank, m.walk_seq, idx)),
            PaintBucket::PositionedOrZeroZ => {
                pos_zero.push((m.dom_rank, m.walk_seq, FlattenStep::EmitBox(idx)));
            }
        }
    }
    for &cid in &sc.zero_children {
        let c = &contexts[cid];
        pos_zero.push((c.dom_rank, c.walk_seq, FlattenStep::EnterSc(cid)));
    }
    own.sort_unstable();
    blocks.sort_unstable();
    floats.sort_unstable();
    inlines.sort_unstable();
    pos_zero.sort_by_key(|&(dr, ws, _)| (dr, ws));

    // Push in reverse paint order because `stack` is LIFO.
    for &cid in sc.pos_children.iter().rev() {
        stack.push(FlattenStep::EnterSc(cid));
    }
    for (_, _, step) in pos_zero.into_iter().rev() {
        stack.push(step);
    }
    for (_, _, idx) in inlines.into_iter().rev() {
        stack.push(FlattenStep::EmitBox(idx));
    }
    for (_, _, idx) in floats.into_iter().rev() {
        stack.push(FlattenStep::EmitBox(idx));
    }
    for (_, _, idx) in blocks.into_iter().rev() {
        stack.push(FlattenStep::EmitBox(idx));
    }
    for &cid in sc.neg_children.iter().rev() {
        stack.push(FlattenStep::EnterSc(cid));
    }
    for (_, _, idx) in own.into_iter().rev() {
        stack.push(FlattenStep::EmitBox(idx));
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{HitTestOutcome, Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .unwrap_or_else(|| panic!("missing #{id}"))
    }

    fn render_and_hit(html: &str, x: u32, y: u32) -> ([u8; 4], HitTestOutcome, u32, u32) {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 320.0,
            height: 120.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let rendered =
            render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 320, 120)
                .expect("render");
        let idx = ((y * rendered.width + x) * 4) as usize;
        let px = [
            rendered.rgba[idx],
            rendered.rgba[idx + 1],
            rendered.rgba[idx + 2],
            rendered.rgba[idx + 3],
        ];
        let hit = layout.hit_test_point(x as f32, y as f32);
        let y_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("under"))
            .unwrap_or(0);
        let c_slot = slot_by_id(&dom, "over");
        (px, hit, y_slot, c_slot)
    }

    #[test]
    fn abspos_before_relative_paints_and_hits_relative_on_top() {
        let html = r#"<!doctype html><style>body{margin:0}
            .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
            .c{background:#0a0;width:200px;height:50px;position:relative}</style>
            <body><div id="under" class="y"></div><div id="over" class="c">text</div></body>"#;
        let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
        assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF], "expected green at (150,10)");
        assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
    }

    #[test]
    fn abspos_before_relative_in_flex_container_paints_green_on_top() {
        let html = r#"<!doctype html><style>body{margin:0}
            .f{display:flex;position:relative}
            .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
            .c{background:#0a0;width:200px;height:50px;position:relative}</style>
            <body><div class="f"><div id="under" class="y"></div><div id="over" class="c">text</div></div></body>"#;
        let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
        assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF]);
        assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
    }

    #[test]
    fn abspos_before_relative_with_z_index_zero_paints_green_on_top() {
        let html = r#"<!doctype html><style>body{margin:0}
            .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
            .c{background:#0a0;width:200px;height:50px;position:relative;z-index:0}</style>
            <body><div id="under" class="y"></div><div id="over" class="c">text</div></body>"#;
        let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
        assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF]);
        assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
    }

    #[test]
    fn nested_stacking_context_traps_child_z_index_999_below_sibling_z_index_2() {
        let html = r#"<!doctype html><style>body{margin:0}
            .p1{position:absolute;top:0;left:0;width:100px;height:100px;z-index:1;background:#f00}
            .kid{position:absolute;top:0;left:0;width:100px;height:100px;z-index:999;background:#00f}
            .p2{position:absolute;top:0;left:0;width:100px;height:100px;z-index:2;background:#0a0}</style>
            <body><div class="p1"><div id="under" class="kid"></div></div><div id="over" class="p2"></div></body>"#;
        let (px, hit, _, c_slot) = render_and_hit(html, 50, 50);
        assert_eq!(
            px,
            [0x00, 0xAA, 0x00, 0xFF],
            "z-index:2 sibling must paint above z-index:999 child inside z-index:1 parent"
        );
        assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
    }
}
