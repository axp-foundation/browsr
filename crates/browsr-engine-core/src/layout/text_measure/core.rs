//! `skrifa`-backed text block measurement and greedy word-boundary line wrapping.

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use skrifa::raw::TableProvider;

use crate::css::WhiteSpace;
use crate::fonts::FontId;
use crate::layout::text_wrap_shaped::ShapedParagraph;
use crate::line_break::{WhiteSpaceMode, wrap_with_uax14};
use crate::opentype_shaper::measure_run_width_opentype_cached;
use crate::shaping_metrics::{
    VariableAxisConfig, default_metrics_for, measure_shaped_width_identified,
};
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, needs_shaping, shape_paragraph,
};

/// Fallback horizontal advance multiplier when a glyph metric is unavailable.
const FALLBACK_ADVANCE_FACTOR: f32 = 0.5;
/// Fallback line height multiplier when font metrics are unavailable.
pub(super) const FALLBACK_LINE_HEIGHT_FACTOR: f32 = 1.25;
/// Subpixel tolerance applied during line wrapping so shaped widths never false-overflow.
pub(super) const WRAP_SUBPIXEL_EPSILON: f64 = 1.0;
/// Tolerance absorbing `skrifa` 16.16 fixed-point scale overshoot before ceiling rounding
/// (e.g. `25px` Ahem `"XX"` measures as `50.00018px`, which rounds to `50.0`, not `51.0`).
const FIXED_SCALE_ROUND_EPS: f32 = 1e-3;

/// Ceiling-round a positive inline advance while absorbing fixed-point scaling overshoot.
#[must_use]
pub(crate) fn ceil_inline_px(raw: f32) -> f32 {
    if raw > 0.0 {
        (raw - FIXED_SCALE_ROUND_EPS).max(0.0).ceil()
    } else {
        0.0
    }
}

/// Return `true` for ASCII control characters (`\x00..=\x1F`, `\x7F`) and zero-width
/// format characters (`\u{200B}`, `\u{FEFF}`) that must never render as `.notdef` boxes.
#[must_use]
pub(crate) fn is_ignorable_control_char(ch: char) -> bool {
    matches!(ch, '\x00'..='\x1F' | '\x7F' | '\u{200B}' | '\u{FEFF}')
}

/// Normalize whitespace and strip control/zero-width characters according to `white_space`.
///
/// Under `Normal` and `NoWrap`, runs of `' '`, `'\t'`, `'\r'`, and `'\n'` collapse into a
/// single `' '` (optionally trimming leading/trailing spaces when `trim_edges` is `true`).
#[must_use]
pub(crate) fn normalize_whitespace(
    text: &str,
    white_space: WhiteSpace,
    trim_edges: bool,
) -> String {
    super::props::normalize_whitespace_cow(text, white_space, trim_edges).into_owned()
}

/// Measure the advance width of a single character in CSS pixels.
#[must_use]
pub(crate) fn char_advance(
    font: Option<&FontRef<'_>>,
    ch: char,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        return m.char_advance_or(ch, font_px, fallback);
    }
    let Some(f) = font else {
        return fallback;
    };
    let size = Size::new(font_px);
    let loc = axes.skrifa_location(f);
    let location = LocationRef::from(&loc);
    let glyph_id = crate::opentype_cache::prepared_font_meta_for_ref(f).map_char(f, ch);
    let adv = f.glyph_metrics(size, location).advance_width(glyph_id);
    match adv {
        Some(w) if w.is_finite() && w >= 0.0 => w,
        _ => fallback,
    }
}

/// Return the scaled line height in CSS pixels for `font_px` and variable font `axes`.
#[must_use]
pub(crate) fn line_height_px(
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_LINE_HEIGHT_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        return m.line_height_px_or(font_px, fallback);
    }
    let Some(f) = font else {
        return fallback;
    };
    let loc = axes.skrifa_location(f);
    let m = f.metrics(Size::new(font_px), LocationRef::from(&loc));
    let computed = m.ascent - m.descent + m.leading;
    if computed.is_finite() && computed > 0.0 {
        computed
    } else {
        fallback
    }
}

