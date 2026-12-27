//! Pure-Rust OpenType shaping driver backed by `skrifa::raw::TableProvider`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skrifa::instance::{LocationRef, Size};
use skrifa::raw::tables::gdef::{Gdef, GlyphClassDef};
use skrifa::raw::tables::layout::{FeatureList, LookupFlag, ScriptList};
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};

use crate::fonts::{FontId, bundled_font_id_for_bytes};
use crate::opentype_cache::{
    PreparedScriptTables, build_script_tables_uncached, get_cached_width, insert_cached_width,
    prepared_script_tables,
};
use crate::opentype_gpos::apply_gpos_prepared;
use crate::opentype_gsub::apply_gsub_prepared;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{ScriptKind, TextDirection, is_combining_mark};

/// Maximum number of glyphs allowed in the shaping buffer.
pub(crate) const MAX_GLYPH_BUFFER: usize = 4_096;

/// Maximum number of lookup evaluation steps per shaping run.
pub(crate) const MAX_LOOKUP_STEPS: usize = 65_536;

/// Feature mask bit for Arabic isolated form (`isol`).
pub(crate) const FEAT_ISOL: u32 = 1 << 0;
/// Feature mask bit for Arabic initial form (`init`).
pub(crate) const FEAT_INIT: u32 = 1 << 1;
/// Feature mask bit for Arabic medial form (`medi`).
pub(crate) const FEAT_MEDI: u32 = 1 << 2;
/// Feature mask bit for Arabic final form (`fina`).
pub(crate) const FEAT_FINA: u32 = 1 << 3;
/// Feature mask bit for always-active features.
pub(crate) const FEAT_GLOBAL: u32 = 1 << 4;

thread_local! {
    static ACTIVE_FEATURE_OVERRIDES: RefCell<Vec<([u8; 4], u32)>> = const { RefCell::new(Vec::new()) };
}

struct FeatureOverrideGuard(Vec<([u8; 4], u32)>);

impl FeatureOverrideGuard {
    fn push(overrides: &[([u8; 4], u32)]) -> Self {
        let prev = ACTIVE_FEATURE_OVERRIDES.with(|cell| {
            let mut cur = cell.borrow_mut();
            std::mem::replace(&mut *cur, overrides.to_vec())
        });
        Self(prev)
    }
}

impl Drop for FeatureOverrideGuard {
    fn drop(&mut self) {
        ACTIVE_FEATURE_OVERRIDES.with(|cell| {
            *cell.borrow_mut() = std::mem::take(&mut self.0);
        });
    }
}

/// Shaped and positioned OpenType glyph emitted by [`shape_run_opentype`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedGlyph {
    /// Font glyph identifier after GSUB substitution.
    pub glyph_id: GlyphId,
    /// Byte offset of the source character cluster in the input text.
    pub cluster: u32,
    /// Horizontal advance in CSS pixels after GPOS positioning.
    pub x_advance: f32,
    /// Vertical advance in CSS pixels after GPOS positioning.
    pub y_advance: f32,
    /// Horizontal drawing offset from the pen position in CSS pixels.
    pub x_offset: f32,
    /// Vertical drawing offset from the baseline in CSS pixels (+Y is up).
    pub y_offset: f32,
}

/// Internal working slot used during GSUB substitution.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GlyphSlot {
    pub(crate) glyph_id: GlyphId,
    pub(crate) cluster: u32,
    pub(crate) feature_mask: u32,
}

/// Ordered lookup index paired with the feature tag that activated it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveLookup {
    pub(crate) lookup_index: u16,
    pub(crate) feature_mask: u32,
}

/// Shape result including per-glyph GPOS modification metadata for line-break caching.
#[derive(Debug, Clone)]
pub(crate) struct DetailedShapedRun {
    pub(crate) glyphs: Vec<PositionedGlyph>,
    pub(crate) gpos_adjusted: Vec<bool>,
    pub(crate) hit_pair_or_context_gpos: bool,
}

/// Shape a contiguous text run using the font's OpenType `GDEF`, `GSUB`, and `GPOS` tables.
#[must_use]
pub fn shape_run_opentype(
    font: &FontRef<'_>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<PositionedGlyph> {
    shape_run_opentype_with_features(font, text, script, dir, font_px, axes, &[])
}

