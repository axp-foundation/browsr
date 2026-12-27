//! Per-layout-pass memoization cache for inline-phrasing and inline-piece queries.

use crate::css::{ComputedStyle, Display, Length, Position, StyleMap};
use crate::dom::{NodeKind, SlabDom};
use crate::images::DecodedImageCache;

use super::intrinsic::intrinsic_media_size;
use super::taffy_bridge::{MAX_LAYOUT_DEPTH, should_skip_slot};
use super::taffy_style::{is_form_control, is_sensitive_slot};

const PHRASING_UNKNOWN: u8 = 0;
const PHRASING_FALSE: u8 = 1;
const PHRASING_TRUE: u8 = 2;

const PIECE_COMPUTED: u8 = 1 << 7;
const PIECE_HAS_INLINE_ELEM: u8 = 1 << 0;
const PIECE_LEAF_ONE: u8 = 1 << 1;
const PIECE_LEAF_TWO: u8 = 1 << 2;
const PIECE_HAS_BR: u8 = 1 << 3;

/// Per-layout-pass memoization cache avoiding O(N^2) inline subtree walks.
pub(super) struct InlineFlowCache {
    phrasing: Vec<u8>,
    pieces: Vec<u8>,
    default_style: ComputedStyle,
}

impl InlineFlowCache {
    /// Allocate an empty cache sized for `slot_count` DOM slots.
    pub(super) fn new(slot_count: usize) -> Self {
        let len = slot_count.saturating_add(1);
        Self {
            phrasing: vec![PHRASING_UNKNOWN; len],
            pieces: vec![0; len],
            default_style: ComputedStyle::default(),
        }
    }

    #[inline]
    fn ensure_len(&mut self, slot_idx: usize) {
        if slot_idx >= self.phrasing.len() {
            let new_len = slot_idx.saturating_add(1);
            self.phrasing.resize(new_len, PHRASING_UNKNOWN);
            self.pieces.resize(new_len, 0);
        }
    }
}

