//! Incremental selector lookup index changelog types stored on [`crate::dom::SlabDom`].

/// Maximum queued incremental index events before falling back to a full rebuild.
pub const MAX_INDEX_EVENTS: usize = 256;

/// One incremental mutation affecting `DomLookupIndex`.
#[derive(Debug, Clone)]
pub enum DomIndexEvent {
    /// Element subtree rooted at the given slot was inserted into the connected document.
    SubtreeInserted(u32),
    /// Connected element with its former `(tag, id, class)` was removed from the document.
    ElementRemoved {
        /// Removed slot index.
        slot: u32,
        /// Former element tag name.
        tag: String,
        /// Former `id` attribute value.
        id: Option<String>,
        /// Former `class` attribute value.
        class: Option<String>,
    },
    /// Connected element changed its `id` attribute from `old`.
    IdChanged {
        /// Modified slot index.
        slot: u32,
        /// Previous `id` attribute value.
        old: Option<String>,
    },
    /// Connected element changed its `class` attribute from `old`.
    ClassChanged {
        /// Modified slot index.
        slot: u32,
        /// Previous `class` attribute value.
        old: Option<String>,
    },
}

/// Per-`SlabDom` changelog tracking incremental updates for `DomLookupIndex`.
#[derive(Debug, Clone)]
pub struct DomIndexTracker {
    /// Monotonic index changelog epoch.
    pub epoch: u64,
    /// Queued incremental events.
    pub events: Vec<DomIndexEvent>,
    /// Whether consumers must perform a full index rebuild.
    pub full_dirty: bool,
}

impl Default for DomIndexTracker {
    fn default() -> Self {
        Self {
            epoch: 0,
            events: Vec::new(),
            full_dirty: true,
        }
    }
}
