//! Per-consumer style-dirty sets with independent script and paint state.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::{NO_NODE, SlabDom};
use crate::hash::{FxHashMap, FxHashSet};

/// Compact summary of child-list mutations under a single parent slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildListDirty {
    /// True if a child was inserted or removed before the end of `parent.children`.
    pub has_middle_change: bool,
    /// Number of middle changes recorded (saturated at `2`).
    pub middle_changes: u8,
    /// True if a child was appended or removed at the tail of `parent.children`.
    pub tail_changed: bool,
    /// Minimum child index affected by a child-list mutation.
    pub min_index: usize,
    /// Previous last real-element child captured before the first tail change in this batch.
    pub prev_last_element: u32,
}

impl Default for ChildListDirty {
    fn default() -> Self {
        Self {
            has_middle_change: false,
            middle_changes: 0,
            tail_changed: false,
            min_index: usize::MAX,
            prev_last_element: NO_NODE,
        }
    }
}

impl ChildListDirty {
    /// Record a change appended at the tail of a child list.
    pub fn record_tail(&mut self, index: usize, prev_last_element: u32) {
        if !self.tail_changed {
            self.tail_changed = true;
            self.prev_last_element = prev_last_element;
        }
        self.min_index = self.min_index.min(index);
    }

    /// Record a change in the middle of a child list.
    pub fn record_middle(&mut self, index: usize) {
        self.has_middle_change = true;
        self.middle_changes = self.middle_changes.saturating_add(1).min(2);
        self.min_index = self.min_index.min(index);
    }

    /// Mark the child list as having an unbounded structural change.
    pub fn record_unknown(&mut self) {
        self.has_middle_change = true;
        self.middle_changes = 2;
        self.tail_changed = true;
        self.min_index = 0;
    }
}

/// Unique per-[`SlabDom`] instance identifier.
///
/// Allocates a fresh ID on [`Clone`] so cloned DOMs never collide in
/// `style_epoch`-keyed stylesheet caches.
#[derive(Debug)]
pub struct DomInstanceId(u64);

impl DomInstanceId {
    /// Allocate a fresh globally unique DOM instance identifier.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// Return the numeric identifier value.
    pub fn get(&self) -> u64 {
        self.0
    }
}

impl Drop for DomInstanceId {
    fn drop(&mut self) {
        crate::attachments::notify_forget_animations(self.0);
    }
}

impl Clone for DomInstanceId {
    fn clone(&self) -> Self {
        Self::next()
    }
}

/// Independent dirty-node sets for two consumers:
/// - `script_*`: used by JS layout/style queries (`doc_layout_cache`).
/// - `paint_*`: used by drawing/host repaints (`frame_state`).
///
/// Each consumer tracks `self` and `child_list` roots separately with O(1)
/// deduplication and no bounded log eviction or overflow-induced full restyle.
#[derive(Debug, Clone)]
pub struct StyleDirtyLog {
    style_change_seq: u64,
    script_self: FxHashSet<u32>,
    script_child_list: FxHashMap<u32, ChildListDirty>,
    script_full: bool,
    paint_self: FxHashSet<u32>,
    paint_child_list: FxHashMap<u32, ChildListDirty>,
    paint_full: bool,
    /// Entries of `script_self` whose attributes stay the same.
    script_animated: FxHashSet<u32>,
    /// Entries of `paint_self` whose attributes stay the same.
    paint_animated: FxHashSet<u32>,
    /// Animated entries of the set that a consumer took last.
    taken_animated: FxHashSet<u32>,
}

impl Default for StyleDirtyLog {
    fn default() -> Self {
        Self::new()
    }
}

impl StyleDirtyLog {
    /// Create a new dirty log with both script and paint consumers flagged full.
    pub fn new() -> Self {
        // Start with both consumers flagged full so each performs an initial
        // full restyle before incremental updates.
        Self {
            style_change_seq: 1,
            script_self: FxHashSet::default(),
            script_child_list: FxHashMap::default(),
            script_full: true,
            paint_self: FxHashSet::default(),
            paint_child_list: FxHashMap::default(),
            paint_full: true,
            script_animated: FxHashSet::default(),
            paint_animated: FxHashSet::default(),
            taken_animated: FxHashSet::default(),
        }
    }

