//! Bulk child-clearing and subtree-removal helpers for [`SlabDom`].

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::{NO_NODE, SlabDom};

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

impl SlabDom {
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
}