/// Find the end index `j` of a maximal contiguous inline-phrasing run starting at `start`.
#[allow(clippy::too_many_arguments)]
pub(super) fn inline_phrasing_run_end_cached(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    children: &[u32],
    start: usize,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> usize {
    let mut j = start;
    while j < children.len()
        && is_inline_phrasing_subtree_cached(
            dom,
            styles,
            images,
            base_url,
            children[j],
            depth,
            cache,
        )
    {
        j += 1;
    }
    j
}

/// Return `true` when `slot_idx` and all its non-skipped descendants are inline phrasing content.
pub(super) fn is_inline_phrasing_subtree_cached(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot_idx: u32,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> bool {
    is_inline_phrasing_subtree_inner(dom, styles, images, base_url, slot_idx, depth, cache).0
}

fn is_inline_phrasing_subtree_inner(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot_idx: u32,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> (bool, bool) {
    if depth > MAX_LAYOUT_DEPTH {
        return (false, true);
    }
    let idx = slot_idx as usize;
    cache.ensure_len(idx);
    match cache.phrasing[idx] {
        PHRASING_FALSE => return (false, false),
        PHRASING_TRUE => return (true, false),
        _ => {}
    }
    let Some(slot) = dom.get(slot_idx) else {
        return (false, false);
    };
    if should_skip_slot(slot, styles) {
        cache.phrasing[idx] = PHRASING_TRUE;
        return (true, false);
    }
    let (result, hit_limit) = match &slot.kind {
        NodeKind::Text(_) => (true, false),
        NodeKind::Element { tag } => {
            if tag.eq_ignore_ascii_case("br") {
                (true, false)
            } else {
                is_inline_element_phrasing(dom, styles, images, base_url, slot, depth, cache)
            }
        }
        _ => (false, false),
    };
    if !hit_limit {
        cache.phrasing[idx] = if result {
            PHRASING_TRUE
        } else {
            PHRASING_FALSE
        };
    }
    (result, hit_limit)
}

fn is_inline_element_phrasing(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot: &crate::dom::NodeSlot,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> (bool, bool) {
    let style = styles.get(&slot.slot_index).unwrap_or(&cache.default_style);
    if style.display != Display::Inline
        || !matches!(style.position, Position::Static | Position::Relative)
        || is_form_control(slot)
        || intrinsic_media_size(slot, images, base_url).is_some()
        || slot.shadow_root.is_some()
        || is_sensitive_slot(slot)
        || style.webkit_text_security
        || style.width != Length::Auto
        || style.height != Length::Auto
    {
        return (false, false);
    }
    let mut ok = true;
    let mut any_limit = false;
    for &child in &slot.children {
        let (child_ok, child_limit) = is_inline_phrasing_subtree_inner(
            dom,
            styles,
            images,
            base_url,
            child,
            depth + 1,
            cache,
        );
        if child_limit {
            any_limit = true;
        }
        if !child_ok {
            ok = false;
            break;
        }
    }
    (ok, any_limit)
}

/// Return `true` when a contiguous slice of inline-phrasing `children` should be grouped
/// into a flowing inline paragraph rather than laid out as individual blocks.
pub(super) fn should_group_inline_run_cached(
    dom: &SlabDom,
    styles: &StyleMap,
    children: &[u32],
    cache: &mut InlineFlowCache,
) -> bool {
    let mut inline_elems = 0u8;
    let mut leaf_segments = 0u8;
    let mut has_br = false;
    for &child_idx in children {
        let mask = inline_piece_mask(dom, styles, child_idx, 0, cache);
        if (mask & PIECE_HAS_INLINE_ELEM) != 0 {
            inline_elems = inline_elems.saturating_add(1).min(1);
        }
        if (mask & PIECE_LEAF_TWO) != 0 {
            leaf_segments = 2;
        } else if (mask & PIECE_LEAF_ONE) != 0 {
            leaf_segments = leaf_segments.saturating_add(1).min(2);
        }
        if (mask & PIECE_HAS_BR) != 0 {
            has_br = true;
        }
        if (inline_elems > 0 && leaf_segments >= 2) || (has_br && leaf_segments >= 1) {
            return true;
        }
    }
    false
}

fn inline_piece_mask(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> u8 {
    if depth > MAX_LAYOUT_DEPTH {
        return 0;
    }
    let idx = slot_idx as usize;
    cache.ensure_len(idx);
    let cached = cache.pieces[idx];
    if (cached & PIECE_COMPUTED) != 0 {
        return cached;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return 0;
    };
    if should_skip_slot(slot, styles) {
        cache.pieces[idx] = PIECE_COMPUTED;
        return PIECE_COMPUTED;
    }
    let mask = compute_slot_piece_mask(dom, styles, slot, depth, cache);
    cache.pieces[idx] = mask;
    mask
}

fn compute_slot_piece_mask(
    dom: &SlabDom,
    styles: &StyleMap,
    slot: &crate::dom::NodeSlot,
    depth: usize,
    cache: &mut InlineFlowCache,
) -> u8 {
    let mut mask = PIECE_COMPUTED;
    match &slot.kind {
        NodeKind::Text(t) => {
            if !t.trim().is_empty() {
                mask |= PIECE_LEAF_ONE;
            }
        }
        NodeKind::Element { tag } => {
            mask |= PIECE_HAS_INLINE_ELEM;
            if tag.eq_ignore_ascii_case("br") {
                mask |= PIECE_HAS_BR;
            } else {
                let mut leaf_count = 0u8;
                let mut has_br = false;
                for &child_idx in &slot.children {
                    let cm = inline_piece_mask(dom, styles, child_idx, depth + 1, cache);
                    if (cm & PIECE_LEAF_TWO) != 0 {
                        leaf_count = 2;
                    } else if (cm & PIECE_LEAF_ONE) != 0 {
                        leaf_count = leaf_count.saturating_add(1).min(2);
                    }
                    if (cm & PIECE_HAS_BR) != 0 {
                        has_br = true;
                    }
                    if leaf_count >= 2 && has_br {
                        break;
                    }
                }
                if leaf_count >= 2 {
                    mask |= PIECE_LEAF_TWO | PIECE_LEAF_ONE;
                } else if leaf_count == 1 {
                    mask |= PIECE_LEAF_ONE;
                }
                if has_br {
                    mask |= PIECE_HAS_BR;
                }
            }
        }
        _ => {}
    }
    mask
}
