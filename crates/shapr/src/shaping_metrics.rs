//! OpenType shaping metrics: ligatures, kerning, variable axes, and color-emoji clusters.

use std::sync::{Arc, OnceLock, RwLock};

use skrifa::instance::{Location, LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::raw::TableProvider;
use skrifa::raw::tables::kern::SubtableKind;
use skrifa::{FontRef, MetadataProvider, Tag};

use crate::fonts::{FontId, resolve_bundled_web_font};
use crate::opentype_cache::{FxHashMap, PreparedFontMeta, prepared_font_meta_for_ref};
use crate::opentype_shaper::measure_run_width_opentype_cached;
use crate::text_shaping::{ScriptKind, TextDirection, estimate_char_advance};

type CharFxHashMap<V> = FxHashMap<char, V>;

#[derive(Debug, Clone, Copy)]
struct CachedGlyphAdvance {
    em_advance: f32,
    has_advance: bool,
    mapped_nonzero: bool,
}

/// Precomputed glyph advance and line-height metrics for the bundled default font.
///
/// Advances are stored in `em` units (`advance_units / units_per_em`) so measuring
/// at any CSS `font_px` is a single multiply with zero `read_fonts` table lookups.
pub struct DefaultFontMetrics {
    font_bytes: &'static [u8],
    font: FontRef<'static>,
    /// Font design units per em.
    pub units_per_em: f32,
    /// Unscaled advance widths in em units for ASCII codepoints `0..128`.
    pub ascii_advances: [f32; 128],
    ascii_mapped_nonzero: [bool; 128],
    ascii_has_advance: [bool; 128],
    /// Natural line height in em units (`(ascent - descent + leading) / upem`).
    pub line_height_em: f32,
    non_ascii_advances: RwLock<CharFxHashMap<CachedGlyphAdvance>>,
}

impl DefaultFontMetrics {
    fn from_static_bytes(bytes: &'static [u8]) -> Option<Self> {
        let font = FontRef::new(bytes).ok()?;
        let unscaled = Size::unscaled();
        let loc = LocationRef::default();
        let m = font.metrics(unscaled, loc);
        let upem = f32::from(m.units_per_em);
        if !upem.is_finite() || upem <= 0.0 {
            return None;
        }
        let raw_lh = m.ascent - m.descent + m.leading;
        let line_height_em = if raw_lh.is_finite() && raw_lh > 0.0 {
            raw_lh / upem
        } else {
            0.0
        };
        let charmap = font.charmap();
        let glyph_metrics = font.glyph_metrics(unscaled, loc);
        let mut ascii_advances = [0.0f32; 128];
        let mut ascii_mapped_nonzero = [false; 128];
        let mut ascii_has_advance = [false; 128];
        for b in 0u8..128u8 {
            let mapped = charmap.map(b as char);
            let gid = mapped.unwrap_or_default();
            ascii_mapped_nonzero[b as usize] = mapped.is_some_and(|g| g.to_u32() != 0);
            if let Some(w) = glyph_metrics.advance_width(gid)
                && w.is_finite()
                && w >= 0.0
            {
                ascii_advances[b as usize] = w / upem;
                ascii_has_advance[b as usize] = true;
            }
        }
        Some(Self {
            font_bytes: bytes,
            font,
            units_per_em: upem,
            ascii_advances,
            ascii_mapped_nonzero,
            ascii_has_advance,
            line_height_em,
            non_ascii_advances: RwLock::new(CharFxHashMap::default()),
        })
    }

    /// Return `true` when `font` aliases the static bytes backing this metrics cache.
    #[inline]
    pub fn matches_font(&self, font: &FontRef<'_>) -> bool {
        let a = font.data().as_bytes();
        a.len() == self.font_bytes.len() && std::ptr::eq(a.as_ptr(), self.font_bytes.as_ptr())
    }

    #[inline]
    fn glyph_advance(&self, ch: char) -> CachedGlyphAdvance {
        if ch.is_ascii() {
            let idx = ch as usize;
            return CachedGlyphAdvance {
                em_advance: self.ascii_advances[idx],
                has_advance: self.ascii_has_advance[idx],
                mapped_nonzero: self.ascii_mapped_nonzero[idx],
            };
        }
        if let Ok(guard) = self.non_ascii_advances.read()
            && let Some(&entry) = guard.get(&ch)
        {
            return entry;
        }
        let mapped = self.font.charmap().map(ch);
        let gid = mapped.unwrap_or_default();
        let (em_advance, has_advance) = match self
            .font
            .glyph_metrics(Size::unscaled(), LocationRef::default())
            .advance_width(gid)
        {
            Some(w) if w.is_finite() && w >= 0.0 => (w / self.units_per_em, true),
            _ => (0.0, false),
        };
        let entry = CachedGlyphAdvance {
            em_advance,
            has_advance,
            mapped_nonzero: mapped.is_some_and(|g| g.to_u32() != 0),
        };
        if let Ok(mut guard) = self.non_ascii_advances.write() {
            guard.insert(ch, entry);
        }
        entry
    }

    /// Return the scaled advance of `ch` at `font_px`, or `fallback` when missing.
    #[inline]
    pub fn char_advance_or(&self, ch: char, font_px: f32, fallback: f32) -> f32 {
        let entry = self.glyph_advance(ch);
        if entry.has_advance {
            entry.em_advance * font_px
        } else {
            fallback
        }
    }

    /// Measure `ch` at `font_px`, falling back to heuristic advance estimation.
    #[inline]
    pub fn measure_char_px(&self, ch: char, font_px: f32) -> f32 {
        let entry = self.glyph_advance(ch);
        if entry.mapped_nonzero && entry.has_advance {
            entry.em_advance * font_px
        } else {
            estimate_char_advance(ch, font_px)
        }
    }

    /// Return `true` when `ch` maps to a non-zero glyph ID in this font.
    #[inline]
    pub fn is_mapped_nonzero(&self, ch: char) -> bool {
        self.glyph_advance(ch).mapped_nonzero
    }

    /// Return the natural line height at `font_px`, or `fallback` when zero.
    #[inline]
    pub fn line_height_px_or(&self, font_px: f32, fallback: f32) -> f32 {
        if self.line_height_em > 0.0 {
            self.line_height_em * font_px
        } else {
            fallback
        }
    }
}

/// Return the cached [`DefaultFontMetrics`] for the bundled default web font (Liberation Serif).
#[must_use]
pub fn cached_default_font_metrics() -> Option<&'static DefaultFontMetrics> {
    static DEFAULT_FONT_METRICS: OnceLock<Option<DefaultFontMetrics>> = OnceLock::new();
    DEFAULT_FONT_METRICS
        .get_or_init(|| {
            DefaultFontMetrics::from_static_bytes(resolve_bundled_web_font(None, 400, false))
        })
        .as_ref()
}

