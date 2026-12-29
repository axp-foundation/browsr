//! Gap 2 text measurement helpers: Chrome-rounded line-height, spacing, transform, and features.

use skrifa::instance::{LocationRef, Size};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, MetadataProvider};

use crate::css::{
    LineHeight, TextTransform, WhiteSpace, apply_text_transform, chrome_normal_line_height,
};
use crate::opentype_shaper::shape_run_opentype_with_features;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{detect_base_direction, shape_paragraph};

use super::core::{
    FALLBACK_LINE_HEIGHT_FACTOR, WRAP_SUBPIXEL_EPSILON, ceil_inline_px, is_ignorable_control_char,
    measure_line_width, normalize_whitespace, wrap_text_lines_with_widths,
};

/// Extra CSS text properties applied during measurement and wrapping.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextLayoutProps<'a> {
    /// Resolved CSS `line-height`.
    pub line_height: LineHeight,
    /// Resolved CSS `text-transform`.
    pub text_transform: TextTransform,
    /// Extra tracking between characters in CSS pixels.
    pub letter_spacing: f32,
    /// Extra spacing between words in CSS pixels.
    pub word_spacing: f32,
    /// First-line indentation in CSS pixels.
    pub text_indent: f32,
    /// OpenType feature tags and values applied during shaping.
    pub features: &'a [([u8; 4], u32)],
}

use std::cell::RefCell;

use crate::opentype_cache::{FxHashMap, font_ref_cache_key};

const MAX_LINE_HEIGHT_CACHE_ENTRIES: usize = 4_096;

type LineHeightCacheKey = (usize, u64, u32, u32, u32, u32, Option<u32>);

thread_local! {
    static LINE_HEIGHT_CACHE: RefCell<FxHashMap<LineHeightCacheKey, f32>> =
        RefCell::new(FxHashMap::default());
}

/// Return Chrome-rounded `line-height: normal` in CSS pixels for `font_px`.
#[must_use]
pub fn line_height_normal_rounded_px(
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let fallback = font_px * FALLBACK_LINE_HEIGHT_FACTOR;
    let Some(f) = font else {
        return fallback;
    };
    let (font_len_tag, font_hash) = font_ref_cache_key(f);
    let key: LineHeightCacheKey = (
        font_len_tag,
        font_hash,
        font_px.to_bits(),
        axes.weight.to_bits(),
        axes.width.to_bits(),
        axes.italic.to_bits(),
        axes.optical_size.map(f32::to_bits),
    );
    if let Some(cached) = LINE_HEIGHT_CACHE.with(|cache| cache.borrow().get(&key).copied()) {
        return cached;
    }
    let loc = axes.skrifa_location(f);
    let m = f.metrics(Size::new(font_px), LocationRef::from(&loc));
    let rounded = chrome_normal_line_height(m.ascent, m.descent, m.leading);
    let result = if rounded > 0.0 { rounded } else { fallback };
    LINE_HEIGHT_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= MAX_LINE_HEIGHT_CACHE_ENTRIES {
            map.clear();
        }
        map.insert(key, result);
    });
    result
}

/// Resolve an explicit or `normal` CSS [`LineHeight`] to CSS pixels.
#[must_use]
pub fn resolve_line_height_px(
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
    line_height: LineHeight,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    match line_height {
        LineHeight::Normal => line_height_normal_rounded_px(font, font_px, axes),
        other => other.resolve_px(font_px, 0.0),
    }
}

/// Return extra horizontal advance contributed by `letter_spacing` and `word_spacing`.
#[must_use]
pub(crate) fn spacing_extra_width(text: &str, letter_spacing: f32, word_spacing: f32) -> f32 {
    let ls = if letter_spacing.is_finite() {
        letter_spacing
    } else {
        0.0
    };
    let ws = if word_spacing.is_finite() {
        word_spacing
    } else {
        0.0
    };
    if (ls == 0.0 && ws == 0.0) || text.is_empty() {
        return 0.0;
    }
    let (mut chars, mut spaces) = (0usize, 0usize);
    for ch in text.chars() {
        if is_ignorable_control_char(ch) {
            continue;
        }
        chars += 1;
        if ch == ' ' || ch == '\u{00A0}' {
            spaces += 1;
        }
    }
    ls * chars.saturating_sub(1) as f32 + ws * spaces as f32
}

