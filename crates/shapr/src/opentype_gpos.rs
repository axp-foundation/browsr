//! Pure-Rust OpenType `GPOS` table evaluator (types 1, 2, 4, 5, 6, 7/extension).

use skrifa::raw::TableProvider;
use skrifa::raw::tables::gdef::{Gdef, GlyphClassDef, MarkGlyphSets};
use skrifa::raw::tables::gpos::{
    AnchorTable, MarkBasePos, MarkLigPos, MarkMarkPos, PairPos, PositionLookup, PositionSubtables,
    SinglePos, ValueRecord,
};
use skrifa::raw::tables::layout::{ClassDef, LookupFlag};
use skrifa::{FontRef, GlyphId, GlyphId16};

use crate::opentype_cache::{CoverageFilter, PreparedFontMeta, PreparedLookup};
use crate::opentype_shaper::{
    MAX_LOOKUP_STEPS, PositionedGlyph, collect_active_lookups, upem_scale,
};
use crate::text_shaping::ScriptKind;

/// Pre-resolved `GDEF` lookup tables hoisted outside inner shaping loops.
pub struct HoistedGdef<'a> {
    meta: Option<&'a PreparedFontMeta>,
    raw: Option<Gdef<'a>>,
    glyph_classes: Option<ClassDef<'a>>,
    mark_attach: Option<ClassDef<'a>>,
    mark_sets: Option<MarkGlyphSets<'a>>,
}

impl<'a> HoistedGdef<'a> {
    /// Construct a [`HoistedGdef`] from `font` and optional cached `meta`.
    pub fn from_font(font: &FontRef<'a>, meta: Option<&'a PreparedFontMeta>) -> Self {
        if let Some(m) = meta {
            let (raw, mark_sets) = if m.has_gdef_mark_sets {
                let raw = font.gdef().ok();
                let mark_sets = raw
                    .as_ref()
                    .and_then(Gdef::mark_glyph_sets_def)
                    .and_then(Result::ok);
                (raw, mark_sets)
            } else {
                (None, None)
            };
            return Self {
                meta,
                raw,
                glyph_classes: None,
                mark_attach: None,
                mark_sets,
            };
        }
        let raw = font.gdef().ok();
        let glyph_classes = raw
            .as_ref()
            .and_then(Gdef::glyph_class_def)
            .and_then(Result::ok);
        let mark_attach = raw
            .as_ref()
            .and_then(Gdef::mark_attach_class_def)
            .and_then(Result::ok);
        let mark_sets = raw
            .as_ref()
            .and_then(Gdef::mark_glyph_sets_def)
            .and_then(Result::ok);
        Self {
            meta,
            raw,
            glyph_classes,
            mark_attach,
            mark_sets,
        }
    }

    #[inline]
    fn glyph_class(&self, gid16: u16) -> u8 {
        if let Some(meta) = self.meta {
            return meta.glyph_class(gid16);
        }
        self.glyph_classes
            .as_ref()
            .map_or(0, |cd| cd.get(gid16) as u8)
    }

    #[inline]
    fn is_mark_class_def_present(&self) -> bool {
        self.meta
            .map_or(self.glyph_classes.is_some(), |m| !m.gdef_classes.is_empty())
    }

    #[inline]
    fn mark_attach_matches(&self, gid16: u16, expected: u8) -> bool {
        if let Some(meta) = self.meta {
            if meta.gdef_mark_attach.is_empty() {
                return true;
            }
            return meta.mark_attach_class(gid16) == expected;
        }
        self.mark_attach
            .as_ref()
            .is_none_or(|cd| cd.get(gid16) == u32::from(expected))
    }

    /// Return `true` when `gid` is skipped under `flag` and `mark_filtering_set`.
    #[inline]
    pub fn should_skip(
        &self,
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
        if self.meta.map_or(self.raw.is_none(), |m| !m.has_gdef)
            && !self.is_mark_class_def_present()
        {
            return false;
        }
        let gid16 = gid.to_u32() as u16;
        let class = self.glyph_class(gid16);
        if ignore_base && class == GlyphClassDef::Base as u8 {
            return true;
        }
        if ignore_lig && class == GlyphClassDef::Ligature as u8 {
            return true;
        }
        if class == GlyphClassDef::Mark as u8 {
            if ignore_marks {
                return true;
            }
            if mark_att_type != 0 && !self.mark_attach_matches(gid16, mark_att_type) {
                return true;
            }
            if use_mark_set
                && let Some(set_idx) = mark_filtering_set
                && let Some(sets) = self.mark_sets.as_ref()
                && let Ok(cov) = sets.coverages().get(usize::from(set_idx))
                && cov.get(gid16).is_none()
            {
                return true;
            }
        }
        false
    }