/// Shape a contiguous text run with explicit OpenType `font-feature-settings` overrides.
///
/// Each override is `(tag, value)` where `0` disables a feature tag and non-zero enables it.
#[must_use]
pub fn shape_run_opentype_with_features(
    font: &FontRef<'_>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
    feature_overrides: &[([u8; 4], u32)],
) -> Vec<PositionedGlyph> {
    let _guard =
        (!feature_overrides.is_empty()).then(|| FeatureOverrideGuard::push(feature_overrides));
    shape_run_opentype_detailed(font, text, script, dir, font_px, axes).glyphs
}

/// Shape a contiguous run and track which glyphs were adjusted by `GPOS`.
#[must_use]
pub(crate) fn shape_run_opentype_detailed(
    font: &FontRef<'_>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
) -> DetailedShapedRun {
    shape_run_opentype_detailed_identified(font, None, text, script, dir, font_px, axes)
}

/// Shape a contiguous run using an optional load-time [`FontId`] for cached lookup tables.
#[must_use]
pub(crate) fn shape_run_opentype_detailed_identified(
    font: &FontRef<'_>,
    font_id: Option<FontId>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
) -> DetailedShapedRun {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return DetailedShapedRun {
            glyphs: Vec::new(),
            gpos_adjusted: Vec::new(),
            hit_pair_or_context_gpos: false,
        };
    }

    let resolved_id = font_id.or_else(|| bundled_font_id_for_bytes(font.data().as_bytes()));
    let cached_prepared = resolved_id.map(|id| prepared_script_tables(font, id, script));
    let uncached_prepared = if cached_prepared.is_none() {
        Some(build_script_tables_uncached(font, script))
    } else {
        None
    };
    let prepared: &PreparedScriptTables = match (&cached_prepared, &uncached_prepared) {
        (Some(p), _) => p.as_ref(),
        (None, Some(p)) => p,
        (None, None) => {
            return DetailedShapedRun {
                glyphs: Vec::new(),
                gpos_adjusted: Vec::new(),
                hit_pair_or_context_gpos: false,
            };
        }
    };
    let (mut slots, chars_for_joining) = collect_glyph_slots(font, &prepared.meta, text, script);
    if script == ScriptKind::Arabic {
        assign_arabic_joining_masks(&chars_for_joining, &mut slots);
    }

    if !prepared.gsub_lookups.is_empty() {
        apply_gsub_prepared(font, &mut slots, &prepared.gsub_lookups);
    }

    let location = axes.skrifa_location(font);
    let loc_ref = LocationRef::from(&location);
    let metrics = font.glyph_metrics(Size::new(font_px), loc_ref);
    let fallback_adv = font_px * 0.5;

    let mut glyphs: Vec<PositionedGlyph> = slots
        .iter()
        .map(|slot| {
            let adv = metrics
                .advance_width(slot.glyph_id)
                .filter(|w| w.is_finite() && *w >= 0.0)
                .unwrap_or(fallback_adv);
            PositionedGlyph {
                glyph_id: slot.glyph_id,
                cluster: slot.cluster,
                x_advance: adv,
                y_advance: 0.0,
                x_offset: 0.0,
                y_offset: 0.0,
            }
        })
        .collect();

    let mut gpos_adjusted = vec![false; glyphs.len()];
    let hit_pair_or_context_gpos = if !prepared.gpos_lookups.is_empty() {
        let orig_adv: Vec<f32> = glyphs.iter().map(|g| g.x_advance).collect();
        let hit = apply_gpos_prepared(
            font,
            &mut glyphs,
            &prepared.gpos_lookups,
            prepared.meta.units_per_em,
            font_px,
        );
        for (i, g) in glyphs.iter().enumerate() {
            if (g.x_advance - orig_adv[i]).abs() > 0.0 || g.x_offset != 0.0 || g.y_offset != 0.0 {
                gpos_adjusted[i] = true;
            }
        }
        hit
    } else {
        false
    };

    if dir == TextDirection::Rtl {
        glyphs.reverse();
        gpos_adjusted.reverse();
    }

    DetailedShapedRun {
        glyphs,
        gpos_adjusted,
        hit_pair_or_context_gpos,
    }
}