    /// Return the monotonic style-change sequence number.
    pub fn style_change_seq(&self) -> u64 {
        self.style_change_seq
    }

    /// Mark `slot` dirty for both script and paint consumers.
    pub fn mark_dirty(&mut self, slot: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_self.insert(slot);
            self.script_animated.remove(&slot);
        }
        if !self.paint_full {
            self.paint_self.insert(slot);
            self.paint_animated.remove(&slot);
        }
    }

    /// Record that an animation moved. No selector can match `slot` in another way after that.
    pub fn mark_animated(&mut self, slot: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full && self.script_self.insert(slot) {
            self.script_animated.insert(slot);
        }
        if !self.paint_full && self.paint_self.insert(slot) {
            self.paint_animated.insert(slot);
        }
    }

    /// Return `true` when `slot` changed after the last painted styles.
    pub fn is_newer_than_paint(&self, slot: u32) -> bool {
        self.paint_self.contains(&slot)
    }

    /// Return `true` when the set that a consumer took last has `slot` only for an animation.
    pub fn is_only_animated(&self, slot: u32) -> bool {
        self.taken_animated.contains(&slot)
    }

    /// Mark `slot`'s child list dirty with unknown structure change.
    pub fn mark_child_list_dirty(&mut self, slot: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_child_list
                .entry(slot)
                .or_default()
                .record_unknown();
        }
        if !self.paint_full {
            self.paint_child_list
                .entry(slot)
                .or_default()
                .record_unknown();
        }
    }

    /// Mark `slot`'s child list dirty at the tail starting at `index`.
    pub fn mark_child_list_tail_dirty(&mut self, slot: u32, index: usize, prev_last_element: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_child_list
                .entry(slot)
                .or_default()
                .record_tail(index, prev_last_element);
        }
        if !self.paint_full {
            self.paint_child_list
                .entry(slot)
                .or_default()
                .record_tail(index, prev_last_element);
        }
    }

    /// Mark `slot`'s child list dirty in the middle at `index`.
    pub fn mark_child_list_middle_dirty(&mut self, slot: u32, index: usize) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_child_list
                .entry(slot)
                .or_default()
                .record_middle(index);
        }
        if !self.paint_full {
            self.paint_child_list
                .entry(slot)
                .or_default()
                .record_middle(index);
        }
    }

    /// Mark both consumers as requiring a full restyle.
    pub fn mark_full_dirty(&mut self) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        self.script_full = true;
        self.script_self.clear();
        self.script_child_list.clear();
        self.paint_full = true;
        self.paint_self.clear();
        self.paint_child_list.clear();
    }

    /// Clear all pending dirty flags and root sets.
    pub fn clear_all(&mut self) {
        self.script_full = false;
        self.script_self.clear();
        self.script_child_list.clear();
        self.paint_full = false;
        self.paint_self.clear();
        self.paint_child_list.clear();
    }

    /// Drain pending dirty state for the paint consumer.
    pub fn take_paint(&mut self) -> (bool, Vec<u32>) {
        self.taken_animated = std::mem::take(&mut self.paint_animated);
        let (full, self_roots, child_list_roots) = take_consumer_detailed(
            &mut self.paint_full,
            &mut self.paint_self,
            &mut self.paint_child_list,
        );
        let child_slots = child_list_roots.into_iter().map(|(s, _)| s).collect();
        merge_taken(full, self_roots, child_slots)
    }

    /// Drain pending dirty state for the script consumer.
    pub fn take_script(&mut self) -> (bool, Vec<u32>) {
        let (full, self_roots, child_list_roots) = self.take_script_split();
        merge_taken(full, self_roots, child_list_roots)
    }

    /// Drain pending dirty state for the script consumer split into self and child-list roots.
    pub fn take_script_split(&mut self) -> (bool, Vec<u32>, Vec<u32>) {
        let (full, self_roots, child_list_roots) = self.take_script_detailed();
        let child_slots = child_list_roots.into_iter().map(|(s, _)| s).collect();
        (full, self_roots, child_slots)
    }

    /// Drain pending dirty state for the script consumer with detailed child-list metadata.
    pub fn take_script_detailed(&mut self) -> (bool, Vec<u32>, Vec<(u32, ChildListDirty)>) {
        self.taken_animated = std::mem::take(&mut self.script_animated);
        take_consumer_detailed(
            &mut self.script_full,
            &mut self.script_self,
            &mut self.script_child_list,
        )
    }

    /// Return `true` when the paint consumer has pending dirty state.
    pub fn has_paint_dirty(&self) -> bool {
        self.paint_full || !self.paint_self.is_empty() || !self.paint_child_list.is_empty()
    }

    /// Return `true` when the script consumer has pending dirty state.
    pub fn has_script_dirty(&self) -> bool {
        self.script_full || !self.script_self.is_empty() || !self.script_child_list.is_empty()
    }

    /// Return `true` when the paint consumer requires a full restyle.
    pub fn is_paint_full_dirty(&self) -> bool {
        self.paint_full
    }

    /// Return total number of retained dirty entries across both consumers.
    #[cfg(test)]
    pub fn retained_len(&self) -> usize {
        self.script_self.len()
            + self.script_child_list.len()
            + self.paint_self.len()
            + self.paint_child_list.len()
    }
}