/// Return [`DefaultFontMetrics`] when `font` is the bundled default font.
#[inline]
#[must_use]
pub fn default_metrics_for(font: Option<&FontRef<'_>>) -> Option<&'static DefaultFontMetrics> {
    let f = font?;
    let m = cached_default_font_metrics()?;
    m.matches_font(f).then_some(m)
}

/// Clamped CSS variable font axis settings (`wght`, `wdth`, `ital`, and `opsz`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VariableAxisConfig {
    /// Font weight axis value clamped to `100.0..=900.0` (default `400.0`).
    pub weight: f32,
    /// Font width/stretch percentage axis clamped to `50.0..=200.0` (default `100.0`).
    pub width: f32,
    /// Italic axis value clamped to `0.0..=1.0` (default `0.0`).
    pub italic: f32,
    /// Optional optical size axis value (`opsz`) in points/CSS pixels.
    pub optical_size: Option<f32>,
}

impl Default for VariableAxisConfig {
    fn default() -> Self {
        Self {
            weight: 400.0,
            width: 100.0,
            italic: 0.0,
            optical_size: None,
        }
    }
}

impl VariableAxisConfig {
    /// Build clamped variable font axis settings from CSS `font-weight` and `font-stretch`.
    #[must_use]
    pub fn from_css(weight: u16, width_pct: f32) -> Self {
        let safe_width = if width_pct.is_finite() {
            width_pct.clamp(50.0, 200.0)
        } else {
            100.0
        };
        Self {
            weight: f32::from(weight).clamp(100.0, 900.0),
            width: safe_width,
            italic: 0.0,
            optical_size: None,
        }
    }

