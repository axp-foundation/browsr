//! Local in-place [`BoxTree`] subtree splicing for incremental DOM and style mutations.

use std::collections::{HashMap, HashSet};

use crate::css::{ComputedStyle, Float, PseudoElementKind, PseudoStyleMap, StyleMap};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::images::DecodedImageCache;

use super::attr_boxes::has_other_editor_hint;
use super::build::{
    is_display_contents, is_list_item_node, is_not_rendered, is_whitespace_text,
    make_element_box_node,
};
use super::cache::CachedBoxTree;
use super::splice_apply::{apply_container_splice, mark_box_dirty_to_root};
use super::tree::{
    ABSENT_BOX, BoxId, BoxKind, BoxTree, FormattingContext, HtmlLayoutHint, LayoutBoxNode,
    PseudoKind,
};

const MAX_DIRTY_ROOTS: usize = 64;
const MIN_COMPACT_THRESHOLD: usize = 256;

impl CachedBoxTree {
    /// Attempt to update only the locally dirty subtrees in place without rebuilding the full
    /// [`BoxTree`] or cloning untouched sibling [`Fragment`]s.
    ///
    /// Returns `true` when every mutation was safely spliced and dirtied (stopping at relayout
    /// boundaries). Returns `false` without mutating `self` when a full rebuild fallback is
    /// required.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_update_local_subtrees(
        &mut self,
        dom: &SlabDom,
        styles: &StyleMap,
        pseudo_styles: Option<&PseudoStyleMap>,
        images: Option<&DecodedImageCache>,
        base_url: Option<&str>,
        self_roots: &[u32],
        child_list_roots: &[u32],
    ) -> bool {
        if self_roots.is_empty() && child_list_roots.is_empty() {
            return true;
        }
        if self_roots.len().saturating_add(child_list_roots.len()) > MAX_DIRTY_ROOTS {
            return false;
        }
        if self.tree.root().is_none() {
            return false;
        }
        let compact_limit = dom
            .slot_capacity()
            .saturating_mul(4)
            .max(MIN_COMPACT_THRESHOLD);
        if self.tree.len() > compact_limit {
            return false;
        }

        if !pseudo_styles_match_tree(&self.tree, pseudo_styles) {
            return false;
        }

        // Phase 1: read-only planning & validation. Returning `false` leaves `self` untouched.
        let Some(plan) = plan_local_update(
            &self.tree,
            dom,
            styles,
            pseudo_styles,
            self_roots,
            child_list_roots,
        ) else {
            return false;
        };

        // Phase 2: apply the validated plan directly into `self.tree` and `self.cache`.
        let needed_slots = dom.slot_capacity();
        if self.tree.by_dom_slot.len() < needed_slots {
            self.tree.by_dom_slot.resize(needed_slots, ABSENT_BOX);
        }

        for (box_id, new_text) in plan.text_updates {
            if let Some(node) = self.tree.get_mut(box_id) {
                node.text = Some(new_text);
            }
            mark_box_dirty_to_root(&self.tree, &mut self.cache, box_id);
        }

        for box_id in plan.in_place_dirty {
            mark_box_dirty_to_root(&self.tree, &mut self.cache, box_id);
        }

        for container in &plan.containers {
            for &old_id in &container.removed_boxes {
                super::splice_apply::clear_subtree_slots(&mut self.tree, old_id);
            }
        }

        for container in plan.containers {
            apply_container_splice(
                self,
                container,
                dom,
                styles,
                pseudo_styles,
                images,
                base_url,
            );
        }

        self.cache.ensure_capacity(self.tree.len());
        true
    }
}

struct UpdatePlan {
    text_updates: Vec<(BoxId, String)>,
    in_place_dirty: Vec<BoxId>,
    containers: Vec<ContainerPlan>,
}

pub(super) struct ContainerPlan {
    pub(super) parent_box_id: BoxId,
    pub(super) parent_kind: BoxKind,
    pub(super) is_flex_or_grid: bool,
    pub(super) dom_children: Vec<u32>,
    pub(super) existing_by_slot: HashMap<u32, ExistingChild>,
    pub(super) removed_boxes: Vec<BoxId>,
    pub(super) dirty_slots: HashSet<u32>,
    pub(super) new_fc: Option<FormattingContext>,
}

#[derive(Clone, Copy)]
pub(super) struct ExistingChild {
    pub(super) box_id: BoxId,
    is_anon_text_wrapper: bool,
    kind: BoxKind,
    float: Float,
    out_of_flow: bool,
    is_ws_text: bool,
}

#[derive(Clone, Copy)]
enum PredictedChild {
    Skip,
    Box {
        kind: BoxKind,
        float: Float,
        out_of_flow: bool,
        is_ws_text: bool,
    },
}

