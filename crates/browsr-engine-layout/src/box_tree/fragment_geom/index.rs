//! Geometry of all boxes at once, for tests that compare it with a `LayoutTree`.

use std::collections::{HashMap, HashSet};

use super::super::fc_emit::resolve_frame_flags;
use super::*;

/// Compact walk frame for building [`FragmentGeomIndex`].
struct IndexWalkFrame<'a> {
    placed: &'a PlacedChild,
    place: Place,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    pct_base_w: f32,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
}

/// Mutable accumulators updated while constructing [`FragmentGeomIndex`].
struct IndexBuilder {
    entries: Vec<Option<FragmentBoxGeom>>,
    sort_keys: Vec<Option<(HitLayer, i32, u32)>>,
    inline_fragments: HashMap<u32, Vec<Rect>>,
    paint_order: u32,
    scrolling: ScrollWalk,
}

impl IndexBuilder {
    fn new(slot_capacity: usize, scrolling: ScrollWalk) -> Self {
        Self {
            entries: vec![None; slot_capacity],
            sort_keys: vec![None; slot_capacity],
            inline_fragments: HashMap::new(),
            paint_order: 0,
            scrolling,
        }
    }

    fn next_paint_order(&mut self) -> u32 {
        let po = self.paint_order;
        self.paint_order = self.paint_order.saturating_add(1);
        po
    }

    fn record(&mut self, slot_idx: u32, geom: FragmentBoxGeom, key: (HitLayer, i32, u32)) {
        let idx = slot_idx as usize;
        if idx >= self.entries.len() {
            return;
        }
        let replace = self.sort_keys[idx].is_none_or(|prev| key >= prev);
        if replace {
            self.sort_keys[idx] = Some(key);
            self.entries[idx] = Some(geom);
        }
    }
}

/// Allocation-light geometry index built lazily over `(&BoxTree, &PlacedChild)` for `O(1)`
/// repeated queries by `dom_slot`.
///
/// Unlike [`LayoutTree`](crate::layout::LayoutTree), this never clones `LayoutBox`, `String`,
/// `InlineRun`, or `BoxPaintEffects` vectors and never sorts a full box slice.
#[derive(Debug, Clone, Default)]
pub struct FragmentGeomIndex {
    entries: Vec<Option<FragmentBoxGeom>>,
    #[allow(dead_code)]
    inline_fragments: HashMap<u32, Vec<Rect>>,
}

impl FragmentGeomIndex {
    /// Build a geometry index for `root`, matching `fragment_to_layout_tree`'s
    /// coordinates and paint-order overwrite semantics for every non-pseudo DOM slot.
    #[must_use]
    pub fn build(
        tree: &BoxTree,
        root: &PlacedChild,
        dom: &SlabDom,
        styles: &StyleMap,
        viewport: Viewport,
    ) -> Self {
        let ctx = GeomCtx {
            tree,
            dom,
            styles,
            default_style: ComputedStyle::default(),
            viewport,
            needs_limits: true,
        };
        let mut builder = IndexBuilder::new(
            dom.slot_capacity(),
            ScrollWalk::new(page_overflow(dom, styles)),
        );
        let mut stack = vec![IndexWalkFrame {
            placed: root,
            place: Place::of_page(viewport),
            parent_slot: None,
            offset_parent: None,
            pct_base_w: viewport.width,
            layer: HitLayer::Normal,
            z_index: 0,
            inert: false,
            sensitive: false,
        }];
        while let Some(frame) = stack.pop() {
            index_walk_frame(frame, &ctx, &mut builder, &mut stack);
        }
        Self {
            entries: builder.entries,
            inline_fragments: builder.inline_fragments,
        }
    }

    /// Return the indexed geometry for `dom_slot`, if present.
    #[must_use]
    pub fn get(&self, dom_slot: u32) -> Option<&FragmentBoxGeom> {
        self.entries.get(dom_slot as usize).and_then(Option::as_ref)
    }