    /// Set the `ital` axis (`1.0` when `italic`, `0.0` otherwise).
    #[must_use]
    pub fn with_italic(mut self, italic: bool) -> Self {
        self.italic = if italic { 1.0 } else { 0.0 };
        self
    }

    /// Set the `opsz` axis when `opsz` is finite and positive.
    #[must_use]
    pub fn with_optical_size(mut self, opsz: f32) -> Self {
        self.optical_size = (opsz.is_finite() && opsz > 0.0).then_some(opsz);
        self
    }

    /// Convert configured axes into normalized `skrifa` variation coordinates for `font`.
    #[must_use]
    pub fn skrifa_location(self, font: &FontRef<'_>) -> Location {
        let mut settings: Vec<(Tag, f32)> = Vec::with_capacity(4);
        settings.push((Tag::new(b"wght"), self.weight));
        settings.push((Tag::new(b"wdth"), self.width));
        if self.italic > 0.0 {
            settings.push((Tag::new(b"ital"), self.italic));
        }
        if let Some(opsz) = self.optical_size
            && opsz.is_finite()
            && opsz > 0.0
        {
            settings.push((Tag::new(b"opsz"), opsz));
        }
        font.axes().location(settings)
    }

    /// Return `true` when all variable font axes are at their default values.
    #[inline]
    #[must_use]
    pub fn is_default(self) -> bool {
        self.weight == 400.0
            && self.width == 100.0
            && self.italic == 0.0
            && self.optical_size.is_none()
    }

    /// Return the horizontal advance multiplier implied by clamped `weight` and `width`.
    #[must_use]
    pub fn advance_scale(self) -> f32 {
        let width_scale = self.width / 100.0;
        let weight_delta = (self.weight - 400.0) / 500.0;
        let weight_scale = 1.0 + weight_delta * 0.04;
        (width_scale * weight_scale).max(0.5)
    }
}

/// Shaped cluster with ligature, kerning, and color-emoji metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedCluster {
    /// UTF-8 slice for this cluster.
    pub text: String,
    /// Number of emitted glyph positions in this cluster.
    pub glyph_count: usize,
    /// Total horizontal advance width in CSS pixels.
    pub advance_px: f32,
    /// Whether this cluster formed a typographic ligature (for example `fi`, `fl`, `lam+alef`).
    pub is_ligature: bool,
    /// Whether this cluster represents a color emoji sequence.
    pub is_color_emoji: bool,
}

/// Segment and measure `text` into shaped OpenType clusters.
#[must_use]
pub fn shape_clusters(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> Vec<ShapedCluster> {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return Vec::new();
    }
    let location = font.map(|f| axes.skrifa_location(f));
    let loc_ref = location
        .as_ref()
        .map_or_else(LocationRef::default, LocationRef::from);
    let has_var_axes = font.is_some_and(|f| {
        f.axes().iter().any(|axis| {
            let tag = axis.tag();
            tag == Tag::new(b"wght") || tag == Tag::new(b"wdth")
        })
    });
    let scale = if has_var_axes {
        1.0
    } else {
        axes.advance_scale()
    };
    let default_metrics = if has_var_axes {
        None
    } else {
        default_metrics_for(font)
    };
    let hoisted = if default_metrics.is_none() {
        font.map(|f| HoistedFontMetrics::new(f, loc_ref))
    } else {
        None
    };
    let chars: Vec<char> = text.chars().collect();
    let mut clusters = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        if let Some((len, adv)) = try_color_emoji_cluster(&chars[i..], font_px) {
            clusters.push(ShapedCluster {
                text: chars[i..i + len].iter().collect(),
                glyph_count: 1,
                advance_px: adv * scale,
                is_ligature: false,
                is_color_emoji: true,
            });
            i += len;
            continue;
        }
        if let Some(len) = try_ligature_len(&chars[i..]) {
            let raw_adv: f64 = chars[i..i + len]
                .iter()
                .map(|&ch| {
                    f64::from(measure_char_px_cached(
                        default_metrics,
                        hoisted.as_ref(),
                        ch,
                        font_px,
                    ))
                })
                .sum();
            let lig_adv = (raw_adv * 0.90 * f64::from(scale)) as f32;
            clusters.push(ShapedCluster {
                text: chars[i..i + len].iter().collect(),
                glyph_count: 1,
                advance_px: lig_adv,
                is_ligature: true,
                is_color_emoji: false,
            });
            i += len;
            continue;
        }

        let ch = chars[i];
        let mut adv = measure_char_px_cached(default_metrics, hoisted.as_ref(), ch, font_px);
        if let Some(&next) = chars.get(i + 1) {
            let kern = font
                .and_then(|f| read_kern_pair_px(f, ch, next, font_px))
                .unwrap_or_else(|| pair_kerning_em(ch, next) * font_px);
            adv += kern;
        }
        clusters.push(ShapedCluster {
            text: ch.to_string(),
            glyph_count: 1,
            advance_px: (adv * scale).max(0.0),
            is_ligature: false,
            is_color_emoji: false,
        });
        i += 1;
    }
    clusters
}