fn plan_local_update(
    tree: &BoxTree,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    self_roots: &[u32],
    child_list_roots: &[u32],
) -> Option<UpdatePlan> {
    let mut text_updates = Vec::new();
    let mut in_place_dirty = Vec::new();
    let mut dirty_children = HashSet::new();
    let mut container_slots = HashSet::new();

    for &slot_idx in child_list_roots {
        if !dom.is_connected(slot_idx) {
            continue;
        }
        container_slots.insert(slot_idx);
    }

    for &slot_idx in self_roots {
        let Some(dom_node) = dom.get(slot_idx) else {
            continue;
        };
        if !dom.is_connected(slot_idx) {
            continue;
        }
        if !classify_self_root(
            tree,
            dom,
            slot_idx,
            dom_node,
            styles,
            &mut text_updates,
            &mut in_place_dirty,
            &mut dirty_children,
            &mut container_slots,
        ) {
            return None;
        }
    }

    // Drop updates subsumed by a strict ancestor scheduled for full child rebuild.
    let dirty_children_snapshot = dirty_children.clone();
    dirty_children.retain(|&s| !has_ancestor_in(dom, s, &dirty_children_snapshot));
    container_slots
        .retain(|&s| !dirty_children.contains(&s) && !has_ancestor_in(dom, s, &dirty_children));
    text_updates.retain(|&(bid, _)| {
        let Some(s) = tree.get(bid).and_then(|n| n.dom_slot) else {
            return false;
        };
        !dirty_children.contains(&s) && !has_ancestor_in(dom, s, &dirty_children)
    });
    in_place_dirty.retain(|&bid| {
        let Some(s) = tree.get(bid).and_then(|n| n.dom_slot) else {
            return false;
        };
        !dirty_children.contains(&s) && !has_ancestor_in(dom, s, &dirty_children)
    });

    let mut containers = Vec::with_capacity(container_slots.len());
    for parent_slot in container_slots {
        let plan = build_container_plan(
            tree,
            dom,
            styles,
            pseudo_styles,
            parent_slot,
            &dirty_children,
        )?;
        containers.push(plan);
    }

    Some(UpdatePlan {
        text_updates,
        in_place_dirty,
        containers,
    })
}