fn collect_glyph_slots(
    font: &FontRef<'_>,
    meta: &crate::opentype_cache::PreparedFontMeta,
    text: &str,
    script: ScriptKind,
) -> (Vec<GlyphSlot>, Vec<char>) {
    let charmap = font.charmap();
    let mut slots = Vec::with_capacity(text.len().min(MAX_GLYPH_BUFFER));
    let mut chars_for_joining = if script == ScriptKind::Arabic {
        Vec::with_capacity(text.len().min(MAX_GLYPH_BUFFER))
    } else {
        Vec::new()
    };

    for (byte_idx, ch) in text.char_indices() {
        if slots.len() >= MAX_GLYPH_BUFFER {
            break;
        }
        let mapped_ch = if ch == '\t' {
            ' '
        } else if matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}') {
            continue;
        } else {
            ch
        };
        let gid = if mapped_ch.is_ascii() {
            GlyphId::new(u32::from(meta.ascii_gids[mapped_ch as usize]))
        } else {
            charmap.map(mapped_ch).unwrap_or_default()
        };
        slots.push(GlyphSlot {
            glyph_id: gid,
            cluster: u32::try_from(byte_idx).unwrap_or(u32::MAX),
            feature_mask: FEAT_GLOBAL,
        });
        if script == ScriptKind::Arabic {
            chars_for_joining.push(mapped_ch);
        }
    }
    (slots, chars_for_joining)
}

/// Measure total horizontal advance of a shaped OpenType run using cached lookups and widths.
#[must_use]
pub(crate) fn measure_run_width_opentype_cached(
    font: &FontRef<'_>,
    font_id: Option<FontId>,
    text: &str,
    script: ScriptKind,
    dir: TextDirection,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let resolved_id = font_id.or_else(|| bundled_font_id_for_bytes(font.data().as_bytes()));
    if let Some(id) = resolved_id
        && let Some(cached) = get_cached_width(id, axes, font_px, script, dir, text)
    {
        return cached;
    }
    let cached_prepared = resolved_id.map(|id| prepared_script_tables(font, id, script));
    let uncached_prepared = if cached_prepared.is_none() {
        Some(build_script_tables_uncached(font, script))
    } else {
        None
    };
    let prepared: &PreparedScriptTables = match (&cached_prepared, &uncached_prepared) {
        (Some(p), _) => p.as_ref(),
        (None, Some(p)) => p,
        (None, None) => return 0.0,
    };
    let width = if prepared.gsub_lookups.is_empty() && prepared.gpos_lookups.is_empty() {
        sum_hmtx_advances(font, &prepared.meta, text, font_px, axes)
    } else {
        shape_run_opentype_detailed_identified(font, resolved_id, text, script, dir, font_px, axes)
            .glyphs
            .iter()
            .map(|g| g.x_advance)
            .sum()
    };
    if let Some(id) = resolved_id {
        insert_cached_width(id, axes, font_px, script, dir, text, width);
    }
    width
}

fn sum_hmtx_advances(
    font: &FontRef<'_>,
    meta: &crate::opentype_cache::PreparedFontMeta,
    text: &str,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    let fallback_adv = font_px * 0.5;
    let unvaried_axes = axes.is_default()
        || (!meta.has_var_axes
            && axes.weight == 400.0
            && axes.width == 100.0
            && axes.italic == 0.0);
    if unvaried_axes && meta.units_per_em > 0 && text.is_ascii() {
        let scale = font_px / f32::from(meta.units_per_em);
        let mut units = 0u64;
        let mut fallback_sum = 0.0f32;
        let mut count = 0usize;
        let mut all_cached = true;
        for &b in text.as_bytes() {
            if count >= MAX_GLYPH_BUFFER {
                break;
            }
            let mapped_b = if b == b'\t' {
                b' '
            } else if b <= 0x1F || b == 0x7F {
                continue;
            } else {
                b
            };
            if let Some(adv) = meta.ascii_advances[(mapped_b - 0x20) as usize] {
                units = units.saturating_add(u64::from(adv));
            } else {
                fallback_sum += fallback_adv;
                all_cached = false;
            }
            count += 1;
        }
        if all_cached || count > 0 {
            return (units as f32) * scale + fallback_sum;
        }
        return 0.0;
    }

    let charmap = font.charmap();
    let location = axes.skrifa_location(font);
    let loc_ref = LocationRef::from(&location);
    let metrics = font.glyph_metrics(Size::new(font_px), loc_ref);
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= MAX_GLYPH_BUFFER {
            break;
        }
        let mapped_ch = if ch == '\t' {
            ' '
        } else if matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}') {
            continue;
        } else {
            ch
        };
        if unvaried_axes
            && meta.units_per_em > 0
            && (0x20..=0x7E).contains(&(mapped_ch as u32))
            && let Some(adv) = meta.ascii_advances[(mapped_ch as u8 - 0x20) as usize]
        {
            sum += f32::from(adv) * (font_px / f32::from(meta.units_per_em));
            count += 1;
            continue;
        }
        let gid = if mapped_ch.is_ascii() {
            GlyphId::new(u32::from(meta.ascii_gids[mapped_ch as usize]))
        } else {
            charmap.map(mapped_ch).unwrap_or_default()
        };
        sum += metrics
            .advance_width(gid)
            .filter(|w| w.is_finite() && *w >= 0.0)
            .unwrap_or(fallback_adv);
        count += 1;
    }
    sum
}

