//! Bounded walks over ancestors and subtrees of a DOM node.

use crate::dom::{NO_NODE, SlabDom};
use crate::js::element::MAX_PARENT_HOPS;

/// Return `true` when `candidate` is `node` or an ancestor of it, or when the walk hits its limit.
pub(crate) fn is_ancestor_or_too_deep(dom: &SlabDom, candidate: u32, node: u32) -> bool {
    let mut current = node;
    let mut hops = 0usize;
    while current != NO_NODE && hops < MAX_PARENT_HOPS {
        if current == candidate {
            return true;
        }
        let Some(slot) = dom.get(current) else {
            return false;
        };
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    current != NO_NODE
}

/// Collect `(slot, generation)` for `root` and all descendants (including shadow roots).
pub(crate) fn collect_subtree_handles(dom: &SlabDom, root: u32) -> Vec<(u32, u32)> {
    let mut nodes = Vec::new();
    let mut stack = vec![root];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else { continue };
        nodes.push((slot.slot_index, slot.generation));
        stack.extend(slot.shadow_root);
        stack.extend(slot.children.iter().copied());
    }
    nodes
}
