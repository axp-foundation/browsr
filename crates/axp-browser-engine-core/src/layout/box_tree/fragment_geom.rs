//! Direct geometry queries over `BoxTree` + `PlacedChild` without materializing a `LayoutTree`.

#[cfg(test)]
use std::collections::{HashMap, HashSet};

use crate::css::{ComputedStyle, Position, StyleMap};
use crate::dom::SlabDom;
use crate::layout::geometry::ClientMetrics;
#[cfg(test)]
use crate::layout::tree::HitLayer;
use crate::layout::tree::{Rect, Viewport};

use super::fc::{Fragment, PlacedChild};
#[cfg(test)]
use super::fc_emit::resolve_frame_flags;
use super::fc_emit::{child_pct_base_width, resolve_box_edges, resolve_frame_position};
use super::tree::{BoxId, BoxTree};

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Compact border-box and edge geometry for a single DOM slot derived from a [`Fragment`] tree.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FragmentBoxGeom {
    /// Document-space border-box rectangle (matches `LayoutBox::bounds`).
    pub bounds: Rect,
    /// Used border widths `[top, right, bottom, left]` in CSS pixels.
    pub border: [f32; 4],
    /// Used padding widths `[top, right, bottom, left]` in CSS pixels.
    pub padding: [f32; 4],
    /// Parent layout box DOM slot index, if any.
    pub parent_slot: Option<u32>,
    /// Nearest positioned ancestor slot index (`offsetParent`), if any.
    pub offset_parent_slot: Option<u32>,
    /// Whether `position: fixed` anchored this box to the viewport.
    pub is_fixed: bool,
    /// Whether `position: sticky` applies to this box.
    pub is_sticky: bool,
}

impl FragmentBoxGeom {
    /// Return the document-space padding-box rectangle (border box inset by `border`).
    #[cfg(test)]
    #[must_use]
    pub fn padding_rect(&self) -> Rect {
        let [bt, br, bb, bl] = self.border;
        Rect {
            x: self.bounds.x + bl,
            y: self.bounds.y + bt,
            width: (self.bounds.width - bl - br).max(0.0),
            height: (self.bounds.height - bt - bb).max(0.0),
        }
    }

    /// Return the document-space content-box rectangle (padding box inset by `padding`).
    #[cfg(test)]
    #[must_use]
    pub fn content_rect(&self) -> Rect {
        let pad = self.padding_rect();
        let [pt, pr, pb, pl] = self.padding;
        Rect {
            x: pad.x + pl,
            y: pad.y + pt,
            width: (pad.width - pl - pr).max(0.0),
            height: (pad.height - pt - pb).max(0.0),
        }
    }

    /// Return the viewport-relative border-box rectangle (`getBoundingClientRect`).
    #[must_use]
    pub fn bounding_client_rect(&self, scroll_x: f32, scroll_y: f32) -> Rect {
        let sx = finite_or(scroll_x, 0.0);
        let sy = finite_or(scroll_y, 0.0);
        Rect {
            x: self.bounds.x - sx,
            y: self.bounds.y - sy,
            width: self.bounds.width,
            height: self.bounds.height,
        }
    }

    /// Return `clientTop`, `clientLeft`, `clientWidth`, and `clientHeight`.
    #[must_use]
    pub fn client_metrics(&self) -> ClientMetrics {
        let [bt, br, bb, bl] = self.border;
        ClientMetrics {
            client_top: bt,
            client_left: bl,
            client_width: (self.bounds.width - bl - br).max(0.0),
            client_height: (self.bounds.height - bt - bb).max(0.0),
        }
    }
}

/// Shared read-only context passed across geometry walk helpers.
struct GeomCtx<'a> {
    #[cfg(test)]
    tree: &'a BoxTree,
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    default_style: ComputedStyle,
    viewport: Viewport,
}

/// Coordinate and stacking scope established by a frame for its children and inline lists.
#[derive(Debug, Clone, Copy)]
struct NodeScope {
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    offset_parent: Option<u32>,
    pct_base_w: f32,
    #[cfg(test)]
    layer: HitLayer,
    #[cfg(test)]
    z_index: i32,
}

/// Resolved position step matching `fragment_to_layout_tree`'s `resolve_frame_position`.
#[derive(Debug, Clone, Copy)]
struct FramePos {
    abs_x: f32,
    abs_y: f32,
    child_clip: Option<Rect>,
    next_offset_parent: Option<u32>,
    is_fixed: bool,
    is_sticky: bool,
}

