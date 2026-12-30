//! Bounded per-run font resolution and glyph-coverage recording for diagnostics and inspection.

use skrifa::FontRef;

use crate::opentype_shaper::shape_run_opentype;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{classify_char, detect_base_direction};

/// Default maximum number of [`FontRunRecord`] entries kept in a [`FontResolutionLog`].
pub const DEFAULT_MAX_FONT_RUN_RECORDS: usize = 512;

/// Resolution outcome captured for a single shaped text run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontRunRecord {
    /// CSS font-family names requested for this run in priority order.
    pub requested_families: Vec<String>,
    /// Actual font family name selected for shaping this run.
    pub resolved_family: String,
    /// `true` when shaping fell back outside the primary requested family.
    pub fallback_used: bool,
    /// Representative non-whitespace character from the run (`'\0'` if empty).
    pub sample_char: char,
    /// Total number of shaped glyph IDs produced for this run.
    pub glyph_count: usize,
    /// Number of shaped glyphs that mapped to `.notdef` (`glyph_id == 0`).
    pub missing_glyphs: usize,
}

/// Bounded log of [`FontRunRecord`] entries collected across a document or shaping pass.
#[derive(Debug, Clone)]
pub struct FontResolutionLog {
    records: Vec<FontRunRecord>,
    max_records: usize,
}

impl Default for FontResolutionLog {
    fn default() -> Self {
        Self::new()
    }
}

impl FontResolutionLog {
    /// Create a log using [`DEFAULT_MAX_FONT_RUN_RECORDS`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_MAX_FONT_RUN_RECORDS)
    }

    /// Create a log retaining at most `max_records` entries.
    #[must_use]
    pub fn with_limit(max_records: usize) -> Self {
        Self {
            records: Vec::new(),
            max_records,
        }
    }

    /// Append `record` if the log has remaining capacity.
    pub fn record(&mut self, record: FontRunRecord) {
        if self.records.len() < self.max_records {
            self.records.push(record);
        }
    }

    /// Return all recorded [`FontRunRecord`] entries in capture order.
    #[must_use]
    pub fn records(&self) -> &[FontRunRecord] {
        &self.records
    }

    /// Return deduplicated resolved family names in first-seen order.
    #[must_use]
    pub fn resolved_families(&self) -> Vec<String> {
        let mut out = Vec::new();
        for rec in &self.records {
            if !rec.resolved_family.is_empty() && !out.contains(&rec.resolved_family) {
                out.push(rec.resolved_family.clone());
            }
        }
        out
    }

    /// Return the number of recorded entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Return `true` when no entries have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Remove all recorded entries.
    pub fn clear(&mut self) {
        self.records.clear();
    }
}

fn pick_sample_char(text: &str) -> char {
    text.chars()
        .find(|ch| !ch.is_whitespace())
        .or_else(|| text.chars().next())
        .unwrap_or('\0')
}

/// Record pre-shaped glyph coverage for a text run into `log`.
///
/// Counts every glyph in `glyph_ids` and flags `.notdef` (`glyph_id == 0`) entries as missing.
pub fn record_shaped_run(
    requested_families: &[String],
    resolved_family: &str,
    fallback_used: bool,
    text: &str,
    glyph_ids: &[u16],
    log: &mut FontResolutionLog,
) {
    let missing_glyphs = glyph_ids.iter().filter(|&&gid| gid == 0).count();
    log.record(FontRunRecord {
        requested_families: requested_families.to_vec(),
        resolved_family: resolved_family.to_owned(),
        fallback_used,
        sample_char: pick_sample_char(text),
        glyph_count: glyph_ids.len(),
        missing_glyphs,
    });
}

/// Shape `text` against `font` and append a [`FontRunRecord`] only when `log` is `Some`.
///
/// Performs zero shaping or allocation work when `log` is `None`.
pub fn resolve_run_record(
    font: &FontRef<'_>,
    requested_families: &[String],
    resolved_family: &str,
    fallback_used: bool,
    text: &str,
    font_px: f32,
    log: Option<&mut FontResolutionLog>,
) {
    let Some(log) = log else {
        return;
    };
    let dir = detect_base_direction(text);
    let script = classify_char(pick_sample_char(text));
    let glyphs = shape_run_opentype(
        font,
        text,
        script,
        dir,
        font_px,
        VariableAxisConfig::default(),
    );
    let glyph_ids: Vec<u16> = glyphs.iter().map(|g| g.glyph_id.to_u32() as u16).collect();
    record_shaped_run(
        requested_families,
        resolved_family,
        fallback_used,
        text,
        &glyph_ids,
        log,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_latin_run_and_deduplicates_resolved_families() {
        let mut log = FontResolutionLog::new();
        let req = vec!["Inter".to_owned(), "sans-serif".to_owned()];
        record_shaped_run(
            &req,
            "Liberation Sans",
            false,
            "Hello",
            &[12, 15, 19],
            &mut log,
        );
        record_shaped_run(&req, "Liberation Sans", false, "World", &[20, 21], &mut log);

        assert_eq!(log.len(), 2);
        assert_eq!(log.resolved_families(), vec!["Liberation Sans".to_owned()]);
        let first = &log.records()[0];
        assert_eq!(first.requested_families, req);
        assert_eq!(first.resolved_family, "Liberation Sans");
        assert!(!first.fallback_used);
        assert_eq!(first.sample_char, 'H');
        assert_eq!(first.glyph_count, 3);
        assert_eq!(first.missing_glyphs, 0);
    }

    #[test]
    fn records_non_latin_fallback_and_counts_notdef_glyphs() {
        let mut log = FontResolutionLog::with_limit(2);
        let req = vec!["Liberation Sans".to_owned()];
        record_shaped_run(
            &req,
            "Noto Naskh Arabic",
            true,
            " مرحبا",
            &[0, 42, 43, 0],
            &mut log,
        );
        record_shaped_run(&req, "Noto Color Emoji", true, "🚀", &[0], &mut log);
        record_shaped_run(&req, "Dropped", true, "中", &[77], &mut log);

        assert_eq!(log.len(), 2);
        assert_eq!(
            log.resolved_families(),
            vec![
                "Noto Naskh Arabic".to_owned(),
                "Noto Color Emoji".to_owned()
            ]
        );

        let arabic = &log.records()[0];
        assert!(arabic.fallback_used);
        assert_eq!(arabic.sample_char, 'م');
        assert_eq!(arabic.glyph_count, 4);
        assert_eq!(arabic.missing_glyphs, 2);

        let emoji = &log.records()[1];
        assert!(emoji.fallback_used);
        assert_eq!(emoji.sample_char, '🚀');
        assert_eq!(emoji.glyph_count, 1);
        assert_eq!(emoji.missing_glyphs, 1);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn resolve_run_record_skips_when_log_is_none_and_shapes_when_some() {
        let bytes = crate::fonts::resolve_bundled_web_font(Some("sans-serif"), 400, false);
        let font = FontRef::new(bytes).expect("bundled sans font");
        let req = vec!["sans-serif".to_owned()];

        resolve_run_record(&font, &req, "Liberation Sans", false, "Test", 16.0, None);

        let mut log = FontResolutionLog::new();
        resolve_run_record(
            &font,
            &req,
            "Liberation Sans",
            false,
            "Test",
            16.0,
            Some(&mut log),
        );
        assert_eq!(log.len(), 1);
        assert_eq!(log.records()[0].sample_char, 'T');
        assert_eq!(log.records()[0].glyph_count, 4);
        assert_eq!(log.records()[0].missing_glyphs, 0);
    }
}
