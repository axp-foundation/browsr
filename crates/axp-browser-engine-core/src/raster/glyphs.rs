//! Vector glyph outline builder backed by `skrifa` (`OutlinePen` -> `kurbo::BezPath`).

use std::sync::Arc;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use vello_cpu::kurbo::BezPath;

use crate::fonts::FontId;
use crate::opentype_cache::{prepared_font_meta, prepared_font_meta_for_ref};
use crate::opentype_shaper::{
    PositionedGlyph, shape_run_opentype_detailed_identified, shape_run_opentype_with_features,
};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{ScriptKind, ShapedRun, TextDirection, unshape_arabic_to_base};

/// Maximum number of glyphs processed for a single text run to bound CPU time.
const MAX_GLYPHS_PER_RUN: usize = 2_048;

/// Append vector glyph outlines for a single-line horizontal run of `text` into `out`.
///
/// Advances left-to-right starting at `(start_x, baseline_y)` and stops once `pen_x > max_x`
/// or `MAX_GLYPHS_PER_RUN` characters have been visited.
/// Uses OpenType-to-viewport Y inversion (`baseline_y - y`). Returns `true` if at least one
/// glyph outline was emitted.
#[allow(dead_code)]
pub(super) fn append_text_run_advancing(
    font: &FontRef<'_>,
    text: &str,
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    out: &mut BezPath,
) -> (bool, f64) {
    let mut no_fallback = |_ch: char| None;
    append_text_run_advancing_with_fallback(
        font,
        text,
        font_px,
        start_x,
        baseline_y,
        max_x,
        VariableAxisConfig::default(),
        out,
        &mut no_fallback,
    )
}

/// Append vector glyph outlines, invoking `resolve_fallback` when the primary font lacks a glyph.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_text_run_advancing_with_fallback(
    font: &FontRef<'_>,
    text: &str,
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    axes: VariableAxisConfig,
    out: &mut BezPath,
    resolve_fallback: &mut dyn FnMut(char) -> Option<(Arc<[u8]>, FontId)>,
) -> (bool, f64) {
    if text.is_empty()
        || !font_px.is_finite()
        || font_px <= 0.0
        || !start_x.is_finite()
        || !baseline_y.is_finite()
        || !max_x.is_finite()
    {
        return (false, start_x);
    }
    let size = Size::new(font_px);
    let primary_loc = axes.skrifa_location(font);
    let location = LocationRef::from(&primary_loc);
    let meta = prepared_font_meta_for_ref(font);
    let fallback_advance = f64::from(font_px) * 0.5;

    let mut pen_x = start_x;
    let mut emitted = false;
    let mut col = 0usize;
    let tab_space_w = {
        let sp_gid = meta.map_char(font, ' ');
        font.glyph_metrics(size, location)
            .advance_width(sp_gid)
            .map(f64::from)
            .filter(|&a| a.is_finite() && a > 0.0)
            .unwrap_or(fallback_advance)
    };
    for ch in text.chars().take(MAX_GLYPHS_PER_RUN) {
        if pen_x > max_x {
            break;
        }
        let ch = if ch == '\t' {
            let spaces = 8 - (col % 8);
            let tab_w = tab_space_w * 8.0;
            let rel_x = (pen_x - start_x).max(0.0);
            let next_stop = ((rel_x / tab_w).floor() + 1.0) * tab_w;
            pen_x = start_x + next_stop;
            col += spaces;
            continue;
        } else if matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}') {
            continue;
        } else {
            col += 1;
            ch
        };
        let primary_gid = meta.map_char(font, ch);
        let (drew, adv) = if primary_gid.to_u32() != 0 {
            draw_glyph_and_advance(
                font,
                primary_gid,
                size,
                location,
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        } else if let Some((fb_bytes, fb_font_id)) = resolve_fallback(ch)
            && let Ok(fb_font) = FontRef::from_index(&fb_bytes, 0)
            && let Some(fb_gid) =
                Some(prepared_font_meta(&fb_font, fb_font_id).map_char(&fb_font, ch))
                    .filter(|g| g.to_u32() != 0)
        {
            let fb_loc = axes.skrifa_location(&fb_font);
            draw_glyph_and_advance(
                &fb_font,
                fb_gid,
                size,
                LocationRef::from(&fb_loc),
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        } else {
            draw_glyph_and_advance(
                font,
                GlyphId::default(),
                size,
                location,
                pen_x,
                baseline_y,
                fallback_advance,
                out,
            )
        };
        emitted |= drew;
        pen_x += adv;
    }
    (emitted, pen_x)
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph_and_advance(
    font: &FontRef<'_>,
    glyph_id: GlyphId,
    size: Size,
    location: LocationRef<'_>,
    pen_x: f64,
    baseline_y: f64,
    fallback_advance: f64,
    out: &mut BezPath,
) -> (bool, f64) {
    let mut emitted = false;
    if let Some(glyph) = font.outline_glyphs().get(glyph_id) {
        let mut pen = OffsetFlipPen {
            path: out,
            ox: pen_x,
            oy: baseline_y,
        };
        if glyph
            .draw(DrawSettings::unhinted(size, location), &mut pen)
            .is_ok()
        {
            emitted = true;
        }
    }
    let advance = font
        .glyph_metrics(size, location)
        .advance_width(glyph_id)
        .map_or(fallback_advance, f64::from);
    let adv = if advance.is_finite() && advance >= 0.0 {
        advance
    } else {
        fallback_advance
    };
    (emitted, adv)
}

/// Append vector glyph outlines for pre-shaped OpenType [`PositionedGlyph`]s into `out`.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_positioned_glyphs_to_path(
    font: &FontRef<'_>,
    glyphs: &[PositionedGlyph],
    font_px: f32,
    start_x: f64,
    baseline_y: f64,
    max_x: f64,
    axes: VariableAxisConfig,
    out: &mut BezPath,
) -> (bool, f64) {
    if glyphs.is_empty()
        || !font_px.is_finite()
        || font_px <= 0.0
        || !start_x.is_finite()
        || !baseline_y.is_finite()
        || !max_x.is_finite()
    {
        return (false, start_x);
    }
    let size = Size::new(font_px);
    let primary_loc = axes.skrifa_location(font);
    let location = LocationRef::from(&primary_loc);
    let outlines = font.outline_glyphs();
    let mut pen_x = start_x;
    let mut emitted = false;
    for g in glyphs.iter().take(MAX_GLYPHS_PER_RUN) {
        if pen_x > max_x {
            break;
        }
        if let Some(outline) = outlines.get(g.glyph_id) {
            let mut pen = OffsetFlipPen {
                path: out,
                ox: pen_x + f64::from(g.x_offset),
                oy: baseline_y - f64::from(g.y_offset),
            };
            if outline
                .draw(DrawSettings::unhinted(size, location), &mut pen)
                .is_ok()
            {
                emitted = true;
            }
        }
        let adv = f64::from(g.x_advance);
        if adv.is_finite() && adv >= 0.0 {
            pen_x += adv;
        }
    }
    (emitted, pen_x)
}