/// Measure a single line's horizontal advance width in CSS pixels.
///
/// Uses [`shape_paragraph`] for lines containing Arabic/Jawi, Hebrew, CJK,
/// Devanagari, or Emoji so shaped and full-width runs report accurate widths.
#[must_use]
pub(crate) fn measure_line_width(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    measure_line_width_with_direction_and_axes(font, None, line, font_px, None, axes)
}

#[must_use]
pub(crate) fn measure_line_width_identified(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    line: &str,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    measure_line_width_with_direction_and_axes(font, font_id, line, font_px, None, axes)
}

/// Measure a single line's horizontal advance width using an optional explicit base direction.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_line_width_with_direction(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    explicit_dir: Option<TextDirection>,
) -> f32 {
    measure_line_width_with_direction_and_axes(
        font,
        None,
        line,
        font_px,
        explicit_dir,
        VariableAxisConfig::default(),
    )
}

fn measure_line_width_with_direction_and_axes(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    line: &str,
    font_px: f32,
    explicit_dir: Option<TextDirection>,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 || line.is_empty() {
        return 0.0;
    }
    if needs_shaping(line) || explicit_dir == Some(TextDirection::Rtl) {
        let base_dir = explicit_dir.unwrap_or_else(|| detect_base_direction(line));
        let runs = shape_paragraph(line, base_dir, font_px);
        let weight = axes.weight.round().clamp(100.0, 900.0) as u16;
        let italic = axes.italic != 0.0;
        #[allow(clippy::type_complexity)]
        let mut fb_cache: std::collections::HashMap<
            char,
            Option<(std::sync::Arc<[u8]>, FontId)>,
        > = std::collections::HashMap::new();
        let mut resolve_fb = |ch: char| {
            if let Some(cached) = fb_cache.get(&ch) {
                return cached.clone();
            }
            let resolved = crate::font_fallback_cache::resolve_system_fallback_with_id_for_char(
                ch, None, weight, italic,
            );
            fb_cache.insert(ch, resolved.clone());
            resolved
        };
        return runs
            .iter()
            .map(|run| {
                shaped_run_width_with_fallback(font, font_id, run, font_px, axes, &mut resolve_fb)
            })
            .sum();
    }
    measure_shaped_width_identified(line, font, font_id, font_px, axes)
}

fn shaped_run_width_with_fallback(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    run: &ShapedRun,
    font_px: f32,
    axes: VariableAxisConfig,
    resolve_fallback: &mut dyn FnMut(char) -> Option<(std::sync::Arc<[u8]>, FontId)>,
) -> f32 {
    let Some(f) = font else {
        return run
            .text
            .chars()
            .find(|ch| !ch.is_control() && !ch.is_whitespace())
            .and_then(|ch| fallback_shaped_run_width(ch, run, font_px, axes, resolve_fallback))
            .unwrap_or(run.advance_px);
    };
    let is_complex = matches!(
        run.script,
        ScriptKind::Arabic
            | ScriptKind::Hebrew
            | ScriptKind::Cjk
            | ScriptKind::Devanagari
            | ScriptKind::Emoji
    );
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    if let Some(m) = default_metrics_for(font) {
        if is_complex
            && let Some(missing_ch) = run
                .text
                .chars()
                .find(|&ch| !ch.is_control() && !ch.is_whitespace() && !m.is_mapped_nonzero(ch))
        {
            return fallback_shaped_run_width(missing_ch, run, font_px, axes, resolve_fallback)
                .unwrap_or(run.advance_px);
        }
        return run
            .text
            .chars()
            .map(|ch| m.char_advance_or(ch, font_px, fallback))
            .sum();
    }
    if is_complex {
        let meta = crate::opentype_cache::prepared_font_meta_for_ref(f);
        if let Some(missing_ch) = run.text.chars().find(|&ch| {
            !ch.is_control() && !ch.is_whitespace() && meta.map_char(f, ch).to_u32() == 0
        }) {
            return fallback_shaped_run_width(missing_ch, run, font_px, axes, resolve_fallback)
                .unwrap_or(run.advance_px);
        }
    }
    if f.gsub().is_ok() || f.gpos().is_ok() {
        return measure_run_width_opentype_cached(
            f,
            font_id,
            &run.text,
            run.script,
            run.direction,
            font_px,
            axes,
        );
    }
    run.text
        .chars()
        .map(|ch| char_advance(font, ch, font_px, axes))
        .sum()
}

