//! Unified per-frame pipeline state: cached box tree, retained display list, layer tree,
//! invalidation ring buffer, and stage timing counters.

use std::collections::VecDeque;

use crate::css::{StyleDamage, StyleMap, compute_style_damage};
use crate::geom::Rect;
use crate::layout::{CachedBoxTree, LayoutTree};

/// Maximum number of invalidation records retained per frame.
pub(crate) const MAX_INVALIDATION_LOG: usize = 256;

/// Single ordered paint operation recorded in the retained display list (zero-raster).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RetainedPaintOp {
    /// Zero-based paint order index.
    pub(crate) op_index: u32,
    /// Human-readable operation kind (`"box"`, `"text"`, `"control"`, `"redacted"`).
    pub(crate) kind: &'static str,
    /// Axis-aligned bounding rectangle in document CSS pixels.
    pub(crate) rect: Rect,
    /// Active clip stack depth.
    pub(crate) clip_depth: u16,
    /// Effective opacity (`0.0..=1.0`).
    pub(crate) opacity: f32,
    /// Whether this op represents redacted sensitive content.
    pub(crate) is_redacted: bool,
    /// Source DOM slot index.
    pub(crate) node_id: u32,
}

/// Single compositor layer record derived from the layout tree (zero-raster).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompositorLayerRecord {
    /// Unique layer identifier within the frame.
    pub(crate) layer_id: u64,
    /// Parent layer identifier (`None` for the root scrolling layer).
    pub(crate) parent_id: Option<u64>,
    /// Stacking / paint z-order.
    pub(crate) z_order: i32,
    /// Layer bounds in document CSS pixels.
    pub(crate) bounds: Rect,
    /// Current scroll offset `(x, y)` in CSS pixels.
    pub(crate) scroll_offset: (f32, f32),
    /// Backing surface dimensions `(width, height)` in CSS pixels.
    pub(crate) backing_size: (u32, u32),
    /// Whether this layer is a remote OOPIF hole.
    pub(crate) is_remote_hole: bool,
    /// Pending dirty rectangles awaiting rasterization.
    pub(crate) dirty_rects: Vec<Rect>,
}

/// Single invalidation event recorded in the bounded per-frame ring buffer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InvalidationRecord {
    /// Frame mutation sequence number at the time of invalidation.
    pub(crate) seq: u64,
    /// Trigger source (`"scroll"`, `"hover"`, `"focus"`, `"dom"`, `"style"`, `"resize"`).
    pub(crate) trigger: &'static str,
    /// Affected DOM slot index, if scoped to a node.
    pub(crate) slot: Option<u32>,
    /// Classified [`StyleDamage`] level.
    pub(crate) damage: StyleDamage,
    /// Number of layout boxes marked dirty (`0` for scroll and paint-only changes).
    pub(crate) boxes_marked: u32,
    /// Damage rectangle in CSS pixels, if known.
    pub(crate) damage_rect: Option<Rect>,
}

/// Per-frame pipeline stage timings and work counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PipelineTimings {
    /// Last style recompute duration in microseconds.
    pub(crate) style_us: u32,
    /// Last layout duration in microseconds.
    pub(crate) layout_us: u32,
    /// Last retained display-list rebuild duration in microseconds.
    pub(crate) paint_us: u32,
    /// Last rasterization duration in microseconds.
    pub(crate) raster_us: u32,
    /// Last script turn duration in microseconds.
    pub(crate) script_us: u32,
    /// Cumulative number of full/incremental layout runs executed on this frame.
    pub(crate) layout_runs: u64,
    /// Cumulative fragment cache hits.
    pub(crate) fragment_hits: u64,
    /// Cumulative fragment cache misses.
    pub(crate) fragment_misses: u64,
    /// Cumulative RGBA raster buffer allocations triggered by capture commands.
    pub(crate) raster_allocs: u64,
}