/// Measure total horizontal advance in CSS pixels using cluster shaping, kerning, and ligatures.
#[must_use]
pub fn measure_shaped_width(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    measure_shaped_width_identified(text, font, None, font_px, axes)
}

/// Measure total horizontal advance in CSS pixels using an optional load-time [`FontId`].
#[must_use]
pub fn measure_shaped_width_identified(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if let Some(f) = font
        && (f.gsub().is_ok() || f.gpos().is_ok())
        && !text.is_empty()
        && font_px.is_finite()
        && font_px > 0.0
    {
        return measure_run_width_opentype_cached(
            f,
            font_id,
            text,
            ScriptKind::Latin,
            TextDirection::Ltr,
            font_px,
            axes,
        );
    }
    measure_clusters_width(text, font, font_px, axes)
}

/// Zero-allocation cluster width measurement matching [`shape_clusters`] semantics.
#[must_use]
pub fn measure_clusters_width(
    text: &str,
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    if text.is_ascii() {
        let mut total = 0.0f64;
        for_each_ascii_cluster(text.as_bytes(), font, font_px, axes, |_, _, adv, _| {
            total += f64::from(adv);
        });
        return total as f32;
    }
    shape_clusters(text, font, font_px, axes)
        .iter()
        .map(|c| f64::from(c.advance_px))
        .sum::<f64>() as f32
}

/// Visit each ASCII cluster `(byte_offset, byte_len, advance_px, is_ligature)` without allocating.
pub fn for_each_ascii_cluster(
    bytes: &[u8],
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
    mut f: impl FnMut(usize, usize, f32, bool),
) {
    let location = font.map(|font_ref| axes.skrifa_location(font_ref));
    let loc_ref = location
        .as_ref()
        .map_or_else(LocationRef::default, LocationRef::from);
    let has_var_axes = font.is_some_and(|font_ref| {
        font_ref.axes().iter().any(|axis| {
            let tag = axis.tag();
            tag == Tag::new(b"wght") || tag == Tag::new(b"wdth")
        })
    });
    let scale = if has_var_axes {
        1.0
    } else {
        axes.advance_scale()
    };
    let default_metrics = if has_var_axes {
        None
    } else {
        default_metrics_for(font)
    };
    let hoisted = if default_metrics.is_none() {
        font.map(|font_ref| HoistedFontMetrics::new(font_ref, loc_ref))
    } else {
        None
    };

    let mut i = 0usize;
    while i < bytes.len() {
        let len = ascii_ligature_len(&bytes[i..]);
        if len > 0 {
            let mut raw_adv = 0.0f64;
            for &b in &bytes[i..i + len] {
                raw_adv += f64::from(measure_char_px_cached(
                    default_metrics,
                    hoisted.as_ref(),
                    b as char,
                    font_px,
                ));
            }
            f(i, len, (raw_adv * 0.90 * f64::from(scale)) as f32, true);
            i += len;
            continue;
        }
        let ch = bytes[i] as char;
        let mut adv = measure_char_px_cached(default_metrics, hoisted.as_ref(), ch, font_px);
        if let Some(&next_b) = bytes.get(i + 1) {
            let next = next_b as char;
            let kern = font
                .and_then(|font_ref| read_kern_pair_px(font_ref, ch, next, font_px))
                .unwrap_or_else(|| pair_kerning_em(ch, next) * font_px);
            adv += kern;
        }
        f(i, 1, (adv * scale).max(0.0), false);
        i += 1;
    }
}