    /// Return the document-space border-box [`Rect`] for `dom_slot`, if present.
    #[allow(dead_code)]
    #[must_use]
    pub fn bounds(&self, dom_slot: u32) -> Option<Rect> {
        self.get(dom_slot).map(|g| g.bounds)
    }

    /// Return per-line document-space rectangles for an inline element `dom_slot`.
    #[allow(dead_code)]
    #[must_use]
    pub fn inline_fragments(&self, dom_slot: u32) -> &[Rect] {
        self.inline_fragments
            .get(&dom_slot)
            .map_or(&[], Vec::as_slice)
    }
}

fn index_walk_frame<'a>(
    frame: IndexWalkFrame<'a>,
    ctx: &GeomCtx<'_>,
    builder: &mut IndexBuilder,
    stack: &mut Vec<IndexWalkFrame<'a>>,
) {
    let placed = frame.placed;
    let Some(node) = ctx.tree.get(placed.box_id) else {
        return;
    };
    let node_style = ctx.tree.node_style(node, ctx.styles, &ctx.default_style);
    let pos = step_frame_position(
        placed,
        frame.place,
        frame.parent_slot,
        frame.offset_parent,
        node,
        node_style,
        ctx,
        &mut builder.scrolling,
    );
    let (node_layer, node_z, node_inert, node_sensitive) = resolve_frame_flags(
        frame.layer,
        frame.z_index,
        frame.inert,
        frame.sensitive,
        node.dom_slot,
        node_style,
        ctx.dom,
    );
    let (border, padding) = resolve_box_edges(node_style, ctx.viewport, frame.pct_base_w);
    let mut my_slot = frame.parent_slot;
    if let Some(slot_idx) = node.dom_slot {
        let po = builder.next_paint_order();
        if node.pseudo.is_none() {
            builder.record(
                slot_idx,
                FragmentBoxGeom {
                    bounds: Rect {
                        x: pos.abs_x,
                        y: pos.abs_y,
                        width: placed.fragment.width,
                        height: placed.fragment.height,
                    },
                    border,
                    padding,
                    parent_slot: frame.parent_slot,
                    offset_parent_slot: frame.offset_parent,
                    is_fixed: pos.is_fixed,
                    is_sticky: pos.is_sticky,
                    moves_with_page: pos.inner.moves_with_page,
                    scrolled: pos.scrolled,
                },
                (node_layer, node_z, po),
            );
            my_slot = Some(slot_idx);
        }
    }

    let next_pct_w = child_pct_base_width(&placed.fragment, border, padding);
    let scope = NodeScope {
        abs_x: pos.inner.parent.x,
        abs_y: pos.inner.parent.y,
        my_slot,
        offset_parent: pos.next_offset_parent,
        pct_base_w: next_pct_w,
        moves_with_page: pos.inner.moves_with_page,
        scrolled: pos.inner.scrolled_within(),
        layer: node_layer,
        z_index: node_z,
    };
    let inline_owned = index_inline_elements(&placed.fragment, scope, ctx, builder);
    index_inline_runs(&placed.fragment, &inline_owned, scope, ctx, builder);

    for child in placed.fragment.children.iter().rev() {
        stack.push(IndexWalkFrame {
            placed: child,
            place: pos.inner,
            parent_slot: my_slot,
            offset_parent: pos.next_offset_parent,
            pct_base_w: next_pct_w,
            layer: node_layer,
            z_index: node_z,
            inert: node_inert,
            sensitive: node_sensitive,
        });
    }
}

