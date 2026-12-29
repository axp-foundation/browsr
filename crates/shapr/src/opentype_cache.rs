//! Per-font/script OpenType lookup preparation, coverage filters, and bounded width cache.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock, RwLock};

use skrifa::FontRef;
use skrifa::raw::TableProvider;
use skrifa::raw::tables::gpos::{
    MarkBasePos, MarkLigPos, MarkMarkPos, PairPos, PositionSubtables, SinglePos,
};
use skrifa::raw::tables::gsub::{
    AlternateSubst, LigatureSubst, MultipleSubst, SingleSubst, SubstitutionChainContext,
    SubstitutionSequenceContext, SubstitutionSubtables,
};
use skrifa::raw::tables::layout::CoverageTable;

use crate::fonts::{FontId, bundled_font_id_for_bytes};
use crate::opentype_font_meta::FxHasher;
pub use crate::opentype_font_meta::{FxHashMap, PreparedFontMeta};
use crate::opentype_shaper::{FEAT_GLOBAL, GlyphSlot, collect_active_lookups};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{ScriptKind, TextDirection};
use std::hash::Hasher;

/// Maximum glyph-ID span represented as a dense `u64` bitset (`<= 1 KiB` per lookup).
const MAX_BITSET_SPAN: usize = 8_192;
/// Maximum number of cached font metadata records.
const MAX_PREPARED_FONTS: usize = 64;
/// Maximum number of cached `(FontId, ScriptKind)` lookup tables.
const MAX_PREPARED_SCRIPTS: usize = 256;
/// Maximum number of entries in the bounded thread-local shaped-width cache.
pub const MAX_WIDTH_CACHE_ENTRIES: usize = 32_768;
/// Maximum UTF-8 byte length eligible for the bounded width cache.
const MAX_CACHED_TEXT_BYTES: usize = 256;

/// Fast glyph-ID coverage filter for an OpenType lookup's first/input glyph position.
#[derive(Debug, Clone)]
pub enum CoverageFilter {
    /// Lookup covers no glyphs and can always be skipped.
    Empty,
    /// Conservative fallback when coverage cannot be enumerated safely.
    All,
    /// Dense bitset covering `min_gid..=max_gid`.
    Bitset {
        /// Lowest covered glyph ID.
        min_gid: u16,
        /// Highest covered glyph ID.
        max_gid: u16,
        /// Packed coverage bits relative to `min_gid`.
        words: Vec<u64>,
    },
    /// Sorted unique glyph IDs for sparse high-GID coverages.
    SortedSet {
        /// Lowest covered glyph ID.
        min_gid: u16,
        /// Highest covered glyph ID.
        max_gid: u16,
        /// Sorted list of covered glyph IDs.
        gids: Vec<u16>,
    },
}

impl CoverageFilter {
    /// Return `true` when `gid` may be covered by this lookup.
    #[inline]
    #[must_use]
    pub fn matches_gid(&self, gid: u16) -> bool {
        match self {
            Self::Empty => false,
            Self::All => true,
            Self::Bitset {
                min_gid,
                max_gid,
                words,
            } => {
                if gid < *min_gid || gid > *max_gid {
                    return false;
                }
                let offset = usize::from(gid - *min_gid);
                let word_idx = offset >> 6;
                let bit = 1u64 << (offset & 63);
                words.get(word_idx).is_some_and(|w| (w & bit) != 0)
            }
            Self::SortedSet {
                min_gid,
                max_gid,
                gids,
            } => gid >= *min_gid && gid <= *max_gid && gids.binary_search(&gid).is_ok(),
        }
    }

    /// Return `true` when any slot matches both `feature_mask` and this coverage filter.
    #[inline]
    #[must_use]
    pub fn matches_any_slot_with_mask(&self, slots: &[GlyphSlot], feature_mask: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::All => {
                feature_mask == FEAT_GLOBAL
                    || slots.iter().any(|s| (s.feature_mask & feature_mask) != 0)
            }
            Self::Bitset { .. } | Self::SortedSet { .. } => slots.iter().any(|s| {
                (feature_mask == FEAT_GLOBAL || (s.feature_mask & feature_mask) != 0)
                    && self.matches_gid(s.glyph_id.to_u32() as u16)
            }),
        }
    }
}

struct CoverageBuilder {
    fallback_all: bool,
    gids: Vec<u16>,
    ranges: Vec<(u16, u16)>,
}