    /// Find the next non-skipped glyph index strictly after `pos`.
    #[inline]
    pub fn next_active(
        &self,
        flag: LookupFlag,
        mark_filtering_set: Option<u16>,
        len: usize,
        pos: usize,
        mut glyph_at: impl FnMut(usize) -> GlyphId,
    ) -> Option<usize> {
        let mut i = pos.checked_add(1)?;
        while i < len {
            if !self.should_skip(flag, mark_filtering_set, glyph_at(i)) {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Find the previous non-skipped glyph index strictly before `pos`.
    #[inline]
    pub fn prev_active(
        &self,
        flag: LookupFlag,
        mark_filtering_set: Option<u16>,
        pos: usize,
        mut glyph_at: impl FnMut(usize) -> GlyphId,
    ) -> Option<usize> {
        let mut i = pos;
        while i > 0 {
            i -= 1;
            if !self.should_skip(flag, mark_filtering_set, glyph_at(i)) {
                return Some(i);
            }
        }
        None
    }
}

/// Apply pre-resolved `GPOS` lookups to `glyphs`, skipping lookups whose coverage misses the run.
///
/// Returns `true` if any active pair/contextual GPOS lookup matched a glyph in the run.
pub fn apply_gpos_prepared(
    font: &FontRef<'_>,
    meta: &PreparedFontMeta,
    glyphs: &mut [PositionedGlyph],
    lookups: &[PreparedLookup],
    units_per_em: u16,
    font_px: f32,
) -> bool {
    if !meta.has_gpos || lookups.is_empty() || glyphs.is_empty() || units_per_em == 0 {
        return false;
    }
    let scale = font_px / f32::from(units_per_em);
    if !scale.is_finite() {
        return false;
    }
    let mut steps = 0usize;
    let mut hit_pair_or_context = false;
    let mut first_idx = None;
    let mut first_hit = 0usize;
    for (idx, entry) in lookups.iter().enumerate() {
        if let Some(pos) = glyphs
            .iter()
            .position(|g| entry.coverage.matches_gid(g.glyph_id.to_u32() as u16))
        {
            first_idx = Some(idx);
            first_hit = pos;
            break;
        }
    }
    let Some(start_lookup_idx) = first_idx else {
        return false;
    };
    let gpos_opt = meta
        .gpos_range
        .and_then(|(s, e)| font.data().as_bytes().get(s..e))
        .map(skrifa::raw::FontData::new)
        .and_then(|d| {
            <skrifa::raw::tables::gpos::Gpos<'_> as skrifa::raw::FontRead<'_>>::read(d).ok()
        })
        .or_else(|| font.gpos().ok());
    let Some(gpos) = gpos_opt else {
        return false;
    };
    let Ok(lookup_list) = gpos.lookup_list() else {
        return false;
    };
    let gdef_cache = HoistedGdef::from_font(font, Some(meta));

    for (offset, entry) in lookups[start_lookup_idx..].iter().enumerate() {
        if steps >= MAX_LOOKUP_STEPS {
            break;
        }
        let start_pos = if offset == 0 {
            first_hit
        } else {
            let Some(pos) = glyphs
                .iter()
                .position(|g| entry.coverage.matches_gid(g.glyph_id.to_u32() as u16))
            else {
                continue;
            };
            pos
        };
        if entry.is_pair_or_context {
            hit_pair_or_context = true;
        }
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        apply_lookup(
            &gdef_cache,
            &lookup,
            Some(&entry.coverage),
            glyphs,
            start_pos,
            scale,
            &mut steps,
        );
    }
    hit_pair_or_context
}

/// Apply all enabled `GPOS` lookups for `script` to `glyphs` in place.
#[allow(dead_code)]
pub fn apply_gpos(
    font: &FontRef<'_>,
    glyphs: &mut [PositionedGlyph],
    script: ScriptKind,
    font_px: f32,
) {
    let Some(scale) = upem_scale(font, font_px) else {
        return;
    };
    let Ok(gpos) = font.gpos() else {
        return;
    };
    let (Ok(script_list), Ok(feature_list), Ok(lookup_list)) =
        (gpos.script_list(), gpos.feature_list(), gpos.lookup_list())
    else {
        return;
    };
    let gdef_cache = HoistedGdef::from_font(font, None);
    let active = collect_active_lookups(&script_list, &feature_list, script);
    let mut steps = 0usize;

    for entry in active {
        if steps >= MAX_LOOKUP_STEPS {
            break;
        }
        let Ok(lookup) = lookup_list.lookups().get(usize::from(entry.lookup_index)) else {
            continue;
        };
        apply_lookup(&gdef_cache, &lookup, None, glyphs, 0, scale, &mut steps);
    }
}

fn apply_lookup(
    gdef: &HoistedGdef<'_>,
    lookup: &PositionLookup<'_>,
    coverage: Option<&CoverageFilter>,
    glyphs: &mut [PositionedGlyph],
    start_pos: usize,
    scale: f32,
    steps: &mut usize,
) {
    let flag = lookup.lookup_flag();
    let mark_set = lookup.mark_filtering_set();
    let Ok(subtables) = lookup.subtables() else {
        return;
    };
    let mut i = start_pos;
    while i < glyphs.len() && *steps < MAX_LOOKUP_STEPS {
        *steps += 1;
        let gid = glyphs[i].glyph_id;
        if coverage.is_some_and(|cov| !cov.matches_gid(gid.to_u32() as u16))
            || gdef.should_skip(flag, mark_set, gid)
        {
            i += 1;
            continue;
        }
        let advance = apply_subtables_at(gdef, &subtables, flag, mark_set, glyphs, i, scale);
        i = i.saturating_add(advance.max(1));
    }
}

fn apply_subtables_at(
    gdef: &HoistedGdef<'_>,
    subtables: &PositionSubtables<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    glyphs: &mut [PositionedGlyph],
    pos: usize,
    scale: f32,
) -> usize {
    let gid = GlyphId16::new(glyphs[pos].glyph_id.to_u32() as u16);
    match subtables {
        PositionSubtables::Single(subs) => {
            for sub in subs.iter().flatten() {
                if eval_single(&sub, gid, &mut glyphs[pos], scale) {
                    return 1;
                }
            }
            1
        }
        PositionSubtables::Pair(subs) => {
            let Some(next_pos) =
                gdef.next_active(flag, mark_set, glyphs.len(), pos, |k| glyphs[k].glyph_id)
            else {
                return 1;
            };
            for sub in subs.iter().flatten() {
                if eval_pair(&sub, glyphs, pos, next_pos, scale) {
                    return 1;
                }
            }
            1
        }
        PositionSubtables::MarkToBase(subs) => {
            for sub in subs.iter().flatten() {
                if eval_mark_to_base(gdef, &sub, glyphs, pos, scale) {
                    return 1;
                }
            }
            1
        }
        PositionSubtables::MarkToLig(subs) => {
            for sub in subs.iter().flatten() {
                if eval_mark_to_lig(gdef, &sub, glyphs, pos, scale) {
                    return 1;
                }
            }
            1
        }
        PositionSubtables::MarkToMark(subs) => {
            for sub in subs.iter().flatten() {
                if eval_mark_to_mark(gdef, flag, mark_set, &sub, glyphs, pos, scale) {
                    return 1;
                }
            }
            1
        }
        _ => 1,
    }
}

fn apply_value_record(glyph: &mut PositionedGlyph, rec: &ValueRecord<'_>, scale: f32) {
    if let Some(dx) = rec.x_placement() {
        glyph.x_offset += f32::from(dx) * scale;
    }
    if let Some(dy) = rec.y_placement() {
        glyph.y_offset += f32::from(dy) * scale;
    }
    if let Some(dx) = rec.x_advance() {
        glyph.x_advance += f32::from(dx) * scale;
    }
    if let Some(dy) = rec.y_advance() {
        glyph.y_advance += f32::from(dy) * scale;
    }
}

fn eval_single(
    sub: &SinglePos<'_>,
    gid: GlyphId16,
    glyph: &mut PositionedGlyph,
    scale: f32,
) -> bool {
    match sub {
        SinglePos::Format1(f1) => {
            if f1.coverage().ok().and_then(|c| c.get(gid)).is_some() {
                apply_value_record(glyph, &f1.value_record(), scale);
                return true;
            }
            false
        }
        SinglePos::Format2(f2) => {
            let Some(idx) = f2.coverage().ok().and_then(|c| c.get(gid)) else {
                return false;
            };
            if let Ok(rec) = f2.value_records().get(idx as usize) {
                apply_value_record(glyph, &rec, scale);
                return true;
            }
            false
        }
        _ => false,
    }
}

fn eval_pair(
    sub: &PairPos<'_>,
    glyphs: &mut [PositionedGlyph],
    first_pos: usize,
    second_pos: usize,
    scale: f32,
) -> bool {
    let first_gid = GlyphId16::new(glyphs[first_pos].glyph_id.to_u32() as u16);
    let second_gid = GlyphId16::new(glyphs[second_pos].glyph_id.to_u32() as u16);
    match sub {
        PairPos::Format1(f1) => {
            let Some(cov_idx) = f1.coverage().ok().and_then(|c| c.get(first_gid)) else {
                return false;
            };
            let Ok(pair_set) = f1.pair_sets().get(cov_idx as usize) else {
                return false;
            };
            for pv in pair_set.pair_value_records().iter().flatten() {
                if pv.second_glyph() == second_gid {
                    apply_value_record(&mut glyphs[first_pos], pv.value_record1(), scale);
                    apply_value_record(&mut glyphs[second_pos], pv.value_record2(), scale);
                    return true;
                }
            }
            false
        }
        PairPos::Format2(f2) => {
            if f2.coverage().ok().and_then(|c| c.get(first_gid)).is_none() {
                return false;
            }
            let (Ok(cd1), Ok(cd2)) = (f2.class_def1(), f2.class_def2()) else {
                return false;
            };
            let c1 = cd1.get(first_gid);
            let c2 = cd2.get(second_gid);
            let Ok(class1_rec) = f2.class1_records().get(c1 as usize) else {
                return false;
            };
            let Ok(class2_rec) = class1_rec.class2_records().get(c2 as usize) else {
                return false;
            };
            apply_value_record(&mut glyphs[first_pos], class2_rec.value_record1(), scale);
            apply_value_record(&mut glyphs[second_pos], class2_rec.value_record2(), scale);
            true
        }
        _ => false,
    }
}

fn attach_to_anchor(
    glyphs: &mut [PositionedGlyph],
    target_pos: usize,
    mark_pos: usize,
    target_anchor: &AnchorTable<'_>,
    mark_anchor: &AnchorTable<'_>,
    scale: f32,
) {
    let mut sum_x = 0.0f32;
    let mut sum_y = 0.0f32;
    for g in &glyphs[target_pos..mark_pos] {
        sum_x += g.x_advance;
        sum_y += g.y_advance;
    }
    let dx_anchor = f32::from(target_anchor.x_coordinate() - mark_anchor.x_coordinate()) * scale;
    let dy_anchor = f32::from(target_anchor.y_coordinate() - mark_anchor.y_coordinate()) * scale;
    glyphs[mark_pos].x_offset = glyphs[target_pos].x_offset - sum_x + dx_anchor;
    glyphs[mark_pos].y_offset = glyphs[target_pos].y_offset - sum_y + dy_anchor;
}

fn eval_mark_to_base(
    gdef: &HoistedGdef<'_>,
    sub: &MarkBasePos<'_>,
    glyphs: &mut [PositionedGlyph],
    mark_pos: usize,
    scale: f32,
) -> bool {
    let MarkBasePos::Format1(sub) = sub else {
        return false;
    };
    let mark_gid = GlyphId16::new(glyphs[mark_pos].glyph_id.to_u32() as u16);
    let Some(mark_idx) = sub.mark_coverage().ok().and_then(|c| c.get(mark_gid)) else {
        return false;
    };
    let Some(base_pos) = gdef.prev_active(LookupFlag::IGNORE_MARKS, None, mark_pos, |k| {
        glyphs[k].glyph_id
    }) else {
        return false;
    };
    let base_gid = GlyphId16::new(glyphs[base_pos].glyph_id.to_u32() as u16);
    let Some(base_idx) = sub.base_coverage().ok().and_then(|c| c.get(base_gid)) else {
        return false;
    };
    let (Ok(mark_array), Ok(base_array)) = (sub.mark_array(), sub.base_array()) else {
        return false;
    };
    let Some(mark_rec) = mark_array.mark_records().get(mark_idx as usize) else {
        return false;
    };
    let Ok(mark_anchor) = mark_rec.mark_anchor(mark_array.offset_data()) else {
        return false;
    };
    let Ok(base_rec) = base_array.base_records().get(base_idx as usize) else {
        return false;
    };
    let class = usize::from(mark_rec.mark_class());
    let Some(Ok(base_anchor)) = base_rec.base_anchors(base_array.offset_data()).get(class) else {
        return false;
    };
    attach_to_anchor(
        glyphs,
        base_pos,
        mark_pos,
        &base_anchor,
        &mark_anchor,
        scale,
    );
    true
}

fn eval_mark_to_lig(
    gdef: &HoistedGdef<'_>,
    sub: &MarkLigPos<'_>,
    glyphs: &mut [PositionedGlyph],
    mark_pos: usize,
    scale: f32,
) -> bool {
    let MarkLigPos::Format1(sub) = sub else {
        return false;
    };
    let mark_gid = GlyphId16::new(glyphs[mark_pos].glyph_id.to_u32() as u16);
    let Some(mark_idx) = sub.mark_coverage().ok().and_then(|c| c.get(mark_gid)) else {
        return false;
    };
    let Some(lig_pos) = gdef.prev_active(LookupFlag::IGNORE_MARKS, None, mark_pos, |k| {
        glyphs[k].glyph_id
    }) else {
        return false;
    };
    let lig_gid = GlyphId16::new(glyphs[lig_pos].glyph_id.to_u32() as u16);
    let Some(lig_idx) = sub.ligature_coverage().ok().and_then(|c| c.get(lig_gid)) else {
        return false;
    };
    let (Ok(mark_array), Ok(lig_array)) = (sub.mark_array(), sub.ligature_array()) else {
        return false;
    };
    let Some(mark_rec) = mark_array.mark_records().get(mark_idx as usize) else {
        return false;
    };
    let Ok(mark_anchor) = mark_rec.mark_anchor(mark_array.offset_data()) else {
        return false;
    };
    let Ok(lig_attach) = lig_array.ligature_attaches().get(lig_idx as usize) else {
        return false;
    };
    let comp_recs = lig_attach.component_records();
    let comp_count = comp_recs.len();
    if comp_count == 0 {
        return false;
    }
    let class = usize::from(mark_rec.mark_class());
    let comp_idx = comp_count.saturating_sub(1);
    let Ok(comp_rec) = comp_recs.get(comp_idx) else {
        return false;
    };
    let Some(Ok(lig_anchor)) = comp_rec
        .ligature_anchors(lig_attach.offset_data())
        .get(class)
    else {
        return false;
    };
    attach_to_anchor(glyphs, lig_pos, mark_pos, &lig_anchor, &mark_anchor, scale);
    true
}

fn eval_mark_to_mark(
    gdef: &HoistedGdef<'_>,
    flag: LookupFlag,
    mark_set: Option<u16>,
    sub: &MarkMarkPos<'_>,
    glyphs: &mut [PositionedGlyph],
    mark1_pos: usize,
    scale: f32,
) -> bool {
    let MarkMarkPos::Format1(sub) = sub else {
        return false;
    };
    let mark1_gid = GlyphId16::new(glyphs[mark1_pos].glyph_id.to_u32() as u16);
    let Some(mark1_idx) = sub.mark1_coverage().ok().and_then(|c| c.get(mark1_gid)) else {
        return false;
    };
    let Some(mark2_pos) = gdef.prev_active(flag, mark_set, mark1_pos, |k| glyphs[k].glyph_id)
    else {
        return false;
    };
    if gdef.is_mark_class_def_present()
        && gdef.glyph_class(glyphs[mark2_pos].glyph_id.to_u32() as u16) != GlyphClassDef::Mark as u8
    {
        return false;
    }
    let mark2_gid = GlyphId16::new(glyphs[mark2_pos].glyph_id.to_u32() as u16);
    let Some(mark2_idx) = sub.mark2_coverage().ok().and_then(|c| c.get(mark2_gid)) else {
        return false;
    };
    let (Ok(mark1_array), Ok(mark2_array)) = (sub.mark1_array(), sub.mark2_array()) else {
        return false;
    };
    let Some(mark1_rec) = mark1_array.mark_records().get(mark1_idx as usize) else {
        return false;
    };
    let Ok(mark1_anchor) = mark1_rec.mark_anchor(mark1_array.offset_data()) else {
        return false;
    };
    let Ok(mark2_rec) = mark2_array.mark2_records().get(mark2_idx as usize) else {
        return false;
    };
    let class = usize::from(mark1_rec.mark_class());
    let Some(Ok(mark2_anchor)) = mark2_rec
        .mark2_anchors(mark2_array.offset_data())
        .get(class)
    else {
        return false;
    };
    attach_to_anchor(
        glyphs,
        mark2_pos,
        mark1_pos,
        &mark2_anchor,
        &mark1_anchor,
        scale,
    );
    true
}
