//! Per-pass memoization tables shared across box-tree formatting contexts.

use std::sync::Arc;

use taffy::{LayoutInput, LayoutOutput, tree::Cache};

use crate::opentype_cache::FxHashMap;

use super::fc::{Fragment, SizingMode};
use super::positioned_fc::OutOfFlowEntry;
use super::tree::BoxId;

/// Per-layout-pass memoization state shared across block, flex/grid, inline, table, multicol,
/// positioned, and intrinsic-sizing code.
///
/// Prevents exponential `O(3^D)` re-layout when `taffy` probes nested flex/grid containers
/// multiple times (`ComputeSize` / `PerformLayout`) and turns repeated intrinsic width probes
/// into `O(1)` lookups.
#[derive(Default)]
pub(super) struct LayoutMemo {
    taffy_caches: FxHashMap<u32, Cache>,
    perform_fragments: FxHashMap<u32, Arc<Fragment>>,
    perform_oof: FxHashMap<u32, Arc<[OutOfFlowEntry]>>,
    intrinsic_widths: FxHashMap<(u32, u8), f32>,
}

impl LayoutMemo {
    /// Create an empty per-pass memo table.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Retrieve a cached `taffy` layout result for `box_id` and `input`.
    pub(super) fn taffy_cache_get(
        &self,
        box_id: BoxId,
        input: &LayoutInput,
    ) -> Option<LayoutOutput> {
        self.taffy_caches.get(&box_id.0)?.get(input)
    }

    /// Store a computed `taffy` layout result for `box_id` and `input`.
    pub(super) fn taffy_cache_store(
        &mut self,
        box_id: BoxId,
        input: &LayoutInput,
        output: LayoutOutput,
    ) {
        self.taffy_caches
            .entry(box_id.0)
            .or_default()
            .store(input, output);
    }

    /// Clear cached `taffy` results and the matching `PerformLayout` fragment for `box_id`.
    pub(super) fn taffy_cache_clear(&mut self, box_id: BoxId) {
        if let Some(cache) = self.taffy_caches.get_mut(&box_id.0) {
            cache.clear();
        }
        let _ = self.perform_fragments.remove(&box_id.0);
        let _ = self.perform_oof.remove(&box_id.0);
    }

    /// Store the latest `PerformLayout` fragment produced for `box_id`.
    pub(super) fn store_perform_fragment(&mut self, box_id: BoxId, fragment: Arc<Fragment>) {
        let _ = self.perform_fragments.insert(box_id.0, fragment);
    }

    /// Retrieve the latest `PerformLayout` fragment produced for `box_id`, if any.
    pub(super) fn get_perform_fragment(&self, box_id: BoxId) -> Option<&Arc<Fragment>> {
        self.perform_fragments.get(&box_id.0)
    }

    /// Store the deferred out-of-flow entries collected during the latest `PerformLayout` pass.
    pub(super) fn store_perform_oof(&mut self, box_id: BoxId, oof: Arc<[OutOfFlowEntry]>) {
        if oof.is_empty() {
            let _ = self.perform_oof.remove(&box_id.0);
        } else {
            let _ = self.perform_oof.insert(box_id.0, oof);
        }
    }

    /// Retrieve the deferred out-of-flow entries collected for `box_id`, if any.
    pub(super) fn get_perform_oof(&self, box_id: BoxId) -> Option<&Arc<[OutOfFlowEntry]>> {
        self.perform_oof.get(&box_id.0)
    }

    /// Look up a memoized intrinsic content width for `box_id` and `sizing_mode`.
    pub(super) fn get_intrinsic_width(
        &self,
        box_id: BoxId,
        sizing_mode: SizingMode,
    ) -> Option<f32> {
        self.intrinsic_widths
            .get(&(box_id.0, sizing_mode_key(sizing_mode)))
            .copied()
    }

    /// Memoize an intrinsic content width for `box_id` and `sizing_mode`.
    pub(super) fn store_intrinsic_width(
        &mut self,
        box_id: BoxId,
        sizing_mode: SizingMode,
        width: f32,
    ) {
        let _ = self
            .intrinsic_widths
            .insert((box_id.0, sizing_mode_key(sizing_mode)), width);
    }
}

#[inline]
fn sizing_mode_key(mode: SizingMode) -> u8 {
    match mode {
        SizingMode::MinContent => 0,
        SizingMode::MaxContent | SizingMode::Normal | SizingMode::FitContent => 1,
    }
}