impl CoverageBuilder {
    fn new() -> Self {
        Self {
            fallback_all: false,
            gids: Vec::new(),
            ranges: Vec::new(),
        }
    }

    fn add_table(&mut self, cov: Result<CoverageTable<'_>, skrifa::raw::ReadError>) {
        if self.fallback_all {
            return;
        }
        let Ok(cov) = cov else {
            self.fallback_all = true;
            return;
        };
        match cov {
            CoverageTable::Format1(f1) => {
                for g in f1.glyph_array() {
                    self.gids.push(g.get().to_u16());
                }
            }
            CoverageTable::Format2(f2) => {
                for rec in f2.range_records() {
                    let start = rec.start_glyph_id().to_u16();
                    let end = rec.end_glyph_id().to_u16();
                    if start <= end {
                        self.ranges.push((start, end));
                    }
                }
            }
            _ => self.fallback_all = true,
        }
    }

    fn finish(mut self) -> CoverageFilter {
        if self.fallback_all {
            return CoverageFilter::All;
        }
        if self.gids.is_empty() && self.ranges.is_empty() {
            return CoverageFilter::Empty;
        }
        let mut min_gid = u16::MAX;
        let mut max_gid = 0u16;
        for &g in &self.gids {
            min_gid = min_gid.min(g);
            max_gid = max_gid.max(g);
        }
        for &(s, e) in &self.ranges {
            min_gid = min_gid.min(s);
            max_gid = max_gid.max(e);
        }
        let span = usize::from(max_gid.saturating_sub(min_gid)) + 1;
        if span <= MAX_BITSET_SPAN {
            let word_count = span.div_ceil(64);
            let mut words = vec![0u64; word_count];
            for &g in &self.gids {
                let off = usize::from(g - min_gid);
                words[off >> 6] |= 1u64 << (off & 63);
            }
            for &(s, e) in &self.ranges {
                for g in s..=e {
                    let off = usize::from(g - min_gid);
                    words[off >> 6] |= 1u64 << (off & 63);
                }
            }
            return CoverageFilter::Bitset {
                min_gid,
                max_gid,
                words,
            };
        }
        for &(s, e) in &self.ranges {
            let range_len = usize::from(e.saturating_sub(s)) + 1;
            if self.gids.len().saturating_add(range_len) > 65_536 {
                return CoverageFilter::All;
            }
            self.gids.extend(s..=e);
        }
        self.gids.sort_unstable();
        self.gids.dedup();
        CoverageFilter::SortedSet {
            min_gid,
            max_gid,
            gids: self.gids,
        }
    }
}

fn build_gsub_coverage(subtables: &SubstitutionSubtables<'_>) -> CoverageFilter {
    let mut b = CoverageBuilder::new();
    match subtables {
        SubstitutionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SingleSubst::Format1(f1) => b.add_table(f1.coverage()),
                    SingleSubst::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Multiple(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MultipleSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Alternate(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    AlternateSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Ligature(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    LigatureSubst::Format1(f1) => b.add_table(f1.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::Contextual(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SubstitutionSequenceContext::Format1(f1) => b.add_table(f1.coverage()),
                    SubstitutionSequenceContext::Format2(f2) => b.add_table(f2.coverage()),
                    SubstitutionSequenceContext::Format3(f3) => {
                        if !f3.coverages().is_empty() {
                            b.add_table(f3.coverages().get(0));
                        }
                    }
                    _ => b.fallback_all = true,
                }
            }
        }
        SubstitutionSubtables::ChainContextual(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SubstitutionChainContext::Format1(f1) => b.add_table(f1.coverage()),
                    SubstitutionChainContext::Format2(f2) => b.add_table(f2.coverage()),
                    SubstitutionChainContext::Format3(f3) => {
                        if !f3.input_coverages().is_empty() {
                            b.add_table(f3.input_coverages().get(0));
                        }
                    }
                    _ => b.fallback_all = true,
                }
            }
        }
        _ => return CoverageFilter::Empty,
    }
    b.finish()
}