/// Return the ordered list of OpenType feature tags enabled for `script`.
pub(crate) fn feature_tags_for_script(script: ScriptKind) -> &'static [&'static [u8; 4]] {
    match script {
        ScriptKind::Arabic => &[
            b"ccmp", b"isol", b"init", b"medi", b"fina", b"rlig", b"liga", b"clig", b"calt",
            b"kern", b"curs", b"mark", b"mkmk",
        ],
        ScriptKind::Devanagari => &[
            b"ccmp", b"locl", b"nukt", b"akhn", b"rphf", b"blwf", b"half", b"pres", b"abvs",
            b"blws", b"psts", b"haln", b"kern", b"mark", b"mkmk",
        ],
        ScriptKind::Latin
        | ScriptKind::Hebrew
        | ScriptKind::Cjk
        | ScriptKind::Emoji
        | ScriptKind::Common => &[
            b"ccmp", b"locl", b"rlig", b"liga", b"clig", b"calt", b"kern", b"mark", b"mkmk",
        ],
    }
}

fn effective_enabled_tags(script: ScriptKind) -> Vec<Tag> {
    let mut tags: Vec<Tag> = feature_tags_for_script(script)
        .iter()
        .map(|t| Tag::new(t))
        .collect();
    ACTIVE_FEATURE_OVERRIDES.with(|cell| {
        for &(raw_tag, value) in cell.borrow().iter() {
            let tag = Tag::new(&raw_tag);
            if value == 0 {
                tags.retain(|&t| t != tag);
            } else if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    });
    tags
}

/// Map a 4-byte OpenType feature tag to its per-glyph feature mask bit.
pub(crate) fn feature_mask_for_tag(tag: Tag) -> u32 {
    match tag.to_be_bytes() {
        [b'i', b's', b'o', b'l'] => FEAT_ISOL,
        [b'i', b'n', b'i', b't'] => FEAT_INIT,
        [b'm', b'e', b'd', b'i'] => FEAT_MEDI,
        [b'f', b'i', b'n', b'a'] => FEAT_FINA,
        _ => FEAT_GLOBAL,
    }
}

/// Preferred OpenType script tags for `script`, ordered by priority.
fn script_tags_for_kind(script: ScriptKind) -> &'static [&'static [u8; 4]] {
    match script {
        ScriptKind::Arabic => &[b"arab", b"DFLT"],
        ScriptKind::Devanagari => &[b"dev2", b"deva", b"DFLT"],
        ScriptKind::Hebrew => &[b"hebr", b"DFLT"],
        ScriptKind::Cjk => &[b"hani", b"kana", b"hang", b"DFLT"],
        ScriptKind::Latin | ScriptKind::Emoji | ScriptKind::Common => &[b"latn", b"DFLT"],
    }
}

fn select_lang_sys<'a>(
    script_list: &ScriptList<'a>,
    feature_list: &FeatureList<'_>,
    script: ScriptKind,
    enabled_tags: &[Tag],
) -> Option<skrifa::raw::tables::layout::LangSys<'a>> {
    let records = feature_list.feature_records();
    let mut fallback_idx = None;
    for cand in script_tags_for_kind(script) {
        let target = Tag::new(cand);
        let Some((pos, record)) = script_list
            .script_records()
            .iter()
            .enumerate()
            .find(|(_, r)| r.script_tag() == target)
        else {
            continue;
        };
        let Ok(script_table) = record.script(script_list.offset_data()) else {
            continue;
        };
        let Some(Ok(lang_sys)) = script_table.default_lang_sys() else {
            continue;
        };
        if fallback_idx.is_none() {
            fallback_idx = Some(pos);
        }
        let has_enabled = lang_sys.feature_indices().iter().any(|feat_idx| {
            records
                .get(usize::from(feat_idx.get()))
                .is_some_and(|rec| enabled_tags.contains(&rec.feature_tag()))
        });
        if has_enabled {
            return Some(lang_sys);
        }
    }
    if let Some(pos) = fallback_idx
        && let Some(rec) = script_list.script_records().get(pos)
        && let Ok(script_table) = rec.script(script_list.offset_data())
        && let Some(Ok(lang_sys)) = script_table.default_lang_sys()
    {
        return Some(lang_sys);
    }
    for record in script_list.script_records() {
        if let Ok(script_table) = record.script(script_list.offset_data())
            && let Some(Ok(lang_sys)) = script_table.default_lang_sys()
        {
            return Some(lang_sys);
        }
    }
    None
}

