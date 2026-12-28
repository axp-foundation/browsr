//! Interned dense `StyleMap` storing deduplicated `ComputedStyle` records by slot index.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::hash::Hasher;

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Fast, non-cryptographic hasher for internal lookup tables with numeric keys.
#[derive(Default)]
pub(super) struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn add_to_hash(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.add_to_hash(u64::from_ne_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            if let Some(dst) = buf.get_mut(..rem.len()) {
                dst.copy_from_slice(rem);
            }
            self.add_to_hash(u64::from_ne_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_to_hash(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_to_hash(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_to_hash(i as u64);
    }
}

pub(super) type FxBuildHasher = BuildHasherDefault<FxHasher>;
pub(super) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

use super::style_eq::hash_computed_style;
pub(crate) use super::style_eq::style_eq_bits;
use super::types::ComputedStyle;

/// Sentinel index in [`StyleMap::slot_to_id`] marking a slot with no style entry.
const ABSENT_STYLE_ID: u32 = u32::MAX;

/// Dense, interned map from `SlabDom` slot index to its resolved [`ComputedStyle`].
///
/// Identical styles share a single entry in the internal pool so large documents
/// store only a 4-byte pool index per DOM slot with zero hash-table overhead.
#[derive(Debug, Clone, Default)]
pub struct StyleMap {
    slot_to_id: Vec<u32>,
    pool: Vec<ComputedStyle>,
    populated: usize,
    pseudo_before: FxHashMap<u32, Box<ComputedStyle>>,
    pseudo_after: FxHashMap<u32, Box<ComputedStyle>>,
}

impl StyleMap {
    /// Create an empty `StyleMap`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty `StyleMap` with pre-allocated slot capacity.
    #[must_use]
    pub fn with_capacity(slot_capacity: usize) -> Self {
        Self {
            slot_to_id: Vec::with_capacity(slot_capacity),
            pool: Vec::new(),
            populated: 0,
            pseudo_before: FxHashMap::default(),
            pseudo_after: FxHashMap::default(),
        }
    }

    /// Return the computed style for the active `::before` pseudo-element of `slot`, if any.
    #[must_use]
    pub fn pseudo_before(&self, slot: u32) -> Option<&ComputedStyle> {
        self.pseudo_before.get(&slot).map(Box::as_ref)
    }

    /// Return the computed style for the active `::after` pseudo-element of `slot`, if any.
    #[must_use]
    pub fn pseudo_after(&self, slot: u32) -> Option<&ComputedStyle> {
        self.pseudo_after.get(&slot).map(Box::as_ref)
    }

    /// Return `true` when any slot has an active `::before` or `::after` pseudo-element style.
    #[must_use]
    pub fn has_pseudo_boxes(&self) -> bool {
        !self.pseudo_before.is_empty() || !self.pseudo_after.is_empty()
    }

    /// Return the computed style for `slot`, if present.
    #[must_use]
    pub fn get(&self, slot: &u32) -> Option<&ComputedStyle> {
        let &pool_id = self.slot_to_id.get(*slot as usize)?;
        if pool_id == ABSENT_STYLE_ID {
            return None;
        }
        self.pool.get(pool_id as usize)
    }

    /// Insert `style` for `slot`, reusing the slot's existing entry if unchanged and
    /// deduplicating against small pools.
    pub fn insert(&mut self, slot: u32, style: ComputedStyle) {
        if let Some(&prev_id) = self.slot_to_id.get(slot as usize)
            && prev_id != ABSENT_STYLE_ID
            && self
                .pool
                .get(prev_id as usize)
                .is_some_and(|old| style_eq_bits(old, &style))
        {
            return;
        }
        let existing_id = if self.pool.len() <= 64 {
            self.pool
                .iter()
                .position(|candidate| style_eq_bits(candidate, &style))
                .and_then(|idx| u32::try_from(idx).ok())
                .filter(|&id| id != ABSENT_STYLE_ID)
        } else {
            None
        };
        let pool_id = match existing_id {
            Some(id) => id,
            None => {
                let Some(next_id) = u32::try_from(self.pool.len())
                    .ok()
                    .filter(|&id| id != ABSENT_STYLE_ID)
                else {
                    return;
                };
                self.pool.push(style);
                next_id
            }
        };
        self.set_slot_pool_id(slot, pool_id);
    }

    /// Return `true` when `slot` has a computed style entry.
    #[must_use]
    pub fn contains_key(&self, slot: &u32) -> bool {
        self.get(slot).is_some()
    }

    /// Return the number of DOM slots with a computed style entry.
    #[must_use]
    pub fn len(&self) -> usize {
        self.populated
    }

    /// Return `true` when no DOM slots have a computed style entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.populated == 0
    }

    /// Return the number of unique interned [`ComputedStyle`] records in the pool.
    #[must_use]
    pub fn unique_style_count(&self) -> usize {
        self.pool.len()
    }

    /// Iterate over unique interned [`ComputedStyle`] entries in the pool.
    pub fn values(&self) -> impl Iterator<Item = &ComputedStyle> {
        self.pool.iter()
    }

    /// Iterate over `(slot_index, &ComputedStyle)` pairs in ascending slot order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &ComputedStyle)> {
        self.slot_to_id
            .iter()
            .enumerate()
            .filter_map(|(slot_idx, &pool_id)| {
                if pool_id == ABSENT_STYLE_ID {
                    return None;
                }
                let slot = u32::try_from(slot_idx).ok()?;
                let style = self.pool.get(pool_id as usize)?;
                Some((slot, style))
            })
    }

    /// Call `f` with the slot and both styles of each element whose style differs from `old`.
    pub(crate) fn for_each_change<'m>(
        &'m self,
        old: &'m Self,
        mut f: impl FnMut(u32, Option<&'m ComputedStyle>, Option<&'m ComputedStyle>),
    ) {
        // Many elements share a style, so each pair of styles is compared once.
        let mut compared: FxHashMap<(u32, u32), bool> = FxHashMap::default();
        let id_of = |map: &Self, at: usize| {
            let id = map.slot_to_id.get(at).copied();
            id.unwrap_or(ABSENT_STYLE_ID)
        };
        for at in 0..self.slot_to_id.len().max(old.slot_to_id.len()) {
            let ids = (id_of(old, at), id_of(self, at));
            let styles = (old.pool.get(ids.0 as usize), self.pool.get(ids.1 as usize));
            let same = *compared.entry(ids).or_insert_with(|| match styles {
                (Some(a), Some(b)) => style_eq_bits(a, b),
                (None, None) => true,
                _ => false,
            });
            if !same && let Ok(slot) = u32::try_from(at) {
                f(slot, styles.0, styles.1);
            }
        }
    }

    fn set_slot_pool_id(&mut self, slot: u32, pool_id: u32) {
        let idx = slot as usize;
        if idx >= self.slot_to_id.len() {
            self.slot_to_id
                .resize(idx.saturating_add(1), ABSENT_STYLE_ID);
        }
        if let Some(entry) = self.slot_to_id.get_mut(idx) {
            if *entry == ABSENT_STYLE_ID {
                self.populated = self.populated.saturating_add(1);
            }
            *entry = pool_id;
        }
    }
}