#[inline]
fn ascii_ligature_len(slice: &[u8]) -> usize {
    if slice.len() >= 3
        && slice[0] == b'f'
        && slice[1] == b'f'
        && (slice[2] == b'i' || slice[2] == b'l')
    {
        return 3;
    }
    if slice.len() >= 2
        && slice[0] == b'f'
        && (slice[1] == b'i' || slice[1] == b'l' || slice[1] == b'f')
    {
        return 2;
    }
    0
}

struct HoistedFontMetrics<'a, 'd> {
    font: &'a FontRef<'d>,
    meta: Arc<PreparedFontMeta>,
    glyph_metrics: GlyphMetrics<'a>,
    upem: f64,
}

impl<'a, 'd> HoistedFontMetrics<'a, 'd> {
    #[inline]
    fn new(font: &'a FontRef<'d>, loc_ref: LocationRef<'a>) -> Self {
        let meta = prepared_font_meta_for_ref(font);
        let upem = f64::from(meta.units_per_em);
        Self {
            font,
            meta,
            glyph_metrics: font.glyph_metrics(Size::unscaled(), loc_ref),
            upem,
        }
    }

    #[inline]
    fn advance_px(&self, ch: char, font_px: f32) -> Option<f32> {
        if !self.upem.is_finite() || self.upem <= 0.0 {
            return None;
        }
        let gid = self.meta.map_char(self.font, ch);
        if gid.to_u32() == 0 {
            return None;
        }
        // Scale unscaled design units in f64 to avoid skrifa's 16.16 FixedScaleFactor
        // rounding (-1/65536 px per glyph, e.g. 10.0 px Ahem measuring as 9.99998474).
        let units = self.glyph_metrics.advance_width(gid)?;
        if !units.is_finite() || units < 0.0 {
            return None;
        }
        let px = ((f64::from(units) * f64::from(font_px)) / self.upem) as f32;
        px.is_finite().then_some(px)
    }
}

#[inline]
fn measure_char_px_cached(
    default_metrics: Option<&DefaultFontMetrics>,
    hoisted: Option<&HoistedFontMetrics<'_, '_>>,
    ch: char,
    font_px: f32,
) -> f32 {
    if let Some(m) = default_metrics {
        return m.measure_char_px(ch, font_px);
    }
    if let Some(h) = hoisted
        && let Some(px) = h.advance_px(ch, font_px)
    {
        return px;
    }
    estimate_char_advance(ch, font_px)
}

#[cfg(test)]
#[allow(dead_code)]
fn measure_char_px(font: Option<&FontRef<'_>>, ch: char, font_px: f32) -> f32 {
    let default_metrics = default_metrics_for(font);
    let hoisted = if default_metrics.is_none() {
        font.map(|f| HoistedFontMetrics::new(f, LocationRef::default()))
    } else {
        None
    };
    measure_char_px_cached(default_metrics, hoisted.as_ref(), ch, font_px)
}

/// Look up a horizontal format-0 OpenType `kern` pair adjustment in CSS pixels.
#[must_use]
pub fn read_kern_pair_px(font: &FontRef<'_>, left: char, right: char, font_px: f32) -> Option<f32> {
    if !font_px.is_finite() || font_px <= 0.0 {
        return None;
    }
    let kern = font.kern().ok()?;
    let meta = prepared_font_meta_for_ref(font);
    let left_gid = meta.map_char(font, left);
    let right_gid = meta.map_char(font, right);
    if left_gid.to_u32() == 0 || right_gid.to_u32() == 0 {
        return None;
    }
    let upem = font
        .metrics(Size::unscaled(), LocationRef::default())
        .units_per_em;
    if upem == 0 {
        return None;
    }
    let mut total_units = 0i32;
    let mut matched = false;
    for subtable in kern.subtables().flatten() {
        if !subtable.is_horizontal() || subtable.is_cross_stream() {
            continue;
        }
        if let Ok(SubtableKind::Format0(f0)) = subtable.kind()
            && let Some(adj) = f0.kerning(left_gid, right_gid)
        {
            total_units = total_units.saturating_add(adj);
            matched = true;
        }
    }
    if !matched {
        return None;
    }
    let px = ((f64::from(total_units) * f64::from(font_px)) / f64::from(upem)) as f32;
    px.is_finite().then_some(px)
}