fn fallback_shaped_run_width(
    missing_ch: char,
    run: &ShapedRun,
    font_px: f32,
    axes: VariableAxisConfig,
    resolve_fallback: &mut dyn FnMut(char) -> Option<(std::sync::Arc<[u8]>, FontId)>,
) -> Option<f32> {
    let (fb_bytes, fb_font_id) = resolve_fallback(missing_ch)?;
    let fb_font = FontRef::from_index(&fb_bytes, 0).ok()?;
    let meta = crate::opentype_cache::prepared_font_meta(&fb_font, fb_font_id);
    let shape_text = if run.script == ScriptKind::Arabic
        && run.text.chars().any(|ch| {
            !ch.is_control() && !ch.is_whitespace() && meta.map_char(&fb_font, ch).to_u32() == 0
        }) {
        let base = crate::text_shaping::unshape_arabic_to_base(&run.text);
        std::borrow::Cow::Owned(base)
    } else {
        std::borrow::Cow::Borrowed(run.text.as_str())
    };
    if fb_font.gsub().is_ok() || fb_font.gpos().is_ok() {
        let fb_w = measure_run_width_opentype_cached(
            &fb_font,
            Some(fb_font_id),
            &shape_text,
            run.script,
            run.direction,
            font_px,
            axes,
        );
        if fb_w.is_finite() && fb_w > 0.0 {
            return Some(fb_w);
        }
    }
    let loc = axes.skrifa_location(&fb_font);
    let metrics = fb_font.glyph_metrics(Size::new(font_px), LocationRef::from(&loc));
    let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
    let sum: f32 = shape_text
        .chars()
        .map(
            |ch| match metrics.advance_width(meta.map_char(&fb_font, ch)) {
                Some(w) if w.is_finite() && w >= 0.0 => w,
                _ => fallback,
            },
        )
        .sum();
    (sum.is_finite() && sum > 0.0).then_some(sum)
}

/// Wrap `text` into borrowed line slices fitting within `max_width` CSS pixels.
///
/// Prefers breaking on ASCII whitespace boundaries and falls back to hard char-boundary
/// splits for tokens wider than `max_width`.
#[must_use]
pub fn wrap_text_lines<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
) -> Vec<&'a str> {
    wrap_text_lines_with_axes(
        font,
        text,
        font_px,
        max_width,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Wrap `text` into borrowed line slices using explicit variable font `axes` and `white_space`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn wrap_text_lines_with_axes<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<&'a str> {
    wrap_text_lines_with_widths(
        font,
        None,
        text,
        font_px,
        max_width,
        false,
        axes,
        white_space,
    )
    .into_iter()
    .map(|(line, _)| line)
    .collect()
}

/// Normalize whitespace/control characters and wrap `text` into owned line strings.
#[must_use]
#[allow(dead_code)]
pub(crate) fn wrap_normalized_lines_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<String> {
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return Vec::new();
    }
    wrap_text_lines_with_widths(
        font,
        None,
        &normalized,
        font_px,
        max_width,
        false,
        axes,
        white_space,
    )
    .into_iter()
    .map(|(line, _)| line.to_owned())
    .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wrap_text_lines_with_widths<'a>(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    measure_unbounded: bool,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> Vec<(&'a str, f32)> {
    if text.is_empty() {
        return Vec::new();
    }
    if white_space == WhiteSpace::NoWrap {
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let w = if measure_unbounded {
            measure_line_width_identified(font, font_id, trimmed, font_px, axes)
        } else {
            0.0
        };
        return vec![(trimmed, w)];
    }
    let no_soft_wrap = white_space == WhiteSpace::Pre;
    let unbounded = no_soft_wrap
        || !max_width.is_finite()
        || max_width <= 0.0
        || !font_px.is_finite()
        || font_px <= 0.0;
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let trimmed_para = para.trim_end_matches('\r');
        if trimmed_para.is_empty() {
            lines.push((trimmed_para, 0.0));
            continue;
        }
        if unbounded {
            let w = if measure_unbounded {
                measure_line_width_identified(font, font_id, trimmed_para, font_px, axes)
            } else {
                0.0
            };
            lines.push((trimmed_para, w));
            continue;
        }
        wrap_paragraph(
            font,
            font_id,
            trimmed_para,
            font_px,
            max_width,
            axes,
            &mut lines,
        );
    }
    lines
}

