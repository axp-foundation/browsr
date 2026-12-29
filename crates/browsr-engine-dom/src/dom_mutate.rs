//! Bulk child-clearing and subtree-removal helpers for [`SlabDom`].

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom, TextSelection};

/// Per-DOM atomic mirror of `form_named_epoch` cloned with a fresh counter.
pub struct SharedEpoch(Arc<AtomicU64>);

impl SharedEpoch {
    /// Create a new shared atomic epoch initialized to `value`.
    pub fn new(value: u64) -> Self {
        Self(Arc::new(AtomicU64::new(value)))
    }

    /// Store `value` into the atomic epoch.
    pub fn store(&self, value: u64) {
        self.0.store(value, Ordering::Relaxed);
    }

    /// Clone the underlying shared atomic counter handle.
    pub fn handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.0)
    }
}

impl fmt::Debug for SharedEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SharedEpoch")
            .field(&self.0.load(Ordering::Relaxed))
            .finish()
    }
}

impl Clone for SharedEpoch {
    fn clone(&self) -> Self {
        Self::new(self.0.load(Ordering::Relaxed))
    }
}

impl NodeSlot {
    /// Return `true` if this node is a `DocumentFragment` (`#fragment`).
    #[must_use]
    pub fn is_fragment(&self) -> bool {
        self.tag() == Some("#fragment")
    }
}

