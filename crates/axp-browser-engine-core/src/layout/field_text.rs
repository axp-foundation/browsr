//! Measuring and line wrapping of the text in `<input>` and `<textarea>`.
//!
//! Offsets are bytes of the text that the user edits. What the field shows can have other
//! characters, for example dots in a password field.

use std::ops::Range;

use skrifa::FontRef;
use unicode_segmentation::UnicodeSegmentation;

use crate::css::{ComputedStyle, TextTransform, WhiteSpace, apply_text_transform};
use crate::dom::NodeSlot;
use crate::line_break::{BreakOpportunity, find_line_breaks};
use crate::shaping_metrics::VariableAxisConfig;

use super::text_measure::{
    TextLayoutProps, line_height_normal_rounded_px, measure_line_width_with_props,
    normalize_whitespace, resolve_line_height_px,
};

/// Rounding error that does not start a new line.
const WIDTH_TOLERANCE: f64 = 0.01;

/// Return whether the `<textarea>` `slot` keeps each line on one line with `wrap=off`.
pub(crate) fn has_wrap_off(slot: &NodeSlot) -> bool {
    slot.attr("wrap")
        .is_some_and(|wrap| wrap.trim().eq_ignore_ascii_case("off"))
}

/// Font and spacing of the text in one field, in scaled pixels.
pub(crate) struct FieldFont<'a, 'f> {
    font: Option<&'a FontRef<'f>>,
    font_px: f32,
    axes: VariableAxisConfig,
    transform: TextTransform,
    letter_spacing: f32,
    word_spacing: f32,
    features: Vec<([u8; 4], u32)>,
    is_masked: bool,
    /// Distance between two lines.
    pub(crate) line_height: f64,
    /// Height of the glyphs, which stand in the middle of their line.
    pub(crate) glyph_height: f64,
}

impl<'a, 'f> FieldFont<'a, 'f> {
    /// Take the font of a field from its `style` at `css_px` CSS pixels.
    pub(crate) fn new(
        font: Option<&'a FontRef<'f>>,
        style: Option<&ComputedStyle>,
        css_px: f32,
        scale: f32,
        is_masked: bool,
    ) -> Self {
        let default_style = ComputedStyle::default();
        let style = style.unwrap_or(&default_style);
        let css_px = css_px.max(6.0);
        let font_px = (css_px * scale).min(256.0);
        let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
            .with_italic(style.font_italic)
            .with_optical_size(font_px);
        let line_height = resolve_line_height_px(font, css_px, axes, style.line_height) * scale;
        let glyph_height = line_height_normal_rounded_px(font, font_px, axes);
        let spacing = |px: f32| if px.is_finite() { px * scale } else { 0.0 };
        Self {
            font,
            font_px,
            axes,
            transform: style.text_transform,
            letter_spacing: spacing(style.letter_spacing),
            word_spacing: spacing(style.word_spacing),
            features: style
                .font_feature_settings
                .iter()
                .map(|feature| (feature.tag, feature.value))
                .collect(),
            is_masked,
            line_height: f64::from(line_height).max(1.0),
            glyph_height: f64::from(glyph_height).max(1.0),
        }
    }

    /// Return what the field shows for `text`, which has no line end.
    pub(crate) fn shown(&self, text: &str) -> String {
        if self.is_masked {
            return "•".repeat(text.chars().count());
        }
        let kept = normalize_whitespace(text, WhiteSpace::Pre, false);
        apply_text_transform(&kept, self.transform).into_owned()
    }

    /// Return the distance from the start of `text` to the caret after it.
    pub(crate) fn width(&self, text: &str) -> f64 {
        let shown = self.shown(text);
        if shown.is_empty() {
            return 0.0;
        }
        let props = TextLayoutProps {
            letter_spacing: self.letter_spacing,
            word_spacing: self.word_spacing,
            features: &self.features,
            ..TextLayoutProps::default()
        };
        let width =
            measure_line_width_with_props(self.font, &shown, self.font_px, self.axes, props);
        f64::from(width + self.letter_spacing)
    }

