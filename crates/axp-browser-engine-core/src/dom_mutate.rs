//! Bulk child-clearing and subtree-removal helpers for [`SlabDom`].

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom, TextSelection};

/// Per-DOM atomic mirror of `form_named_epoch` cloned with a fresh counter.
pub(crate) struct SharedEpoch(Arc<AtomicU64>);

impl SharedEpoch {
    pub(crate) fn new(value: u64) -> Self {
        Self(Arc::new(AtomicU64::new(value)))
    }

    pub(crate) fn store(&self, value: u64) {
        self.0.store(value, Ordering::Relaxed);
    }

    pub(crate) fn handle(&self) -> Arc<AtomicU64> {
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
        self.mark_style_dirty(from_parent);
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
        if let Some(to_slot) = self
            .slots
            .get_mut(to_parent as usize)
            .and_then(Option::as_mut)
        {
            to_slot.children.extend_from_slice(&moved);
        }
        if prev_tail != NO_NODE {
            self.mark_style_dirty(to_parent);
        }
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        self.structure_epoch = self.structure_epoch.wrapping_add(1);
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
            self.mark_style_dirty(parent);
            self.bump_mutation_epoch();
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

    pub(crate) fn insert_before_sibling(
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
    pub(crate) fn set_dirty_checked_state(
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
    pub(crate) fn set_text_selection(
        &mut self,
        slot: u32,
        generation: u32,
        selection: TextSelection,
    ) {
        if let Some(node) = self.slots.get_mut(slot as usize).and_then(Option::as_mut)
            && node.generation == generation
        {
            node.selection = Some(selection);
        }
    }

    /// Update an `<option>` slot's dirty selected state without mutating attributes.
    ///
    /// Returns `true` when the effective `:checked` state changed.
    pub(crate) fn set_dirty_selected_state(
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