fn build_gpos_coverage(subtables: &PositionSubtables<'_>) -> (CoverageFilter, bool) {
    let mut b = CoverageBuilder::new();
    let mut is_pair_or_context = false;
    match subtables {
        PositionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    SinglePos::Format1(f1) => b.add_table(f1.coverage()),
                    SinglePos::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::Pair(subs) => {
            is_pair_or_context = true;
            for sub in subs.iter().flatten() {
                match sub {
                    PairPos::Format1(f1) => b.add_table(f1.coverage()),
                    PairPos::Format2(f2) => b.add_table(f2.coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToBase(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkBasePos::Format1(f1) => b.add_table(f1.mark_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToLig(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkLigPos::Format1(f1) => b.add_table(f1.mark_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        PositionSubtables::MarkToMark(subs) => {
            for sub in subs.iter().flatten() {
                match sub {
                    MarkMarkPos::Format1(f1) => b.add_table(f1.mark1_coverage()),
                    _ => b.fallback_all = true,
                }
            }
        }
        _ => return (CoverageFilter::Empty, false),
    }
    (b.finish(), is_pair_or_context)
}

/// Prepared OpenType lookup entry with pre-computed coverage filter.
#[derive(Debug, Clone)]
pub struct PreparedLookup {
    /// OpenType lookup list index.
    pub lookup_index: u16,
    /// Bitmask of features that activated this lookup.
    pub feature_mask: u32,
    /// Precomputed glyph coverage filter for fast skipping.
    pub coverage: CoverageFilter,
    /// Whether this lookup performs pair or contextual positioning/substitution.
    pub is_pair_or_context: bool,
}

/// Prepared active `GSUB` and `GPOS` lookup lists for one `(FontId, ScriptKind)`.
#[derive(Debug)]
pub struct PreparedScriptTables {
    /// Shared per-font metadata snapshot.
    pub meta: Arc<PreparedFontMeta>,
    /// Ordered active `GSUB` lookups.
    pub gsub_lookups: Vec<PreparedLookup>,
    /// Ordered active `GPOS` lookups.
    pub gpos_lookups: Vec<PreparedLookup>,
}

struct BoundedMap<K, V> {
    map: FxHashMap<K, V>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + std::hash::Hash + Clone, V> BoundedMap<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            map: FxHashMap::default(),
            order: VecDeque::new(),
            cap,
        }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    fn insert(&mut self, key: K, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(value);
            return;
        }
        if self.order.len() >= self.cap
            && let Some(evicted) = self.order.pop_front()
        {
            self.map.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }
}

type ScriptTablesMap = BoundedMap<(FontId, ScriptKind), Arc<PreparedScriptTables>>;

fn font_meta_cache() -> &'static RwLock<BoundedMap<FontId, Arc<PreparedFontMeta>>> {
    static CACHE: OnceLock<RwLock<BoundedMap<FontId, Arc<PreparedFontMeta>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_PREPARED_FONTS)))
}

type RefMetaMap = BoundedMap<(usize, u64), Arc<PreparedFontMeta>>;

fn ref_meta_cache() -> &'static RwLock<RefMetaMap> {
    static CACHE: OnceLock<RwLock<RefMetaMap>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_PREPARED_FONTS)))
}

fn font_ref_fingerprint(bytes: &[u8]) -> (usize, u64) {
    let len = bytes.len();
    let mut h = FxHasher::default();
    h.write_usize(len);
    let sample = 64usize;
    if len <= sample * 3 {
        h.write(bytes);
    } else {
        h.write(&bytes[..sample]);
        let mid = len / 2;
        h.write(&bytes[mid - sample / 2..mid + sample / 2]);
        h.write(&bytes[len - sample..]);
    }
    (len, h.finish())
}

/// Return a stable, address-independent cache key for `font` (O(1) for bundled fonts).
#[must_use]
pub fn font_ref_cache_key(font: &FontRef<'_>) -> (usize, u64) {
    let bytes = font.data().as_bytes();
    if let Some(id) = bundled_font_id_for_bytes(bytes) {
        return (0, id.as_u64());
    }
    font_ref_fingerprint(bytes)
}

/// Fetch or build cached [`PreparedFontMeta`] when the caller only holds a [`FontRef`].
#[must_use]
pub fn prepared_font_meta_for_ref(font: &FontRef<'_>) -> Arc<PreparedFontMeta> {
    let bytes = font.data().as_bytes();
    if let Some(id) = bundled_font_id_for_bytes(bytes) {
        return prepared_font_meta(font, id);
    }
    let key = font_ref_fingerprint(bytes);
    if let Ok(guard) = ref_meta_cache().read()
        && let Some(meta) = guard.get(&key)
    {
        return Arc::clone(meta);
    }
    let meta = Arc::new(PreparedFontMeta::from_font(font));
    if let Ok(mut guard) = ref_meta_cache().write() {
        guard.insert(key, Arc::clone(&meta));
    }
    meta
}

