//! Fast non-cryptographic hashing and flat per-font OpenType metadata tables.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use skrifa::instance::{LocationRef, Size};
use skrifa::raw::TableProvider;
use skrifa::raw::tables::layout::ClassDef;
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};

const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;
/// Maximum non-Latin-1 cmap entries stored eagerly per font.
const MAX_CMAP_HASH_ENTRIES: usize = 16_384;

/// Fast non-cryptographic hasher for internal lookup caches and glyph maps.
#[derive(Default)]
pub struct FxHasher(u64);

impl FxHasher {
    #[inline]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let chunk = u64::from_ne_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            self.mix(chunk);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let chunk = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            self.mix(u64::from(chunk));
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let chunk = u16::from_ne_bytes([bytes[0], bytes[1]]);
            self.mix(u64::from(chunk));
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.mix(u64::from(b));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }
}

/// Fast `HashMap` alias backed by [`FxHasher`].
pub type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// Cached per-font metadata shared across scripts.
#[derive(Debug)]
pub struct PreparedFontMeta {
    /// Precomputed glyph IDs for Latin-1 codepoints `0..=255`.
    pub latin1_gids: [u16; 256],
    non_latin1_gids: FxHashMap<u32, u16>,
    has_full_cmap: bool,
    /// Default unvaried design-unit advance widths for ASCII `0x20..=0x7E` (indexed by `b - 0x20`).
    pub ascii_advances: [Option<u16>; 96],
    /// Dense `GDEF` glyph class table indexed by glyph ID.
    pub gdef_classes: Box<[u8]>,
    /// Dense `GDEF` mark attachment class table indexed by glyph ID.
    pub gdef_mark_attach: Box<[u8]>,
    /// Font units per em from the `head` table.
    pub units_per_em: u16,
    /// Whether the font exposes variation axes (`fvar`).
    pub has_var_axes: bool,
    /// Whether the font contains a `GSUB` table.
    pub has_gsub: bool,
    /// Whether the font contains a `GPOS` table.
    pub has_gpos: bool,
    /// Whether the font contains a `GDEF` table.
    pub has_gdef: bool,
    /// Whether `GDEF` includes mark glyph sets.
    pub has_gdef_mark_sets: bool,
    /// Byte range of the raw `GPOS` table within the font buffer.
    pub gpos_range: Option<(usize, usize)>,
}

fn fill_class_table(cd: ClassDef<'_>, num_glyphs: usize) -> Box<[u8]> {
    let mut table = vec![0u8; num_glyphs];
    match cd {
        ClassDef::Format1(f1) => {
            let start = usize::from(f1.start_glyph_id().to_u16());
            for (i, cls) in f1.class_value_array().iter().enumerate() {
                if let Some(slot) = table.get_mut(start + i) {
                    let raw = cls.get();
                    *slot = if raw <= u16::from(u8::MAX) {
                        raw as u8
                    } else {
                        0
                    };
                }
            }
        }
        ClassDef::Format2(f2) => {
            for rec in f2.class_range_records() {
                let start = usize::from(rec.start_glyph_id().to_u16());
                let end =
                    usize::from(rec.end_glyph_id().to_u16()).min(num_glyphs.saturating_sub(1));
                let raw = rec.class();
                let val = if raw <= u16::from(u8::MAX) {
                    raw as u8
                } else {
                    0
                };
                if start <= end {
                    table[start..=end].fill(val);
                }
            }
        }
        _ => {}
    }
    table.into_boxed_slice()
}