fn start_line_with_word<'a>(
    shaped: &ShapedParagraph<'_>,
    start: usize,
    word_range: (usize, usize),
    word_w: Option<f32>,
    effective_max: f64,
    para: &'a str,
    out: &mut Vec<(&'a str, f32)>,
) -> (usize, usize, f32) {
    let (word_start, word_end) = word_range;
    let w = word_w.unwrap_or_else(|| shaped.span_width(start, word_end));
    if f64::from(w) <= effective_max {
        (start, word_end, w)
    } else {
        split_long_word(shaped, para, word_start, word_end, effective_max, out)
    }
}

fn wrap_paragraph<'a>(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    para: &'a str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    out: &mut Vec<(&'a str, f32)>,
) {
    let trimmed_full = para.trim_end();
    if trimmed_full.is_empty() {
        return;
    }
    let effective_max = max_width + WRAP_SUBPIXEL_EPSILON;
    let mut shaped = ShapedParagraph::new(font, font_id, trimmed_full, font_px, axes);
    let full_w = shaped.full_width();
    if f64::from(full_w) <= effective_max {
        out.push((trimmed_full, full_w));
        return;
    }

    let mut line_start = 0usize;
    let mut line_end = 0usize;
    let mut line_w = 0.0f32;
    let mut idx = 0usize;
    let bytes = trimmed_full.as_bytes();

    while idx < trimmed_full.len() {
        while idx < trimmed_full.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= trimmed_full.len() {
            break;
        }
        let word_start = idx;
        while idx < trimmed_full.len() && !bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let word_end = idx;

        if line_end == line_start {
            let start = if line_start == 0 { 0 } else { word_start };
            (line_start, line_end, line_w) = start_line_with_word(
                &shaped,
                start,
                (word_start, word_end),
                None,
                effective_max,
                trimmed_full,
                out,
            );
            continue;
        }

        let gap = &trimmed_full[line_end..word_start];
        let gap_w = if gap == " " {
            shaped.single_space_width()
        } else {
            shaped.span_width(line_end, word_start)
        };
        let word_w = shaped.span_width(word_start, word_end);
        let est_w = line_w + gap_w + word_w;
        if f64::from(est_w) <= effective_max {
            line_end = word_end;
            line_w = est_w;
            continue;
        }

        // Check exact shaped width once at a potential break in case kerning/ligatures fit.
        let exact_cand_w = shaped.span_width(line_start, word_end);
        if f64::from(exact_cand_w) <= effective_max {
            line_end = word_end;
            line_w = exact_cand_w;
            continue;
        }

        let exact_line_w = shaped.span_width(line_start, line_end);
        out.push((&trimmed_full[line_start..line_end], exact_line_w));
        (line_start, line_end, line_w) = start_line_with_word(
            &shaped,
            word_start,
            (word_start, word_end),
            Some(word_w),
            effective_max,
            trimmed_full,
            out,
        );
    }

    if line_end > line_start {
        let exact_line_w = shaped.span_width(line_start, line_end);
        out.push((&trimmed_full[line_start..line_end], exact_line_w));
    }
}