/// Measure a single line's width including `letter-spacing`, `word-spacing`, and `features`.
#[must_use]
pub fn measure_line_width_with_props(
    font: Option<&FontRef<'_>>,
    line: &str,
    font_px: f32,
    axes: VariableAxisConfig,
    props: TextLayoutProps<'_>,
) -> f32 {
    if !font_px.is_finite() || font_px <= 0.0 || line.is_empty() {
        return 0.0;
    }
    let base = if !props.features.is_empty()
        && let Some(f) = font
        && (f.gsub().is_ok() || f.gpos().is_ok())
    {
        shape_paragraph(line, detect_base_direction(line), font_px)
            .iter()
            .map(|r| {
                shape_run_opentype_with_features(
                    f,
                    &r.text,
                    r.script,
                    r.direction,
                    font_px,
                    axes,
                    props.features,
                )
                .iter()
                .map(|g| g.x_advance)
                .sum::<f32>()
            })
            .sum()
    } else {
        measure_line_width(font, line, font_px, axes)
    };
    (base + spacing_extra_width(line, props.letter_spacing, props.word_spacing)).max(0.0)
}

/// Normalize, transform, and wrap text respecting spacing, `text-indent`, and OpenType features.
#[must_use]
pub fn wrap_normalized_lines_with_props(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
    props: TextLayoutProps<'_>,
) -> Vec<String> {
    let norm = normalize_whitespace(text, white_space, true);
    if norm.is_empty() {
        return Vec::new();
    }
    let transformed = apply_text_transform(&norm, props.text_transform);
    let has_props = props.letter_spacing != 0.0
        || props.word_spacing != 0.0
        || props.text_indent != 0.0
        || !props.features.is_empty();
    if !has_props {
        return wrap_text_lines_with_widths(
            font,
            None,
            &transformed,
            font_px,
            max_width,
            false,
            axes,
            white_space,
        )
        .into_iter()
        .map(|(l, _)| l.to_owned())
        .collect();
    }
    if white_space == WhiteSpace::NoWrap {
        return vec![transformed.trim_end_matches(['\r', '\n']).to_owned()];
    }
    let no_wrap = white_space == WhiteSpace::Pre || !max_width.is_finite() || max_width <= 0.0;
    let indent = if props.text_indent.is_finite() {
        f64::from(props.text_indent)
    } else {
        0.0
    };
    let mut lines = Vec::new();
    for para in transformed.split('\n') {
        let p = para.trim_end_matches('\r').trim_end();
        if p.is_empty() || no_wrap {
            lines.push(p.to_owned());
            continue;
        }
        let mut cur = String::new();
        for word in p.split_ascii_whitespace() {
            let avail = if lines.is_empty() {
                (max_width - indent).max(0.0)
            } else {
                max_width
            };
            let limit = avail + WRAP_SUBPIXEL_EPSILON;
            let cand = if cur.is_empty() {
                word.to_owned()
            } else {
                format!("{cur} {word}")
            };
            let fits = cur.is_empty()
                || f64::from(measure_line_width_with_props(
                    font, &cand, font_px, axes, props,
                )) <= limit;
            if fits {
                cur = cand;
            } else {
                lines.push(std::mem::replace(&mut cur, word.to_owned()));
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
    }
    lines
}

/// Measure `(width, height)` in CSS pixels respecting [`TextLayoutProps`].
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_text_block_with_props(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_width: Option<f32>,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
    props: TextLayoutProps<'_>,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let max_w = max_width
        .filter(|w| w.is_finite() && *w > 0.0)
        .map_or(f64::INFINITY, f64::from);
    let lines =
        wrap_normalized_lines_with_props(font, text, font_px, max_w, axes, white_space, props);
    if lines.is_empty() {
        return (0.0, 0.0);
    }
    let lh = resolve_line_height_px(font, font_px, axes, props.line_height);
    let indent = if props.text_indent.is_finite() {
        props.text_indent.max(0.0)
    } else {
        0.0
    };
    let raw_w = lines.iter().enumerate().fold(0.0f32, |acc, (i, l)| {
        let extra = if i == 0 { indent } else { 0.0 };
        acc.max(measure_line_width_with_props(font, l, font_px, axes, props) + extra)
    });
    let width = if raw_w > 0.0 { raw_w.ceil() } else { 0.0 };
    (width, (lines.len() as f32) * lh)
}

/// Measure `(inline_size, block_size)` for a vertical writing-mode text block,
/// absorbing 16.16 fixed-point scale overshoot before ceiling-rounding the inline axis.
#[must_use]
#[allow(dead_code)]
pub(crate) fn measure_vertical_text_block_with_props(
    font: Option<&FontRef<'_>>,
    text: &str,
    font_px: f32,
    max_inline: Option<f32>,
    axes: VariableAxisConfig,
    white_space: WhiteSpace,
    props: TextLayoutProps<'_>,
) -> (f32, f32) {
    if text.is_empty() || !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let max_w = max_inline
        .filter(|w| w.is_finite() && *w > 0.0)
        .map_or(f64::INFINITY, f64::from);
    let lines =
        wrap_normalized_lines_with_props(font, text, font_px, max_w, axes, white_space, props);
    if lines.is_empty() {
        return (0.0, 0.0);
    }
    let lh = resolve_line_height_px(font, font_px, axes, props.line_height);
    let indent = if props.text_indent.is_finite() {
        props.text_indent.max(0.0)
    } else {
        0.0
    };
    let raw_w = lines.iter().enumerate().fold(0.0f32, |acc, (i, l)| {
        let extra = if i == 0 { indent } else { 0.0 };
        acc.max(measure_line_width_with_props(font, l, font_px, axes, props) + extra)
    });
    (ceil_inline_px(raw_w), (lines.len() as f32) * lh)
}

/// Borrow `text` directly when whitespace and control characters are already normalized.
#[must_use]
pub(crate) fn normalize_whitespace_cow(
    text: &str,
    white_space: WhiteSpace,
    trim_edges: bool,
) -> std::borrow::Cow<'_, str> {
    if is_clean_normalized_ascii(text, white_space, trim_edges) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(normalize_whitespace_owned(text, white_space, trim_edges))
}

fn normalize_whitespace_owned(text: &str, white_space: WhiteSpace, trim_edges: bool) -> String {
    match white_space {
        WhiteSpace::Normal | WhiteSpace::NoWrap => normalize_collapsed_ws(text, trim_edges),
        WhiteSpace::PreLine => normalize_pre_line_ws(text),
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
            normalize_preserved_ws(text)
        }
    }
}

