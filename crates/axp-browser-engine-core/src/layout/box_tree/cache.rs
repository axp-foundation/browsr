//! Kept fragment caching, relayout-boundary dirty marking, and persistent [`CachedBoxTree`].

use std::sync::Arc;

use crate::css::{ComputedStyle, Length, StyleMap};
use crate::dom::SlabDom;

use super::block_fc::layout_box_tree_cached;
use super::build::{PseudoStyleMap, build_box_tree, build_box_tree_with_pseudos};
use super::damage::{StyleDamage, compute_style_damage};
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::tree::{BoxId, BoxTree, LayoutBoxNode};

/// Cached layout output paired with the exact inputs that produced it.
#[derive(Debug, Clone)]
pub struct CachedFragment {
    /// Constraint space used to lay out the box.
    pub space: ConstraintSpace,
    /// Parent-resolved border-box width, if any.
    pub known_w: Option<f32>,
    /// Parent-resolved border-box height, if any.
    pub known_h: Option<f32>,
    /// Shared laid-out fragment so cache hits return in `O(1)` without deep copying.
    pub fragment: Arc<Fragment>,
}

impl CachedFragment {
    fn matches(
        &self,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
    ) -> bool {
        let (kw, kh) = known_size.unwrap_or((None, None));
        self.space == space && self.known_w == kw && self.known_h == kh
    }
}

/// Arena-indexed cache of kept [`Fragment`]s and per-box dirty flags.
#[derive(Debug, Clone, Default)]
pub struct FragmentCache {
    entries: Vec<Option<CachedFragment>>,
    dirty: Vec<bool>,
    /// Number of full box layouts executed since the last [`Self::reset_stats`].
    pub relayout_count: u64,
    /// Number of kept fragment hits served in `O(1)` since the last [`Self::reset_stats`].
    pub cache_hits: u64,
}

impl FragmentCache {
    /// Create an empty fragment cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a fragment cache pre-sized for `box_count` boxes (all initially dirty).
    #[must_use]
    pub fn with_box_count(box_count: usize) -> Self {
        Self {
            entries: vec![None; box_count],
            dirty: vec![true; box_count],
            relayout_count: 0,
            cache_hits: 0,
        }
    }

    /// Ensure the cache arrays can index `box_count` boxes, marking new slots dirty.
    pub fn ensure_capacity(&mut self, box_count: usize) {
        if self.entries.len() < box_count {
            self.entries.resize(box_count, None);
        }
        if self.dirty.len() < box_count {
            self.dirty.resize(box_count, true);
        }
    }

    /// Drop all cached fragments and mark every slot dirty.
    pub fn clear(&mut self) {
        self.entries.fill(None);
        self.dirty.fill(true);
    }

    /// Reset layout and cache-hit telemetry counters.
    pub fn reset_stats(&mut self) {
        self.relayout_count = 0;
        self.cache_hits = 0;
    }

    /// Return `true` when `box_id` is marked dirty or not yet tracked.
    #[must_use]
    pub fn is_dirty(&self, box_id: BoxId) -> bool {
        self.dirty.get(box_id.index()).copied().unwrap_or(true)
    }

    /// Mark a single box dirty without walking its ancestors.
    pub fn mark_dirty_single(&mut self, box_id: BoxId) {
        let idx = box_id.index();
        if idx >= self.dirty.len() {
            self.ensure_capacity(idx + 1);
        }
        if let Some(flag) = self.dirty.get_mut(idx) {
            *flag = true;
        }
    }

    /// Return the kept fragment for `box_id` if clean, input-matched, and free of incoming floats.
    pub fn get_if_clean(
        &mut self,
        box_id: BoxId,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
        has_incoming_floats: bool,
    ) -> Option<Arc<Fragment>> {
        if has_incoming_floats || self.is_dirty(box_id) {
            return None;
        }
        let entry = self.entries.get(box_id.index())?.as_ref()?;
        if !entry.matches(space, known_size) {
            return None;
        }
        self.cache_hits = self.cache_hits.saturating_add(1);
        Some(Arc::clone(&entry.fragment))
    }

    /// Store `fragment` for `box_id`, clear its dirty flag, and return the shared `Arc`.
    pub fn store(
        &mut self,
        box_id: BoxId,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
        fragment: Fragment,
    ) -> Arc<Fragment> {
        let idx = box_id.index();
        if idx >= self.entries.len() {
            self.ensure_capacity(idx + 1);
        }
        let (known_w, known_h) = known_size.unwrap_or((None, None));
        let arc = Arc::new(fragment);
        if let Some(slot) = self.entries.get_mut(idx) {
            *slot = Some(CachedFragment {
                space,
                known_w,
                known_h,
                fragment: Arc::clone(&arc),
            });
        }
        if let Some(flag) = self.dirty.get_mut(idx) {
            *flag = false;
        }
        arc
    }

    /// Increment the relayout counter for telemetry and tests.
    pub fn record_relayout(&mut self) {
        self.relayout_count = self.relayout_count.saturating_add(1);
    }

    /// Return the currently stored fragment for `box_id`, regardless of dirty state.
    #[must_use]
    pub fn get_cached_fragment(&self, box_id: BoxId) -> Option<&Arc<Fragment>> {
        self.entries
            .get(box_id.index())?
            .as_ref()
            .map(|e| &e.fragment)
    }
}

