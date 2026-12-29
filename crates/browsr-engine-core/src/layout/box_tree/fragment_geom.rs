//! Direct geometry queries over `BoxTree` + `PlacedChild` without materializing a `LayoutTree`.

use crate::css::{ComputedStyle, Position, StyleMap};
use crate::dom::SlabDom;
use crate::layout::geometry::ClientMetrics;
#[cfg(test)]
use crate::layout::tree::HitLayer;
use crate::layout::tree::{Rect, Viewport};

use super::fc::{Fragment, PlacedChild};
use super::fc_emit::{child_pct_base_width, resolve_box_edges, resolve_frame_position};
use super::scroll_area::{ScrollWalk, page_overflow};
use super::tree::{BoxId, BoxTree, LayoutBoxNode};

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
    /// Whether this box or one around it is fixed or sticky, so the scroll of the page moves it.
    pub moves_with_page: bool,
    /// How far the elements up to the offset parent scrolled this box.
    pub scrolled: (f32, f32),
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
    tree: &'a BoxTree,
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    default_style: ComputedStyle,
    viewport: Viewport,
    /// A sticky box needs the scroll limits of the elements around it.
    needs_limits: bool,
}

/// Where the children of a box stand.
#[derive(Debug, Clone, Copy)]
struct Place {
    /// Position and size of the box, with all that it scrolls.
    parent: Rect,
    /// Visible part of the area that scrolls the children.
    port: Rect,
    /// How far all elements around the children scrolled them.
    scrolled: (f32, f32),
    /// The part of `scrolled` that also moves the offset parent.
    scrolled_with_parent: (f32, f32),
    moves_with_page: bool,
}

impl Place {
    fn of_page(viewport: Viewport) -> Self {
        let window = |x, y| Rect {
            x,
            y,
            width: viewport.width,
            height: viewport.height,
        };
        Self {
            parent: window(0.0, 0.0),
            port: window(viewport.scroll_x, viewport.scroll_y),
            scrolled: (0.0, 0.0),
            scrolled_with_parent: (0.0, 0.0),
            moves_with_page: false,
        }
    }

    fn scrolled_within(&self) -> (f32, f32) {
        (
            self.scrolled.0 - self.scrolled_with_parent.0,
            self.scrolled.1 - self.scrolled_with_parent.1,
        )
    }
}

/// Coordinate and stacking scope established by a frame for its children and inline lists.
#[derive(Debug, Clone, Copy)]
struct NodeScope {
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    offset_parent: Option<u32>,
    pct_base_w: f32,
    moves_with_page: bool,
    scrolled: (f32, f32),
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
    next_offset_parent: Option<u32>,
    is_fixed: bool,
    is_sticky: bool,
    /// Scroll between the box and its offset parent.
    scrolled: (f32, f32),
    /// Place of the children and of the text.
    inner: Place,
}