#[allow(clippy::too_many_arguments)]
fn classify_self_root(
    tree: &BoxTree,
    dom: &SlabDom,
    slot_idx: u32,
    dom_node: &NodeSlot,
    styles: &StyleMap,
    text_updates: &mut Vec<(BoxId, String)>,
    in_place_dirty: &mut Vec<BoxId>,
    dirty_children: &mut HashSet<u32>,
    container_slots: &mut HashSet<u32>,
) -> bool {
    if has_shadow_or_slot_boundary(dom_node) {
        return false;
    }
    let style = styles.get(&slot_idx);
    if let NodeKind::Text(new_text) = &dom_node.kind {
        return classify_text_root(
            tree,
            dom,
            slot_idx,
            dom_node,
            new_text,
            text_updates,
            dirty_children,
            container_slots,
        );
    }
    if is_display_contents(style) {
        return false;
    }

    let existing_id = tree.box_for_slot(slot_idx);
    let now_skipped = is_not_rendered(dom_node, style);
    match (existing_id, now_skipped) {
        (None, true) => true,
        (None, false) => {
            promote_to_parent(dom, slot_idx, dom_node, dirty_children, container_slots)
        }
        (Some(_), true) => {
            promote_to_parent(dom, slot_idx, dom_node, dirty_children, container_slots)
        }
        (Some(box_id), false) => {
            let Some(existing) = tree.get(box_id) else {
                return false;
            };
            let parent_matches = existing
                .parent
                .and_then(|pid| tree.get(pid))
                .and_then(|p| p.dom_slot)
                == Some(dom_node.parent);
            if parent_matches && element_box_unchanged(tree, box_id, existing, dom_node, style) {
                in_place_dirty.push(box_id);
                true
            } else {
                promote_to_parent(dom, slot_idx, dom_node, dirty_children, container_slots)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_text_root(
    tree: &BoxTree,
    dom: &SlabDom,
    slot_idx: u32,
    dom_node: &NodeSlot,
    new_text: &str,
    text_updates: &mut Vec<(BoxId, String)>,
    dirty_children: &mut HashSet<u32>,
    container_slots: &mut HashSet<u32>,
) -> bool {
    let existing_id = tree.box_for_slot(slot_idx);
    match (existing_id, new_text.is_empty()) {
        (None, true) => true,
        (None, false) | (Some(_), true) => {
            promote_to_parent(dom, slot_idx, dom_node, dirty_children, container_slots)
        }
        (Some(box_id), false) => {
            let Some(bnode) = tree.get(box_id) else {
                return false;
            };
            if bnode.kind != BoxKind::Text
                || bnode.pseudo.is_some()
                || bnode.slot_generation != dom_node.generation
            {
                return promote_to_parent(dom, slot_idx, dom_node, dirty_children, container_slots);
            }
            let was_ws = is_whitespace_text(bnode);
            let is_ws = new_text.chars().all(char::is_whitespace);
            if was_ws != is_ws {
                let parent_node = bnode.parent.and_then(|pid| tree.get(pid));
                if parent_node.is_some_and(|p| is_flex_or_grid_kind(p.kind)) {
                    return promote_to_parent(
                        dom,
                        slot_idx,
                        dom_node,
                        dirty_children,
                        container_slots,
                    );
                }
                if parent_node.is_some_and(|p| p.kind == BoxKind::AnonymousBlock) {
                    return false;
                }
            }
            text_updates.push((box_id, new_text.to_owned()));
            true
        }
    }
}

fn promote_to_parent(
    dom: &SlabDom,
    slot_idx: u32,
    dom_node: &NodeSlot,
    dirty_children: &mut HashSet<u32>,
    container_slots: &mut HashSet<u32>,
) -> bool {
    let parent_slot = dom_node.parent;
    if parent_slot == NO_NODE || slot_idx == dom.document_slot() {
        return false;
    }
    if !dom
        .get(parent_slot)
        .is_some_and(|p| !has_shadow_or_slot_boundary(p))
    {
        return false;
    }
    dirty_children.insert(slot_idx);
    container_slots.insert(parent_slot);
    true
}

fn element_box_unchanged(
    tree: &BoxTree,
    box_id: BoxId,
    existing: &LayoutBoxNode,
    dom_node: &NodeSlot,
    style: Option<&ComputedStyle>,
) -> bool {
    if existing.slot_generation != dom_node.generation || existing.pseudo.is_some() {
        return false;
    }
    if existing.formatting_context == FormattingContext::Replaced
        || existing.kind == BoxKind::Replaced
    {
        return false;
    }
    if is_list_item_node(dom_node, style)
        || has_marker_child(tree, box_id)
        || has_other_editor_hint(tree, box_id, dom_node)
    {
        return false;
    }
    if matches!(
        tree.html_hint(box_id),
        Some(HtmlLayoutHint::ClosedDetails | HtmlLayoutHint::Summary)
    ) || dom_node
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("details"))
    {
        return false;
    }
    let Some(expected) = make_element_box_node(dom_node, style) else {
        return false;
    };
    let fc_ok = existing.formatting_context == expected.formatting_context
        || (matches!(expected.kind, BoxKind::Block | BoxKind::InlineBlock)
            && expected.formatting_context == FormattingContext::Block
            && existing.formatting_context == FormattingContext::Inline);
    existing.kind == expected.kind
        && fc_ok
        && existing.is_bfc == expected.is_bfc
        && existing.out_of_flow == expected.out_of_flow
        && existing.float == expected.float
}

struct ChildScan {
    dirty_slots: HashSet<u32>,
    has_block: bool,
    has_inline: bool,
    has_non_ws_inline: bool,
    has_float_block: bool,
    wrap_items: Vec<(BoxKind, Float, bool, bool, bool)>,
}

fn has_marker_child(tree: &BoxTree, box_id: BoxId) -> bool {
    tree.children(box_id).iter().any(|&c| {
        let Some(cn) = tree.get(c) else {
            return false;
        };
        cn.pseudo == Some(super::tree::PseudoKind::Marker)
            || (cn.kind == BoxKind::AnonymousBlock
                && tree.children(c).iter().any(|&gc| {
                    tree.get(gc)
                        .is_some_and(|gn| gn.pseudo == Some(super::tree::PseudoKind::Marker))
                }))
    })
}

fn scan_dom_children(
    dom: &SlabDom,
    dom_children: &[u32],
    existing_by_slot: &HashMap<u32, ExistingChild>,
    dirty_children: &HashSet<u32>,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    is_flex_or_grid: bool,
) -> Option<ChildScan> {
    let mut scan = ChildScan {
        dirty_slots: HashSet::new(),
        has_block: false,
        has_inline: false,
        has_non_ws_inline: false,
        has_float_block: false,
        wrap_items: Vec::with_capacity(dom_children.len()),
    };
    for &c_slot in dom_children {
        let is_dirty = dirty_children.contains(&c_slot) || !existing_by_slot.contains_key(&c_slot);
        let (kind, float, out_of_flow, is_ws_text, newly_built, is_anon_wrapper) = if is_dirty {
            let pred = predict_child(dom, c_slot, styles, pseudo_styles, is_flex_or_grid)?;
            if !matches!(pred, PredictedChild::Skip) || existing_by_slot.contains_key(&c_slot) {
                scan.dirty_slots.insert(c_slot);
            }
            match pred {
                PredictedChild::Skip => continue,
                PredictedChild::Box {
                    kind,
                    float,
                    out_of_flow,
                    is_ws_text,
                } => (kind, float, out_of_flow, is_ws_text, true, false),
            }
        } else {
            let ex = existing_by_slot.get(&c_slot)?;
            (
                ex.kind,
                ex.float,
                ex.out_of_flow,
                ex.is_ws_text,
                false,
                ex.is_anon_text_wrapper,
            )
        };
        if !out_of_flow {
            if kind.is_block_level() && !is_anon_wrapper {
                if float == Float::None {
                    scan.has_block = true;
                } else {
                    scan.has_float_block = true;
                }
            } else if kind.is_inline_level() || is_anon_wrapper {
                scan.has_inline = true;
                if !is_ws_text {
                    scan.has_non_ws_inline = true;
                }
            }
        }
        scan.wrap_items
            .push((kind, float, out_of_flow, newly_built, is_anon_wrapper));
    }
    Some(scan)
}

fn build_container_plan(
    tree: &BoxTree,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    parent_slot: u32,
    dirty_children: &HashSet<u32>,
) -> Option<ContainerPlan> {
    let parent_dom = dom.get(parent_slot)?;
    if has_shadow_or_slot_boundary(parent_dom) {
        return None;
    }
    if has_any_pseudo_entry(tree, parent_slot, pseudo_styles) {
        return None;
    }
    let parent_box_id = tree.box_for_slot(parent_slot)?;
    let parent_node = tree.get(parent_box_id)?;
    if !is_safe_container(parent_node) {
        return None;
    }
    if tree.html_hint(parent_box_id) == Some(HtmlLayoutHint::ClosedDetails)
        || has_other_editor_hint(tree, parent_box_id, parent_dom)
    {
        return None;
    }

    let is_flex_or_grid = is_flex_or_grid_kind(parent_node.kind);
    let existing_by_slot = collect_existing_children(tree, parent_box_id)?;
    let dom_children = parent_dom.children.clone();
    let dom_child_set: HashSet<u32> = dom_children.iter().copied().collect();
    let removed_boxes: Vec<BoxId> = existing_by_slot
        .iter()
        .filter(|(slot, _)| !dom_child_set.contains(slot) || dirty_children.contains(slot))
        .map(|(_, ex)| ex.box_id)
        .collect();

    let scan = scan_dom_children(
        dom,
        &dom_children,
        &existing_by_slot,
        dirty_children,
        styles,
        pseudo_styles,
        is_flex_or_grid,
    )?;
    if !is_flex_or_grid
        && !validate_block_wrapping(scan.has_block, scan.has_inline, &scan.wrap_items)
    {
        return None;
    }

    let new_fc = if matches!(parent_node.kind, BoxKind::Block | BoxKind::InlineBlock) {
        let want_inline =
            !scan.has_block && scan.has_inline && (scan.has_non_ws_inline || !scan.has_float_block);
        let target = if want_inline {
            FormattingContext::Inline
        } else {
            FormattingContext::Block
        };
        (parent_node.formatting_context != target).then_some(target)
    } else {
        None
    };

    Some(ContainerPlan {
        parent_box_id,
        parent_kind: parent_node.kind,
        is_flex_or_grid,
        dom_children,
        existing_by_slot,
        removed_boxes,
        dirty_slots: scan.dirty_slots,
        new_fc,
    })
}

fn collect_existing_children(
    tree: &BoxTree,
    parent_box_id: BoxId,
) -> Option<HashMap<u32, ExistingChild>> {
    let children = tree.children(parent_box_id);
    let mut map = HashMap::with_capacity(children.len());
    for &cid in children {
        let node = tree.get(cid)?;
        if node.pseudo.is_some() || node.kind.is_table_part() {
            return None;
        }
        if node.kind == BoxKind::AnonymousBlock {
            let anon_kids = tree.children(cid);
            if anon_kids.len() != 1 {
                return None;
            }
            let kid = tree.get(anon_kids[0])?;
            let kid_slot = kid.dom_slot?;
            if kid.pseudo.is_some() || kid.kind != BoxKind::Text {
                return None;
            }
            if map.contains_key(&kid_slot) {
                return None;
            }
            map.insert(
                kid_slot,
                ExistingChild {
                    box_id: cid,
                    is_anon_text_wrapper: true,
                    kind: BoxKind::AnonymousBlock,
                    float: Float::None,
                    out_of_flow: false,
                    is_ws_text: is_whitespace_text(kid),
                },
            );
            continue;
        }
        let slot = node.dom_slot?;
        if map.contains_key(&slot) {
            return None;
        }
        map.insert(
            slot,
            ExistingChild {
                box_id: cid,
                is_anon_text_wrapper: false,
                kind: node.kind,
                float: node.float,
                out_of_flow: node.out_of_flow.is_some(),
                is_ws_text: is_whitespace_text(node),
            },
        );
    }
    Some(map)
}

fn predict_child(
    dom: &SlabDom,
    c_slot: u32,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    is_flex_or_grid: bool,
) -> Option<PredictedChild> {
    let slot = dom.get(c_slot)?;
    if has_shadow_or_slot_boundary(slot) {
        return None;
    }
    let style = styles.get(&c_slot);
    if is_not_rendered(slot, style) {
        return Some(PredictedChild::Skip);
    }
    if let NodeKind::Text(text) = &slot.kind {
        if text.is_empty() {
            return Some(PredictedChild::Skip);
        }
        let is_ws = text.chars().all(char::is_whitespace);
        if is_flex_or_grid && is_ws {
            return Some(PredictedChild::Skip);
        }
        return Some(PredictedChild::Box {
            kind: BoxKind::Text,
            float: Float::None,
            out_of_flow: false,
            is_ws_text: is_ws,
        });
    }
    if is_display_contents(style) {
        return None;
    }
    if let Some(tag) = slot.tag()
        && (tag.eq_ignore_ascii_case("col") || tag.eq_ignore_ascii_case("colgroup"))
    {
        return None;
    }
    if pseudo_styles.is_some_and(|ps| {
        ps.contains_key(&(c_slot, PseudoElementKind::Before))
            || ps.contains_key(&(c_slot, PseudoElementKind::After))
            || ps.contains_key(&(c_slot, PseudoElementKind::Marker))
    }) {
        return None;
    }
    let node = make_element_box_node(slot, style)?;
    if node.kind.is_table_part() {
        return None;
    }
    Some(PredictedChild::Box {
        kind: node.kind,
        float: node.float,
        out_of_flow: node.out_of_flow.is_some(),
        is_ws_text: false,
    })
}

fn validate_block_wrapping(
    has_block: bool,
    has_inline: bool,
    items: &[(BoxKind, Float, bool, bool, bool)],
) -> bool {
    let mixed = has_block && has_inline;
    let mut prev_inline_in_run = false;
    for &(kind, float, out_of_flow, newly_built, is_anon_wrapper) in items {
        let is_block_or_oof =
            !is_anon_wrapper && ((kind.is_block_level() && float == Float::None) || out_of_flow);
        if mixed {
            if !newly_built && !is_block_or_oof && !is_anon_wrapper {
                return false;
            }
            if !is_block_or_oof {
                if prev_inline_in_run {
                    return false;
                }
                prev_inline_in_run = true;
            } else {
                prev_inline_in_run = false;
            }
        } else if is_anon_wrapper {
            return false;
        }
    }
    true
}

fn is_safe_container(node: &LayoutBoxNode) -> bool {
    matches!(
        node.kind,
        BoxKind::Block
            | BoxKind::Flex
            | BoxKind::Grid
            | BoxKind::InlineBlock
            | BoxKind::InlineFlex
            | BoxKind::InlineGrid
    ) && node.formatting_context != FormattingContext::Columns
        && node.formatting_context != FormattingContext::Replaced
        && node.pseudo.is_none()
}

const fn is_flex_or_grid_kind(kind: BoxKind) -> bool {
    matches!(
        kind,
        BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid
    )
}

fn has_shadow_or_slot_boundary(slot: &NodeSlot) -> bool {
    slot.shadow_root.is_some() || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("slot"))
}

fn has_ancestor_in(dom: &SlabDom, slot: u32, set: &HashSet<u32>) -> bool {
    let mut cur = dom.get(slot).map(|n| n.parent);
    while let Some(parent) = cur {
        if parent == NO_NODE {
            return false;
        }
        if set.contains(&parent) {
            return true;
        }
        let next = dom.get(parent).map(|n| n.parent);
        if next == Some(parent) {
            return false;
        }
        cur = next;
    }
    false
}

fn has_any_pseudo_entry(tree: &BoxTree, slot: u32, pseudo_styles: Option<&PseudoStyleMap>) -> bool {
    const KINDS: [(PseudoElementKind, PseudoKind); 3] = [
        (PseudoElementKind::Before, PseudoKind::Before),
        (PseudoElementKind::After, PseudoKind::After),
        (PseudoElementKind::Marker, PseudoKind::Marker),
    ];
    for (pek, pk) in KINDS {
        if tree.pseudo_styles.contains_key(&(slot, pk)) {
            return true;
        }
        if pseudo_styles.is_some_and(|m| m.contains_key(&(slot, pek))) {
            return true;
        }
    }
    false
}

fn pseudo_styles_match_tree(tree: &BoxTree, pseudo_styles: Option<&PseudoStyleMap>) -> bool {
    let Some(ps_map) = pseudo_styles else {
        return tree.pseudo_styles.is_empty();
    };
    let mut expected_count = 0usize;
    for (&(slot, kind), style) in ps_map {
        let pk = match kind {
            PseudoElementKind::Before => PseudoKind::Before,
            PseudoElementKind::After => PseudoKind::After,
            PseudoElementKind::Marker => PseudoKind::Marker,
            _ => continue,
        };
        expected_count += 1;
        if tree.pseudo_styles.get(&(slot, pk)) != Some(style) {
            return false;
        }
    }
    expected_count == tree.pseudo_styles.len()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::css::compute_styles;
    use crate::dom::{NodeKind, SlabDom, parse_html_chunked};
    use crate::layout::{CachedBoxTree, ConstraintSpace, Viewport, fragment_to_layout_tree};

    fn default_vp() -> Viewport {
        Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.slot_capacity() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .unwrap_or_else(|| panic!("missing element #{id}"))
    }

    fn assert_layout_matches_fresh(
        dom: &SlabDom,
        spliced: &CachedBoxTree,
        spliced_root: &crate::layout::PlacedChild,
    ) {
        let styles = compute_styles(dom);
        let vp = default_vp();
        let space = ConstraintSpace::from_viewport(vp);
        let mut fresh = CachedBoxTree::build(dom, &styles);
        let fresh_root = fresh.layout(&styles, space).expect("fresh layout");
        let spliced_tree = fragment_to_layout_tree(&spliced.tree, spliced_root, dom, &styles, vp);
        let fresh_tree = fragment_to_layout_tree(&fresh.tree, &fresh_root, dom, &styles, vp);

        for slot in dom.iter_slots() {
            if slot.tag().is_none() || !dom.is_connected(slot.slot_index) {
                continue;
            }
            let a = spliced_tree.get(slot.slot_index).map(|b| b.bounds);
            let b = fresh_tree.get(slot.slot_index).map(|b| b.bounds);
            match (a, b) {
                (None, None) => {}
                (Some(ra), Some(rb)) => {
                    assert!(
                        (ra.x - rb.x).abs() <= 0.5
                            && (ra.y - rb.y).abs() <= 0.5
                            && (ra.width - rb.width).abs() <= 0.5
                            && (ra.height - rb.height).abs() <= 0.5,
                        "slot {} tag {:?} mismatch: spliced={ra:?} fresh={rb:?}",
                        slot.slot_index,
                        slot.tag(),
                    );
                }
                _ => panic!(
                    "slot {} tag {:?} presence mismatch: spliced={a:?} fresh={b:?}",
                    slot.slot_index,
                    slot.tag(),
                ),
            }
        }
    }

    #[test]
    fn append_child_preserves_existing_sibling_boxes_and_fragments() {
        let html = "<!doctype html><html><body><div id='list'><div id='r0'>a</div><div id='r1'>b</div><div id='r2'>c</div></div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let space = ConstraintSpace::from_viewport(default_vp());
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let _ = cbt.layout(&styles, space).expect("initial layout");

        let list = slot_by_id(&dom, "list");
        let r0 = slot_by_id(&dom, "r0");
        let r1 = slot_by_id(&dom, "r1");
        let r2 = slot_by_id(&dom, "r2");
        let before_ids: Vec<_> = [r0, r1, r2]
            .into_iter()
            .map(|s| cbt.tree.box_for_slot(s).expect("box"))
            .collect();
        let before_frags: Vec<_> = before_ids
            .iter()
            .map(|&id| Arc::clone(cbt.cache.get_cached_fragment(id).expect("frag")))
            .collect();

        let new_div = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            vec![("id".to_owned(), "r3".to_owned())],
        );
        let new_txt = dom.alloc_slot(NodeKind::Text("d".to_owned()), Vec::new());
        dom.append_child(new_div, new_txt);
        dom.append_child(list, new_div);

        let next_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(&dom, &next_styles, None, None, None, &[], &[list]));
        let placed = cbt.layout(&next_styles, space).expect("spliced layout");

        for ((&slot, &old_id), old_frag) in [r0, r1, r2].iter().zip(&before_ids).zip(&before_frags)
        {
            let new_id = cbt.tree.box_for_slot(slot).expect("box");
            assert_eq!(new_id, old_id);
            let new_frag = cbt.cache.get_cached_fragment(new_id).expect("frag");
            assert!(Arc::ptr_eq(old_frag, new_frag));
        }
        assert!(cbt.tree.box_for_slot(new_div).is_some());
        assert_layout_matches_fresh(&dom, &cbt, &placed);
    }

    #[test]
    fn remove_first_child_preserves_remaining_sibling_boxes_and_fragments() {
        let html = "<!doctype html><html><body><div id='list'><div id='r0'>a</div><div id='r1'>b</div><div id='r2'>c</div></div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let space = ConstraintSpace::from_viewport(default_vp());
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let _ = cbt.layout(&styles, space).expect("initial layout");

        let list = slot_by_id(&dom, "list");
        let r0 = slot_by_id(&dom, "r0");
        let r1 = slot_by_id(&dom, "r1");
        let r2 = slot_by_id(&dom, "r2");
        let before_ids: Vec<_> = [r1, r2]
            .into_iter()
            .map(|s| cbt.tree.box_for_slot(s).expect("box"))
            .collect();
        let before_frags: Vec<_> = before_ids
            .iter()
            .map(|&id| Arc::clone(cbt.cache.get_cached_fragment(id).expect("frag")))
            .collect();

        dom.detach(r0);
        let next_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(&dom, &next_styles, None, None, None, &[], &[list]));
        let placed = cbt.layout(&next_styles, space).expect("spliced layout");

        assert!(cbt.tree.box_for_slot(r0).is_none());
        for ((&slot, &old_id), old_frag) in [r1, r2].iter().zip(&before_ids).zip(&before_frags) {
            let new_id = cbt.tree.box_for_slot(slot).expect("box");
            assert_eq!(new_id, old_id);
            let new_frag = cbt.cache.get_cached_fragment(new_id).expect("frag");
            assert!(Arc::ptr_eq(old_frag, new_frag));
        }
        assert_layout_matches_fresh(&dom, &cbt, &placed);
    }

    #[test]
    fn toggle_display_in_fixed_boundary_preserves_outside_boxes_and_fragments() {
        let html = "<!doctype html><html><head><style>#panel{position:fixed;left:0;top:0;width:200px;height:100px;overflow:hidden}.hidden{display:none}.shown{display:flex}</style></head><body><div id='panel'><div id='menu' class='hidden'><div>m</div></div></div><div id='out'>hello</div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let space = ConstraintSpace::from_viewport(default_vp());
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let _ = cbt.layout(&styles, space).expect("initial layout");

        let menu = slot_by_id(&dom, "menu");
        let out = slot_by_id(&dom, "out");
        let out_id = cbt.tree.box_for_slot(out).expect("out box");
        let out_frag = Arc::clone(cbt.cache.get_cached_fragment(out_id).expect("out frag"));
        assert!(cbt.tree.box_for_slot(menu).is_none());

        dom.get_mut(menu)
            .expect("menu")
            .set_attr("class", "shown".to_owned());
        let next_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(&dom, &next_styles, None, None, None, &[menu], &[],));
        let placed = cbt.layout(&next_styles, space).expect("shown layout");
        assert!(cbt.tree.box_for_slot(menu).is_some());
        assert_eq!(cbt.tree.box_for_slot(out), Some(out_id));
        assert!(Arc::ptr_eq(
            &out_frag,
            cbt.cache.get_cached_fragment(out_id).expect("out frag")
        ));
        assert_layout_matches_fresh(&dom, &cbt, &placed);

        dom.get_mut(menu)
            .expect("menu")
            .set_attr("class", "hidden".to_owned());
        let hidden_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(
            &dom,
            &hidden_styles,
            None,
            None,
            None,
            &[menu],
            &[],
        ));
        let placed2 = cbt.layout(&hidden_styles, space).expect("hidden layout");
        assert!(cbt.tree.box_for_slot(menu).is_none());
        assert_eq!(cbt.tree.box_for_slot(out), Some(out_id));
        assert!(Arc::ptr_eq(
            &out_frag,
            cbt.cache.get_cached_fragment(out_id).expect("out frag")
        ));
        assert_layout_matches_fresh(&dom, &cbt, &placed2);
    }

    #[test]
    fn text_change_updates_in_place_and_preserves_siblings() {
        let html =
            "<!doctype html><html><body><div id='a'>one</div><div id='b'>two</div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let space = ConstraintSpace::from_viewport(default_vp());
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let _ = cbt.layout(&styles, space).expect("initial layout");

        let a = slot_by_id(&dom, "a");
        let b = slot_by_id(&dom, "b");
        let text_slot = dom.get(a).expect("a").children[0];
        let text_id = cbt.tree.box_for_slot(text_slot).expect("text box");
        let b_id = cbt.tree.box_for_slot(b).expect("b box");
        let b_frag = Arc::clone(cbt.cache.get_cached_fragment(b_id).expect("b frag"));

        if let Some(slot) = dom.get_mut(text_slot) {
            slot.kind = NodeKind::Text("updated".to_owned());
        }
        let next_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(
            &dom,
            &next_styles,
            None,
            None,
            None,
            &[text_slot],
            &[],
        ));
        let placed = cbt.layout(&next_styles, space).expect("updated layout");
        assert_eq!(
            cbt.tree.get(text_id).and_then(|n| n.text.as_deref()),
            Some("updated")
        );
        assert_eq!(cbt.tree.box_for_slot(b), Some(b_id));
        assert!(Arc::ptr_eq(
            &b_frag,
            cbt.cache.get_cached_fragment(b_id).expect("b frag")
        ));
        assert_layout_matches_fresh(&dom, &cbt, &placed);
    }

    #[test]
    fn fallback_returns_false_for_table_multicol_and_contents() {
        let html = "<!doctype html><html><head><style>#mc{column-count:2}#ct{display:contents}</style></head><body><table><tbody id='tb'><tr><td>1</td></tr></tbody></table><div id='mc'><div>a</div></div><div id='ct'><div>b</div></div></body></html>";
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let mut cbt = CachedBoxTree::build(&dom, &styles);

        let tb = slot_by_id(&dom, "tb");
        let mc = slot_by_id(&dom, "mc");
        let ct = slot_by_id(&dom, "ct");
        assert!(!cbt.try_update_local_subtrees(&dom, &styles, None, None, None, &[], &[tb]));
        assert!(!cbt.try_update_local_subtrees(&dom, &styles, None, None, None, &[], &[mc]));
        assert!(!cbt.try_update_local_subtrees(&dom, &styles, None, None, None, &[ct], &[]));
    }

    #[test]
    fn fallback_returns_false_when_parent_box_kind_changes() {
        let html = "<!doctype html><html><head><style>.blk{display:block}.flx{display:flex}</style></head><body><div id='p' class='blk'><div id='c'>x</div></div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let p = slot_by_id(&dom, "p");

        dom.get_mut(p)
            .expect("p")
            .set_attr("class", "flx".to_owned());
        let next_styles = compute_styles(&dom);
        // Parent's own kind changed: splice promotes `p` to `body` and succeeds safely.
        assert!(cbt.try_update_local_subtrees(&dom, &next_styles, None, None, None, &[p], &[p]));
        let space = ConstraintSpace::from_viewport(default_vp());
        let placed = cbt.layout(&next_styles, space).expect("layout");
        assert_layout_matches_fresh(&dom, &cbt, &placed);
    }

    #[test]
    fn fallback_returns_false_when_descendant_pseudo_changes() {
        use crate::css::{InteractionState, MediaEnv, compute_pseudo_styles};

        let html = "<!doctype html><html><head><style>.r.on b::before{content:'[x] '}</style></head><body><div id='r' class='r'><b id='b'>bold</b></div></body></html>";
        let mut dom = parse_html_chunked(html);
        let env = MediaEnv::default();
        let interaction = InteractionState::default();
        let styles = compute_styles(&dom);
        let pseudos = compute_pseudo_styles(&dom, &styles, &env, &interaction);
        let mut cbt = CachedBoxTree::build_with_pseudos(
            &dom,
            &styles,
            (!pseudos.is_empty()).then_some(&pseudos),
        );

        let r = slot_by_id(&dom, "r");
        dom.get_mut(r)
            .expect("r")
            .set_attr("class", "r on".to_owned());
        let next_styles = compute_styles(&dom);
        let next_pseudos = compute_pseudo_styles(&dom, &next_styles, &env, &interaction);
        assert!(!next_pseudos.is_empty());
        assert!(!cbt.try_update_local_subtrees(
            &dom,
            &next_styles,
            Some(&next_pseudos),
            None,
            None,
            &[r],
            &[],
        ));
    }

    #[test]
    fn toggle_display_in_inflow_boundary_updates_fragment_and_preserves_siblings() {
        let html = "<!doctype html><html><head><style>#top{height:60px;overflow:hidden;position:relative}.menu{display:none}.menu.on{display:flex}</style></head><body><div id='top'><ul id='menu' class='menu'><li>A</li><li>B</li><li>C</li></ul></div><div id='row'>row</div></body></html>";
        let mut dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let space = ConstraintSpace::from_viewport(default_vp());
        let mut cbt = CachedBoxTree::build(&dom, &styles);
        let _ = cbt.layout(&styles, space).expect("initial layout");

        let menu = slot_by_id(&dom, "menu");
        let row = slot_by_id(&dom, "row");
        let row_id = cbt.tree.box_for_slot(row).expect("row box");
        let row_frag = Arc::clone(cbt.cache.get_cached_fragment(row_id).expect("row frag"));
        assert!(cbt.tree.box_for_slot(menu).is_none());

        dom.get_mut(menu)
            .expect("menu")
            .set_attr("class", "menu on".to_owned());
        let next_styles = compute_styles(&dom);
        assert!(cbt.try_update_local_subtrees(&dom, &next_styles, None, None, None, &[menu], &[],));
        let placed = cbt.layout(&next_styles, space).expect("on layout");
        assert!(cbt.tree.box_for_slot(menu).is_some());
        assert_eq!(cbt.tree.box_for_slot(row), Some(row_id));
        assert!(Arc::ptr_eq(
            &row_frag,
            cbt.cache.get_cached_fragment(row_id).expect("row frag")
        ));
        assert_layout_matches_fresh(&dom, &cbt, &placed);
    }
}