/// Return `true` when `node` acts as a relayout boundary.
///
/// A box is a relayout boundary when it has a fixed explicit pixel `width` and `height`
/// and establishes an independent formatting context (`is_bfc`, non-`visible` overflow,
/// or `contain: layout size` / `strict`).
#[must_use]
pub fn is_relayout_boundary(node: &LayoutBoxNode, style: &ComputedStyle) -> bool {
    let fixed_size = matches!(style.width, Length::Px(_)) && matches!(style.height, Length::Px(_));
    if !fixed_size {
        return false;
    }
    node.is_bfc || style.clips_overflow() || has_layout_size_containment(style)
}

fn has_layout_size_containment(style: &ComputedStyle) -> bool {
    let Some(raw) = style.rare.as_deref().and_then(|r| r.get("contain")) else {
        return false;
    };
    let mut has_layout = false;
    let mut has_size = false;
    for token in raw.split_ascii_whitespace() {
        if token.eq_ignore_ascii_case("strict") {
            return true;
        }
        if token.eq_ignore_ascii_case("layout") {
            has_layout = true;
        } else if token.eq_ignore_ascii_case("size") {
            has_size = true;
        }
    }
    has_layout && has_size
}

/// Mark `box_id` dirty and walk upward marking ancestors until a relayout boundary or root.
///
/// The boundary box itself is marked dirty, but propagation stops above it because its
/// outer geometry cannot change in response to descendant mutations.
///
/// Returns the number of boxes marked dirty.
pub fn mark_box_dirty(
    tree: &BoxTree,
    cache: &mut FragmentCache,
    styles: &StyleMap,
    box_id: BoxId,
) -> usize {
    cache.ensure_capacity(tree.len());
    let default_style = ComputedStyle::default();
    let mut current = Some(box_id);
    let mut marked = 0usize;

    while let Some(id) = current {
        cache.mark_dirty_single(id);
        marked += 1;
        let Some(node) = tree.get(id) else {
            break;
        };
        let style = node
            .dom_slot
            .and_then(|s| styles.get(&s))
            .unwrap_or(&default_style);
        if is_relayout_boundary(node, style) {
            break;
        }
        current = node.parent;
    }
    marked
}

/// Persistent box tree paired with its incremental [`FragmentCache`].
#[derive(Debug, Clone)]
pub struct CachedBoxTree {
    /// Arena-backed layout box tree.
    pub tree: BoxTree,
    /// Per-box kept fragments and dirty flags.
    pub cache: FragmentCache,
}

impl CachedBoxTree {
    /// Build a new [`CachedBoxTree`] from `dom` and `styles`.
    #[must_use]
    pub fn build(dom: &SlabDom, styles: &StyleMap) -> Self {
        let tree = build_box_tree(dom, styles);
        let cache = FragmentCache::with_box_count(tree.len());
        Self { tree, cache }
    }

    /// Build a new [`CachedBoxTree`] including external pseudo-element styles.
    #[must_use]
    pub fn build_with_pseudos(
        dom: &SlabDom,
        styles: &StyleMap,
        pseudo_styles: Option<&PseudoStyleMap>,
    ) -> Self {
        let tree = build_box_tree_with_pseudos(dom, styles, pseudo_styles);
        let cache = FragmentCache::with_box_count(tree.len());
        Self { tree, cache }
    }

    /// Classify a style change on `dom_slot` and invalidate layout only when needed.
    ///
    /// [`StyleDamage::None`] and [`StyleDamage::PaintOnly`] leave the fragment cache intact.
    pub fn apply_style_change(
        &mut self,
        dom_slot: u32,
        old_style: &ComputedStyle,
        new_style: &ComputedStyle,
        styles: &StyleMap,
    ) -> StyleDamage {
        let damage = compute_style_damage(old_style, new_style);
        if damage.needs_reposition()
            && let Some(box_id) = self.tree.box_for_slot(dom_slot)
        {
            let _ = mark_box_dirty(&self.tree, &mut self.cache, styles, box_id);
        }
        damage
    }

    /// Mark `box_id` and its ancestors (up to the nearest relayout boundary) dirty.
    pub fn mark_box_dirty(&mut self, box_id: BoxId, styles: &StyleMap) -> usize {
        mark_box_dirty(&self.tree, &mut self.cache, styles, box_id)
    }

    /// Mark the primary box for `dom_slot` dirty, if present in the box tree.
    pub fn mark_slot_dirty(&mut self, dom_slot: u32, styles: &StyleMap) -> usize {
        let Some(box_id) = self.tree.box_for_slot(dom_slot) else {
            return 0;
        };
        mark_box_dirty(&self.tree, &mut self.cache, styles, box_id)
    }

    /// Lay out the tree reusing kept fragments for every clean, unchanged subtree.
    #[must_use]
    pub fn layout(&mut self, styles: &StyleMap, space: ConstraintSpace) -> Option<PlacedChild> {
        layout_box_tree_cached(&self.tree, styles, space, &mut self.cache)
    }

    /// Rebuild the underlying box tree and reset all kept fragments.
    pub fn rebuild(&mut self, dom: &SlabDom, styles: &StyleMap) {
        self.tree = build_box_tree(dom, styles);
        self.cache = FragmentCache::with_box_count(self.tree.len());
    }
}