#[allow(clippy::too_many_arguments)]
fn step_frame_position(
    placed: &PlacedChild,
    place: Place,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    node: &LayoutBoxNode,
    node_style: &ComputedStyle,
    ctx: &GeomCtx<'_>,
    scrolling: &mut ScrollWalk,
) -> FramePos {
    let frag = &placed.fragment;
    let (abs_x, abs_y, _, _, next_offset_parent) = resolve_frame_position(
        placed.x,
        placed.y,
        place.parent,
        parent_slot,
        offset_parent,
        None,
        ctx.dom,
        node.dom_slot,
        node_style,
        frag,
        ctx.styles,
        ctx.viewport,
        place.port,
        scrolling,
    );
    let is_fixed = node_style.position == Position::Fixed;
    let is_sticky = node_style.position == Position::Sticky;
    let area = scrolling.measure_for(
        ctx.tree,
        placed,
        node,
        node_style,
        ctx.styles,
        ctx.dom,
        ctx.needs_limits,
    );
    let moved = area.map_or((0.0, 0.0), |(_, area)| area.offset);
    let (parent, port) =
        scrolling.enter(area, (abs_x, abs_y), (frag.width, frag.height), place.port);
    // The elements around a fixed box do not scroll it.
    let (outer, with_parent) = if is_fixed {
        ((0.0, 0.0), (0.0, 0.0))
    } else {
        (place.scrolled, place.scrolled_with_parent)
    };
    let is_offset_parent = node.dom_slot.is_some() && next_offset_parent == node.dom_slot;
    FramePos {
        abs_x,
        abs_y,
        next_offset_parent,
        is_fixed,
        is_sticky,
        scrolled: (outer.0 - with_parent.0, outer.1 - with_parent.1),
        inner: Place {
            parent,
            port,
            scrolled: (outer.0 + moved.0, outer.1 + moved.1),
            scrolled_with_parent: if is_offset_parent { outer } else { with_parent },
            moves_with_page: place.moves_with_page || is_fixed || is_sticky,
        },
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
            moves_with_page: scope.moves_with_page,
            scrolled: scope.scrolled,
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
                moves_with_page: scope.moves_with_page,
                scrolled: scope.scrolled,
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
                moves_with_page: scope.moves_with_page,
                scrolled: scope.scrolled,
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
    let default_style = ComputedStyle::default();
    let ctx = GeomCtx {
        tree,
        dom,
        styles,
        default_style: ComputedStyle::default(),
        viewport,
        needs_limits: chain.iter().any(|&id| {
            tree.get(id).is_some_and(|node| {
                tree.node_style(node, styles, &default_style).position == Position::Sticky
            })
        }),
    };
    let initial = NodeScope {
        abs_x: 0.0,
        abs_y: 0.0,
        my_slot: None,
        offset_parent: None,
        pct_base_w: viewport.width,
        moves_with_page: false,
        scrolled: (0.0, 0.0),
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
        Place::of_page(viewport),
        &ctx,
        &mut ScrollWalk::new(page_overflow(dom, styles)),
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
    mut place: Place,
    ctx: &GeomCtx<'_>,
    scrolling: &mut ScrollWalk,
) -> Option<FragmentBoxGeom> {
    loop {
        let node = tree.get(current.box_id)?;
        let node_style = tree.node_style(node, ctx.styles, &ctx.default_style);
        let pos = step_frame_position(
            current,
            place,
            parent.my_slot,
            parent.offset_parent,
            node,
            node_style,
            ctx,
            scrolling,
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
                moves_with_page: pos.inner.moves_with_page,
                scrolled: pos.scrolled,
            });
        }

        let scope = NodeScope {
            abs_x: pos.inner.parent.x,
            abs_y: pos.inner.parent.y,
            my_slot,
            offset_parent: pos.next_offset_parent,
            pct_base_w: child_pct_base_width(&current.fragment, border, padding),
            moves_with_page: pos.inner.moves_with_page,
            scrolled: pos.inner.scrolled_within(),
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
            current = &children[first_pos];
            chain_idx = next_idx;
            parent = scope;
            place = pos.inner;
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
            pos.inner,
            ctx,
            scrolling,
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
    place: Place,
    ctx: &GeomCtx<'_>,
    scrolling: &mut ScrollWalk,
) -> Option<FragmentBoxGeom> {
    let mut merged: Option<FragmentBoxGeom> = None;
    for child in children {
        if child.box_id != candidate {
            continue;
        }
        if let Some(geom) = query_from_placed(
            tree, child, chain, next_idx, dom_slot, target_id, scope, place, ctx, scrolling,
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
mod index;

#[cfg(test)]
mod tests {
    use super::index::FragmentGeomIndex;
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
    /// Compare the query of single boxes with the full layout after scrolls.
    #[test]
    fn matches_the_layout_inside_scrolled_elements() {
        let html = r#"<!doctype html><body style="margin:0;font-size:12px;line-height:16px">
            <div id="outer" style="position:relative;overflow:auto;width:300px;height:100px;border:3px solid">
              <div id="head" style="position:sticky;top:0;height:20px">head</div>
              <div id="inner" style="overflow:auto;width:200px;height:60px;margin-top:10px">
                <div id="deep" style="height:300px;width:500px">text <b id="bold">bold</b></div>
                <div id="low" style="position:sticky;bottom:0;height:10px">low</div>
              </div>
              <div id="abs" style="position:absolute;left:5px;top:200px;width:20px;height:20px"></div>
              <div id="fixed" style="position:fixed;left:7px;top:9px;width:20px;height:20px">f</div>
              <div style="height:400px"></div>
            </div>
            <div id="clip" style="overflow-x:auto;overflow-y:clip;width:80px;height:900px">
              <div id="side" style="position:sticky;top:4px;left:2px;width:400px;height:20px">s</div>
            </div>
        </body>"#;
        let mut dom = parse_html_chunked(html);
        for (id, to) in [
            ("outer", (0.0, 70.0)),
            ("inner", (30.0, 45.0)),
            ("clip", (25.0, 0.0)),
        ] {
            let slot = find_by_id(&dom, id);
            dom.set_element_scroll(slot, to);
        }
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 0.0,
            scroll_y: 150.0,
        };
        let boxes = build_box_tree(&dom, &styles);
        let root = layout_box_tree(&boxes, &styles, ConstraintSpace::from_viewport(vp))
            .expect("root fragment");
        let layout = fragment_to_layout_tree(&boxes, &root, &dom, &styles, vp);
        let index = FragmentGeomIndex::build(&boxes, &root, &dom, &styles, vp);
        for id in [
            "outer", "head", "inner", "deep", "bold", "low", "abs", "fixed", "clip", "side",
        ] {
            let slot = find_by_id(&dom, id);
            let expected = layout.get(slot).expect("layout box").bounds;
            let geom = query_fragment_geometry(&boxes, &root, &dom, &styles, vp, slot)
                .expect("queried box");
            assert_rect_eq(id, geom.bounds, expected);
            assert_rect_eq(id, index.get(slot).expect("indexed box").bounds, expected);
            let offsets = layout.offset_metrics(slot).expect("offsets");
            let origin = geom.offset_parent_slot.map_or((0.0, 0.0), |parent| {
                let parent = query_fragment_geometry(&boxes, &root, &dom, &styles, vp, parent)
                    .expect("offset parent");
                (
                    parent.bounds.x + parent.border[3],
                    parent.bounds.y + parent.border[0],
                )
            });
            let top = (geom.bounds.y - origin.1 + geom.scrolled.1).round();
            let left = (geom.bounds.x - origin.0 + geom.scrolled.0).round();
            assert_eq!(
                (left, top),
                (offsets.offset_left, offsets.offset_top),
                "offsets of {id}"
            );
            let moves = ["head", "low", "fixed", "side"].contains(&id);
            assert_eq!(geom.moves_with_page, moves, "{id}");
        }
        // The scroll reached the boxes, and an axis with `clip` leaves the page in charge.
        let top = |id| layout.get(find_by_id(&dom, id)).expect("box").bounds.y;
        assert_eq!(top("head"), 3.0);
        assert_eq!(top("side"), 154.0);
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