/// Temporary deduplicating builder for [`StyleMap`] used during CSS cascade.
///
/// Drops its hash index before returning the compact [`StyleMap`].
pub(super) struct StyleInterner {
    map: StyleMap,
    buckets: FxHashMap<u64, Vec<u32>>,
}

impl StyleInterner {
    pub(super) fn with_capacity(slot_capacity: usize) -> Self {
        Self {
            map: StyleMap::with_capacity(slot_capacity),
            buckets: HashMap::with_capacity_and_hasher(64, FxBuildHasher::default()),
        }
    }

    pub(super) fn get(&self, slot: u32) -> Option<&ComputedStyle> {
        self.map.get(&slot)
    }

    pub(super) fn insert(&mut self, slot: u32, style: ComputedStyle) {
        let hash = hash_computed_style(&style);
        if let Some(candidates) = self.buckets.get(&hash) {
            for &pool_id in candidates {
                if let Some(existing) = self.map.pool.get(pool_id as usize)
                    && style_eq_bits(existing, &style)
                {
                    self.map.set_slot_pool_id(slot, pool_id);
                    return;
                }
            }
        }
        let Some(next_id) = u32::try_from(self.map.pool.len())
            .ok()
            .filter(|&id| id != ABSENT_STYLE_ID)
        else {
            return;
        };
        self.map.pool.push(style);
        self.buckets.entry(hash).or_default().push(next_id);
        self.map.set_slot_pool_id(slot, next_id);
    }

    pub(super) fn insert_pseudo_before(&mut self, slot: u32, style: ComputedStyle) {
        self.map.pseudo_before.insert(slot, Box::new(style));
    }

    pub(super) fn insert_pseudo_after(&mut self, slot: u32, style: ComputedStyle) {
        self.map.pseudo_after.insert(slot, Box::new(style));
    }

    pub(super) fn into_map(self) -> StyleMap {
        self.map
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{Display, Length};

    #[test]
    fn interner_deduplicates_identical_styles() {
        let mut interner = StyleInterner::with_capacity(128);
        for slot in 0..100u32 {
            interner.insert(slot, ComputedStyle::default());
        }
        let hidden = ComputedStyle {
            display: Display::None,
            ..ComputedStyle::default()
        };
        interner.insert(50, hidden);

        let map = interner.into_map();
        assert_eq!(map.len(), 100);
        assert_eq!(map.unique_style_count(), 2);
        assert!(!map.is_empty());
        assert!(map.contains_key(&0));
        assert!(!map.contains_key(&100));
        assert_eq!(map.get(&50).map(|s| s.display), Some(Display::None));
        assert_eq!(map.get(&49).map(|s| s.display), Some(Display::Block));
        assert_eq!(map.values().count(), 2);
        assert_eq!(map.iter().count(), 100);
    }

    #[test]
    fn styles_differing_only_in_placement_are_not_shared() {
        let base = ComputedStyle::default();
        let mut variants = vec![base.clone(); 6];
        variants[1].right = Length::Px(4.0);
        variants[2].bottom = Length::Px(4.0);
        variants[3].margin_auto.left = true;
        variants[4].flex_basis = Length::Px(4.0);
        variants[5].animation = Some(Box::default());

        let mut interner = StyleInterner::with_capacity(8);
        for (slot, style) in (0u32..).zip(&variants) {
            interner.insert(slot, style.clone());
        }
        let map = interner.into_map();
        for (slot, style) in (0u32..).zip(&variants) {
            assert_eq!(map.get(&slot), Some(style), "variant {slot}");
        }
    }

    #[test]
    fn direct_insert_and_nan_bit_equality() {
        let mut map = StyleMap::new();
        assert!(map.is_empty());

        let nan_style = ComputedStyle {
            opacity: f32::NAN,
            ..ComputedStyle::default()
        };
        map.insert(3, nan_style.clone());
        map.insert(7, nan_style);
        assert_eq!(map.len(), 2);
        assert_eq!(map.unique_style_count(), 1);
        assert_eq!(map.iter().map(|(s, _)| s).collect::<Vec<_>>(), vec![3, 7]);
    }
}