fn take_consumer_detailed(
    full: &mut bool,
    self_set: &mut FxHashSet<u32>,
    child_list_map: &mut FxHashMap<u32, ChildListDirty>,
) -> (bool, Vec<u32>, Vec<(u32, ChildListDirty)>) {
    if *full {
        *full = false;
        self_set.clear();
        child_list_map.clear();
        return (true, Vec::new(), Vec::new());
    }
    let mut self_roots: Vec<u32> = self_set.drain().collect();
    let mut child_list_roots: Vec<(u32, ChildListDirty)> = child_list_map.drain().collect();
    if self_roots.len() > 1 {
        self_roots.sort_unstable();
    }
    if child_list_roots.len() > 1 {
        child_list_roots.sort_unstable_by_key(|&(slot, _)| slot);
    }
    (false, self_roots, child_list_roots)
}

fn merge_taken(
    full: bool,
    mut self_roots: Vec<u32>,
    child_list_roots: Vec<u32>,
) -> (bool, Vec<u32>) {
    if full {
        return (true, Vec::new());
    }
    if !child_list_roots.is_empty() {
        self_roots.extend(child_list_roots);
        self_roots.sort_unstable();
        self_roots.dedup();
    }
    (false, self_roots)
}

impl SlabDom {
    /// Return the unique instance ID for this [`SlabDom`].
    #[must_use]
    pub fn instance_id(&self) -> u64 {
        self.dom_id.get()
    }

    /// Return the monotonic epoch incremented only on structural tree changes
    /// (node link, insertion, removal, or text-content updates).
    #[must_use]
    pub fn structure_epoch(&self) -> u64 {
        self.structure_epoch
    }

    /// Return the monotonic epoch incremented only when form-named elements or
    /// `id`/`name`/`form` attributes change.
    #[must_use]
    pub fn form_named_epoch(&self) -> u64 {
        self.form_named_epoch
    }

    /// Return a shared read-only handle mirroring [`Self::form_named_epoch`].
    #[must_use]
    pub fn form_named_epoch_handle(&self) -> std::sync::Arc<AtomicU64> {
        self.form_named_epoch_shared.handle()
    }

    /// Return the monotonic sequence incremented on every style-dirty mutation.
    #[must_use]
    pub fn style_change_seq(&self) -> u64 {
        self.style_dirty.style_change_seq()
    }

    /// Record `slot_index` on the shared style-dirty sets when connected to the document.
    pub fn mark_style_dirty(&mut self, slot_index: u32) {
        if self.is_connected(slot_index) {
            self.style_dirty.mark_dirty(slot_index);
        }
    }