#[allow(clippy::too_many_arguments)]
fn step_frame_position(
    placed: &PlacedChild,
    parent_x: f32,
    parent_y: f32,
    parent_h: f32,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    clip: Option<Rect>,
    dom_slot: Option<u32>,
    node_style: &ComputedStyle,
    ctx: &GeomCtx<'_>,
) -> FramePos {
    let frag = &placed.fragment;
    let (abs_x, abs_y, _own_clip, child_clip, next_offset_parent) = resolve_frame_position(
        placed.x,
        placed.y,
        parent_x,
        parent_y,
        parent_h,
        parent_slot,
        offset_parent,
        clip,
        ctx.dom,
        dom_slot,
        node_style,
        frag,
        ctx.styles,
        ctx.viewport,
    );
    FramePos {
        abs_x,
        abs_y,
        child_clip,
        next_offset_parent,
        is_fixed: node_style.position == Position::Fixed,
        is_sticky: node_style.position == Position::Sticky,
    }
}

fn ancestor_chain(tree: &BoxTree, target: BoxId) -> Option<Vec<BoxId>> {
    let mut chain = Vec::new();
    let mut cur = Some(target);
    let max_depth = tree.len().saturating_add(1);
    let mut steps = 0usize;
    while let Some(id) = cur {
        if steps >= max_depth {
            return None;
        }
        chain.push(id);
        cur = tree.get(id)?.parent;
        steps += 1;
    }
    chain.reverse();
    Some(chain)
}

fn find_next_placed_chain_idx(
    children: &[PlacedChild],
    chain: &[BoxId],
    chain_idx: usize,
) -> Option<(usize, usize)> {
    // Prefer the deepest ancestor-chain match so hoisted out-of-flow boxes
    // (position: fixed / absolute) are followed directly instead of descending
    // into an intermediate in-flow ancestor.
    for idx in (chain_idx + 1..chain.len()).rev() {
        let candidate = chain[idx];
        if let Some(first_pos) = children.iter().position(|c| c.box_id == candidate) {
            return Some((idx, first_pos));
        }
    }
    None
}

fn find_inline_geom_in_fragment(
    frag: &Fragment,
    dom_slot: u32,
    scope: NodeScope,
    ctx: &GeomCtx<'_>,
) -> Option<FragmentBoxGeom> {
    let mut union: Option<Rect> = None;
    for ifrag in &frag.inline_fragments {
        if ifrag.dom_slot == dom_slot {
            let doc_rect = Rect {
                x: scope.abs_x + ifrag.rect.x,
                y: scope.abs_y + ifrag.rect.y,
                width: ifrag.rect.width,
                height: ifrag.rect.height,
            };
            union = Some(union.map_or(doc_rect, |acc| acc.union(&doc_rect)));
        }
    }
    if let Some(bounds) = union {
        let eslot = ctx.dom.get(dom_slot)?;
        let estyle = ctx.styles.get(&dom_slot).unwrap_or(&ctx.default_style);
        let (border, padding) = resolve_box_edges(estyle, ctx.viewport, scope.pct_base_w);
        let parent_slot = (eslot.parent != crate::dom::NO_NODE)
            .then_some(eslot.parent)
            .or(scope.my_slot);
        return Some(FragmentBoxGeom {
            bounds,
            border,
            padding,
            parent_slot,
            offset_parent_slot: scope.offset_parent,
            is_fixed: false,
            is_sticky: false,
        });
    }
    find_inline_run_geom(frag, dom_slot, scope, ctx)
}