fn normalize_collapsed_ws(text: &str, trim_edges: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut prev_space = false;
    let mut prev_was_zwsp = false;
    while let Some(ch) = chars.next() {
        if matches!(ch, ' ' | '\t' | '\n' | '\r') {
            let mut has_seg_break = matches!(ch, '\n' | '\r');
            while let Some(&next) = chars.peek() {
                if matches!(next, ' ' | '\t' | '\n' | '\r') {
                    has_seg_break |= matches!(next, '\n' | '\r');
                    let _ = chars.next();
                } else {
                    break;
                }
            }
            let next_is_zwsp = chars.peek() == Some(&'\u{200B}');
            // CSS Text §4.1.2: remove a segment break (and adjacent collapsible spaces)
            // when immediately preceded or followed by U+200B.
            if !(has_seg_break && (prev_was_zwsp || next_is_zwsp)) && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            prev_was_zwsp = false;
        } else if ch == '\u{200B}' {
            prev_was_zwsp = true;
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
            prev_space = false;
            prev_was_zwsp = false;
        }
    }
    if trim_edges {
        let trimmed = out.trim_matches(' ');
        if trimmed.len() != out.len() {
            return trimmed.to_owned();
        }
    }
    out
}

fn normalize_pre_line_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut prev_space = false;
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            while out.ends_with(' ') {
                let _ = out.pop();
            }
            out.push('\n');
            prev_space = true;
        } else if ch == ' ' || ch == '\t' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn normalize_preserved_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut col = 0usize;
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
            col = 0;
        } else if ch == '\n' {
            out.push('\n');
            col = 0;
        } else if ch == '\t' {
            let spaces = 8 - (col % 8);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else if !is_ignorable_control_char(ch) {
            out.push(ch);
            col += 1;
        }
    }
    out
}