    /// Record that an animation gives connected `slot_index` another style.
    pub fn mark_animated(&mut self, slot_index: u32) {
        if self.is_connected(slot_index) {
            self.bump_mutation_epoch();
            self.style_dirty.mark_animated(slot_index);
        }
    }

    /// Return `true` when the element at `slot` changed after the last painted styles.
    pub fn is_newer_than_paint(&self, slot: u32) -> bool {
        self.style_dirty.is_newer_than_paint(slot)
    }

    /// Return `true` when the last taken set has `slot_index` only for an animation.
    pub fn is_only_animated(&self, slot_index: u32) -> bool {
        self.style_dirty.is_only_animated(slot_index)
    }

    /// Record that connected `slot_index`'s child list changed without mutating its own style.
    pub fn mark_child_list_dirty(&mut self, slot_index: u32) {
        if self.is_connected(slot_index) {
            self.style_dirty.mark_child_list_dirty(slot_index);
        }
    }

    /// Record a tail insertion/removal under connected `parent` at `index`.
    /// Mark `slot`'s child list dirty at the tail starting at `index`.
    pub fn mark_child_list_tail_dirty(
        &mut self,
        parent: u32,
        index: usize,
        prev_last_element: u32,
    ) {
        if self.is_connected(parent) {
            self.style_dirty
                .mark_child_list_tail_dirty(parent, index, prev_last_element);
        }
    }

    /// Record a non-tail insertion/removal under connected `parent` at `index`.
    pub fn mark_child_list_middle_dirty(&mut self, parent: u32, index: usize) {
        if self.is_connected(parent) {
            self.style_dirty.mark_child_list_middle_dirty(parent, index);
        }
    }

    /// Return the last real-element child slot of `parent`, or `NO_NODE` if none exists.
    pub fn last_real_element_child(&self, parent: u32) -> u32 {
        let Some(p) = self.get(parent) else {
            return NO_NODE;
        };
        for &c in p.children.iter().rev() {
            if self
                .get(c)
                .is_some_and(crate::dom::NodeSlot::is_real_element)
            {
                return c;
            }
        }
        NO_NODE
    }

    /// Force both script and paint readers to perform a full restyle on their next sync.
    pub fn mark_full_style_dirty(&mut self) {
        self.style_dirty.mark_full_dirty();
    }

    /// Clear dirty state for both script and paint readers.
    pub fn clear_style_dirty(&mut self) {
        self.style_dirty.clear_all();
    }

    /// Consume `(full_dirty, dirty_roots)` for the paint consumer without disturbing script state.
    pub fn take_style_dirty(&mut self) -> (bool, Vec<u32>) {
        self.style_dirty.take_paint()
    }

    /// Consume `(full_dirty, dirty_roots)` for the script consumer without disturbing paint state.
    pub fn take_script_style_dirty(&mut self) -> (bool, Vec<u32>) {
        self.style_dirty.take_script()
    }

    /// Consume `(full_dirty, self_dirty_roots, child_list_dirty_roots)` for the script consumer.
    pub fn take_script_style_dirty_split(&mut self) -> (bool, Vec<u32>, Vec<u32>) {
        self.style_dirty.take_script_split()
    }

    /// Consume `(full_dirty, self_dirty_roots, child_list_dirty_details)` for the script consumer.
    pub fn take_script_style_dirty_detailed(
        &mut self,
    ) -> (bool, Vec<u32>, Vec<(u32, ChildListDirty)>) {
        self.style_dirty.take_script_detailed()
    }

    /// Return `true` when the paint consumer has unconsumed style changes.
    #[must_use]
    pub fn has_style_dirty(&self) -> bool {
        self.style_dirty.has_paint_dirty()
    }

    /// Return `true` when the script consumer has unconsumed style changes.
    #[must_use]
    pub fn has_script_style_dirty(&self) -> bool {
        self.style_dirty.has_script_dirty()
    }