fn script_tables_cache() -> &'static RwLock<ScriptTablesMap> {
    static CACHE: OnceLock<RwLock<ScriptTablesMap>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(BoundedMap::new(MAX_PREPARED_SCRIPTS)))
}

/// Fetch or build cached [`PreparedFontMeta`] for `(font, font_id)`.
#[must_use]
pub fn prepared_font_meta(font: &FontRef<'_>, font_id: FontId) -> Arc<PreparedFontMeta> {
    if let Ok(guard) = font_meta_cache().read()
        && let Some(meta) = guard.get(&font_id)
    {
        return Arc::clone(meta);
    }
    let meta = Arc::new(PreparedFontMeta::from_font(font));
    if let Ok(mut guard) = font_meta_cache().write() {
        guard.insert(font_id, Arc::clone(&meta));
    }
    meta
}

/// Build [`PreparedScriptTables`] with lookups for the current feature overrides, which no cache
/// keeps. The font metadata does not depend on them and comes from its cache.
#[must_use]
pub fn build_script_tables_uncached(
    font: &FontRef<'_>,
    script: ScriptKind,
) -> PreparedScriptTables {
    let meta = prepared_font_meta_for_ref(font);
    let gsub_lookups = if meta.has_gsub {
        prepare_gsub_lookups(font, script)
    } else {
        Vec::new()
    };
    let gpos_lookups = if meta.has_gpos {
        prepare_gpos_lookups(font, script)
    } else {
        Vec::new()
    };
    PreparedScriptTables {
        meta,
        gsub_lookups,
        gpos_lookups,
    }
}

/// Fetch or build cached [`PreparedScriptTables`] for `(font, font_id, script)`.
#[must_use]
pub fn prepared_script_tables(
    font: &FontRef<'_>,
    font_id: FontId,
    script: ScriptKind,
) -> Arc<PreparedScriptTables> {
    let key = (font_id, script);
    if let Ok(guard) = script_tables_cache().read()
        && let Some(tables) = guard.get(&key)
    {
        return Arc::clone(tables);
    }
    let meta = prepared_font_meta(font, font_id);
    let gsub_lookups = if meta.has_gsub {
        prepare_gsub_lookups(font, script)
    } else {
        Vec::new()
    };
    let gpos_lookups = if meta.has_gpos {
        prepare_gpos_lookups(font, script)
    } else {
        Vec::new()
    };
    let tables = Arc::new(PreparedScriptTables {
        meta,
        gsub_lookups,
        gpos_lookups,
    });
    if let Ok(mut guard) = script_tables_cache().write() {
        guard.insert(key, Arc::clone(&tables));
    }
    tables
}

fn prepare_gsub_lookups(font: &FontRef<'_>, script: ScriptKind) -> Vec<PreparedLookup> {
    let Ok(gsub) = font.gsub() else {
        return Vec::new();
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gsub.script_list(), gsub.feature_list(), gsub.lookup_list())
    else {
        return Vec::new();
    };
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut out = Vec::with_capacity(active.len());
    for entry in active {
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        let Ok(subtables) = lookup.subtables() else {
            continue;
        };
        let coverage = build_gsub_coverage(&subtables);
        if matches!(coverage, CoverageFilter::Empty) {
            continue;
        }
        out.push(PreparedLookup {
            lookup_index: entry.lookup_index,
            feature_mask: entry.feature_mask,
            coverage,
            is_pair_or_context: false,
        });
    }
    out
}

