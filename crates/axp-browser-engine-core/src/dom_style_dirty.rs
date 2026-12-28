//! Append-only (compacted) style-dirty log with independent script and paint cursors.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::dom::SlabDom;

/// Maximum retained incremental style-dirty entries before older entries are
/// evicted (forcing lagging readers to perform a full restyle).
const MAX_DIRTY_LOG_ENTRIES: usize = 2048;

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

#[derive(Clone, Copy)]
enum DirtyCursor {
    Script,
    Paint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirtyKind {
    /// Node's own attributes, class, style, text, or state changed.
    SelfDirty,
    /// Node's child list changed without mutating its own attributes or style.
    ChildList,
}

/// Monotonic changed-nodes log shared by two independent consumers:
/// - `script_cursor`: used by JS layout/style queries (`doc_layout_cache`).
/// - `paint_cursor`: used by drawing/host repaints (`frame_state`).
#[derive(Debug, Clone)]
pub(crate) struct StyleDirtyLog {
    style_change_seq: u64,
    full_restyle_seq: u64,
    dropped_through_seq: u64,
    script_cursor: u64,
    paint_cursor: u64,
    entries: Vec<(u64, u32, DirtyKind)>,
}

impl Default for StyleDirtyLog {
    fn default() -> Self {
        Self::new()
    }
}

impl StyleDirtyLog {
    pub(crate) fn new() -> Self {
        // Start at seq=1 with full_restyle_seq=1 and both cursors at 0 so each
        // consumer performs an initial full restyle before incremental updates.
        Self {
            style_change_seq: 1,
            full_restyle_seq: 1,
            dropped_through_seq: 0,
            script_cursor: 0,
            paint_cursor: 0,
            entries: Vec::new(),
        }
    }

    pub(crate) fn style_change_seq(&self) -> u64 {
        self.style_change_seq
    }

    pub(crate) fn mark_dirty(&mut self, slot: u32) {
        self.mark_entry(slot, DirtyKind::SelfDirty);
    }

    pub(crate) fn mark_child_list_dirty(&mut self, slot: u32) {
        self.mark_entry(slot, DirtyKind::ChildList);
    }

    fn mark_entry(&mut self, slot: u32, kind: DirtyKind) {
        // Coalesce consecutive writes to the same slot only if neither cursor
        // has already consumed the previous entry for that slot.
        if let Some(&mut (last_seq, last_slot, ref mut last_kind)) = self.entries.last_mut()
            && last_slot == slot
            && self.script_cursor < last_seq
            && self.paint_cursor < last_seq
        {
            if kind == DirtyKind::SelfDirty {
                *last_kind = DirtyKind::SelfDirty;
            }
            return;
        }
        let seq = self.style_change_seq.wrapping_add(1);
        self.style_change_seq = seq;
        self.entries.push((seq, slot, kind));
        if self.entries.len() > MAX_DIRTY_LOG_ENTRIES {
            self.evict_oldest();
        }
    }

    pub(crate) fn mark_full_dirty(&mut self) {
        let seq = self.style_change_seq.wrapping_add(1);
        self.style_change_seq = seq;
        self.full_restyle_seq = seq;
        // Every cursor strictly below `seq` will now run a full restyle anyway,
        // so retaining earlier incremental entries is unnecessary.
        self.entries.clear();
    }

    pub(crate) fn clear_all(&mut self) {
        self.entries.clear();
        self.script_cursor = self.style_change_seq;
        self.paint_cursor = self.style_change_seq;
    }

    pub(crate) fn take_paint(&mut self) -> (bool, Vec<u32>) {
        self.take_for_cursor(DirtyCursor::Paint)
    }

    pub(crate) fn take_script(&mut self) -> (bool, Vec<u32>) {
        self.take_for_cursor(DirtyCursor::Script)
    }

    pub(crate) fn take_script_split(&mut self) -> (bool, Vec<u32>, Vec<u32>) {
        self.take_for_cursor_split(DirtyCursor::Script)
    }

    pub(crate) fn has_paint_dirty(&self) -> bool {
        self.paint_cursor != self.style_change_seq
    }

    pub(crate) fn has_script_dirty(&self) -> bool {
        self.script_cursor != self.style_change_seq
    }

    pub(crate) fn is_paint_full_dirty(&self) -> bool {
        self.cursor_needs_full(self.paint_cursor)
    }

    #[cfg(test)]
    pub(crate) fn retained_len(&self) -> usize {
        self.entries.len()
    }

    fn cursor_value(&self, cursor: DirtyCursor) -> u64 {
        match cursor {
            DirtyCursor::Script => self.script_cursor,
            DirtyCursor::Paint => self.paint_cursor,
        }
    }