fn find_inline_run_geom(
    frag: &Fragment,
    dom_slot: u32,
    scope: NodeScope,
    ctx: &GeomCtx<'_>,
) -> Option<FragmentBoxGeom> {
    let mut found: Option<FragmentBoxGeom> = None;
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
        if tslot.parent == dom_slot
            && tslot.parent != crate::dom::NO_NODE
            && Some(tslot.parent) != scope.my_slot
            && ctx
                .dom
                .get(tslot.parent)
                .is_some_and(|p| matches!(p.kind, crate::dom::NodeKind::Element { .. }))
        {
            let pstyle = ctx.styles.get(&tslot.parent).unwrap_or(&ctx.default_style);
            let (border, padding) = resolve_box_edges(pstyle, ctx.viewport, scope.pct_base_w);
            found = Some(FragmentBoxGeom {
                bounds: run_bounds,
                border,
                padding,
                parent_slot: scope.my_slot,
                offset_parent_slot: scope.offset_parent,
                is_fixed: false,
                is_sticky: false,
            });
        }
        if run.slot_index == dom_slot {
            let parent_slot = if tslot.parent != crate::dom::NO_NODE
                && Some(tslot.parent) != scope.my_slot
                && ctx
                    .dom
                    .get(tslot.parent)
                    .is_some_and(|p| matches!(p.kind, crate::dom::NodeKind::Element { .. }))
            {
                Some(tslot.parent)
            } else {
                scope.my_slot
            };
            found = Some(FragmentBoxGeom {
                bounds: run_bounds,
                border: [0.0; 4],
                padding: [0.0; 4],
                parent_slot,
                offset_parent_slot: scope.offset_parent,
                is_fixed: false,
                is_sticky: false,
            });
        }
    }
    found
}

/// Query border-box, border, padding, and offset-parent geometry for a single `dom_slot`
/// directly from `(&BoxTree, &PlacedChild)` without allocating a `LayoutTree`.
///
/// Walks the `BoxTree` ancestor path in `O(depth)` steps, handling hoisted out-of-flow
/// boxes (`position: absolute` / `fixed`), `position: relative`, `position: sticky`,
/// `transform` translations, multi-column fragmented slices, and inline element fragments.
#[must_use]
pub fn query_fragment_geometry(
    tree: &BoxTree,
    root: &PlacedChild,
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    dom_slot: u32,
) -> Option<FragmentBoxGeom> {
    let target_id = tree.box_for_slot(dom_slot)?;
    let chain = ancestor_chain(tree, target_id)?;
    if chain.first().copied() != Some(root.box_id) {
        return None;
    }
    let ctx = GeomCtx {
        #[cfg(test)]
        tree,
        dom,
        styles,
        default_style: ComputedStyle::default(),
        viewport,
    };
    let initial = NodeScope {
        abs_x: 0.0,
        abs_y: 0.0,
        my_slot: None,
        offset_parent: None,
        pct_base_w: viewport.width,
        #[cfg(test)]
        layer: HitLayer::Normal,
        #[cfg(test)]
        z_index: 0,
    };
    query_from_placed(
        tree,
        root,
        &chain,
        0,
        dom_slot,
        target_id,
        initial,
        viewport.height,
        None,
        &ctx,
    )
}