/// Return the scaled ascender height in pixels for `font_px`, falling back to `0.8 * font_px`.
pub(super) fn scaled_ascent(font: &FontRef<'_>, font_px: f32) -> f64 {
    let size = Size::new(font_px.max(1.0));
    let m = font.metrics(size, LocationRef::default());
    if m.ascent.is_finite() && m.ascent > 0.0 {
        f64::from(m.ascent)
    } else {
        f64::from(font_px.max(1.0)) * 0.8
    }
}

struct OffsetFlipPen<'a> {
    path: &'a mut BezPath,
    ox: f64,
    oy: f64,
}

impl OutlinePen for OffsetFlipPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path
            .move_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path
            .line_to((self.ox + f64::from(x), self.oy - f64::from(y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.path.quad_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.path.curve_to(
            (self.ox + f64::from(cx0), self.oy - f64::from(cy0)),
            (self.ox + f64::from(cx1), self.oy - f64::from(cy1)),
            (self.ox + f64::from(x), self.oy - f64::from(y)),
        );
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// Metrics and spacing inputs shared across a single painted line.
#[derive(Clone, Copy)]
pub(super) struct LineMetrics<'a> {
    pub(super) font_px: f32,
    pub(super) baseline_y: f64,
    pub(super) pen_x: f64,
    pub(super) paint_max_x: f64,
    pub(super) letter_spacing: f32,
    pub(super) word_spacing: f32,
    pub(super) features: &'a [([u8; 4], u32)],
}

/// Apply `letter-spacing` and `word-spacing` to shaped glyph cluster ends.
pub(super) fn apply_glyph_spacing(
    glyphs: &mut [PositionedGlyph],
    text: &str,
    letter_spacing: f32,
    word_spacing: f32,
    is_last_run: bool,
) {
    if letter_spacing == 0.0 && word_spacing == 0.0 {
        return;
    }
    let len = glyphs.len();
    for i in 0..len {
        let next_cluster = glyphs.get(i + 1).map(|g| g.cluster);
        if next_cluster == Some(glyphs[i].cluster) {
            continue;
        }
        let is_last_glyph = is_last_run && i + 1 == len;
        if letter_spacing != 0.0 && !is_last_glyph {
            glyphs[i].x_advance = (glyphs[i].x_advance + letter_spacing).max(0.0);
        }
        if word_spacing != 0.0
            && text
                .get(glyphs[i].cluster as usize..)
                .and_then(|s| s.chars().next())
                .is_some_and(|ch| ch == ' ' || ch == '\u{00A0}')
        {
            glyphs[i].x_advance = (glyphs[i].x_advance + word_spacing).max(0.0);
        }
    }
}

/// Shape and paint `text` via OpenType GSUB/GPOS when `font` covers all non-control chars.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_paint_opentype_text(
    font: &FontRef<'_>,
    text: &str,
    script: ScriptKind,
    direction: TextDirection,
    lm: LineMetrics<'_>,
    pen_x: f64,
    is_last_run: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
) -> Option<(bool, f64)> {
    try_paint_opentype_text_with_id(
        font,
        None,
        text,
        script,
        direction,
        lm,
        pen_x,
        is_last_run,
        axes,
        path,
    )
}

#[allow(clippy::too_many_arguments)]
fn try_paint_opentype_text_with_id(
    font: &FontRef<'_>,
    font_id: Option<FontId>,
    text: &str,
    script: ScriptKind,
    direction: TextDirection,
    lm: LineMetrics<'_>,
    pen_x: f64,
    is_last_run: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
) -> Option<(bool, f64)> {
    use skrifa::raw::TableProvider;
    if (font.gsub().is_err() && font.gpos().is_err()) || text.is_empty() {
        return None;
    }
    let meta = match font_id {
        Some(id) => prepared_font_meta(font, id),
        None => prepared_font_meta_for_ref(font),
    };
    let all_mapped = text
        .chars()
        .filter(|ch| !ch.is_control())
        .all(|ch| meta.map_char(font, ch).to_u32() != 0);
    if !all_mapped {
        return None;
    }
    let mut positioned = if lm.features.is_empty() && font_id.is_some() {
        shape_run_opentype_detailed_identified(
            font, font_id, text, script, direction, lm.font_px, axes,
        )
        .glyphs
    } else {
        shape_run_opentype_with_features(
            font,
            text,
            script,
            direction,
            lm.font_px,
            axes,
            lm.features,
        )
    };
    if positioned.is_empty() {
        return None;
    }
    apply_glyph_spacing(
        &mut positioned,
        text,
        lm.letter_spacing,
        lm.word_spacing,
        is_last_run,
    );
    Some(append_positioned_glyphs_to_path(
        font,
        &positioned,
        lm.font_px,
        pen_x,
        lm.baseline_y,
        lm.paint_max_x,
        axes,
        path,
    ))
}

/// Resolve a fallback font for the run's first missing char and paint it via OpenType shaping.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_paint_fallback_opentype(
    primary: &FontRef<'_>,
    run: &ShapedRun,
    lm: LineMetrics<'_>,
    pen_x: f64,
    is_last_run: bool,
    axes: VariableAxisConfig,
    resolve_fb: &mut dyn FnMut(char) -> Option<(Arc<[u8]>, FontId)>,
    path: &mut BezPath,
) -> Option<(bool, f64)> {
    let meta = prepared_font_meta_for_ref(primary);
    let missing = run.text.chars().find(|&ch| {
        !ch.is_control() && !ch.is_whitespace() && meta.map_char(primary, ch).to_u32() == 0
    })?;
    let (fb_bytes, fb_font_id) = resolve_fb(missing)?;
    let fb_font = FontRef::from_index(&fb_bytes, 0).ok()?;
    if let Some(res) = try_paint_opentype_text_with_id(
        &fb_font,
        Some(fb_font_id),
        &run.text,
        run.script,
        run.direction,
        lm,
        pen_x,
        is_last_run,
        axes,
        path,
    ) {
        return Some(res);
    }
    if run.script == ScriptKind::Arabic {
        let base = unshape_arabic_to_base(&run.text);
        if base != run.text {
            return try_paint_opentype_text_with_id(
                &fb_font,
                Some(fb_font_id),
                &base,
                run.script,
                run.direction,
                lm,
                pen_x,
                is_last_run,
                axes,
                path,
            );
        }
    }
    None
}
