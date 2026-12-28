//! Per-consumer style-dirty sets with independent script and paint state.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::SlabDom;
use crate::js::dom_index::FxHashSet;

/// Unique per-[`SlabDom`] instance identifier.
///
/// Allocates a fresh ID on [`Clone`] so cloned DOMs never collide in
/// `style_epoch`-keyed stylesheet caches.
#[derive(Debug)]
pub(crate) struct DomInstanceId(u64);

impl DomInstanceId {
    pub(crate) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn get(&self) -> u64 {
        self.0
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
pub(crate) struct StyleDirtyLog {
    style_change_seq: u64,
    script_self: FxHashSet<u32>,
    script_child_list: FxHashSet<u32>,
    script_full: bool,
    paint_self: FxHashSet<u32>,
    paint_child_list: FxHashSet<u32>,
    paint_full: bool,
}

impl Default for StyleDirtyLog {
    fn default() -> Self {
        Self::new()
    }
}

impl StyleDirtyLog {
    pub(crate) fn new() -> Self {
        // Start with both consumers flagged full so each performs an initial
        // full restyle before incremental updates.
        Self {
            style_change_seq: 1,
            script_self: FxHashSet::default(),
            script_child_list: FxHashSet::default(),
            script_full: true,
            paint_self: FxHashSet::default(),
            paint_child_list: FxHashSet::default(),
            paint_full: true,
        }
    }

    pub(crate) fn style_change_seq(&self) -> u64 {
        self.style_change_seq
    }

    pub(crate) fn mark_dirty(&mut self, slot: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_self.insert(slot);
        }
        if !self.paint_full {
            self.paint_self.insert(slot);
        }
    }

    pub(crate) fn mark_child_list_dirty(&mut self, slot: u32) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        if !self.script_full {
            self.script_child_list.insert(slot);
        }
        if !self.paint_full {
            self.paint_child_list.insert(slot);
        }
    }

    pub(crate) fn mark_full_dirty(&mut self) {
        self.style_change_seq = self.style_change_seq.wrapping_add(1);
        self.script_full = true;
        self.script_self.clear();
        self.script_child_list.clear();
        self.paint_full = true;
        self.paint_self.clear();
        self.paint_child_list.clear();
    }

    pub(crate) fn clear_all(&mut self) {
        self.script_full = false;
        self.script_self.clear();
        self.script_child_list.clear();
        self.paint_full = false;
        self.paint_self.clear();
        self.paint_child_list.clear();
    }

    pub(crate) fn take_paint(&mut self) -> (bool, Vec<u32>) {
        let (full, self_roots, child_list_roots) = take_consumer_split(
            &mut self.paint_full,
            &mut self.paint_self,
            &mut self.paint_child_list,
        );
        merge_taken(full, self_roots, child_list_roots)
    }

    pub(crate) fn take_script(&mut self) -> (bool, Vec<u32>) {
        let (full, self_roots, child_list_roots) = self.take_script_split();
        merge_taken(full, self_roots, child_list_roots)
    }

    pub(crate) fn take_script_split(&mut self) -> (bool, Vec<u32>, Vec<u32>) {
        take_consumer_split(
            &mut self.script_full,
            &mut self.script_self,
            &mut self.script_child_list,
        )
    }

    pub(crate) fn has_paint_dirty(&self) -> bool {
        self.paint_full || !self.paint_self.is_empty() || !self.paint_child_list.is_empty()
    }

    pub(crate) fn has_script_dirty(&self) -> bool {
        self.script_full || !self.script_self.is_empty() || !self.script_child_list.is_empty()
    }

    pub(crate) fn is_paint_full_dirty(&self) -> bool {
        self.paint_full
    }

    #[cfg(test)]
    pub(crate) fn retained_len(&self) -> usize {
        self.script_self.len()
            + self.script_child_list.len()
            + self.paint_self.len()
            + self.paint_child_list.len()
    }
}

fn take_consumer_split(
    full: &mut bool,
    self_set: &mut FxHashSet<u32>,
    child_list_set: &mut FxHashSet<u32>,
) -> (bool, Vec<u32>, Vec<u32>) {
    if *full {
        *full = false;
        self_set.clear();
        child_list_set.clear();
        return (true, Vec::new(), Vec::new());
    }
    let mut self_roots: Vec<u32> = self_set.drain().collect();
    let mut child_list_roots: Vec<u32> = child_list_set.drain().collect();
    if self_roots.len() > 1 {
        self_roots.sort_unstable();
    }
    if child_list_roots.len() > 1 {
        child_list_roots.sort_unstable();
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
    pub(crate) fn instance_id(&self) -> u64 {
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
    pub(crate) fn form_named_epoch_handle(&self) -> std::sync::Arc<AtomicU64> {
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

    /// Record that connected `slot_index`'s child list changed without mutating its own style.
    pub fn mark_child_list_dirty(&mut self, slot_index: u32) {
        if self.is_connected(slot_index) {
            self.style_dirty.mark_child_list_dirty(slot_index);
        }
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