/// Unified pipeline state attached to [`super::frame_state::FrameState`].
#[derive(Debug, Default)]
pub(crate) struct PipelineState {
    /// Persistent cached box tree for incremental layout reuse.
    #[allow(dead_code)]
    pub(crate) cached_box_tree: Option<CachedBoxTree>,
    /// Retained display list derived from layout without rasterizing.
    pub(crate) retained_display_list: Vec<RetainedPaintOp>,
    /// Retained layer tree derived from layout and scroll offsets.
    pub(crate) layer_tree: Vec<CompositorLayerRecord>,
    /// Bounded ring buffer of recent invalidation events.
    pub(crate) invalidation_log: VecDeque<InvalidationRecord>,
    /// Stage timing and work counters.
    pub(crate) timings: PipelineTimings,
}

impl PipelineState {
    /// Push an invalidation record into the bounded ring buffer.
    pub(crate) fn record_invalidation(&mut self, entry: InvalidationRecord) {
        if self.invalidation_log.len() >= MAX_INVALIDATION_LOG {
            self.invalidation_log.pop_front();
        }
        self.invalidation_log.push_back(entry);
    }

    /// Update the root scrolling layer offset without invalidating layout.
    pub(crate) fn update_root_scroll(&mut self, scroll: (f32, f32), seq: u64) {
        if let Some(root) = self.layer_tree.first_mut() {
            root.scroll_offset = scroll;
        }
        self.record_invalidation(InvalidationRecord {
            seq,
            trigger: "scroll",
            slot: None,
            damage: StyleDamage::None,
            boxes_marked: 0,
            damage_rect: None,
        });
    }

    /// Record an element scroll update without invalidating layout.
    pub(crate) fn record_element_scroll(&mut self, slot: Option<u32>, seq: u64) {
        self.record_invalidation(InvalidationRecord {
            seq,
            trigger: "scroll",
            slot,
            damage: StyleDamage::None,
            boxes_marked: 0,
            damage_rect: None,
        });
    }

    /// Rebuild the zero-raster retained display list and layer tree from `layout`.
    pub(crate) fn sync_from_layout(&mut self, layout: &LayoutTree, styles: &StyleMap) {
        let start = std::time::Instant::now();
        self.retained_display_list.clear();
        let boxes = layout.boxes();
        for (idx, b) in boxes.iter().enumerate() {
            let style = styles.get(&b.slot_index);
            let opacity = style.map_or(1.0, |s| s.opacity);
            let is_redacted = b.is_sensitive;
            let kind = if is_redacted {
                "redacted"
            } else if b.is_text {
                "text"
            } else {
                "box"
            };
            self.retained_display_list.push(RetainedPaintOp {
                op_index: idx as u32,
                kind,
                rect: b.bounds,
                clip_depth: u16::from(b.clip_rect.is_some()),
                opacity,
                is_redacted,
                node_id: b.slot_index,
            });
        }
        let vp = layout.viewport;
        let root_layer = CompositorLayerRecord {
            layer_id: 0,
            parent_id: None,
            z_order: 0,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: vp.width,
                height: vp.height,
            },
            scroll_offset: (vp.scroll_x, vp.scroll_y),
            backing_size: (
                vp.width.max(1.0).round() as u32,
                vp.height.max(1.0).round() as u32,
            ),
            is_remote_hole: false,
            dirty_rects: Vec::new(),
        };
        self.layer_tree.clear();
        self.layer_tree.push(root_layer);
        self.timings.paint_us = start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
    }
}

/// Compute the maximum [`StyleDamage`] between `old` and `new` style maps.
#[must_use]
pub(crate) fn max_style_damage(old: &StyleMap, new: &StyleMap) -> (StyleDamage, Option<u32>, u32) {
    let mut max_damage = StyleDamage::None;
    let mut sample_slot = None;
    let mut changed = 0u32;
    for (slot, next) in new.iter() {
        let Some(prev) = old.get(&slot) else {
            max_damage = StyleDamage::Layout;
            sample_slot.get_or_insert(slot);
            changed = changed.saturating_add(1);
            continue;
        };
        let d = compute_style_damage(prev, next);
        if d != StyleDamage::None {
            changed = changed.saturating_add(1);
            sample_slot.get_or_insert(slot);
            max_damage = max_damage.merge(d);
        }
    }
    if old.len() != new.len() {
        max_damage = StyleDamage::Layout;
    }
    (max_damage, sample_slot, changed)
}
