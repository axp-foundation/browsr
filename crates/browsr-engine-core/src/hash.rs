//! Fast non-cryptographic hasher and map/set aliases for internal engine lookup tables.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Fast, non-cryptographic hasher for internal engine lookup tables.
#[derive(Default)]
pub(crate) struct FxHasher(u64);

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

/// [`BuildHasherDefault`] alias using [`FxHasher`].
pub(crate) type FxBuildHasher = BuildHasherDefault<FxHasher>;
/// [`HashMap`] alias using [`FxHasher`] for non-adversarial internal tables.
pub(crate) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;
/// [`HashSet`] alias using [`FxHasher`] for non-adversarial internal tables.
pub(crate) type FxHashSet<T> = HashSet<T, FxBuildHasher>;