/// Resolve and deduplicate lookup indices enabled for `script` in lookup-index order.
pub(crate) fn collect_active_lookups(
    script_list: &ScriptList<'_>,
    feature_list: &FeatureList<'_>,
    script: ScriptKind,
) -> Vec<ActiveLookup> {
    let enabled_tags = effective_enabled_tags(script);
    let selected_lang_sys = select_lang_sys(script_list, feature_list, script, &enabled_tags);
    let records = feature_list.feature_records();
    let mut lookup_map: BTreeMap<u16, u32> = BTreeMap::new();

    if let Some(lang_sys) = selected_lang_sys {
        let req_idx = lang_sys.required_feature_index();
        if req_idx != 0xFFFF
            && let Some(rec) = records.get(usize::from(req_idx))
            && let Ok(feature) = rec.feature(feature_list.offset_data())
        {
            let mask = feature_mask_for_tag(rec.feature_tag());
            for idx in feature.lookup_list_indices() {
                lookup_map
                    .entry(idx.get())
                    .and_modify(|m| *m |= mask)
                    .or_insert(mask);
            }
        }
        for feat_idx in lang_sys.feature_indices() {
            if let Some(rec) = records.get(usize::from(feat_idx.get()))
                && enabled_tags.contains(&rec.feature_tag())
                && let Ok(feature) = rec.feature(feature_list.offset_data())
            {
                let mask = feature_mask_for_tag(rec.feature_tag());
                for idx in feature.lookup_list_indices() {
                    lookup_map
                        .entry(idx.get())
                        .and_modify(|m| *m |= mask)
                        .or_insert(mask);
                }
            }
        }
    }

    lookup_map
        .into_iter()
        .map(|(lookup_index, feature_mask)| ActiveLookup {
            lookup_index,
            feature_mask,
        })
        .collect()
}

/// Return `true` when `gid` should be ignored under `flag` and `mark_filtering_set`.
pub(crate) fn lookup_should_skip(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_filtering_set: Option<u16>,
    gid: GlyphId,
) -> bool {
    let bits = flag.to_bits();
    let ignore_base = bits & LookupFlag::IGNORE_BASE_GLYPHS.to_bits() != 0;
    let ignore_lig = bits & LookupFlag::IGNORE_LIGATURES.to_bits() != 0;
    let ignore_marks = bits & LookupFlag::IGNORE_MARKS.to_bits() != 0;
    let mark_att_type = (bits >> 8) as u8;
    let use_mark_set = bits & 0x0010 != 0;

    if !ignore_base && !ignore_lig && !ignore_marks && mark_att_type == 0 && !use_mark_set {
        return false;
    }

    let Some(gdef) = gdef else {
        return false;
    };
    let class = gdef
        .glyph_class_def()
        .and_then(Result::ok)
        .map_or(GlyphClassDef::Unknown, |cd| {
            match cd.get(gid.to_u32() as u16) {
                1 => GlyphClassDef::Base,
                2 => GlyphClassDef::Ligature,
                3 => GlyphClassDef::Mark,
                4 => GlyphClassDef::Component,
                _ => GlyphClassDef::Unknown,
            }
        });

    if ignore_base && class == GlyphClassDef::Base {
        return true;
    }
    if ignore_lig && class == GlyphClassDef::Ligature {
        return true;
    }
    if class == GlyphClassDef::Mark {
        if ignore_marks {
            return true;
        }
        if mark_att_type != 0
            && let Some(Ok(att_cd)) = gdef.mark_attach_class_def()
            && att_cd.get(gid.to_u32() as u16) != u32::from(mark_att_type)
        {
            return true;
        }
        if use_mark_set
            && let Some(set_idx) = mark_filtering_set
            && let Some(Ok(sets)) = gdef.mark_glyph_sets_def()
            && let Ok(cov) = sets.coverages().get(usize::from(set_idx))
            && cov.get(gid.to_u32() as u16).is_none()
        {
            return true;
        }
    }
    false
}