#[allow(clippy::too_many_arguments)]
fn query_from_placed(
    tree: &BoxTree,
    mut current: &PlacedChild,
    chain: &[BoxId],
    mut chain_idx: usize,
    dom_slot: u32,
    target_id: BoxId,
    mut parent: NodeScope,
    mut parent_h: f32,
    mut clip: Option<Rect>,
    ctx: &GeomCtx<'_>,
) -> Option<FragmentBoxGeom> {
    loop {
        let node = tree.get(current.box_id)?;
        let node_style = tree.node_style(node, ctx.styles, &ctx.default_style);
        let pos = step_frame_position(
            current,
            parent.abs_x,
            parent.abs_y,
            parent_h,
            parent.my_slot,
            parent.offset_parent,
            clip,
            node.dom_slot,
            node_style,
            ctx,
        );
        let (border, padding) = resolve_box_edges(node_style, ctx.viewport, parent.pct_base_w);
        let my_slot = node
            .dom_slot
            .filter(|_| node.pseudo.is_none())
            .or(parent.my_slot);

        if current.box_id == target_id {
            return Some(FragmentBoxGeom {
                bounds: Rect {
                    x: pos.abs_x,
                    y: pos.abs_y,
                    width: current.fragment.width,
                    height: current.fragment.height,
                },
                border,
                padding,
                parent_slot: parent.my_slot,
                offset_parent_slot: parent.offset_parent,
                is_fixed: pos.is_fixed,
                is_sticky: pos.is_sticky,
            });
        }

        let scope = NodeScope {
            abs_x: pos.abs_x,
            abs_y: pos.abs_y,
            my_slot,
            offset_parent: pos.next_offset_parent,
            pct_base_w: child_pct_base_width(&current.fragment, border, padding),
            #[cfg(test)]
            layer: HitLayer::Normal,
            #[cfg(test)]
            z_index: 0,
        };
        let children = &current.fragment.children;
        let Some((next_idx, first_pos)) = find_next_placed_chain_idx(children, chain, chain_idx)
        else {
            return find_inline_geom_in_fragment(&current.fragment, dom_slot, scope, ctx);
        };
        let candidate = chain[next_idx];
        let has_more = children[first_pos + 1..]
            .iter()
            .any(|c| c.box_id == candidate);
        if !has_more {
            parent_h = current.fragment.height;
            current = &children[first_pos];
            chain_idx = next_idx;
            parent = scope;
            clip = pos.child_clip;
            continue;
        }
        return merge_matching_slices(
            tree,
            &children[first_pos..],
            candidate,
            chain,
            next_idx,
            dom_slot,
            target_id,
            scope,
            current.fragment.height,
            pos.child_clip,
            ctx,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn merge_matching_slices(
    tree: &BoxTree,
    children: &[PlacedChild],
    candidate: BoxId,
    chain: &[BoxId],
    next_idx: usize,
    dom_slot: u32,
    target_id: BoxId,
    scope: NodeScope,
    parent_h: f32,
    clip: Option<Rect>,
    ctx: &GeomCtx<'_>,
) -> Option<FragmentBoxGeom> {
    let mut merged: Option<FragmentBoxGeom> = None;
    for child in children {
        if child.box_id != candidate {
            continue;
        }
        if let Some(geom) = query_from_placed(
            tree, child, chain, next_idx, dom_slot, target_id, scope, parent_h, clip, ctx,
        ) {
            merged = Some(match merged {
                None => geom,
                Some(mut acc) => {
                    acc.bounds = acc.bounds.union(&geom.bounds);
                    acc
                }
            });
        }
    }
    merged
}

/// Query just the document-space border-box [`Rect`] for a single `dom_slot`
/// directly from `(&BoxTree, &PlacedChild)` without allocating a `LayoutTree`.
#[cfg(test)]
#[allow(dead_code)]
#[must_use]
pub fn query_fragment_rect(
    tree: &BoxTree,
    root: &PlacedChild,
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    dom_slot: u32,
) -> Option<Rect> {
    query_fragment_geometry(tree, root, dom, styles, viewport, dom_slot).map(|g| g.bounds)
}

#[cfg(test)]
pub use test_index::FragmentGeomIndex;

#[cfg(test)]
mod test_index {
    use super::*;

    /// Compact walk frame for building [`FragmentGeomIndex`].
    struct IndexWalkFrame<'a> {
        placed: &'a PlacedChild,
        parent_x: f32,
        parent_y: f32,
        parent_h: f32,
        parent_slot: Option<u32>,
        offset_parent: Option<u32>,
        clip: Option<Rect>,
        pct_base_w: f32,
        layer: HitLayer,
        z_index: i32,
        inert: bool,
        sensitive: bool,
    }

    /// Mutable accumulators updated while constructing [`FragmentGeomIndex`].
    #[cfg(test)]
    struct IndexBuilder {
        entries: Vec<Option<FragmentBoxGeom>>,
        sort_keys: Vec<Option<(HitLayer, i32, u32)>>,
        inline_fragments: HashMap<u32, Vec<Rect>>,
        paint_order: u32,
    }

    #[cfg(test)]
    impl IndexBuilder {
        fn new(slot_capacity: usize) -> Self {
            Self {
                entries: vec![None; slot_capacity],
                sort_keys: vec![None; slot_capacity],
                inline_fragments: HashMap::new(),
                paint_order: 0,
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
    #[cfg(test)]
    #[derive(Debug, Clone, Default)]
    pub struct FragmentGeomIndex {
        entries: Vec<Option<FragmentBoxGeom>>,
        #[allow(dead_code)]
        inline_fragments: HashMap<u32, Vec<Rect>>,
    }

    #[cfg(test)]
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
            };
            let mut builder = IndexBuilder::new(dom.slot_capacity());
            let mut stack = vec![IndexWalkFrame {
                placed: root,
                parent_x: 0.0,
                parent_y: 0.0,
                parent_h: viewport.height,
                parent_slot: None,
                offset_parent: None,
                clip: None,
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

    #[cfg(test)]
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
            frame.parent_x,
            frame.parent_y,
            frame.parent_h,
            frame.parent_slot,
            frame.offset_parent,
            frame.clip,
            node.dom_slot,
            node_style,
            ctx,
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
                    },
                    (node_layer, node_z, po),
                );
                my_slot = Some(slot_idx);
            }
        }

        let next_pct_w = child_pct_base_width(&placed.fragment, border, padding);
        let scope = NodeScope {
            abs_x: pos.abs_x,
            abs_y: pos.abs_y,
            my_slot,
            offset_parent: pos.next_offset_parent,
            pct_base_w: next_pct_w,
            layer: node_layer,
            z_index: node_z,
        };
        let inline_owned = index_inline_elements(&placed.fragment, scope, ctx, builder);
        index_inline_runs(&placed.fragment, &inline_owned, scope, ctx, builder);

        for child in placed.fragment.children.iter().rev() {
            stack.push(IndexWalkFrame {
                placed: child,
                parent_x: pos.abs_x,
                parent_y: pos.abs_y,
                parent_h: placed.fragment.height,
                parent_slot: my_slot,
                offset_parent: pos.next_offset_parent,
                clip: pos.child_clip,
                pct_base_w: next_pct_w,
                layer: node_layer,
                z_index: node_z,
                inert: node_inert,
                sensitive: node_sensitive,
            });
        }
    }

    #[cfg(test)]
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
                },
                (scope.layer, scope.z_index, po),
            );
        }
        seen
    }

    #[cfg(test)]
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
                    let (border, padding) =
                        resolve_box_edges(pstyle, ctx.viewport, scope.pct_base_w);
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
                },
                (scope.layer, scope.z_index, po),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::box_tree::{
        ConstraintSpace, build_box_tree, fragment_to_layout_tree, layout_box_tree,
    };

    fn find_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.slot_capacity() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("element #{id} not found");
    }

    fn assert_rect_eq(label: &str, actual: Rect, expected: Rect) {
        assert!(
            (actual.x - expected.x).abs() <= 1e-3
                && (actual.y - expected.y).abs() <= 1e-3
                && (actual.width - expected.width).abs() <= 1e-3
                && (actual.height - expected.height).abs() <= 1e-3,
            "{label}: mismatch actual={actual:?} expected={expected:?}"
        );
    }

    #[test]
    fn matches_fragment_to_layout_tree_across_nested_positioned_and_inline_boxes() {
        let html = r#"<!doctype html><body style="margin:0;padding:0;font-size:12px;line-height:16px">
            <div id="outer" style="position:relative;width:400px;padding:10px;border:2px solid #000">
                <div id="flex" style="display:flex;gap:8px;transform:translate(5px, 3px)">
                    <div id="flex-a" style="width:100px;height:40px;padding:4px;border:1px solid #000">A</div>
                    <div id="flex-b" style="position:relative;left:6px;top:4px;width:80px;height:30px">B</div>
                </div>
                <div id="abs" style="position:absolute;left:20px;top:15px;width:50px;height:25px">abs</div>
                <div id="fixed" style="position:fixed;left:12px;top:18px;width:60px;height:20px">fix</div>
                <div id="sticky" style="position:sticky;top:10px;width:120px;height:30px">stk</div>
                <div id="inline-host" style="width:200px">
                    hello <span id="inline-span" style="padding:2px 4px">world span</span> end
                </div>
            </div>
        </body>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 15.0,
            scroll_y: 80.0,
        };
        let box_tree = build_box_tree(&dom, &styles);
        let root_placed = layout_box_tree(&box_tree, &styles, ConstraintSpace::from_viewport(vp))
            .expect("root fragment");
        let layout_tree = fragment_to_layout_tree(&box_tree, &root_placed, &dom, &styles, vp);
        let geom_index = FragmentGeomIndex::build(&box_tree, &root_placed, &dom, &styles, vp);

        let ids = [
            "outer",
            "flex",
            "flex-a",
            "flex-b",
            "abs",
            "fixed",
            "sticky",
            "inline-host",
            "inline-span",
        ];
        for id in ids {
            let slot = find_by_id(&dom, id);
            let lb = layout_tree.get(slot).expect("layout box");
            let expected = lb.bounds;

            let idx_geom = geom_index.get(slot).expect("indexed geom");
            assert_rect_eq(&format!("index({id})"), idx_geom.bounds, expected);
            assert_eq!(
                idx_geom.offset_parent_slot, lb.offset_parent_slot,
                "index offset_parent({id})"
            );
            assert_eq!(idx_geom.is_fixed, lb.is_fixed, "index is_fixed({id})");
            assert_eq!(idx_geom.is_sticky, lb.is_sticky, "index is_sticky({id})");

            let direct = query_fragment_geometry(&box_tree, &root_placed, &dom, &styles, vp, slot)
                .unwrap_or_else(|| panic!("direct geom missing for #{id}"));
            assert_rect_eq(&format!("direct({id})"), direct.bounds, expected);
            assert_eq!(
                direct.offset_parent_slot, lb.offset_parent_slot,
                "direct offset_parent({id})"
            );
            assert_eq!(direct.is_fixed, lb.is_fixed, "direct is_fixed({id})");
            assert_eq!(direct.is_sticky, lb.is_sticky, "direct is_sticky({id})");

            assert_rect_eq(
                &format!("bcr({id})"),
                direct.bounding_client_rect(vp.scroll_x, vp.scroll_y),
                layout_tree
                    .bounding_client_rect(slot, vp.scroll_x, vp.scroll_y)
                    .expect("layout bcr"),
            );
        }

        let outer_slot = find_by_id(&dom, "outer");
        let outer_geom = geom_index.get(outer_slot).expect("outer geom");
        assert_eq!(outer_geom.border, [2.0; 4]);
        assert_eq!(outer_geom.padding, [10.0; 4]);
        let pad = outer_geom.padding_rect();
        let content = outer_geom.content_rect();
        assert_rect_eq(
            "outer padding",
            pad,
            Rect {
                x: outer_geom.bounds.x + 2.0,
                y: outer_geom.bounds.y + 2.0,
                width: outer_geom.bounds.width - 4.0,
                height: outer_geom.bounds.height - 4.0,
            },
        );
        assert_rect_eq(
            "outer content",
            content,
            Rect {
                x: outer_geom.bounds.x + 12.0,
                y: outer_geom.bounds.y + 12.0,
                width: outer_geom.bounds.width - 24.0,
                height: outer_geom.bounds.height - 24.0,
            },
        );
    }

    #[test]
    fn query_fragment_geometry_unions_inline_slices_in_multicol() {
        let html = r#"<!doctype html><body style="margin:0;padding:0">
            <div style="columns:3;column-fill:auto;column-gap:10px;width:320px;height:50px;font-size:8px;line-height:16px">
                p<br>ppp
                <span id="outer">
                    <span id="middle">
                        <span id="inner1">pppp pppp</span>
                        <span id="inner2">pppp pppp</span>
                    </span>
                    pppp pppp pppp pppp pppp pppp pppp pppp
                </span>
            </div>
        </body>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport::default();
        let box_tree = build_box_tree(&dom, &styles);
        let root_placed = layout_box_tree(&box_tree, &styles, ConstraintSpace::from_viewport(vp))
            .expect("root fragment");
        let layout_tree = fragment_to_layout_tree(&box_tree, &root_placed, &dom, &styles, vp);

        let outer_slot = find_by_id(&dom, "outer");
        let outer = query_fragment_geometry(&box_tree, &root_placed, &dom, &styles, vp, outer_slot)
            .unwrap_or_else(|| panic!("direct geom missing for #outer"));
        assert!(
            outer.bounds.width >= 200.0 && outer.bounds.height > 16.0,
            "expected #outer to union slices across columns, got {:?}",
            outer.bounds
        );
        for id in ["middle", "inner1", "inner2"] {
            let slot = find_by_id(&dom, id);
            let direct = query_fragment_geometry(&box_tree, &root_placed, &dom, &styles, vp, slot)
                .unwrap_or_else(|| panic!("direct geom missing for #{id}"));
            let expected = layout_tree
                .get(slot)
                .unwrap_or_else(|| panic!("layout box missing for #{id}"))
                .bounds;
            assert!(
                direct.bounds.width > 0.0 && direct.bounds.height > 0.0,
                "expected non-empty rect for #{id}, got {:?}",
                direct.bounds
            );
            assert!(
                expected.width > 0.0 && expected.height > 0.0,
                "expected non-empty layout box for #{id}, got {expected:?}"
            );
        }
    }
}