impl PreparedFontMeta {
    /// Extract cached metadata tables from `font`.
    pub fn from_font(font: &FontRef<'_>) -> Self {
        let charmap = font.charmap();
        let unscaled = Size::unscaled();
        let loc = LocationRef::default();
        let glyph_metrics = font.glyph_metrics(unscaled, loc);
        let mut latin1_gids = [0u16; 256];
        for (b, slot) in latin1_gids.iter_mut().enumerate() {
            *slot = charmap
                .map(char::from(b as u8))
                .map_or(0, |g| g.to_u32() as u16);
        }
        let mut non_latin1_gids = FxHashMap::default();
        let mut has_full_cmap = true;
        for (cp, gid) in charmap.mappings() {
            if cp < 256 {
                continue;
            }
            if non_latin1_gids.len() >= MAX_CMAP_HASH_ENTRIES {
                has_full_cmap = false;
                break;
            }
            non_latin1_gids.insert(cp, gid.to_u32() as u16);
        }
        let mut ascii_advances = [None; 96];
        for b in 0x20u8..=0x7Eu8 {
            let gid = GlyphId::new(u32::from(latin1_gids[b as usize]));
            ascii_advances[(b - 0x20) as usize] = glyph_metrics
                .advance_width(gid)
                .filter(|w| w.is_finite() && *w >= 0.0 && *w <= f32::from(u16::MAX))
                .map(|w| w.round() as u16);
        }
        let num_glyphs = font
            .maxp()
            .ok()
            .map_or(0, |m| usize::from(m.num_glyphs()))
            .min(65_536);
        let gdef = font.gdef().ok();
        let has_gdef = gdef.is_some();
        let has_gdef_mark_sets = gdef
            .as_ref()
            .and_then(skrifa::raw::tables::gdef::Gdef::mark_glyph_sets_def)
            .is_some_and(|r| r.is_ok());
        let (gdef_classes, gdef_mark_attach) = match gdef {
            Some(gdef) if num_glyphs > 0 => (
                gdef.glyph_class_def()
                    .and_then(Result::ok)
                    .map_or_else(Box::default, |cd| fill_class_table(cd, num_glyphs)),
                gdef.mark_attach_class_def()
                    .and_then(Result::ok)
                    .map_or_else(Box::default, |cd| fill_class_table(cd, num_glyphs)),
            ),
            _ => (Box::default(), Box::default()),
        };
        let base_bytes = font.data().as_bytes();
        let base_ptr = base_bytes.as_ptr() as usize;
        let gpos_range = font.data_for_tag(Tag::new(b"GPOS")).and_then(|d| {
            let bytes = d.as_bytes();
            let start = (bytes.as_ptr() as usize).checked_sub(base_ptr)?;
            let end = start.checked_add(bytes.len())?;
            (end <= base_bytes.len()).then_some((start, end))
        });
        let units_per_em = font.metrics(unscaled, loc).units_per_em;
        let has_var_axes = font.axes().iter().any(|axis| {
            let tag = axis.tag();
            tag == Tag::new(b"wght")
                || tag == Tag::new(b"wdth")
                || tag == Tag::new(b"ital")
                || tag == Tag::new(b"opsz")
        });
        Self {
            latin1_gids,
            non_latin1_gids,
            has_full_cmap,
            ascii_advances,
            gdef_classes,
            gdef_mark_attach,
            units_per_em,
            has_var_axes,
            has_gsub: font.gsub().is_ok(),
            has_gpos: font.gpos().is_ok(),
            has_gdef,
            has_gdef_mark_sets,
            gpos_range,
        }
    }

    /// Map a Unicode character to its glyph ID using the flat Latin-1 table and fast hash map.
    #[inline]
    #[must_use]
    pub fn map_char(&self, font: &FontRef<'_>, ch: char) -> GlyphId {
        let cp = ch as u32;
        if cp < 256 {
            return GlyphId::new(u32::from(self.latin1_gids[cp as usize]));
        }
        if let Some(&gid) = self.non_latin1_gids.get(&cp) {
            return GlyphId::new(u32::from(gid));
        }
        if self.has_full_cmap {
            return GlyphId::new(0);
        }
        font.charmap().map(ch).unwrap_or_default()
    }

    /// Return the flat `GDEF` glyph class (`0`=Unknown, `1`=Base, `2`=Ligature, `3`=Mark, `4`=Component).
    #[inline]
    #[must_use]
    pub fn glyph_class(&self, gid: u16) -> u8 {
        self.gdef_classes
            .get(usize::from(gid))
            .copied()
            .unwrap_or(0)
    }