/// Find the next glyph index after `pos` that is not skipped by `flag`.
pub(crate) fn next_active_glyph(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_filtering_set: Option<u16>,
    len: usize,
    pos: usize,
    mut glyph_at: impl FnMut(usize) -> GlyphId,
) -> Option<usize> {
    let mut i = pos.checked_add(1)?;
    while i < len {
        if !lookup_should_skip(gdef, flag, mark_filtering_set, glyph_at(i)) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Find the previous glyph index before `pos` that is not skipped by `flag`.
pub(crate) fn prev_active_glyph(
    gdef: Option<&Gdef<'_>>,
    flag: LookupFlag,
    mark_filtering_set: Option<u16>,
    pos: usize,
    mut glyph_at: impl FnMut(usize) -> GlyphId,
) -> Option<usize> {
    let mut i = pos;
    while i > 0 {
        i -= 1;
        if !lookup_should_skip(gdef, flag, mark_filtering_set, glyph_at(i)) {
            return Some(i);
        }
    }
    None
}

/// Return the design-unit to CSS pixel scale factor for `font` at `font_px`.
pub(crate) fn upem_scale(font: &FontRef<'_>, font_px: f32) -> Option<f32> {
    let upem = font
        .metrics(Size::unscaled(), LocationRef::default())
        .units_per_em;
    if upem == 0 {
        return None;
    }
    let scale = font_px / f32::from(upem);
    scale.is_finite().then_some(scale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArabicJoining {
    NonJoining,
    RightJoining,
    DualJoining,
    Transparent,
}

fn classify_arabic_joining(ch: char) -> ArabicJoining {
    if is_combining_mark(ch) || matches!(ch, '\u{064B}'..='\u{065F}' | '\u{0670}') {
        return ArabicJoining::Transparent;
    }
    match ch {
        '\u{0622}'..='\u{0625}'
        | '\u{0627}'
        | '\u{0629}'
        | '\u{062F}'..='\u{0632}'
        | '\u{0648}'
        | '\u{0649}'
        | '\u{0698}'
        | '\u{06CF}' => ArabicJoining::RightJoining,
        '\u{0626}'
        | '\u{0628}'
        | '\u{062A}'..='\u{062E}'
        | '\u{0633}'..='\u{063A}'
        | '\u{0641}'..='\u{0647}'
        | '\u{064A}'
        | '\u{067E}'
        | '\u{0686}'
        | '\u{06A0}'
        | '\u{06A4}'
        | '\u{06A9}'
        | '\u{06AF}'
        | '\u{06BD}'
        | '\u{06CC}' => ArabicJoining::DualJoining,
        _ => ArabicJoining::NonJoining,
    }
}

fn assign_arabic_joining_masks(chars: &[char], slots: &mut [GlyphSlot]) {
    let classes: Vec<ArabicJoining> = chars.iter().map(|&c| classify_arabic_joining(c)).collect();
    for (i, slot) in slots.iter_mut().enumerate() {
        let cur = classes[i];
        if !matches!(
            cur,
            ArabicJoining::RightJoining | ArabicJoining::DualJoining
        ) {
            continue;
        }
        let prev = classes[..i]
            .iter()
            .rev()
            .copied()
            .find(|&c| c != ArabicJoining::Transparent);
        let next = classes[i + 1..]
            .iter()
            .copied()
            .find(|&c| c != ArabicJoining::Transparent);
        let joins_prev = prev == Some(ArabicJoining::DualJoining);
        let joins_next = cur == ArabicJoining::DualJoining
            && matches!(
                next,
                Some(ArabicJoining::RightJoining | ArabicJoining::DualJoining)
            );
        slot.feature_mask = match (joins_prev, joins_next) {
            (false, false) => FEAT_ISOL,
            (false, true) => FEAT_INIT,
            (true, true) => FEAT_MEDI,
            (true, false) => FEAT_FINA,
        };
    }
}

#[cfg(test)]
#[path = "opentype_shaper_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "opentype_cache_tests.rs"]
mod cache_tests;