fn split_long_word<'a>(
    shaped: &ShapedParagraph<'_>,
    para: &'a str,
    word_start: usize,
    word_end: usize,
    effective_max: f64,
    out: &mut Vec<(&'a str, f32)>,
) -> (usize, usize, f32) {
    let mut bounds: Vec<usize> = Vec::with_capacity(word_end.saturating_sub(word_start) + 1);
    bounds.push(word_start);
    for (rel_idx, ch) in para[word_start..word_end].char_indices() {
        bounds.push(word_start + rel_idx + ch.len_utf8());
    }
    let char_count = bounds.len().saturating_sub(1);
    if char_count == 0 {
        return (word_start, word_start, 0.0);
    }

    let mut lo_idx = 0usize;
    while lo_idx < char_count {
        let seg_start = bounds[lo_idx];
        let rem_w = shaped.span_width(seg_start, word_end);
        if f64::from(rem_w) <= effective_max || lo_idx + 1 >= char_count {
            return (seg_start, word_end, rem_w);
        }

        let mut low = lo_idx + 1;
        let mut high = char_count;
        let mut best_idx = low;
        let mut best_w = shaped.span_width(seg_start, bounds[low]);
        while low <= high {
            let mid = low + (high - low) / 2;
            let w = shaped.span_width(seg_start, bounds[mid]);
            if f64::from(w) <= effective_max {
                best_idx = mid;
                best_w = w;
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        while best_idx > lo_idx + 1
            && let (Some(prev), Some(next)) = (
                para[seg_start..bounds[best_idx]].chars().next_back(),
                para[bounds[best_idx]..word_end].chars().next(),
            )
            && crate::line_break::is_prohibited_break(prev, next)
        {
            best_idx -= 1;
            best_w = shaped.span_width(seg_start, bounds[best_idx]);
        }
        out.push((&para[seg_start..bounds[best_idx]], best_w));
        lo_idx = best_idx;
    }
    (word_end, word_end, 0.0)
}

/// Render a wrapped line by stripping soft hyphens (`\u{00AD}`) and appending `'-'`
/// when the line broke at a soft hyphen.
#[must_use]
pub fn render_wrapped_line(line: &str, ended_with_soft_hyphen: bool) -> String {
    let mut rendered: String = line.chars().filter(|&ch| ch != '\u{00AD}').collect();
    if ended_with_soft_hyphen {
        rendered.push('-');
    }
    rendered
}

/// Wrap `text` into borrowed line slices using UAX #14 break opportunities and `white_space`.
#[must_use]
pub fn wrap_text_lines_with_mode<'a>(
    font: Option<&FontRef<'_>>,
    text: &'a str,
    font_px: f32,
    max_width: f64,
    white_space: WhiteSpaceMode,
) -> Vec<&'a str> {
    if text.is_empty() {
        return Vec::new();
    }
    let effective_max = if max_width.is_finite() && max_width > 0.0 {
        max_width as f32
    } else {
        f32::INFINITY
    };
    wrap_with_uax14(text, effective_max, white_space, |slice| {
        measure_line_width(font, slice, font_px, VariableAxisConfig::default())
    })
}