#[inline]
fn is_clean_normalized_ascii(text: &str, white_space: WhiteSpace, trim_edges: bool) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    let collapse = matches!(
        white_space,
        WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine
    );
    if trim_edges && collapse && (bytes[0] == b' ' || bytes[bytes.len() - 1] == b' ') {
        return false;
    }
    let mut prev_space = false;
    for &b in bytes {
        if !(0x20..0x7F).contains(&b) {
            return false;
        }
        if b == b' ' {
            if collapse && prev_space {
                return false;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::text_shaping::{ScriptKind, TextDirection};

    #[test]
    fn line_height_normal_rounding_and_explicit_values_apply() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let axes = VariableAxisConfig::default();
        let rounded = line_height_normal_rounded_px(font.as_ref(), 16.0, axes);
        assert_eq!(
            rounded,
            rounded.round(),
            "normal line-height must be integer-rounded"
        );
        assert!(rounded >= 16.0);
        assert_eq!(
            resolve_line_height_px(font.as_ref(), 16.0, axes, LineHeight::Number(1.5)),
            24.0
        );
        assert_eq!(
            resolve_line_height_px(font.as_ref(), 16.0, axes, LineHeight::Px(30.0)),
            30.0
        );
        assert_eq!(
            resolve_line_height_px(font.as_ref(), 16.0, axes, LineHeight::Percent(200.0)),
            32.0
        );
        let props = TextLayoutProps {
            line_height: LineHeight::Px(28.0),
            text_transform: TextTransform::Uppercase,
            letter_spacing: 2.0,
            word_spacing: 4.0,
            text_indent: 10.0,
            features: &[],
        };
        let base_w = measure_line_width(font.as_ref(), "AB CD", 16.0, axes);
        let spaced_w = measure_line_width_with_props(font.as_ref(), "AB CD", 16.0, axes, props);
        // 5 chars -> 4 letter-spacing gaps (8px) + 1 word-spacing (4px) = +12px.
        assert!((spaced_w - (base_w + 12.0)).abs() < 0.05);
        let (_, h) = measure_text_block_with_props(
            font.as_ref(),
            "ab cd",
            16.0,
            None,
            axes,
            WhiteSpace::Normal,
            props,
        );
        assert_eq!(h, 28.0);
    }

    #[test]
    fn wrap_normalized_lines_with_props_transforms_and_indents() {
        let font = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let axes = VariableAxisConfig::default();
        let props = TextLayoutProps {
            text_transform: TextTransform::Uppercase,
            text_indent: 60.0,
            ..TextLayoutProps::default()
        };
        let lines = wrap_normalized_lines_with_props(
            font.as_ref(),
            "hello world",
            16.0,
            120.0,
            axes,
            WhiteSpace::Normal,
            props,
        );
        assert!(lines.iter().all(|l| l == &l.to_uppercase()));
        assert!(
            lines.len() >= 2,
            "text_indent should force earlier wrap on first line: {lines:?}"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn feature_overrides_toggle_liga_in_synthetic_sfnt() {
        fn push_u16(b: &mut Vec<u8>, v: u16) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        fn push_u32(b: &mut Vec<u8>, v: u32) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        fn make_head() -> Vec<u8> {
            let mut b = vec![0u8; 54];
            b[18..20].copy_from_slice(&1000u16.to_be_bytes());
            b
        }
        fn make_hhea(n: u16) -> Vec<u8> {
            let mut b = vec![0u8; 36];
            b[34..36].copy_from_slice(&n.to_be_bytes());
            b
        }
        fn make_maxp(n: u16) -> Vec<u8> {
            let mut b = Vec::new();
            push_u32(&mut b, 0x0001_0000);
            push_u16(&mut b, n);
            b
        }
        fn make_hmtx(advs: &[u16]) -> Vec<u8> {
            let mut b = Vec::new();
            for &a in advs {
                push_u16(&mut b, a);
                push_u16(&mut b, 0);
            }
            b
        }
        fn make_cmap(pairs: &[(char, u16)]) -> Vec<u8> {
            let mut sub = Vec::new();
            push_u16(&mut sub, 4);
            let seg = (pairs.len() + 1) as u16;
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
            for &(c, _) in pairs {
                push_u16(&mut sub, c as u16);
            }
            push_u16(&mut sub, 0xFFFF);
            push_u16(&mut sub, 0);
            for &(c, _) in pairs {
                push_u16(&mut sub, c as u16);
            }
            push_u16(&mut sub, 0xFFFF);
            for &(c, g) in pairs {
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
        // LigatureSubst: 'f'(1) + 'i'(2) -> icon/lig(3)
        let mut lig = Vec::new();
        push_u16(&mut lig, 1); // format 1
        push_u16(&mut lig, 8); // cov off
        push_u16(&mut lig, 1); // ligSetCount
        push_u16(&mut lig, 14); // ligSet off
        // cov (6 bytes): f(1)
        push_u16(&mut lig, 1);
        push_u16(&mut lig, 1);
        push_u16(&mut lig, 1);
        // ligSet (4 bytes) + lig (6 bytes)
        push_u16(&mut lig, 1);
        push_u16(&mut lig, 4);
        push_u16(&mut lig, 3); // target glyph 3
        push_u16(&mut lig, 2); // componentCount
        push_u16(&mut lig, 2); // second component 'i'
        // Lookup (type 4, flag 0, 1 subtable)
        let mut lookup = Vec::new();
        push_u16(&mut lookup, 4);
        push_u16(&mut lookup, 0);
        push_u16(&mut lookup, 1);
        push_u16(&mut lookup, 8);
        lookup.extend_from_slice(&lig);
        // GSUB with DFLT -> liga -> lookup 0
        let mut gsub = Vec::new();
        push_u32(&mut gsub, 0x0001_0000);
        push_u16(&mut gsub, 10); // scriptList (20 bytes)
        push_u16(&mut gsub, 30); // featureList (14 bytes)
        push_u16(&mut gsub, 44); // lookupList
        // scriptList (20 bytes): 1 record DFLT -> script(off 8) -> defaultLangSys(off 4)
        push_u16(&mut gsub, 1);
        gsub.extend_from_slice(b"DFLT");
        push_u16(&mut gsub, 8);
        push_u16(&mut gsub, 4);
        push_u16(&mut gsub, 0); // langSysCount
        push_u16(&mut gsub, 0); // lookupOrder
        push_u16(&mut gsub, 0xFFFF); // reqFeatureIndex
        push_u16(&mut gsub, 1); // featureIndexCount
        push_u16(&mut gsub, 0); // feature 0
        // featureList (14 bytes): 1 record liga -> feature(off 8)
        push_u16(&mut gsub, 1);
        gsub.extend_from_slice(b"liga");
        push_u16(&mut gsub, 8);
        push_u16(&mut gsub, 0); // featureParams
        push_u16(&mut gsub, 1); // lookupIndexCount
        push_u16(&mut gsub, 0); // lookup 0
        // lookupList
        push_u16(&mut gsub, 1);
        push_u16(&mut gsub, 4);
        gsub.extend_from_slice(&lookup);
        // Assemble SFNT
        let mut tables = vec![
            (*b"GSUB", gsub),
            (*b"cmap", make_cmap(&[('f', 1), ('i', 2)])),
            (*b"head", make_head()),
            (*b"hhea", make_hhea(4)),
            (*b"hmtx", make_hmtx(&[500, 400, 300, 900])),
            (*b"maxp", make_maxp(4)),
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
        let font = FontRef::new(&sfnt).expect("valid synthetic SFNT");
        let axes = VariableAxisConfig::default();
        // Default enables `liga` -> glyph 3 (900 units = 90px at 100px/1000upem).
        let on = shape_run_opentype_with_features(
            &font,
            "fi",
            ScriptKind::Latin,
            TextDirection::Ltr,
            100.0,
            axes,
            &[],
        );
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].glyph_id.to_u32(), 3);
        // `"liga" 0` disables `liga` -> two glyphs 1 (40px) + 2 (30px) = 70px.
        let off = shape_run_opentype_with_features(
            &font,
            "fi",
            ScriptKind::Latin,
            TextDirection::Ltr,
            100.0,
            axes,
            &[(*b"liga", 0)],
        );
        assert_eq!(off.len(), 2);
        let w_on = measure_line_width_with_props(
            Some(&font),
            "fi",
            100.0,
            axes,
            TextLayoutProps {
                features: &[(*b"liga", 1)],
                ..TextLayoutProps::default()
            },
        );
        let w_off = measure_line_width_with_props(
            Some(&font),
            "fi",
            100.0,
            axes,
            TextLayoutProps {
                features: &[(*b"liga", 0)],
                ..TextLayoutProps::default()
            },
        );
        assert!((w_on - 90.0).abs() < 0.05 && (w_off - 70.0).abs() < 0.05);
    }

    #[test]
    fn segment_break_adjacent_to_zwsp_collapses_to_empty() {
        let cases = [
            "ภาษา\u{200B}\nไทย",
            "ภาษา\u{200B}   \nไทย",
            "ภาษา\u{200B}\n        ไทย",
            "ภาษา\u{200B}   \n     ไทย",
            "ภาษา\u{200B}\n\n\nไทย",
            "ภาษา\u{200B}  \n   \n   \n   ไทย",
            "ภาษา\n\u{200B}ไทย",
        ];
        for input in cases {
            assert_eq!(
                normalize_whitespace(input, WhiteSpace::Normal, false),
                "ภาษาไทย",
                "input={input:?}"
            );
        }
        // Regular spaces without a segment break still collapse to a single space.
        assert_eq!(
            normalize_whitespace("ภาษา\u{200B}   ไทย", WhiteSpace::Normal, false),
            "ภาษา ไทย"
        );
    }
}
