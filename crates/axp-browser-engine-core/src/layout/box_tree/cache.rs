//! Kept fragment caching, relayout-boundary dirty marking, and persistent [`CachedBoxTree`].

use std::collections::HashSet;
use std::sync::Arc;

use crate::css::{ComputedStyle, Float, Length, StyleMap};
use crate::dom::SlabDom;
use crate::images::DecodedImageCache;

use super::block_fc::{FontContext, layout_box_tree_impl};
use super::build::{
    PseudoStyleMap, build_box_tree, build_box_tree_with_pseudos, build_box_tree_with_resources,
};
use super::damage::{StyleDamage, compute_style_damage};
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode};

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

/// Cached `ComputeSize` output paired with the exact inputs that produced it.
#[derive(Debug, Clone)]
struct CachedMeasure {
    space: ConstraintSpace,
    known_w: Option<f32>,
    known_h: Option<f32>,
    width: f32,
    height: f32,
    baseline: Option<f32>,
}

impl CachedMeasure {
    fn matches(
        &self,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
    ) -> bool {
        let (kw, kh) = known_size.unwrap_or((None, None));
        self.space == space && self.known_w == kw && self.known_h == kh
    }
}

const MAX_CACHED_MEASURES_PER_BOX: usize = 4;

/// Arena-indexed cache of kept [`Fragment`]s and per-box dirty flags.
#[derive(Debug, Clone, Default)]
pub struct FragmentCache {
    entries: Vec<Option<CachedFragment>>,
    measures: Vec<Vec<CachedMeasure>>,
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
            measures: vec![Vec::new(); box_count],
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
        if self.measures.len() < box_count {
            self.measures.resize_with(box_count, Vec::new);
        }
        if self.dirty.len() < box_count {
            self.dirty.resize(box_count, true);
        }
    }

    /// Drop all cached fragments and mark every slot dirty.
    pub fn clear(&mut self) {
        self.entries.fill(None);
        for slot in &mut self.measures {
            slot.clear();
        }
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
        if let Some(slot) = self.measures.get_mut(idx) {
            slot.clear();
        }
    }

    /// Return a cached `ComputeSize` result for `box_id` when clean and input-matched.
    pub fn get_measure_if_clean(
        &mut self,
        box_id: BoxId,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
    ) -> Option<Fragment> {
        if self.is_dirty(box_id) {
            return None;
        }
        let m = self
            .measures
            .get(box_id.index())?
            .iter()
            .find(|m| m.matches(space, known_size))?;
        self.cache_hits = self.cache_hits.saturating_add(1);
        Some(Fragment {
            width: m.width,
            height: m.height,
            baseline: m.baseline,
            ..Fragment::default()
        })
    }

    /// Record a `ComputeSize` result for `box_id` (read back only when `!self.is_dirty(box_id)`).
    pub fn store_measure(
        &mut self,
        box_id: BoxId,
        space: ConstraintSpace,
        known_size: Option<(Option<f32>, Option<f32>)>,
        width: f32,
        height: f32,
        baseline: Option<f32>,
    ) {
        let idx = box_id.index();
        if idx >= self.measures.len() {
            self.ensure_capacity(idx + 1);
        }
        let (known_w, known_h) = known_size.unwrap_or((None, None));
        let Some(slot) = self.measures.get_mut(idx) else {
            return;
        };
        if let Some(existing) = slot.iter_mut().find(|m| m.matches(space, known_size)) {
            existing.width = width;
            existing.height = height;
            existing.baseline = baseline;
            return;
        }
        if slot.len() >= MAX_CACHED_MEASURES_PER_BOX {
            let _ = slot.remove(0);
        }
        slot.push(CachedMeasure {
            space,
            known_w,
            known_h,
            width,
            height,
            baseline,
        });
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

    /// Increment the cache-hit counter by `count` for preserved sibling fragments.
    pub(super) fn record_cache_hits(&mut self, count: u64) {
        self.cache_hits = self.cache_hits.saturating_add(count);
    }

    /// Return the currently stored fragment for `box_id`, regardless of dirty state.
    #[must_use]
    pub fn get_cached_fragment(&self, box_id: BoxId) -> Option<&Arc<Fragment>> {
        self.entries
            .get(box_id.index())?
            .as_ref()
            .map(|e| &e.fragment)
    }

    /// Return the stored [`CachedFragment`] for `box_id` when it is marked clean.
    #[must_use]
    pub fn get_clean_entry(&self, box_id: BoxId) -> Option<&CachedFragment> {
        if self.is_dirty(box_id) {
            return None;
        }
        self.entries.get(box_id.index())?.as_ref()
    }

    /// Store a pre-built [`CachedFragment`] for `box_id` and mark it clean.
    pub fn store_cached(&mut self, box_id: BoxId, cached: CachedFragment) {
        let idx = box_id.index();
        if idx >= self.entries.len() {
            self.ensure_capacity(idx + 1);
        }
        if let Some(slot) = self.entries.get_mut(idx) {
            *slot = Some(cached);
        }
        if let Some(flag) = self.dirty.get_mut(idx) {
            *flag = false;
        }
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

/// Return `true` when an in-flow block with `width: auto` and definite pixel `height`
/// fills its block parent's width and isolates floats/margins, acting as a relayout boundary.
fn is_parent_width_constrained_boundary(
    tree: &BoxTree,
    node: &LayoutBoxNode,
    style: &ComputedStyle,
) -> bool {
    if !matches!(style.width, Length::Auto) || !matches!(style.height, Length::Px(_)) {
        return false;
    }
    if node.kind != BoxKind::Block || node.float != Float::None || node.out_of_flow.is_some() {
        return false;
    }
    if !node.is_bfc {
        return false;
    }
    if !(style.clips_overflow() || has_boundary_containment(style)) {
        return false;
    }
    let Some(parent_id) = node.parent else {
        return false;
    };
    tree.get(parent_id)
        .is_some_and(|p| p.formatting_context == FormattingContext::Block)
}

fn has_boundary_containment(style: &ComputedStyle) -> bool {
    if style.contain_size {
        return true;
    }
    let Some(raw) = style.rare.as_deref().and_then(|r| r.get("contain")) else {
        return false;
    };
    raw.split_ascii_whitespace().any(|token| {
        token.eq_ignore_ascii_case("strict")
            || token.eq_ignore_ascii_case("layout")
            || token.eq_ignore_ascii_case("size")
    })
}

fn has_layout_size_containment(style: &ComputedStyle) -> bool {
    if style.contain_size {
        return true;
    }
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

/// Return `true` when two fragments share identical outer geometry, overflow, and collapsed margins.
#[must_use]
pub(super) fn fragments_have_same_outer_geometry(a: &Fragment, b: &Fragment) -> bool {
    a.width.to_bits() == b.width.to_bits()
        && a.height.to_bits() == b.height.to_bits()
        && a.baseline.map(f32::to_bits) == b.baseline.map(f32::to_bits)
        && a.overflow_width.to_bits() == b.overflow_width.to_bits()
        && a.overflow_height.to_bits() == b.overflow_height.to_bits()
        && a.margin_collapsed_top.to_bits() == b.margin_collapsed_top.to_bits()
        && a.margin_collapsed_bottom.to_bits() == b.margin_collapsed_bottom.to_bits()
}

/// Return the unchanged trailing [`PlacedChild`] slice when `new_pc` preserves the
/// outer geometry and offsets of its previous fragment and every remaining sibling
/// in `rest_tree` is clean, in-flow, non-float, and shares its cached `Arc<Fragment>`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(super) fn reusable_tail_after_dirty_child<'a>(
    tree: &BoxTree,
    cache: &FragmentCache,
    prev_frag: &'a Fragment,
    placed_idx: usize,
    cid: BoxId,
    new_pc: &PlacedChild,
    rest_tree: &[BoxId],
    child_space: ConstraintSpace,
) -> Option<&'a [PlacedChild]> {
    let prev_pc = prev_frag.children.get(placed_idx)?;
    if prev_pc.box_id != cid
        || new_pc.x.to_bits() != prev_pc.x.to_bits()
        || new_pc.y.to_bits() != prev_pc.y.to_bits()
        || !fragments_have_same_outer_geometry(&prev_pc.fragment, &new_pc.fragment)
    {
        return None;
    }
    let rest_prev = prev_frag.children.get(placed_idx + 1..)?;
    tail_siblings_reusable(tree, cache, rest_tree, rest_prev, child_space).then_some(rest_prev)
}

/// Return `true` when every remaining child in `rest_tree` matches `rest_prev`,
/// is in-flow, non-float, clean, and points to the exact same cached `Arc<Fragment>`.
#[must_use]
pub(super) fn tail_siblings_reusable(
    tree: &BoxTree,
    cache: &FragmentCache,
    rest_tree: &[BoxId],
    rest_prev: &[PlacedChild],
    child_space: ConstraintSpace,
) -> bool {
    if rest_tree.len() != rest_prev.len() {
        return false;
    }
    for (&cid, prev_pc) in rest_tree.iter().zip(rest_prev.iter()) {
        if prev_pc.box_id != cid {
            return false;
        }
        let Some(node) = tree.get(cid) else {
            return false;
        };
        if node.out_of_flow.is_some() || node.float != Float::None {
            return false;
        }
        let Some(entry) = cache.get_clean_entry(cid) else {
            return false;
        };
        if entry.known_w.is_some()
            || entry.known_h.is_some()
            || entry.space != child_space
            || !Arc::ptr_eq(&entry.fragment, &prev_pc.fragment)
        {
            return false;
        }
    }
    true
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
        if is_relayout_boundary(node, style)
            || is_parent_width_constrained_boundary(tree, node, style)
        {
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

    /// Build a new [`CachedBoxTree`] with optional pseudo-element styles and image cache.
    #[must_use]
    pub(crate) fn build_with_resources(
        dom: &SlabDom,
        styles: &StyleMap,
        pseudo_styles: Option<&PseudoStyleMap>,
        images: Option<&DecodedImageCache>,
        base_url: Option<&str>,
    ) -> Self {
        let tree = build_box_tree_with_resources(dom, styles, pseudo_styles, images, base_url);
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

    /// Return whether `dom_slot` currently has a primary box in this box tree.
    #[must_use]
    pub fn has_box_for_slot(&self, dom_slot: u32) -> bool {
        self.tree.box_for_slot(dom_slot).is_some()
    }

    /// Mark the primary box for `dom_slot` dirty, if present in the box tree.
    pub fn mark_slot_dirty(&mut self, dom_slot: u32, styles: &StyleMap) -> usize {
        let Some(box_id) = self.tree.box_for_slot(dom_slot) else {
            return 0;
        };
        mark_box_dirty(&self.tree, &mut self.cache, styles, box_id)
    }

    /// Mark the primary box for `dom_slot` and every ancestor up to root dirty.
    pub fn mark_slot_dirty_to_root(&mut self, dom_slot: u32) {
        let Some(box_id) = self.tree.box_for_slot(dom_slot) else {
            return;
        };
        super::splice_apply::mark_box_dirty_to_root(&self.tree, &mut self.cache, box_id);
    }

    /// Lay out the tree reusing kept fragments for every clean, unchanged subtree.
    #[must_use]
    pub fn layout(&mut self, styles: &StyleMap, space: ConstraintSpace) -> Option<PlacedChild> {
        layout_box_tree_cached(&self.tree, styles, space, &mut self.cache)
    }

    /// Lay out the tree using `fonts` and reusing kept fragments for every clean subtree.
    #[must_use]
    pub fn layout_with_fonts(
        &mut self,
        styles: &StyleMap,
        space: ConstraintSpace,
        fonts: FontContext<'_>,
    ) -> Option<PlacedChild> {
        layout_box_tree_with_fonts_cached(&self.tree, styles, space, fonts, &mut self.cache)
    }

    /// Carry over kept clean fragments from `prev` for every DOM subtree untouched by `dirty_roots`.
    ///
    /// Subtrees whose `BoxId`s shifted due to earlier sibling insertions are remapped in
    /// lockstep by constant `BoxId` offset and verified against `(dom_slot, slot_generation)`.
    /// Returns the number of top-level clean subtrees transferred.
    pub fn transfer_clean_fragments(
        &mut self,
        prev: &CachedBoxTree,
        dom: &SlabDom,
        dirty_roots: &[u32],
    ) -> usize {
        self.transfer_clean_fragments_split(prev, dom, dirty_roots, &[])
    }

    /// Carry over kept clean fragments from `prev`, separating `self_dirty_roots` (nodes whose
    /// own attributes/style/text changed) from `child_list_dirty_roots` (parents whose child list
    /// changed). Untouched children of `child_list_dirty_roots` remain eligible for reuse.
    pub fn transfer_clean_fragments_split(
        &mut self,
        prev: &CachedBoxTree,
        dom: &SlabDom,
        self_dirty_roots: &[u32],
        child_list_dirty_roots: &[u32],
    ) -> usize {
        if self_dirty_roots.is_empty() && child_list_dirty_roots.is_empty() {
            return 0;
        }
        let directly_dirty: HashSet<u32> = self_dirty_roots.iter().copied().collect();
        let mut dirty_ancestors: HashSet<u32> = child_list_dirty_roots.iter().copied().collect();
        for &root in self_dirty_roots.iter().chain(child_list_dirty_roots.iter()) {
            let mut cur = dom.get(root).map(|n| n.parent);
            while let Some(slot) = cur {
                if !dirty_ancestors.insert(slot) {
                    break;
                }
                let next = dom.get(slot).map(|n| n.parent);
                if next == Some(slot) {
                    break;
                }
                cur = next;
            }
        }
        let Some(root_id) = self.tree.root() else {
            return 0;
        };
        let mut transferred = 0usize;
        let mut stack = vec![root_id];
        while let Some(new_id) = stack.pop() {
            let Some(new_node) = self.tree.get(new_id) else {
                continue;
            };
            let Some(dom_slot) = new_node.dom_slot else {
                for &cid in self.tree.children(new_id) {
                    stack.push(cid);
                }
                continue;
            };
            if directly_dirty.contains(&dom_slot) {
                continue;
            }
            if dirty_ancestors.contains(&dom_slot) {
                for &cid in self.tree.children(new_id) {
                    stack.push(cid);
                }
                continue;
            }
            if try_transfer_subtree(prev, dom_slot, new_node.slot_generation, new_id, self) {
                transferred += 1;
            }
        }
        transferred
    }

    /// Rebuild the underlying box tree and reset all kept fragments.
    pub fn rebuild(&mut self, dom: &SlabDom, styles: &StyleMap) {
        self.tree = build_box_tree(dom, styles);
        self.cache = FragmentCache::with_box_count(self.tree.len());
    }
}

/// Lay out the entire [`BoxTree`] reusing clean entries from `cache`.
#[must_use]
pub fn layout_box_tree_cached(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
    cache: &mut FragmentCache,
) -> Option<PlacedChild> {
    layout_box_tree_with_fonts_cached(tree, styles, space, FontContext::default(), cache)
}

/// Lay out the entire [`BoxTree`] using `fonts` and reusing clean entries from `cache`.
#[must_use]
pub fn layout_box_tree_with_fonts_cached(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    cache: &mut FragmentCache,
) -> Option<PlacedChild> {
    cache.ensure_capacity(tree.len());
    layout_box_tree_impl(tree, styles, space, fonts, Some(cache))
}

fn try_transfer_subtree(
    prev: &CachedBoxTree,
    dom_slot: u32,
    slot_generation: u32,
    new_id: BoxId,
    dst: &mut CachedBoxTree,
) -> bool {
    let Some(prev_id) = prev.tree.box_for_slot(dom_slot) else {
        return false;
    };
    let Some(prev_node) = prev.tree.get(prev_id) else {
        return false;
    };
    if prev_node.slot_generation != slot_generation {
        return false;
    }
    let Some(prev_entry) = prev.cache.get_clean_entry(prev_id) else {
        return false;
    };
    let delta = i64::from(new_id.0) - i64::from(prev_id.0);
    let fragment = if delta == 0 || prev_entry.fragment.children.is_empty() {
        if delta == 0 && !verify_fragment_lockstep(&prev_entry.fragment, 0, &prev.tree, &dst.tree) {
            return false;
        }
        Arc::clone(&prev_entry.fragment)
    } else {
        let Some(remapped) =
            remap_fragment_with_delta(&prev_entry.fragment, delta, &prev.tree, &dst.tree)
        else {
            return false;
        };
        Arc::new(remapped)
    };
    dst.cache.store_cached(
        new_id,
        CachedFragment {
            space: prev_entry.space,
            known_w: prev_entry.known_w,
            known_h: prev_entry.known_h,
            fragment,
        },
    );
    true
}

fn shift_box_id(id: BoxId, delta: i64, dst_len: usize) -> Option<BoxId> {
    let shifted = i64::from(id.0).checked_add(delta)?;
    if shifted < 0 || shifted as usize >= dst_len {
        return None;
    }
    Some(BoxId(shifted as u32))
}

fn verify_box_pair(prev_tree: &BoxTree, new_tree: &BoxTree, prev_id: BoxId, new_id: BoxId) -> bool {
    let (Some(a), Some(b)) = (prev_tree.get(prev_id), new_tree.get(new_id)) else {
        return false;
    };
    a.dom_slot == b.dom_slot && a.slot_generation == b.slot_generation && a.kind == b.kind
}

fn verify_fragment_lockstep(
    root: &Fragment,
    delta: i64,
    prev_tree: &BoxTree,
    new_tree: &BoxTree,
) -> bool {
    let dst_len = new_tree.len();
    let mut stack = vec![root];
    while let Some(frag) = stack.pop() {
        for child in &frag.children {
            let Some(new_cid) = shift_box_id(child.box_id, delta, dst_len) else {
                return false;
            };
            if !verify_box_pair(prev_tree, new_tree, child.box_id, new_cid) {
                return false;
            }
            stack.push(&child.fragment);
        }
    }
    true
}

fn remap_fragment_with_delta(
    root: &Fragment,
    delta: i64,
    prev_tree: &BoxTree,
    new_tree: &BoxTree,
) -> Option<Fragment> {
    if !verify_fragment_lockstep(root, delta, prev_tree, new_tree) {
        return None;
    }
    let dst_len = new_tree.len();
    let mut cloned = root.clone();
    let mut stack = vec![&mut cloned];
    while let Some(frag) = stack.pop() {
        for child in &mut frag.children {
            child.box_id = shift_box_id(child.box_id, delta, dst_len)?;
            stack.push(Arc::make_mut(&mut child.fragment));
        }
    }
    Some(cloned)
}