/// Compute the `min-content` width in CSS pixels: the maximum shaped width of any
/// unbreakable whitespace-delimited word in `text`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_min_content_width(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
) -> f32 {
    measure_min_content_width_with_axes_identified(
        font,
        None,
        text,
        font_px,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Compute `min-content` width using explicit variable font `axes` and `white_space`.
#[must_use]
pub(crate) fn measure_min_content_width_with_axes_identified(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    text: &str,
    font_px: f32,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> f32 {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return 0.0;
    }
    let raw = match white_space {
        WhiteSpace::NoWrap => {
            measure_line_width_identified(font, font_id, &normalized, font_px, axes)
        }
        WhiteSpace::Pre => normalized
            .split('\n')
            .map(|line| measure_line_width_identified(font, font_id, line, font_px, axes))
            .fold(0.0f32, f32::max),
        WhiteSpace::Normal
        | WhiteSpace::PreWrap
        | WhiteSpace::PreLine
        | WhiteSpace::BreakSpaces => normalized
            .split_whitespace()
            .map(|word| measure_line_width_identified(font, font_id, word, font_px, axes))
            .fold(0.0f32, f32::max),
    };
    if raw > 0.0 { raw.ceil() } else { 0.0 }
}

/// Compute `(width, height)` in CSS pixels for a text block under optional `max_width`.
#[must_use]
pub fn measure_text_block(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
) -> (f32, f32) {
    measure_text_block_with_axes_identified(
        font,
        None,
        text,
        font_px,
        max_width,
        VariableAxisConfig::default(),
        WhiteSpace::Normal,
    )
}

/// Measure `(width, height)` in CSS pixels for a text block using explicit `axes` and `white_space`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_text_block_with_axes(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> (f32, f32) {
    measure_text_block_with_axes_identified(font, None, text, font_px, max_width, axes, white_space)
}

/// Measure `(width, height)` in CSS pixels using an optional load-time [`FontId`].
#[must_use]
pub(crate) fn measure_text_block_with_axes_identified(
    font: Option<&FontRef<'_>>,
    font_id: Option<FontId>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let normalized = normalize_whitespace(text, white_space, true);
    if normalized.is_empty() {
        return (0.0, 0.0);
    }
    let lh = line_height_px(font, font_px, axes);
    let max_w = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => f64::from(w),
        _ => f64::INFINITY,
    };
    let lines = wrap_text_lines_with_widths(
        font,
        font_id,
        &normalized,
        font_px,
        max_w,
        true,
        axes,
        white_space,
    );
    if lines.is_empty() {
        return (0.0, lh);
    }
    let raw_w = lines.iter().map(|(_, w)| *w).fold(0.0f32, f32::max);
    let width = if raw_w > 0.0 { raw_w.ceil() } else { 0.0 };
    let height = (lines.len() as f32) * lh;
    (width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::resolve_bundled_orlo_font;

    fn uncached_char_advance(font: &FontRef<'_>, ch: char, font_px: f32) -> f32 {
        let fallback = font_px * FALLBACK_ADVANCE_FACTOR;
        let gid = font.charmap().map(ch).unwrap_or_default();
        match font
            .glyph_metrics(Size::new(font_px), LocationRef::default())
            .advance_width(gid)
        {
            Some(w) if w.is_finite() && w >= 0.0 => w,
            _ => fallback,
        }
    }

    fn uncached_line_height(font: &FontRef<'_>, font_px: f32) -> f32 {
        let m = font.metrics(Size::new(font_px), LocationRef::default());
        let computed = m.ascent - m.descent + m.leading;
        if computed.is_finite() && computed > 0.0 {
            computed
        } else {
            font_px * FALLBACK_LINE_HEIGHT_FACTOR
        }
    }

    #[test]
    fn wrap_text_lines_does_not_split_images_word_at_measured_width() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        for font_px in [13.0f32, 14.0, 16.0] {
            let (measured_w, _) = measure_text_block(font.as_ref(), "Images", font_px, None);
            let lines = wrap_text_lines(font.as_ref(), "Images", font_px, f64::from(measured_w));
            assert_eq!(
                lines,
                vec!["Images"],
                "font_px={font_px}, measured_w={measured_w}"
            );
            let min_w = measure_min_content_width(font.as_ref(), "Images", font_px);
            assert!(
                min_w >= measured_w - 1.0,
                "min_content ({min_w}) must preserve full word width ({measured_w})"
            );
        }
    }

    #[test]
    fn cached_default_font_metrics_match_uncached_font_ref() {
        let bytes = crate::fonts::resolve_bundled_web_font(None, 400, false);
        let font = FontRef::new(bytes).expect("default bundled web font");
        let metrics = default_metrics_for(Some(&font)).expect("cached default font metrics");
        let axes = VariableAxisConfig::default();

        for &font_px in &[12.0f32, 16.0, 24.5] {
            let lh_cached = line_height_px(Some(&font), font_px, axes);
            let lh_raw = uncached_line_height(&font, font_px);
            assert!(
                (lh_cached - lh_raw).abs() <= 1e-4,
                "line_height mismatch at {font_px}: cached={lh_cached} raw={lh_raw}"
            );

            for b in 0x20u8..=0x7Eu8 {
                let ch = b as char;
                let cached = char_advance(Some(&font), ch, font_px, axes);
                let raw = uncached_char_advance(&font, ch, font_px);
                assert!(
                    (cached - raw).abs() <= 1e-3,
                    "ASCII {ch:?} mismatch at {font_px}: cached={cached} raw={raw}"
                );
            }

            for ch in ['é', 'ñ', 'α', '—', '€', '你', 'م'] {
                // First call populates the non-ASCII cache; second call hits the cache.
                let first = char_advance(Some(&font), ch, font_px, axes);
                let second = char_advance(Some(&font), ch, font_px, axes);
                let raw = uncached_char_advance(&font, ch, font_px);
                assert!(
                    (first - raw).abs() <= 1e-4,
                    "non-ASCII {ch:?} first mismatch at {font_px}: cached={first} raw={raw}"
                );
                assert!(
                    (second - raw).abs() <= 1e-4,
                    "non-ASCII {ch:?} second mismatch at {font_px}: cached={second} raw={raw}"
                );
            }
        }

        // Also check the cached measure_char_px path matches direct uncached FontRef widths.
        for ch in ['A', 'g', ' ', 'é', '—'] {
            if metrics.is_mapped_nonzero(ch) {
                let expected = uncached_char_advance(&font, ch, 16.0);
                let actual = metrics.measure_char_px(ch, 16.0);
                assert!(
                    (actual - expected).abs() <= 1e-4,
                    "measure_char_px mismatch for {ch:?}: actual={actual} expected={expected}"
                );
            }
        }
    }

    #[test]
    fn white_space_nowrap_and_pre_suppress_soft_wrapping() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let axes = VariableAxisConfig::default();
        let text = "one two three four five";
        let normal_lines =
            wrap_text_lines_with_axes(font.as_ref(), text, 16.0, 60.0, axes, WhiteSpace::Normal);
        assert!(normal_lines.len() > 1, "normal mode should wrap");

        let nowrap_lines =
            wrap_text_lines_with_axes(font.as_ref(), text, 16.0, 60.0, axes, WhiteSpace::NoWrap);
        assert_eq!(nowrap_lines, vec![text]);

        let pre_text = "first line here\nsecond line here";
        let pre_lines =
            wrap_text_lines_with_axes(font.as_ref(), pre_text, 16.0, 40.0, axes, WhiteSpace::Pre);
        assert_eq!(pre_lines, vec!["first line here", "second line here"]);
    }

    #[test]
    fn split_long_word_binary_search_splits_cleanly() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let word = "abcdefghijklmnopqrstuvwxyz0123456789";
        let lines = wrap_text_lines(font.as_ref(), word, 16.0, 64.0);
        assert!(lines.len() >= 3);
        let joined: String = lines.concat();
        assert_eq!(joined, word);
    }

    #[test]
    fn normalize_whitespace_strips_controls_and_collapses_newlines_tabs() {
        let raw = "\n\t  www.speedtest.net\r\n\u{200B}\u{FEFF}\x07\x7F  ";
        assert_eq!(
            normalize_whitespace(raw, WhiteSpace::Normal, true),
            "www.speedtest.net"
        );
        assert_eq!(
            normalize_whitespace(raw, WhiteSpace::NoWrap, true),
            "www.speedtest.net"
        );
        assert_eq!(
            normalize_whitespace("  foo\n\tbar  ", WhiteSpace::Normal, false),
            " foo bar "
        );
        assert_eq!(
            normalize_whitespace("a\tb\r\nc\x00\u{200B}", WhiteSpace::Pre, true),
            "a       b\nc"
        );
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let clean_dims = measure_text_block(font.as_ref(), "www.speedtest.net", 14.0, None);
        let dirty_dims = measure_text_block(font.as_ref(), raw, 14.0, None);
        assert_eq!(dirty_dims, clean_dims);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn shaped_run_width_uses_fallback_opentype_width_for_arabic_word() {
        fn push_u16(b: &mut Vec<u8>, v: u16) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        fn push_u32(b: &mut Vec<u8>, v: u32) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        fn make_cmap_bmp(pairs: &[(char, u16)]) -> Vec<u8> {
            let mut sorted = pairs.to_vec();
            sorted.sort_by_key(|(c, _)| *c as u32);
            let mut sub = Vec::new();
            push_u16(&mut sub, 4);
            let seg = (sorted.len() + 1) as u16;
            push_u16(&mut sub, 16 + seg * 8);
            push_u16(&mut sub, 0);
            push_u16(&mut sub, seg * 2);
            let mut ss = 2u16;
            while ss <= seg {
                ss *= 2;
            }
            ss /= 2;
            push_u16(&mut sub, ss * 2);
            push_u16(&mut sub, ss.trailing_zeros() as u16);
            push_u16(&mut sub, (seg - ss) * 2);
            for &(c, _) in &sorted {
                push_u16(&mut sub, c as u16);
            }
            push_u16(&mut sub, 0xFFFF);
            push_u16(&mut sub, 0);
            for &(c, _) in &sorted {
                push_u16(&mut sub, c as u16);
            }
            push_u16(&mut sub, 0xFFFF);
            for &(c, g) in &sorted {
                push_u16(&mut sub, g.wrapping_sub(c as u16));
            }
            push_u16(&mut sub, 1);
            for _ in 0..seg {
                push_u16(&mut sub, 0);
            }
            let mut cmap = Vec::new();
            push_u16(&mut cmap, 0);
            push_u16(&mut cmap, 1);
            push_u16(&mut cmap, 3);
            push_u16(&mut cmap, 1);
            push_u32(&mut cmap, 12);
            cmap.extend_from_slice(&sub);
            cmap
        }
        fn make_sfnt(pairs: &[(char, u16)], advs: &[u16]) -> Vec<u8> {
            let mut head = vec![0u8; 54];
            head[18..20].copy_from_slice(&1000u16.to_be_bytes());
            let mut hhea = vec![0u8; 36];
            hhea[34..36].copy_from_slice(&(advs.len() as u16).to_be_bytes());
            let mut maxp = Vec::new();
            push_u32(&mut maxp, 0x0001_0000);
            push_u16(&mut maxp, advs.len() as u16);
            let mut hmtx = Vec::new();
            for &a in advs {
                push_u16(&mut hmtx, a);
                push_u16(&mut hmtx, 0);
            }
            let mut gsub = Vec::new();
            push_u32(&mut gsub, 0x0001_0000);
            push_u16(&mut gsub, 10);
            push_u16(&mut gsub, 12);
            push_u16(&mut gsub, 14);
            push_u16(&mut gsub, 0);
            push_u16(&mut gsub, 0);
            push_u16(&mut gsub, 0);
            let mut tables = vec![
                (*b"GSUB", gsub),
                (*b"cmap", make_cmap_bmp(pairs)),
                (*b"head", head),
                (*b"hhea", hhea),
                (*b"hmtx", hmtx),
                (*b"maxp", maxp),
            ];
            tables.sort_by_key(|(t, _)| *t);
            let mut sfnt = Vec::new();
            push_u32(&mut sfnt, 0x0001_0000);
            push_u16(&mut sfnt, tables.len() as u16);
            push_u16(&mut sfnt, 64);
            push_u16(&mut sfnt, 2);
            push_u16(&mut sfnt, (tables.len() as u16) * 16 - 64);
            let mut off = 12 + tables.len() * 16;
            for (tag, data) in &tables {
                sfnt.extend_from_slice(tag);
                push_u32(&mut sfnt, 0);
                push_u32(&mut sfnt, off as u32);
                push_u32(&mut sfnt, data.len() as u32);
                off += (data.len() + 3) & !3;
            }
            for (_, data) in tables {
                sfnt.extend_from_slice(&data);
                while sfnt.len() % 4 != 0 {
                    sfnt.push(0);
                }
            }
            sfnt
        }

        let latin_sfnt = make_sfnt(&[('A', 1)], &[500, 600]);
        let latin_font = FontRef::new(&latin_sfnt).expect("latin font");
        let arabic_pairs = [
            ('\u{0645}', 1),
            ('\u{0644}', 2),
            ('\u{064A}', 3),
            ('\u{0633}', 4),
            ('\u{0627}', 5),
        ];
        // Distinct advances so sum = 800 + 300 + 400 + 900 + 400 + 250 = 3050 units.
        let arabic_advs = [500, 800, 300, 400, 900, 250];
        let arabic_sfnt: std::sync::Arc<[u8]> =
            std::sync::Arc::from(make_sfnt(&arabic_pairs, &arabic_advs));
        let arabic_font = FontRef::from_index(&arabic_sfnt, 0).expect("arabic font");

        let word = "مليسيا";
        let font_px = 20.0;
        let axes = VariableAxisConfig::default();
        let runs = shape_paragraph(word, TextDirection::Rtl, font_px);
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        let expected: f32 = crate::opentype_shaper::shape_run_opentype_with_features(
            &arabic_font,
            word,
            run.script,
            run.direction,
            font_px,
            axes,
            &[],
        )
        .iter()
        .map(|g| g.x_advance)
        .sum();
        let arabic_id = FontId::next();
        let mut resolve_fb = |_ch: char| Some((arabic_sfnt.clone(), arabic_id));
        let actual = shaped_run_width_with_fallback(
            Some(&latin_font),
            None,
            run,
            font_px,
            axes,
            &mut resolve_fb,
        );
        let hardcoded_estimate = 6.0 * 0.58 * font_px;
        assert!(
            (actual - expected).abs() < 0.05,
            "expected fallback OpenType width {expected}, got {actual}"
        );
        assert!(
            (actual - hardcoded_estimate).abs() > 1.0,
            "expected width ({actual}) to differ from hardcoded 6*0.58*font_px ({hardcoded_estimate})"
        );
    }
}
