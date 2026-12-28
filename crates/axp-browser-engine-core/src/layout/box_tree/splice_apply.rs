//! Phase 2 (infallible mutation) helpers for local [`BoxTree`] subtree splicing.

use crate::css::{Float, PseudoElementKind, PseudoStyleMap, StyleMap, style_eq_bits};
use crate::dom::SlabDom;
use crate::images::DecodedImageCache;

use super::build::{Frame, finalize_frame, is_whitespace_text, visit_child_slot};
use super::cache::{CachedBoxTree, FragmentCache};
use super::splice::ContainerPlan;
use super::tree::{
    ABSENT_BOX, BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind,
};

impl CachedBoxTree {
    /// Update `tree.pseudo_styles` from `pseudo_styles` on style-only reuse and return
    /// every owning DOM slot whose `::before`/`::after`/`::marker` style changed.
    pub(crate) fn sync_pseudo_styles(&mut self, pseudo_styles: &PseudoStyleMap) -> Vec<u32> {
        let mut changed_slots = Vec::new();
        for (&(slot, kind), style) in pseudo_styles {
            let pk = match kind {
                PseudoElementKind::Before => PseudoKind::Before,
                PseudoElementKind::After => PseudoKind::After,
                PseudoElementKind::Marker => PseudoKind::Marker,
                _ => continue,
            };
            let key = (slot, pk);
            let unchanged = self
                .tree
                .pseudo_styles
                .get(&key)
                .is_some_and(|old| style_eq_bits(old, style));
            if !unchanged {
                self.tree.pseudo_styles.insert(key, style.clone());
                changed_slots.push(slot);
            }
        }
        changed_slots
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_container_splice(
    cbt: &mut CachedBoxTree,
    plan: ContainerPlan,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) {
    let mut new_children = Vec::with_capacity(plan.dom_children.len());
    for &c_slot in &plan.dom_children {
        if !plan.dirty_slots.contains(&c_slot)
            && let Some(ex) = plan.existing_by_slot.get(&c_slot)
        {
            new_children.push(ex.box_id);
            continue;
        }
        let built = build_child_subtree_into(
            &mut cbt.tree,
            c_slot,
            dom,
            styles,
            pseudo_styles,
            images,
            base_url,
        );
        for cid in built {
            if plan.is_flex_or_grid && cbt.tree.get(cid).is_some_and(is_whitespace_text) {
                clear_subtree_slots(&mut cbt.tree, cid);
                continue;
            }
            new_children.push(cid);
        }
    }

    if !plan.is_flex_or_grid && matches!(plan.parent_kind, BoxKind::Block | BoxKind::InlineBlock) {
        new_children = wrap_mixed_block_children(&mut cbt.tree, new_children);
    }

    if let Some(fc) = plan.new_fc
        && let Some(pnode) = cbt.tree.get_mut(plan.parent_box_id)
    {
        pnode.formatting_context = fc;
    }
    cbt.tree.set_children(plan.parent_box_id, &new_children);
    mark_box_dirty_to_root(&cbt.tree, &mut cbt.cache, plan.parent_box_id);
}

/// Mark `box_id` and every ancestor up to the root dirty so a root-level
/// `layout_box_tree_cached` call never serves a stale cached ancestor fragment
/// that hides a dirty relayout boundary.
pub(super) fn mark_box_dirty_to_root(tree: &BoxTree, cache: &mut FragmentCache, box_id: BoxId) {
    cache.ensure_capacity(tree.len());
    // Mark pseudo/marker children and every direct AnonymousBlock child so
    // inherited container styles (text-align, font-size, line-height) never stay stale.
    for &cid in tree.children(box_id) {
        let Some(cn) = tree.get(cid) else {
            continue;
        };
        if cn.pseudo.is_some() {
            cache.mark_dirty_single(cid);
        } else if cn.kind == BoxKind::AnonymousBlock {
            cache.mark_dirty_single(cid);
            for &gcid in tree.children(cid) {
                if tree.get(gcid).is_some_and(|gn| gn.pseudo.is_some()) {
                    cache.mark_dirty_single(gcid);
                }
            }
        }
    }
    let mut current = Some(box_id);
    while let Some(id) = current {
        cache.mark_dirty_single(id);
        current = tree.get(id).and_then(|n| n.parent);
    }
}

fn wrap_mixed_block_children(tree: &mut BoxTree, new_children: Vec<BoxId>) -> Vec<BoxId> {
    let has_block = new_children.iter().any(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none() && n.float == Float::None && n.kind.is_block_level()
        })
    });
    let has_inline = new_children.iter().any(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none()
                && (n.kind.is_inline_level() || n.kind == BoxKind::AnonymousBlock)
        })
    });
    if !(has_block && has_inline) {
        return new_children;
    }
    let mut wrapped = Vec::with_capacity(new_children.len());
    for cid in new_children {
        let needs_wrap = tree.get(cid).is_some_and(|n| {
            n.kind != BoxKind::AnonymousBlock
                && n.out_of_flow.is_none()
                && (n.kind.is_inline_level() || n.float != Float::None)
        });
        if needs_wrap {
            let anon = LayoutBoxNode {
                dom_slot: None,
                slot_generation: 0,
                kind: BoxKind::AnonymousBlock,
                formatting_context: FormattingContext::Inline,
                is_bfc: false,
                out_of_flow: None,
                float: Float::None,
                pseudo: None,
                text: None,
                parent: None,
                children: 0..0,
            };
            if let Some(anon_id) = tree.alloc(anon) {
                tree.set_children(anon_id, &[cid]);
                wrapped.push(anon_id);
            }
        } else {
            wrapped.push(cid);
        }
    }
    wrapped
}

#[allow(clippy::too_many_arguments)]
fn build_child_subtree_into(
    tree: &mut BoxTree,
    child_slot: u32,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Vec<BoxId> {
    let mut stack = vec![Frame::new_contents(child_slot)];
    visit_child_slot(
        child_slot,
        &mut stack,
        tree,
        dom,
        styles,
        pseudo_styles,
        images,
        base_url,
    );
    while stack.len() > 1 {
        let Some(frame) = stack.last_mut() else {
            break;
        };
        if frame.next_child < frame.raw_children.len() {
            let next = frame.raw_children[frame.next_child];
            frame.next_child += 1;
            visit_child_slot(
                next,
                &mut stack,
                tree,
                dom,
                styles,
                pseudo_styles,
                images,
                base_url,
            );
            continue;
        }
        let Some(done) = stack.pop() else {
            break;
        };
        finalize_frame(done, &mut stack, tree, styles, pseudo_styles);
    }
    stack.pop().map_or_else(Vec::new, |f| f.collected_children)
}

pub(super) fn clear_subtree_slots(tree: &mut BoxTree, root_id: BoxId) {
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        let (dom_slot, pseudo, range) = match tree.get(id) {
            Some(node) => (node.dom_slot, node.pseudo, node.children.clone()),
            None => continue,
        };
        if let Some(slot) = dom_slot
            && pseudo.is_none()
            && let Some(entry) = tree.by_dom_slot.get_mut(slot as usize)
            && *entry == id.0
        {
            *entry = ABSENT_BOX;
        }
        if let Some(children) = tree.child_ids.get(range) {
            stack.extend_from_slice(children);
        }
    }
}