impl SlabDom {
    /// Append `child` as the last child of `parent`, detaching from any previous parent.
    /// Refuses inserting a `DocumentFragment` node itself as a child (no-op).
    pub fn append_child(&mut self, parent: u32, child: u32) {
        if self.is_fragment(child) {
            return;
        }
        let Some(child_parent) = self.get(child).map(|c| c.parent) else {
            return;
        };
        if self.get(parent).is_none() {
            return;
        }
        if child_parent != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, usize::MAX);
    }

    pub(super) fn slot_links(&self, slot: u32) -> Option<(u32, u32, u32)> {
        self.get(slot)
            .map(|s| (s.parent, s.prev_sibling, s.next_sibling))
    }

    fn endpoint_pos(parent: &NodeSlot, target: u32, prev: u32, next: u32) -> Option<usize> {
        if prev == NO_NODE && parent.children.first() == Some(&target) {
            Some(0)
        } else if next == NO_NODE && parent.children.last() == Some(&target) {
            parent.children.len().checked_sub(1)
        } else {
            None
        }
    }

    fn resolve_insert_positions(
        pslot: &NodeSlot,
        before: u32,
        b_ends: (u32, u32),
        child: Option<(u32, u32, u32)>,
    ) -> (Option<usize>, Option<usize>) {
        let mut bpos = Self::endpoint_pos(pslot, before, b_ends.0, b_ends.1);
        let mut cpos = child.and_then(|(c, p, n)| Self::endpoint_pos(pslot, c, p, n));
        if bpos.is_some() && (child.is_none() || cpos.is_some()) {
            return (bpos, cpos);
        }
        for (idx, &c) in pslot.children.iter().enumerate() {
            if bpos.is_none() && c == before {
                bpos = Some(idx);
            } else if let Some((ch, _, _)) = child
                && cpos.is_none()
                && c == ch
            {
                cpos = Some(idx);
            }
            if bpos.is_some() && (child.is_none() || cpos.is_some()) {
                break;
            }
        }
        (bpos, cpos)
    }

    /// Insert `child` immediately before direct child `before` under `parent`.
    ///
    /// Returns `false` if `child` is missing, is a `DocumentFragment`, or `before` is not a direct
    /// child of `parent`, leaving the DOM unchanged.
    pub fn insert_before(&mut self, parent: u32, child: u32, before: u32) -> bool {
        if self.is_fragment(child) {
            return false;
        }
        let (Some((cp, cprev, cnext)), Some((bp, bprev, bnext))) =
            (self.slot_links(child), self.slot_links(before))
        else {
            return false;
        };
        if bp != parent {
            return false;
        }
        if child == before || (cp == parent && cnext == before) {
            return true;
        }
        let Some(pslot) = self.get(parent) else {
            return false;
        };
        let same = (cp == parent).then_some((child, cprev, cnext));
        let (Some(mut pos), cpos) =
            Self::resolve_insert_positions(pslot, before, (bprev, bnext), same)
        else {
            return false;
        };
        if let Some(old_pos) = cpos {
            pos = if old_pos < pos { pos - 1 } else { pos };
            self.note_subtree_removed_for_index(parent, child);
            self.note_child_form_named_change(child);
            self.unlink_siblings(cprev, cnext);
            if let Some(ps) = self.get_mut(parent)
                && ps.children.get(old_pos) == Some(&child)
            {
                ps.children.remove(old_pos);
            }
            self.mark_child_list_middle_dirty(parent, old_pos);
            self.set_links(child, NO_NODE, NO_NODE, NO_NODE);
            if self.is_watched() {
                self.note_children_removed(parent, &[child], (cprev, cnext));
            }
        } else if cp != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, pos);
        true
    }

    /// Return `true` if `slot` is a live `DocumentFragment` (`#fragment`) node.
    #[must_use]
    pub fn is_fragment(&self, slot: u32) -> bool {
        self.get(slot).is_some_and(NodeSlot::is_fragment)
    }

    /// Move all direct children of `from_parent` to the end of `to_parent` in `O(n)`.
    ///
    /// Preserves child order and sibling links while avoiding per-child `children.remove(0)`
    /// shifts when draining a `DocumentFragment`.
    pub fn move_all_children(&mut self, from_parent: u32, to_parent: u32) -> usize {
        if from_parent == to_parent || self.get(to_parent).is_none() {
            return 0;
        }
        let has_fragment_child = self
            .get(from_parent)
            .is_some_and(|slot| slot.children.iter().any(|&c| self.is_fragment(c)));
        if has_fragment_child {
            return 0;
        }
        let moved = match self
            .slots
            .get_mut(from_parent as usize)
            .and_then(Option::as_mut)
        {
            Some(slot) if !slot.children.is_empty() => std::mem::take(&mut slot.children),
            _ => return 0,
        };
        if self.is_index_connected(from_parent) {
            for &child in &moved {
                self.note_subtree_removed_for_index(from_parent, child);
            }
        }
        self.mark_child_list_dirty(from_parent);
        let first = moved[0];
        let last = moved[moved.len() - 1];
        let prev_tail = self
            .slots
            .get(to_parent as usize)
            .and_then(Option::as_ref)
            .and_then(|s| s.children.last().copied())
            .unwrap_or(NO_NODE);
        if prev_tail != NO_NODE
            && let Some(tail_slot) = self
                .slots
                .get_mut(prev_tail as usize)
                .and_then(Option::as_mut)
        {
            tail_slot.next_sibling = first;
        }
        for &child in &moved {
            self.note_child_inserted_for_style(to_parent, child);
            self.note_child_form_named_change(child);
            if let Some(child_slot) = self.slots.get_mut(child as usize).and_then(Option::as_mut) {
                child_slot.parent = to_parent;
            }
            self.mark_style_dirty(child);
        }
        if let Some(first_slot) = self.slots.get_mut(first as usize).and_then(Option::as_mut) {
            first_slot.prev_sibling = prev_tail;
        }
        if let Some(last_slot) = self.slots.get_mut(last as usize).and_then(Option::as_mut) {
            last_slot.next_sibling = NO_NODE;
        }
        let prev_last_el = self.last_real_element_child(to_parent);
        let old_len = self
            .slots
            .get_mut(to_parent as usize)
            .and_then(Option::as_mut)
            .map_or(0, |to_slot| {
                let len = to_slot.children.len();
                to_slot.children.extend_from_slice(&moved);
                len
            });
        self.mark_child_list_tail_dirty(to_parent, old_len, prev_last_el);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        self.structure_epoch = self.structure_epoch.wrapping_add(1);
        if self.is_watched() {
            self.note_children_removed(from_parent, &moved, (NO_NODE, NO_NODE));
            self.note_children_added(to_parent, &moved, (prev_tail, NO_NODE));
        }
        moved.len()
    }

    /// Detach all direct children of `parent` in one pass and return their slot indices.
    pub fn clear_children(&mut self, parent: u32) -> Vec<u32> {
        self.note_children_cleared_for_index(parent);
        self.note_children_cleared_for_form_named(parent);
        let Some(p) = self.slots.get_mut(parent as usize).and_then(Option::as_mut) else {
            return Vec::new();
        };
        let children = std::mem::take(&mut p.children);
        for &child in &children {
            if let Some(s) = self.slots.get_mut(child as usize).and_then(Option::as_mut) {
                (s.parent, s.prev_sibling, s.next_sibling) = (NO_NODE, NO_NODE, NO_NODE);
            }
        }
        if !children.is_empty() {
            self.note_children_cleared_for_style(parent);
            self.mark_child_list_dirty(parent);
            self.bump_mutation_epoch();
            if self.is_watched() {
                self.note_children_removed(parent, &children, (NO_NODE, NO_NODE));
            }
        }
        children
    }

    /// Detach and recursively free `root` and all descendants into the generational free-list.
    pub fn remove_subtree(&mut self, root: u32) -> usize {
        if root == self.document_slot() {
            return 0;
        }
        self.detach(root);
        let mut stack = vec![root];
        let mut removed = 0usize;
        while let Some(slot_index) = stack.pop() {
            let Some(slot) = self
                .slots
                .get_mut(slot_index as usize)
                .and_then(Option::take)
            else {
                continue;
            };
            self.note_slot_removed_for_style(&slot, slot_index);
            if let Some(sr) = slot.shadow_root {
                stack.push(sr);
            }
            stack.extend(slot.children);
            self.free_list.push(slot_index);
            self.live_count = self.live_count.saturating_sub(1);
            removed = removed.saturating_add(1);
        }
        if removed > 0 {
            self.bump_mutation_epoch();
        }
        removed
    }

    /// Insert `child` immediately before `sibling` in its parent's child list.
    pub fn insert_before_sibling(
        &mut self,
        sibling: u32,
        child: html5ever::tree_builder::NodeOrText<crate::dom::DomHandle>,
    ) {
        use html5ever::tree_builder::NodeOrText;
        let parent = self.get(sibling).map_or(crate::dom::NO_NODE, |s| s.parent);
        if parent == crate::dom::NO_NODE {
            return;
        }

        let (child_slot, insert_at) = match child {
            NodeOrText::AppendNode(handle) => {
                self.detach(handle.slot);
                let Some(pos) = self
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == sibling))
                else {
                    return;
                };
                (handle.slot, pos)
            }
            NodeOrText::AppendText(tendril) => {
                let prev_idx = self
                    .get(sibling)
                    .map_or(crate::dom::NO_NODE, |s| s.prev_sibling);
                if prev_idx != crate::dom::NO_NODE
                    && let Some(prev_slot) = self.get_mut(prev_idx)
                    && let NodeKind::Text(existing) = &mut prev_slot.kind
                {
                    existing.push_str(&tendril);
                    return;
                }
                let Some(pos) = self
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == sibling))
                else {
                    return;
                };
                (
                    self.alloc_slot(NodeKind::Text(tendril.to_string()), Vec::new()),
                    pos,
                )
            }
        };

        self.insert_child_at(parent, child_slot, insert_at);
    }

    /// Update an `<input>` slot's dirty checked state without mutating attributes.
    ///
    /// Returns `true` when the effective `:checked` state changed.
    pub fn set_dirty_checked_state(&mut self, slot_index: u32, generation: u32, val: bool) -> bool {
        let Some(Some(node)) = self.slots.get_mut(slot_index as usize) else {
            return false;
        };
        if node.generation != generation {
            return false;
        }
        let was_checked = node
            .dirty_checked
            .unwrap_or_else(|| node.attr("checked").is_some());
        node.dirty_checked = Some(val);
        if was_checked == val {
            return false;
        }
        let dirty_root = node.parent;
        self.bump_mutation_epoch();
        self.mark_style_dirty(slot_index);
        if dirty_root != slot_index {
            self.mark_style_dirty(dirty_root);
        }
        true
    }

    /// Select a part of the text of a control. No style depends on it.
    pub fn set_text_selection(&mut self, slot: u32, generation: u32, selection: TextSelection) {
        if let Some(node) = self.slots.get_mut(slot as usize).and_then(Option::as_mut)
            && node.generation == generation
        {
            node.selection = Some(selection);
        }
    }

    /// Update an `<option>` slot's dirty selected state without mutating attributes.
    ///
    /// Returns `true` when the effective `:checked` state changed.
    pub fn set_dirty_selected_state(
        &mut self,
        slot_index: u32,
        generation: u32,
        val: bool,
    ) -> bool {
        let Some(Some(node)) = self.slots.get_mut(slot_index as usize) else {
            return false;
        };
        if node.generation != generation {
            return false;
        }
        let was_selected = node
            .dirty_selected
            .unwrap_or_else(|| node.attr("selected").is_some());
        node.dirty_selected = Some(val);
        if was_selected == val {
            return false;
        }
        let dirty_root = node.parent;
        self.bump_mutation_epoch();
        self.mark_style_dirty(slot_index);
        if dirty_root != slot_index {
            self.mark_style_dirty(dirty_root);
        }
        true
    }
}