fn try_ligature_len(slice: &[char]) -> Option<usize> {
    if slice.len() >= 3 {
        match (slice[0], slice[1], slice[2]) {
            ('f', 'f', 'i') | ('f', 'f', 'l') => return Some(3),
            _ => {}
        }
    }
    if slice.len() >= 2 {
        match (slice[0], slice[1]) {
            ('f', 'i') | ('f', 'l') | ('f', 'f') => return Some(2),
            // Arabic Lam + Alef mandatory ligatures.
            ('\u{0644}', '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0627}') => return Some(2),
            _ => {}
        }
    }
    None
}

fn try_color_emoji_cluster(slice: &[char], font_px: f32) -> Option<(usize, f32)> {
    let first = *slice.first()?;
    // Regional indicator flag pair.
    if is_regional_indicator(first) && slice.get(1).is_some_and(|&c| is_regional_indicator(c)) {
        return Some((2, font_px * 1.15));
    }
    if !is_emoji_base(first) {
        return None;
    }
    let mut len = 1usize;
    while len < slice.len() {
        let ch = slice[len];
        if matches!(ch, '\u{FE0F}' | '\u{1F3FB}'..='\u{1F3FF}') {
            len += 1;
            continue;
        }
        if ch == '\u{200D}' && len + 1 < slice.len() && is_emoji_base(slice[len + 1]) {
            len += 2;
            continue;
        }
        break;
    }
    Some((len, font_px * 1.1))
}

fn is_emoji_base(ch: char) -> bool {
    matches!(
        ch,
        '\u{1F300}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' | '\u{231A}'..='\u{231B}'
    )
}

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
}

/// Common Latin kerning pair adjustments expressed in em units.
fn pair_kerning_em(left: char, right: char) -> f32 {
    match (left, right) {
        ('A', 'V' | 'W' | 'Y' | 'T')
        | ('V' | 'W' | 'Y' | 'T', 'A')
        | ('L', 'T' | 'V' | 'W' | 'Y') => -0.06,
        ('T' | 'V' | 'W' | 'Y', 'o' | 'e' | 'a') | ('P', 'A') => -0.04,
        ('T', 'r' | 'y') => -0.03,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_variable_font_axes() {
        let low = VariableAxisConfig::from_css(10, 10.0);
        assert_eq!(low.weight, 100.0);
        assert_eq!(low.width, 50.0);

        let high = VariableAxisConfig::from_css(1200, 350.0);
        assert_eq!(high.weight, 900.0);
        assert_eq!(high.width, 200.0);
        assert!(high.advance_scale() > low.advance_scale());
    }

    #[test]
    fn detects_ligatures_kerning_and_color_emoji_clusters() {
        let axes = VariableAxisConfig::default();
        let clusters = shape_clusters("office", None, 16.0, axes);
        assert!(clusters.iter().any(|c| c.is_ligature && c.text == "ffi"));

        let arabic_lig = shape_clusters("\u{0644}\u{0627}", None, 16.0, axes);
        assert_eq!(arabic_lig.len(), 1);
        assert!(arabic_lig[0].is_ligature);

        let kerned = measure_shaped_width("AV", None, 16.0, axes);
        let unkerned = measure_shaped_width("AB", None, 16.0, axes);
        assert!(kerned < unkerned);

        let emoji = shape_clusters("👨‍👩‍👧‍👦", None, 16.0, axes);
        assert_eq!(emoji.len(), 1);
        assert!(emoji[0].is_color_emoji);

        let flag = shape_clusters("🇲🇾", None, 16.0, axes);
        assert_eq!(flag.len(), 1);
        assert!(flag[0].is_color_emoji);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn builds_skrifa_location_and_reads_kern_without_panic() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let axes = VariableAxisConfig::from_css(700, 110.0)
            .with_italic(true)
            .with_optical_size(18.0);
        let _loc = axes.skrifa_location(&font);
        let w = measure_shaped_width("AVATAR", Some(&font), 16.0, axes);
        assert!(w.is_finite() && w > 0.0);
        // kern lookup returns either a finite adjustment or None gracefully.
        if let Some(k) = read_kern_pair_px(&font, 'A', 'V', 16.0) {
            assert!(k.is_finite());
        }
    }
}