    /// Return `true` when the paint consumer must perform a full restyle.
    #[must_use]
    pub fn is_style_full_dirty(&self) -> bool {
        self.style_dirty.is_paint_full_dirty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::NodeKind;

    #[test]
    fn script_and_paint_sets_are_independent_and_dedup() {
        let mut log = StyleDirtyLog::new();
        assert!(log.has_script_dirty());
        assert!(log.has_paint_dirty());

        // Initial full restyle consumed only by script; paint stays dirty.
        assert_eq!(log.take_script(), (true, Vec::new()));
        assert!(!log.has_script_dirty());
        assert!(log.has_paint_dirty());
        assert!(log.is_paint_full_dirty());

        // Individual roots marked after full restyle stay recorded for script.
        log.mark_dirty(42);
        log.mark_dirty(7);
        log.mark_dirty(7);
        assert_eq!(log.take_script(), (false, vec![7, 42]));
        assert_eq!(log.take_script(), (false, Vec::new()));
        assert_eq!(log.retained_len(), 0);

        // Paint still sees full restyle; consuming it clears paint state.
        assert_eq!(log.take_paint(), (true, Vec::new()));
        assert_eq!(log.retained_len(), 0);
        assert!(!log.has_paint_dirty());
        assert!(!log.has_script_dirty());
    }

    #[test]
    fn large_write_volume_stays_incremental_and_preserves_both_kinds() {
        let mut log = StyleDirtyLog::new();
        assert_eq!(log.take_script(), (true, Vec::new()));
        assert_eq!(log.take_paint(), (true, Vec::new()));

        let start_seq = log.style_change_seq();
        for slot in 0..10_500u32 {
            log.mark_dirty(slot);
            if slot % 2 == 0 {
                log.mark_child_list_dirty(slot);
            }
        }
        // Repeat writes to existing slots deduplicate in O(1) without overflow.
        for _ in 0..1_000 {
            log.mark_dirty(10);
            log.mark_child_list_dirty(10);
        }
        assert!(log.style_change_seq() > start_seq + 10_500);

        let (full, self_roots, child_list_roots) = log.take_script_split();
        assert!(!full, "must not fall back to full restyle on large writes");
        assert_eq!(self_roots.len(), 10_500);
        assert_eq!(child_list_roots.len(), 5_250);
        assert!(self_roots.binary_search(&10).is_ok());
        assert!(child_list_roots.binary_search(&10).is_ok());

        let (paint_full, paint_roots) = log.take_paint();
        assert!(!paint_full);
        assert_eq!(paint_roots.len(), 10_500);
        assert_eq!(log.retained_len(), 0);
    }

    #[test]
    fn disconnected_element_writes_add_no_dirty_entries() {
        let mut dom = SlabDom::new();
        dom.clear_style_dirty();
        let seq_before = dom.style_change_seq();

        let detached = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        if let Some(node) = dom.get_mut(detached) {
            node.set_attr("class", "on".to_owned());
        }
        dom.mark_style_dirty(detached);
        dom.mark_child_list_dirty(detached);

        assert!(!dom.has_script_style_dirty());
        assert!(!dom.has_style_dirty());
        assert_eq!(dom.style_change_seq(), seq_before);
        assert_eq!(dom.style_dirty.retained_len(), 0);

        // Inserting into the connected document marks the now-connected nodes.
        let doc = dom.document_slot();
        dom.append_child(doc, detached);
        assert!(dom.has_script_style_dirty());
        assert!(dom.has_style_dirty());
        assert!(dom.style_change_seq() > seq_before);
    }

    #[test]
    fn repeat_write_after_cursor_read_is_recorded() {
        let mut log = StyleDirtyLog::new();
        assert_eq!(log.take_script(), (true, Vec::new()));
        assert_eq!(log.take_paint(), (true, Vec::new()));

        log.mark_dirty(10);
        assert_eq!(log.take_script(), (false, vec![10]));
        log.mark_dirty(10);
        assert_eq!(log.take_script(), (false, vec![10]));
        assert_eq!(log.take_paint(), (false, vec![10]));
    }
}