    /// Return the flat `GDEF` mark attachment class (`0` when absent or unassigned).
    #[inline]
    #[must_use]
    pub fn mark_attach_class(&self, gid: u16) -> u8 {
        self.gdef_mark_attach
            .get(usize::from(gid))
            .copied()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Buf(Vec<u8>);

    impl Buf {
        fn new() -> Self {
            Self(Vec::new())
        }
        fn u16(&mut self, v: u16) {
            self.0.extend_from_slice(&v.to_be_bytes());
        }
        fn i16(&mut self, v: i16) {
            self.0.extend_from_slice(&v.to_be_bytes());
        }
        fn u32(&mut self, v: u32) {
            self.0.extend_from_slice(&v.to_be_bytes());
        }
        fn tag(&mut self, t: &[u8; 4]) {
            self.0.extend_from_slice(t);
        }
        fn bytes(&mut self, b: &[u8]) {
            self.0.extend_from_slice(b);
        }
        fn patch_u16(&mut self, pos: usize, v: u16) {
            let b = v.to_be_bytes();
            self.0[pos] = b[0];
            self.0[pos + 1] = b[1];
        }
        fn finish(self) -> Vec<u8> {
            self.0
        }
    }

    fn build_sfnt(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
        tables.sort_by_key(|(tag, _)| *tag);
        let num = tables.len() as u16;
        let mut out = Buf::new();
        out.u32(0x0001_0000);
        out.u16(num);
        let mut entry_sel = 0u16;
        let mut search_range = 16u16;
        while search_range * 2 <= num * 16 {
            search_range *= 2;
            entry_sel += 1;
        }
        out.u16(search_range);
        out.u16(entry_sel);
        out.u16(num * 16 - search_range);
        let mut cur_offset = 12 + tables.len() * 16;
        for (tag, data) in &tables {
            out.tag(tag);
            out.u32(0);
            out.u32(cur_offset as u32);
            out.u32(data.len() as u32);
            cur_offset += (data.len() + 3) & !3;
        }
        for (_, data) in tables {
            out.bytes(&data);
            while !out.0.len().is_multiple_of(4) {
                out.0.push(0);
            }
        }
        out.finish()
    }

    fn build_head(upem: u16) -> Vec<u8> {
        let mut b = Buf::new();
        b.u32(0x0001_0000);
        b.u32(0x0001_0000);
        b.u32(0);
        b.u32(0x5F0F_3CF5);
        b.u16(0);
        b.u16(upem);
        b.bytes(&[0; 16]);
        b.i16(0);
        b.i16(-200);
        b.i16(1000);
        b.i16(800);
        b.u16(0);
        b.u16(8);
        b.i16(2);
        b.i16(0);
        b.i16(0);
        b.finish()
    }

    fn build_hhea(num_hmetrics: u16) -> Vec<u8> {
        let mut b = Buf::new();
        b.u32(0x0001_0000);
        b.i16(800);
        b.i16(-200);
        b.i16(0);
        b.u16(1000);
        b.i16(0);
        b.i16(0);
        b.i16(1000);
        b.i16(1);
        b.i16(0);
        b.i16(0);
        b.bytes(&[0; 8]);
        b.i16(0);
        b.u16(num_hmetrics);
        b.finish()
    }

    fn build_maxp(num_glyphs: u16) -> Vec<u8> {
        let mut b = Buf::new();
        b.u32(0x0000_5000);
        b.u16(num_glyphs);
        b.finish()
    }

    fn build_hmtx(advances: &[u16]) -> Vec<u8> {
        let mut b = Buf::new();
        for &adv in advances {
            b.u16(adv);
            b.i16(0);
        }
        b.finish()
    }

    fn build_cmap(mappings: &[(char, u16)]) -> Vec<u8> {
        let mut sorted: Vec<(u16, u16)> = mappings.iter().map(|&(c, g)| (c as u16, g)).collect();
        sorted.sort_by_key(|&(c, _)| c);
        let seg_count = sorted.len() + 1;
        let mut sub = Buf::new();
        sub.u16(4);
        let len_pos = sub.0.len();
        sub.u16(0);
        sub.u16(0);
        sub.u16((seg_count * 2) as u16);
        sub.u16((seg_count * 2) as u16);
        sub.u16(0);
        sub.u16(0);
        for &(cp, _) in &sorted {
            sub.u16(cp);
        }
        sub.u16(0xFFFF);
        sub.u16(0);
        for &(cp, _) in &sorted {
            sub.u16(cp);
        }
        sub.u16(0xFFFF);
        for &(cp, gid) in &sorted {
            sub.i16((i32::from(gid) - i32::from(cp)) as i16);
        }
        sub.i16(1);
        for _ in 0..seg_count {
            sub.u16(0);
        }
        let sub_len = sub.0.len() as u16;
        sub.patch_u16(len_pos, sub_len);
        let mut cmap = Buf::new();
        cmap.u16(0);
        cmap.u16(1);
        cmap.u16(3);
        cmap.u16(1);
        cmap.u32(12);
        cmap.bytes(&sub.finish());
        cmap.finish()
    }

    fn build_class_def_f1(start: u16, classes: &[u16]) -> Vec<u8> {
        let mut b = Buf::new();
        b.u16(1);
        b.u16(start);
        b.u16(classes.len() as u16);
        for &c in classes {
            b.u16(c);
        }
        b.finish()
    }

    fn build_class_def_f2(ranges: &[(u16, u16, u16)]) -> Vec<u8> {
        let mut b = Buf::new();
        b.u16(2);
        b.u16(ranges.len() as u16);
        for &(start, end, cls) in ranges {
            b.u16(start);
            b.u16(end);
            b.u16(cls);
        }
        b.finish()
    }

    fn build_gdef(glyph_classes: Vec<u8>, mark_attach: Vec<u8>) -> Vec<u8> {
        let mut b = Buf::new();
        b.u32(0x0001_0000);
        let glyph_off = 12u16;
        let mark_off = glyph_off + glyph_classes.len() as u16;
        b.u16(glyph_off);
        b.u16(0);
        b.u16(0);
        b.u16(mark_off);
        b.bytes(&glyph_classes);
        b.bytes(&mark_attach);
        b.finish()
    }

    #[test]
    fn flat_cmap_matches_charmap_across_ascii_latin1_arabic_and_devanagari() {
        let mappings = [
            ('A', 1),
            ('z', 2),
            ('\u{00E9}', 3), // é (Latin-1)
            ('\u{00FF}', 4), // ÿ (Latin-1 upper bound)
            ('\u{0628}', 5), // Arabic Beh
            ('\u{0644}', 6), // Arabic Lam
            ('\u{0915}', 7), // Devanagari Ka
            ('\u{094D}', 8), // Devanagari Virama
        ];
        let advances = [500; 9];
        let sfnt = build_sfnt(vec![
            (*b"head", build_head(1000)),
            (*b"hhea", build_hhea(advances.len() as u16)),
            (*b"maxp", build_maxp(advances.len() as u16)),
            (*b"hmtx", build_hmtx(&advances)),
            (*b"cmap", build_cmap(&mappings)),
        ]);
        let font = FontRef::new(&sfnt).expect("valid synthetic font");
        let meta = PreparedFontMeta::from_font(&font);
        let charmap = font.charmap();
        assert!(meta.has_full_cmap);

        for cp in 0u32..=255u32 {
            let ch = char::from_u32(cp).expect("latin-1 scalar");
            assert_eq!(
                meta.map_char(&font, ch),
                charmap.map(ch).unwrap_or_default(),
                "mismatch at U+{cp:04X}"
            );
        }
        for ch in [
            '\u{0100}', '\u{0301}', '\u{0628}', '\u{0644}', '\u{0915}', '\u{094D}', '\u{4E2D}',
        ] {
            assert_eq!(
                meta.map_char(&font, ch),
                charmap.map(ch).unwrap_or_default(),
                "mismatch at U+{:04X}",
                ch as u32
            );
        }

        // Also verify against the bundled default font when embedded.
        #[cfg(feature = "bundled-fonts")]
        {
            let bundled_bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
            let bundled = FontRef::new(bundled_bytes).expect("bundled font");
            let bundled_meta = PreparedFontMeta::from_font(&bundled);
            let bundled_cmap = bundled.charmap();
            for ch in [
                ' ', 'A', 'f', 'i', '~', '\u{00A0}', '\u{00E9}', '\u{00FF}', '\u{0141}',
                '\u{2014}', '\u{2026}', '\u{0628}', '\u{0915}',
            ] {
                assert_eq!(
                    bundled_meta.map_char(&bundled, ch),
                    bundled_cmap.map(ch).unwrap_or_default(),
                    "bundled font mismatch at U+{:04X}",
                    ch as u32
                );
            }
        }
    }

    #[test]
    fn flat_gdef_tables_match_class_def_lookups() {
        let advances = [500; 10];
        let gdef_bytes = build_gdef(
            build_class_def_f2(&[(1, 3, 1), (4, 5, 2), (6, 8, 3)]),
            build_class_def_f1(6, &[1, 2, 300]),
        );
        let sfnt = build_sfnt(vec![
            (*b"head", build_head(1000)),
            (*b"hhea", build_hhea(advances.len() as u16)),
            (*b"maxp", build_maxp(advances.len() as u16)),
            (*b"hmtx", build_hmtx(&advances)),
            (*b"cmap", build_cmap(&[('A', 1)])),
            (*b"GDEF", gdef_bytes),
        ]);
        let font = FontRef::new(&sfnt).expect("valid synthetic font");
        let meta = PreparedFontMeta::from_font(&font);
        let gdef = font.gdef().expect("GDEF present");
        let gcd = gdef.glyph_class_def().expect("some").expect("valid");
        let mcd = gdef.mark_attach_class_def().expect("some").expect("valid");

        for gid in 0u16..12u16 {
            assert_eq!(
                u32::from(meta.glyph_class(gid)),
                gcd.get(gid),
                "glyph class mismatch at gid {gid}"
            );
            let expected_mark = mcd.get(gid);
            let expected_u8 = if expected_mark <= u32::from(u8::MAX) {
                expected_mark as u8
            } else {
                0
            };
            assert_eq!(
                meta.mark_attach_class(gid),
                expected_u8,
                "mark attach class mismatch at gid {gid}"
            );
        }

        // Verify bundled font GDEF if present when embedded.
        #[cfg(feature = "bundled-fonts")]
        {
            let bundled_bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
            let bundled = FontRef::new(bundled_bytes).expect("bundled font");
            let bundled_meta = PreparedFontMeta::from_font(&bundled);
            if let Ok(bgdef) = bundled.gdef() {
                let num_glyphs = bundled.maxp().map_or(0, |m| m.num_glyphs());
                if let Some(Ok(bgcd)) = bgdef.glyph_class_def() {
                    for gid in 0..num_glyphs {
                        assert_eq!(u32::from(bundled_meta.glyph_class(gid)), bgcd.get(gid));
                    }
                }
                if let Some(Ok(bmcd)) = bgdef.mark_attach_class_def() {
                    for gid in 0..num_glyphs {
                        let raw = bmcd.get(gid);
                        let expected = if raw <= u32::from(u8::MAX) {
                            raw as u8
                        } else {
                            0
                        };
                        assert_eq!(bundled_meta.mark_attach_class(gid), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn fx_hash_map_handles_strings_and_codepoints() {
        let mut map: FxHashMap<Box<str>, usize> = FxHashMap::default();
        for (i, s) in [
            "a",
            "ab",
            "abc",
            "abcd",
            "abcde",
            "abcdef",
            "abcdefg",
            "abcdefgh",
            "hello world!",
        ]
        .iter()
        .enumerate()
        {
            map.insert((*s).into(), i);
        }
        for (i, s) in [
            "a",
            "ab",
            "abc",
            "abcd",
            "abcde",
            "abcdef",
            "abcdefg",
            "abcdefgh",
            "hello world!",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(map.get(*s), Some(&i));
        }
        assert_eq!(map.get("missing"), None);
    }
}
