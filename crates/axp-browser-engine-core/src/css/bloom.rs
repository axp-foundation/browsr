//! Fixed-size counting Bloom filter for O(1) CSS descendant-combinator rejection.

use super::intern::{CssAtom, InternedSelector};
use super::selector::Combinator;

const BLOOM_WORDS: usize = 8;
const BLOOM_BITS: usize = BLOOM_WORDS * 64;
const BLOOM_MASK: usize = BLOOM_BITS - 1;

#[inline]
fn hash_atom_bits(atom: CssAtom) -> (usize, usize) {
    let mut h = atom.0.wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    let b1 = (h as usize) & BLOOM_MASK;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    let b2 = (h as usize) & BLOOM_MASK;
    (b1, b2)
}

/// Immutable 512-bit Bloom mask summarizing required ancestor atoms for a selector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SelectorAncestorBloom {
    words: [u64; BLOOM_WORDS],
}

impl SelectorAncestorBloom {
    /// Insert an ancestor atom requirement into this mask.
    #[inline]
    pub(super) fn insert(&mut self, atom: CssAtom) {
        let (b1, b2) = hash_atom_bits(atom);
        self.words[b1 >> 6] |= 1u64 << (b1 & 63);
        self.words[b2 >> 6] |= 1u64 << (b2 & 63);
    }

    /// Build the ancestor Bloom mask for `selector`.
    ///
    /// Once a `Descendant` or `Child` combinator is crossed moving left from the subject,
    /// every subsequent compound (including those separated by sibling combinators) must
    /// match some strict ancestor of the subject element.
    pub(super) fn from_selector(selector: &InternedSelector) -> Self {
        let mut bloom = Self::default();
        let mut on_ancestor_axis = false;
        for (combinator, compound) in &selector.links {
            if matches!(combinator, Combinator::Descendant | Combinator::Child) {
                on_ancestor_axis = true;
            }
            if !on_ancestor_axis {
                continue;
            }
            if let Some(tag) = compound.tag {
                bloom.insert(tag);
            }
            if let Some(id) = compound.id {
                bloom.insert(id);
            }
            for &cls in &compound.classes {
                bloom.insert(cls);
            }
        }
        bloom
    }
}

/// Reusable 512-bit counting Bloom filter tracking strict ancestors during a cascade walk.
///
/// Defaults to inactive so callers that do not push ancestors always pass `might_contain`.
pub(super) struct AncestorBloomFilter {
    active: bool,
    words: [u64; BLOOM_WORDS],
    counts: [u16; BLOOM_BITS],
    undo: Vec<u16>,
}

impl Default for AncestorBloomFilter {
    fn default() -> Self {
        Self {
            active: false,
            words: [0u64; BLOOM_WORDS],
            counts: [0u16; BLOOM_BITS],
            undo: Vec::new(),
        }
    }
}

impl AncestorBloomFilter {
    /// Clear all state and enable ancestor filtering for a top-down tree walk.
    pub(super) fn activate(&mut self) {
        self.active = true;
        self.words = [0u64; BLOOM_WORDS];
        self.counts = [0u16; BLOOM_BITS];
        self.undo.clear();
    }

    /// Push an element's interned tag, id, and class atoms, returning an undo mark.
    #[inline]
    pub(super) fn push_atoms(
        &mut self,
        tag: Option<CssAtom>,
        id: Option<CssAtom>,
        classes: &[CssAtom],
    ) -> usize {
        let mark = self.undo.len();
        if let Some(atom) = tag {
            self.add_atom(atom);
        }
        if let Some(atom) = id {
            self.add_atom(atom);
        }
        for &atom in classes {
            self.add_atom(atom);
        }
        mark
    }

    /// Undo all atom pushes back to `mark`.
    #[inline]
    pub(super) fn pop_to(&mut self, mark: usize) {
        while self.undo.len() > mark {
            let Some(raw_bit) = self.undo.pop() else {
                break;
            };
            let bit = raw_bit as usize;
            let count = &mut self.counts[bit];
            if *count > 0 {
                *count -= 1;
                if *count == 0 {
                    self.words[bit >> 6] &= !(1u64 << (bit & 63));
                }
            }
        }
    }

    /// Return `false` only when at least one required ancestor atom is definitely absent.
    #[inline]
    pub(super) fn might_contain(&self, req: &SelectorAncestorBloom) -> bool {
        if !self.active {
            return true;
        }
        let w = &self.words;
        let r = &req.words;
        (w[0] & r[0]) == r[0]
            && (w[1] & r[1]) == r[1]
            && (w[2] & r[2]) == r[2]
            && (w[3] & r[3]) == r[3]
            && (w[4] & r[4]) == r[4]
            && (w[5] & r[5]) == r[5]
            && (w[6] & r[6]) == r[6]
            && (w[7] & r[7]) == r[7]
    }

    #[inline]
    fn add_atom(&mut self, atom: CssAtom) {
        let (b1, b2) = hash_atom_bits(atom);
        self.add_bit(b1);
        self.add_bit(b2);
    }

    #[inline]
    fn add_bit(&mut self, bit: usize) {
        let count = &mut self.counts[bit];
        if *count < u16::MAX {
            if *count == 0 {
                self.words[bit >> 6] |= 1u64 << (bit & 63);
            }
            *count += 1;
            self.undo.push(bit as u16);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::has_index::HasInvalidationIndex;
    use crate::css::intern::{CssInterner, RuleInvalidationFlags, compile_selector};
    use crate::css::selector::parse_selector_list_strict;

    #[test]
    fn bloom_filter_tracks_push_pop_and_sibling_ancestor_axis() {
        let mut interner = CssInterner::new();
        let mut flags = RuleInvalidationFlags::default();
        let mut next_has_id = 0u32;
        let mut has_index = HasInvalidationIndex::default();
        let div = interner.intern("div");
        let card = interner.intern("card");
        let hero = interner.intern("hero");
        let span = interner.intern("span");

        // `div.card span + a`: `div.card` is on the ancestor axis; `span` is only a sibling.
        let list = parse_selector_list_strict("div.card span + a").expect("selector");
        let compiled = compile_selector(
            &list.selectors[0],
            &mut interner,
            &mut flags,
            &mut next_has_id,
            &mut has_index,
        );
        let req = SelectorAncestorBloom::from_selector(&compiled);

        let mut filter = AncestorBloomFilter::default();
        assert!(filter.might_contain(&req));

        filter.activate();
        assert!(!filter.might_contain(&req));

        let m1 = filter.push_atoms(Some(div), None, &[card]);
        assert!(filter.might_contain(&req));

        let m2 = filter.push_atoms(Some(span), Some(hero), &[]);
        assert!(filter.might_contain(&req));
        filter.pop_to(m2);
        assert!(filter.might_contain(&req));

        filter.pop_to(m1);
        assert!(!filter.might_contain(&req));
    }
}