    /// Split `text` into lines. `max_width` is `None` when only a line end starts a new line.
    ///
    /// A range leaves out the line end. A soft-wrapped line keeps the spaces at its end.
    pub(crate) fn lines(&self, text: &str, max_width: Option<f64>) -> Vec<Range<usize>> {
        let mut lines = Vec::new();
        let mut start = 0;
        for paragraph in text.split('\n') {
            let end = start + paragraph.len();
            let mut from = start;
            if let Some(max_width) = max_width {
                for at in self.soft_breaks(paragraph, max_width) {
                    lines.push(from..start + at);
                    from = start + at;
                }
            }
            lines.push(from..end);
            start = end + 1;
        }
        lines
    }

    /// Return where the lines after the first start in `paragraph`.
    fn soft_breaks(&self, paragraph: &str, max_width: f64) -> Vec<usize> {
        let limit = max_width + WIDTH_TOLERANCE;
        if self.width(paragraph) <= limit {
            return Vec::new();
        }
        let mut ends: Vec<usize> = find_line_breaks(paragraph)
            .into_iter()
            .filter(|(_, kind)| *kind != BreakOpportunity::None)
            .map(|(at, _)| at)
            .filter(|&at| at < paragraph.len())
            .collect();
        ends.push(paragraph.len());
        let (mut breaks, mut used, mut start) = (Vec::new(), 0.0, 0);
        for end in ends {
            let Some(word) = paragraph.get(start..end) else {
                continue;
            };
            // Spaces at the end of a line hang over its edge.
            let needed = self.width(word.trim_end_matches(' '));
            if used > 0.0 && used + needed > limit {
                breaks.push(start);
                used = 0.0;
            }
            if needed > limit {
                used = self.break_word(word, start, limit, &mut breaks);
            } else {
                used += self.width(word);
            }
            start = end;
        }
        breaks
    }

    /// Break a word that is wider than a line. Return the width of its last line.
    fn break_word(&self, word: &str, start: usize, limit: f64, breaks: &mut Vec<usize>) -> f64 {
        let mut used = 0.0;
        for (at, cluster) in word.grapheme_indices(true) {
            let width = self.width(cluster);
            if used > 0.0 && used + width > limit && cluster != " " {
                breaks.push(start + at);
                used = 0.0;
            }
            used += width;
        }
        used
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::LineHeight;
    use crate::fonts::resolve_bundled_orlo_font;

    fn split(text: &str, max_width: impl Fn(&FieldFont<'_, '_>) -> f64) -> Vec<String> {
        let face = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let font = FieldFont::new(face.as_ref(), None, 16.0, 1.0, false);
        font.lines(text, Some(max_width(&font)))
            .into_iter()
            .map(|line| text[line].to_owned())
            .collect()
    }

    #[test]
    fn lines_break_between_words() {
        let lines = split("one two three", |font| font.width("one two"));
        assert_eq!(lines, ["one two ", "three"]);
        assert_eq!(split("a\n\nb\n", |_| 100.0), ["a", "", "b", ""]);
        assert_eq!(split("", |_| 100.0), [""]);
    }

    #[test]
    fn a_word_wider_than_the_field_breaks_inside() {
        let lines = split("a mmmmmm b", |font| font.width("mmm") + 1.0);
        assert_eq!(lines, ["a ", "mmm", "mmm ", "b"]);
    }

    #[test]
    fn the_style_sets_line_height_spacing_and_letters() {
        let face = FontRef::new(resolve_bundled_orlo_font(None, 400, false)).ok();
        let style = ComputedStyle {
            line_height: LineHeight::Px(30.0),
            letter_spacing: 5.0,
            text_transform: TextTransform::Uppercase,
            ..ComputedStyle::default()
        };
        let plain = FieldFont::new(face.as_ref(), None, 16.0, 1.0, false);
        let styled = FieldFont::new(face.as_ref(), Some(&style), 16.0, 2.0, false);
        assert!((styled.line_height - 60.0).abs() < 0.01);
        assert!(styled.glyph_height < 60.0);
        assert_eq!(styled.shown("a  b"), "A  B");
        assert!((plain.width("a  b") - plain.width("a b")) > 1.0);
        let caps = FieldFont::new(face.as_ref(), None, 16.0, 2.0, false).width("AB");
        assert!((styled.width("ab") - caps - 20.0).abs() < 0.01);

        let masked = FieldFont::new(face.as_ref(), None, 16.0, 1.0, true);
        assert_eq!(masked.shown("a😀"), "••");
    }
}