    fn set_cursor_value(&mut self, cursor: DirtyCursor, seq: u64) {
        match cursor {
            DirtyCursor::Script => self.script_cursor = seq,
            DirtyCursor::Paint => self.paint_cursor = seq,
        }
    }

    fn cursor_needs_full(&self, cursor_seq: u64) -> bool {
        cursor_seq < self.full_restyle_seq || cursor_seq < self.dropped_through_seq
    }

    fn take_for_cursor(&mut self, cursor: DirtyCursor) -> (bool, Vec<u32>) {
        let (full, mut self_roots, child_list_roots) = self.take_for_cursor_split(cursor);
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

    fn take_for_cursor_split(&mut self, cursor: DirtyCursor) -> (bool, Vec<u32>, Vec<u32>) {
        let c = self.cursor_value(cursor);
        if c == self.style_change_seq {
            return (false, Vec::new(), Vec::new());
        }
        let full = self.cursor_needs_full(c);
        let mut self_roots = Vec::new();
        let mut child_list_roots = Vec::new();
        if !full {
            let start = self.entries.partition_point(|&(seq, _, _)| seq <= c);
            for &(_, slot, kind) in &self.entries[start..] {
                match kind {
                    DirtyKind::SelfDirty => self_roots.push(slot),
                    DirtyKind::ChildList => child_list_roots.push(slot),
                }
            }
            if self_roots.len() > 1 {
                self_roots.sort_unstable();
                self_roots.dedup();
            }
            if !child_list_roots.is_empty() {
                child_list_roots.sort_unstable();
                child_list_roots.dedup();
                if !self_roots.is_empty() {
                    child_list_roots.retain(|s| self_roots.binary_search(s).is_err());
                }
            }
        }
        self.set_cursor_value(cursor, self.style_change_seq);
        self.compact();
        (full, self_roots, child_list_roots)
    }

    fn compact(&mut self) {
        let min_cursor = self.script_cursor.min(self.paint_cursor);
        let drop_count = self
            .entries
            .partition_point(|&(seq, _, _)| seq <= min_cursor);
        if drop_count == self.entries.len() {
            self.entries.clear();
        } else if drop_count > 0 {
            self.entries.drain(..drop_count);
        }
    }

    fn evict_oldest(&mut self) {
        self.compact();
        if self.entries.len() <= MAX_DIRTY_LOG_ENTRIES {
            return;
        }
        let excess = self.entries.len() - MAX_DIRTY_LOG_ENTRIES;
        if let Some(&(last_dropped_seq, _, _)) = self.entries.get(excess.saturating_sub(1)) {
            self.dropped_through_seq = self.dropped_through_seq.max(last_dropped_seq);
        }
        self.entries.drain(..excess);
    }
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

    /// Record `slot_index` on the shared style-dirty log for both script and paint readers.
    pub fn mark_style_dirty(&mut self, slot_index: u32) {
        self.style_dirty.mark_dirty(slot_index);
    }

    /// Record that `slot_index`'s child list changed without mutating its own attributes or style.
    pub fn mark_child_list_dirty(&mut self, slot_index: u32) {
        self.style_dirty.mark_child_list_dirty(slot_index);
    }

    /// Force both script and paint readers to perform a full restyle on their next sync.
    pub fn mark_full_style_dirty(&mut self) {
        self.style_dirty.mark_full_dirty();
    }

    /// Advance both script and paint cursors to the current sequence and clear retained entries.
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

    #[test]
    fn script_and_paint_cursors_are_independent_and_compact() {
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
        assert!(log.retained_len() >= 2);

        // Paint still sees full restyle; consuming it compacts the log.
        assert_eq!(log.take_paint(), (true, Vec::new()));
        assert_eq!(log.retained_len(), 0);
        assert!(!log.has_paint_dirty());
        assert!(!log.has_script_dirty());
    }

    #[test]
    fn overflow_forces_lagging_cursor_full_while_fast_cursor_stays_incremental() {
        let mut log = StyleDirtyLog::new();
        assert_eq!(log.take_script(), (true, Vec::new()));
        assert_eq!(log.take_paint(), (true, Vec::new()));

        // Bulk insert exceeds MAX_DIRTY_LOG_ENTRIES.
        for slot in 0..(MAX_DIRTY_LOG_ENTRIES as u32 + 50) {
            log.mark_dirty(slot);
        }
        // Both readers fell behind the evicted range.
        assert_eq!(log.take_script(), (true, Vec::new()));

        // Now script reads incrementally after one more change while paint lags.
        log.mark_dirty(9999);
        assert_eq!(log.take_script(), (false, vec![9999]));
        assert_eq!(log.take_paint(), (true, Vec::new()));
        assert_eq!(log.retained_len(), 0);
    }

    #[test]
    fn coalescing_does_not_hide_repeat_write_after_cursor_read() {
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