fn index_inline_elements(
    frag: &Fragment,
    scope: NodeScope,
    ctx: &GeomCtx<'_>,
    builder: &mut IndexBuilder,
) -> HashSet<u32> {
    let mut order: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for ifrag in &frag.inline_fragments {
        let doc_rect = Rect {
            x: scope.abs_x + ifrag.rect.x,
            y: scope.abs_y + ifrag.rect.y,
            width: ifrag.rect.width,
            height: ifrag.rect.height,
        };
        builder
            .inline_fragments
            .entry(ifrag.dom_slot)
            .or_default()
            .push(doc_rect);
        if seen.insert(ifrag.dom_slot) {
            order.push(ifrag.dom_slot);
        }
    }
    for slot_idx in order {
        if Some(slot_idx) == scope.my_slot {
            continue;
        }
        let Some(eslot) = ctx.dom.get(slot_idx) else {
            continue;
        };
        if !matches!(eslot.kind, crate::dom::NodeKind::Element { .. }) {
            continue;
        }
        let Some(rects) = builder.inline_fragments.get(&slot_idx) else {
            continue;
        };
        let Some((&first, rest)) = rects.split_first() else {
            continue;
        };
        let union = rest.iter().fold(first, |acc, r| acc.union(r));
        let estyle = ctx.styles.get(&slot_idx).unwrap_or(&ctx.default_style);
        let (border, padding) = resolve_box_edges(estyle, ctx.viewport, scope.pct_base_w);
        let parent_slot = (eslot.parent != crate::dom::NO_NODE)
            .then_some(eslot.parent)
            .or(scope.my_slot);
        let po = builder.next_paint_order();
        builder.record(
            slot_idx,
            FragmentBoxGeom {
                bounds: union,
                border,
                padding,
                parent_slot,
                offset_parent_slot: scope.offset_parent,
                is_fixed: false,
                is_sticky: false,
                moves_with_page: scope.moves_with_page,
                scrolled: scope.scrolled,
            },
            (scope.layer, scope.z_index, po),
        );
    }
    seen
}

fn index_inline_runs(
    frag: &Fragment,
    inline_owned: &HashSet<u32>,
    scope: NodeScope,
    ctx: &GeomCtx<'_>,
    builder: &mut IndexBuilder,
) {
    for run in &frag.inline_runs {
        let Some(tslot) = ctx.dom.get(run.slot_index) else {
            continue;
        };
        if !matches!(tslot.kind, crate::dom::NodeKind::Text(_)) {
            continue;
        }
        let run_bounds = Rect {
            x: scope.abs_x + run.x,
            y: scope.abs_y + run.y,
            width: run.width,
            height: run.height,
        };
        let mut text_parent_slot = scope.my_slot;
        if tslot.parent != crate::dom::NO_NODE
            && Some(tslot.parent) != scope.my_slot
            && ctx
                .dom
                .get(tslot.parent)
                .is_some_and(|p| matches!(p.kind, crate::dom::NodeKind::Element { .. }))
            && !super::super::build::is_display_contents(ctx.styles.get(&tslot.parent))
        {
            if !inline_owned.contains(&tslot.parent) {
                let pstyle = ctx.styles.get(&tslot.parent).unwrap_or(&ctx.default_style);
                let (border, padding) = resolve_box_edges(pstyle, ctx.viewport, scope.pct_base_w);
                let po = builder.next_paint_order();
                builder.record(
                    tslot.parent,
                    FragmentBoxGeom {
                        bounds: run_bounds,
                        border,
                        padding,
                        parent_slot: scope.my_slot,
                        offset_parent_slot: scope.offset_parent,
                        is_fixed: false,
                        is_sticky: false,
                        moves_with_page: scope.moves_with_page,
                        scrolled: scope.scrolled,
                    },
                    (scope.layer, scope.z_index, po),
                );
            }
            text_parent_slot = Some(tslot.parent);
        }
        let po = builder.next_paint_order();
        builder.record(
            run.slot_index,
            FragmentBoxGeom {
                bounds: run_bounds,
                border: [0.0; 4],
                padding: [0.0; 4],
                parent_slot: text_parent_slot,
                offset_parent_slot: scope.offset_parent,
                is_fixed: false,
                is_sticky: false,
                moves_with_page: scope.moves_with_page,
                scrolled: scope.scrolled,
            },
            (scope.layer, scope.z_index, po),
        );
    }
}