fn prepare_gpos_lookups(font: &FontRef<'_>, script: ScriptKind) -> Vec<PreparedLookup> {
    let Ok(gpos) = font.gpos() else {
        return Vec::new();
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gpos.script_list(), gpos.feature_list(), gpos.lookup_list())
    else {
        return Vec::new();
    };
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut out = Vec::with_capacity(active.len());
    for entry in active {
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        let Ok(subtables) = lookup.subtables() else {
            continue;
        };
        let (coverage, is_pair_or_context) = build_gpos_coverage(&subtables);
        if matches!(coverage, CoverageFilter::Empty) {
            continue;
        }
        out.push(PreparedLookup {
            lookup_index: entry.lookup_index,
            feature_mask: entry.feature_mask,
            coverage,
            is_pair_or_context,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct WidthCacheHeader {
    font_id: FontId,
    weight_bits: u32,
    width_bits: u32,
    italic_bits: u32,
    opsz_bits: Option<u32>,
    size_bits: u32,
    script: ScriptKind,
    dir: TextDirection,
}

#[inline]
fn norm_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

impl WidthCacheHeader {
    #[inline]
    fn new(
        font_id: FontId,
        axes: VariableAxisConfig,
        font_px: f32,
        script: ScriptKind,
        dir: TextDirection,
    ) -> Self {
        Self {
            font_id,
            weight_bits: norm_bits(axes.weight),
            width_bits: norm_bits(axes.width),
            italic_bits: norm_bits(axes.italic),
            opsz_bits: axes.optical_size.map(norm_bits),
            size_bits: norm_bits(font_px),
            script,
            dir,
        }
    }
}

struct WidthCache {
    buckets: FxHashMap<WidthCacheHeader, FxHashMap<Arc<str>, f32>>,
    order: VecDeque<(WidthCacheHeader, Arc<str>)>,
    len: usize,
    cap: usize,
}

impl WidthCache {
    fn new(cap: usize) -> Self {
        Self {
            buckets: FxHashMap::default(),
            order: VecDeque::new(),
            len: 0,
            cap,
        }
    }

    #[inline]
    fn get(&self, header: &WidthCacheHeader, text: &str) -> Option<f32> {
        self.buckets.get(header)?.get(text).copied()
    }

    fn insert(&mut self, header: WidthCacheHeader, text: &str, width: f32) {
        if let Some(bucket) = self.buckets.get_mut(&header)
            && let Some(existing) = bucket.get_mut(text)
        {
            *existing = width;
            return;
        }
        if self.len >= self.cap
            && let Some((ev_header, ev_text)) = self.order.pop_front()
        {
            let mut remove_bucket = false;
            if let Some(bucket) = self.buckets.get_mut(&ev_header) {
                if bucket.remove(&ev_text).is_some() {
                    self.len = self.len.saturating_sub(1);
                }
                remove_bucket = bucket.is_empty();
            }
            if remove_bucket {
                self.buckets.remove(&ev_header);
            }
        }
        let owned: Arc<str> = Arc::from(text);
        self.order.push_back((header, Arc::clone(&owned)));
        self.buckets.entry(header).or_default().insert(owned, width);
        self.len += 1;
    }
}

thread_local! {
    static WIDTH_CACHE: RefCell<WidthCache> = RefCell::new(WidthCache::new(MAX_WIDTH_CACHE_ENTRIES));
}

/// Look up a previously shaped run width in the bounded thread-local cache.
#[must_use]
pub fn get_cached_width(
    font_id: FontId,
    axes: VariableAxisConfig,
    font_px: f32,
    script: ScriptKind,
    dir: TextDirection,
    text: &str,
) -> Option<f32> {
    if text.len() > MAX_CACHED_TEXT_BYTES {
        return None;
    }
    let header = WidthCacheHeader::new(font_id, axes, font_px, script, dir);
    WIDTH_CACHE.with(|cache| cache.borrow().get(&header, text))
}

/// Insert a shaped run width into the bounded thread-local cache.
pub fn insert_cached_width(
    font_id: FontId,
    axes: VariableAxisConfig,
    font_px: f32,
    script: ScriptKind,
    dir: TextDirection,
    text: &str,
    width: f32,
) {
    if text.len() > MAX_CACHED_TEXT_BYTES || !width.is_finite() {
        return;
    }
    let header = WidthCacheHeader::new(font_id, axes, font_px, script, dir);
    WIDTH_CACHE.with(|cache| cache.borrow_mut().insert(header, text, width));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn a_font_without_an_id_is_read_once() {
        // One more byte makes the copy another font than the bundled one.
        let mut bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false).to_vec();
        bytes.push(0);
        let font = FontRef::new(&bytes).expect("font");
        assert_eq!(bundled_font_id_for_bytes(&bytes), None);
        let first = build_script_tables_uncached(&font, ScriptKind::Latin);
        let second = build_script_tables_uncached(&font, ScriptKind::Common);
        assert!(Arc::ptr_eq(&first.meta, &second.meta));
    }
}
