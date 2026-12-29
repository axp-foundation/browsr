//! CSS text layout, alignment, decoration, vertical-align, and text-shadow values.

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use super::super::color::parse_color_with_current;
use super::super::flex_grid::split_top_level_whitespace;
use super::super::presentation::TextTransform;
use super::super::types::{Color, Length};
use super::super::units::{LengthContext, parse_length_percentage, parse_number, parse_px_length};
use super::super::values::split_top_level_commas;

/// Maximum `text-shadow` layers retained per style.
pub const MAX_TEXT_SHADOWS: usize = 16;

/// Return Chrome/Blink-rounded `line-height: normal` in CSS px.
///
/// Rounds each scaled metric separately (`ascent.abs().round() + descent.abs().round() +
/// line_gap.round()`), accepting positive or `skrifa`-style negative `descent`.
#[must_use]
pub fn chrome_normal_line_height(ascent: f32, descent: f32, line_gap: f32) -> f32 {
    if !ascent.is_finite() || !descent.is_finite() || !line_gap.is_finite() {
        return 0.0;
    }
    let total = ascent.abs().round() + descent.abs().round() + line_gap.round();
    if total.is_finite() && total > 0.0 {
        total
    } else {
        0.0
    }
}

/// Apply CSS `text-transform`, borrowing zero-copy when unchanged.
#[must_use]
pub fn apply_text_transform(text: &str, transform: TextTransform) -> Cow<'_, str> {
    match transform {
        TextTransform::None => Cow::Borrowed(text),
        TextTransform::Uppercase => Cow::Owned(text.to_uppercase()),
        TextTransform::Lowercase => Cow::Owned(text.to_lowercase()),
        TextTransform::Capitalize => Cow::Owned(capitalize_words(text)),
    }
}

fn capitalize_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word_start = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            if word_start {
                out.extend(ch.to_uppercase());
            } else {
                out.push(ch);
            }
            word_start = false;
        } else {
            out.push(ch);
            word_start = !((ch == '\'' || ch == '\u{2019}') && !word_start);
        }
    }
    out
}

/// Parse CSS `letter-spacing` or `word-spacing` (`normal` or `<length>` in CSS px).
#[must_use]
pub fn parse_spacing(raw: &str, ctx: &LengthContext) -> Option<f32> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("normal") {
        Some(0.0)
    } else {
        parse_px_length(t, ctx)
    }
}

/// Parse CSS `text-indent` (`<length-percentage>`).
#[must_use]
pub fn parse_text_indent(raw: &str, ctx: &LengthContext) -> Option<Length> {
    match parse_length_percentage(raw.trim(), ctx)? {
        Length::Auto => None,
        other => Some(other),
    }
}

/// Compute canonical CSS string for percentage/calc `text-decoration-thickness` or
/// `text-underline-offset` values, returning `None` when the fallback struct field suffices.
pub(in crate::css) fn format_computed_length_pct(raw: &str, ctx: &LengthContext) -> Option<String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("from-font") {
        return None;
    }
    match parse_length_percentage(t, ctx)? {
        Length::Percent(pct) => Some(format!("{}%", format_num(pct))),
        Length::Calc { px, pct } if pct.abs() >= 1e-4 => Some(format_calc_length_pct(px, pct)),
        _ => None,
    }
}

fn format_calc_length_pct(px: f32, pct: f32) -> String {
    if px.abs() < 1e-4 {
        return format!("{}%", format_num(pct));
    }
    if pct.abs() < 1e-4 {
        return format!("{}px", format_num(px));
    }
    let sign = if px < 0.0 { "-" } else { "+" };
    format!(
        "calc({}% {sign} {}px)",
        format_num(pct),
        format_num(px.abs())
    )
}

/// Resolve a `<length-percentage>` token relative to `ctx.font_size`.
pub(super) fn resolve_font_length(tok: &str, ctx: &LengthContext) -> Option<f32> {
    match parse_length_percentage(tok, ctx)? {
        Length::Px(px) => Some(px),
        Length::Percent(pct) => Some(ctx.font_size * pct / 100.0),
        Length::Calc { px, pct } => {
            let v = px + ctx.font_size * pct / 100.0;
            v.is_finite().then_some(v)
        }
        other => other.resolve_viewport_px(ctx.viewport_width, ctx.viewport_height),
    }
}

pub(super) fn format_rgba(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c.r,
            c.g,
            c.b,
            format_num(f32::from(c.a) / 255.0)
        )
    }
}

pub(super) fn format_num(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 1e-4 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r}")
    }
}

/// CSS `line-height` value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum LineHeight {
    /// Font-metric `normal` line height (Chrome-rounded).
    #[default]
    Normal,
    /// Unitless multiplier applied to `font-size`.
    Number(f32),
    /// Fixed line height in CSS pixels.
    Px(f32),
    /// Percentage relative to `font-size`.
    Percent(f32),
}

impl LineHeight {
    /// Parse a CSS `line-height` value.
    #[must_use]
    pub(in crate::css) fn parse(raw: &str, ctx: &LengthContext) -> Option<Self> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("normal") {
            return Some(Self::Normal);
        }
        if let Some(n) = parse_number(t) {
            return (n >= 0.0).then_some(Self::Number(n));
        }
        match parse_length_percentage(t, ctx)? {
            Length::Px(px) if px >= 0.0 => Some(Self::Px(px)),
            Length::Percent(pct) if pct >= 0.0 => Some(Self::Percent(pct)),
            Length::Calc { px, pct } => {
                let v = px + ctx.font_size * pct / 100.0;
                (v.is_finite() && v >= 0.0).then_some(Self::Px(v))
            }
            other => other
                .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
                .filter(|&px| px >= 0.0)
                .map(Self::Px),
        }
    }

    /// Resolve to CSS pixels given `font_size` and `normal_px`.
    #[must_use]
    pub fn resolve_px(self, font_size: f32, normal_px: f32) -> f32 {
        match self {
            Self::Normal => normal_px,
            Self::Number(n) => (font_size * n).max(0.0),
            Self::Px(px) => px.max(0.0),
            Self::Percent(pct) => (font_size * pct / 100.0).max(0.0),
        }
    }

    /// Serialize for CSSOM `getComputedStyle().lineHeight`.
    #[must_use]
    pub fn to_css_string(self) -> String {
        match self {
            Self::Normal => "normal".to_owned(),
            Self::Number(n) => format_num(n),
            Self::Px(px) => format!("{}px", format_num(px)),
            Self::Percent(pct) => format!("{}%", format_num(pct)),
        }
    }

    /// Serialize the resolved value for CSSOM `getComputedStyle().lineHeight`.
    ///
    /// Keeps `normal` as a keyword and resolves unitless numbers and percentages
    /// against `font_size` in CSS pixels.
    #[must_use]
    pub fn to_computed_css_string(self, font_size: f32) -> String {
        match self {
            Self::Normal => "normal".to_owned(),
            other => {
                let px = other.resolve_px(font_size, 0.0);
                format!("{}px", format_num(if px.is_finite() { px } else { 0.0 }))
            }
        }
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        let (tag, bits) = match *self {
            Self::Normal => (0u8, 0u32),
            Self::Number(n) => (1, n.to_bits()),
            Self::Px(px) => (2, px.to_bits()),
            Self::Percent(pct) => (3, pct.to_bits()),
        };
        tag.hash(h);
        bits.hash(h);
    }
}

/// CSS `text-align` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextAlign {
    /// Inline-start edge (`left` in LTR, `right` in RTL).
    #[default]
    Start,
    /// Inline-end edge (`right` in LTR, `left` in RTL).
    End,
    /// Physical left edge.
    Left,
    /// Physical right edge.
    Right,
    /// Centered horizontally.
    Center,
    /// Justify non-final lines across container width.
    Justify,
}

impl TextAlign {
    /// Parse a CSS `text-align` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "start" => Some(Self::Start),
            "end" => Some(Self::End),
            "left" | "-webkit-left" => Some(Self::Left),
            "right" | "-webkit-right" => Some(Self::Right),
            "center" | "-webkit-center" => Some(Self::Center),
            "justify" => Some(Self::Justify),
            _ => None,
        }
    }

    /// Canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::End => "end",
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
            Self::Justify => "justify",
        }
    }

    /// Compute horizontal line start offset relative to the content box left edge.
    #[must_use]
    pub fn resolve_offset_x(self, avail_width: f64, line_width: f64, is_rtl: bool) -> f64 {
        let slack = (avail_width - line_width).max(0.0);
        match self {
            Self::Left => 0.0,
            Self::Right => slack,
            Self::Center => slack * 0.5,
            Self::Start | Self::Justify => {
                if is_rtl {
                    slack
                } else {
                    0.0
                }
            }
            Self::End => {
                if is_rtl {
                    0.0
                } else {
                    slack
                }
            }
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// Bitflag struct for CSS `text-decoration-line`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TextDecorationLine {
    /// Draw underline below baseline.
    pub underline: bool,
    /// Draw overline above ascent.
    pub overline: bool,
    /// Draw strikethrough through glyph middle.
    pub line_through: bool,
    /// Legacy `blink` keyword (serialized per CSS Text Decoration spec, not animated).
    pub blink: bool,
}

impl TextDecorationLine {
    /// No decoration lines.
    pub const NONE: Self = Self {
        underline: false,
        overline: false,
        line_through: false,
        blink: false,
    };

    /// Return `true` when no decoration lines are active.
    #[must_use]
    pub const fn is_none(self) -> bool {
        !self.underline && !self.overline && !self.line_through && !self.blink
    }

    /// Parse a CSS `text-decoration-line` value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("none") {
            return Some(Self::NONE);
        }
        let (mut out, mut count) = (Self::NONE, 0usize);
        for tok in t.split_ascii_whitespace() {
            if !apply_line_tok(&mut out, tok) {
                return None;
            }
            count += 1;
        }
        (count > 0).then_some(out)
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub fn to_css_string(self) -> String {
        if self.is_none() {
            return "none".to_owned();
        }
        let mut parts = Vec::with_capacity(3);
        if self.underline {
            parts.push("underline");
        }
        if self.overline {
            parts.push("overline");
        }
        if self.line_through {
            parts.push("line-through");
        }
        if self.blink {
            parts.push("blink");
        }
        parts.join(" ")
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

fn apply_line_tok(line: &mut TextDecorationLine, tok: &str) -> bool {
    if tok.eq_ignore_ascii_case("underline") && !line.underline {
        line.underline = true;
    } else if tok.eq_ignore_ascii_case("overline") && !line.overline {
        line.overline = true;
    } else if tok.eq_ignore_ascii_case("line-through") && !line.line_through {
        line.line_through = true;
    } else if tok.eq_ignore_ascii_case("blink") && !line.blink {
        line.blink = true;
    } else {
        return false;
    }
    true
}

/// CSS `text-decoration-style` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextDecorationStyle {
    /// Single solid stroke.
    #[default]
    Solid,
    /// Double parallel strokes.
    Double,
    /// Dotted stroke.
    Dotted,
    /// Dashed stroke.
    Dashed,
    /// Sinusoidal wavy stroke.
    Wavy,
}

impl TextDecorationStyle {
    /// Parse a CSS `text-decoration-style` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "solid" => Some(Self::Solid),
            "double" => Some(Self::Double),
            "dotted" => Some(Self::Dotted),
            "dashed" => Some(Self::Dashed),
            "wavy" => Some(Self::Wavy),
            _ => None,
        }
    }

    /// Canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Double => "double",
            Self::Dotted => "dotted",
            Self::Dashed => "dashed",
            Self::Wavy => "wavy",
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// Combined CSS `text-decoration` state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextDecoration {
    /// Active decoration lines.
    pub line: TextDecorationLine,
    /// Stroke style.
    pub style: TextDecorationStyle,
    /// Explicit color (`None` uses element `currentcolor`).
    pub color: Option<Color>,
    /// Explicit thickness in CSS px (`None` uses `auto` or `from-font`).
    pub thickness: Option<f32>,
    /// Whether `text-decoration-thickness` was specified as `from-font`.
    pub thickness_from_font: bool,
    /// Explicit underline offset in CSS px (`None` uses `auto`).
    pub underline_offset: Option<f32>,
}

impl TextDecoration {
    /// Return `true` when no decoration line is active.
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.line.is_none()
    }

    /// Parse a CSS `text-decoration` shorthand value.
    #[must_use]
    pub(in crate::css) fn parse(
        raw: &str,
        ctx: &LengthContext,
        current_color: Option<Color>,
    ) -> Option<Self> {
        let tokens = split_top_level_whitespace(raw.trim());
        if tokens.is_empty() {
            return None;
        }
        let mut out = Self::default();
        let (mut none_ok, mut line_seen, mut style_seen, mut color_seen, mut thick_seen) =
            (false, false, false, false, false);
        for tok in tokens {
            if tok.eq_ignore_ascii_case("none") && !line_seen && !none_ok {
                none_ok = true;
            } else if apply_line_tok(&mut out.line, tok) && !none_ok {
                line_seen = true;
            } else if !style_seen && let Some(s) = TextDecorationStyle::parse(tok) {
                out.style = s;
                style_seen = true;
            } else if !thick_seen && let Some(t) = Self::parse_thickness(tok, ctx) {
                out.thickness = t;
                out.thickness_from_font = tok.eq_ignore_ascii_case("from-font");
                thick_seen = true;
            } else if !color_seen && tok.eq_ignore_ascii_case("currentcolor") {
                out.color = None;
                color_seen = true;
            } else if !color_seen && let Some(c) = parse_color_with_current(tok, current_color) {
                out.color = Some(c);
                color_seen = true;
            } else {
                return None;
            }
        }
        Some(out)
    }

    /// Parse CSS `text-decoration-thickness` (`auto`, `from-font`, `<length-percentage>`).
    #[must_use]
    pub(in crate::css) fn parse_thickness(raw: &str, ctx: &LengthContext) -> Option<Option<f32>> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("from-font") {
            return Some(None);
        }
        resolve_font_length(t, ctx)
            .filter(|&px| px >= 0.0)
            .map(Some)
    }

    /// Parse CSS `text-underline-offset` (`auto`, `<length-percentage>`).
    #[must_use]
    pub(in crate::css) fn parse_underline_offset(
        raw: &str,
        ctx: &LengthContext,
    ) -> Option<Option<f32>> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("auto") {
            return Some(None);
        }
        resolve_font_length(t, ctx).map(Some)
    }

    /// Serialize for CSSOM `getComputedStyle().textDecoration`.
    #[must_use]
    pub fn to_css_string(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(4);
        if !self.line.is_none() {
            parts.push(self.line.to_css_string());
        }
        if self.style != TextDecorationStyle::Solid {
            parts.push(self.style.as_str().to_owned());
        }
        if self.thickness_from_font {
            parts.push("from-font".to_owned());
        } else if let Some(t) = self.thickness {
            parts.push(format!("{}px", format_num(t)));
        }
        if let Some(c) = self.color {
            let color_s = if c.a == 255 {
                format!("rgb({}, {}, {})", c.r, c.g, c.b)
            } else {
                format_rgba(c)
            };
            parts.push(color_s);
        }
        if parts.is_empty() {
            "none".to_owned()
        } else {
            parts.join(" ")
        }
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.line.hash_into(h);
        self.style.hash_into(h);
        self.color.hash(h);
        self.thickness.map(f32::to_bits).hash(h);
        self.thickness_from_font.hash(h);
        self.underline_offset.map(f32::to_bits).hash(h);
    }
}

/// CSS `vertical-align` value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum VerticalAlign {
    /// Parent baseline.
    #[default]
    Baseline,
    /// Subscript baseline.
    Sub,
    /// Superscript baseline.
    Super,
    /// Align top with parent text top.
    TextTop,
    /// Align bottom with parent text bottom.
    TextBottom,
    /// Align midpoint with parent baseline plus half x-height.
    Middle,
    /// Align top with line box top.
    Top,
    /// Align bottom with line box bottom.
    Bottom,
    /// Baseline offset in CSS px.
    Px(f32),
    /// Baseline offset as percentage of `line-height`.
    Percent(f32),
}

const VALIGN_KW: &[(&str, VerticalAlign)] = &[
    ("baseline", VerticalAlign::Baseline),
    ("sub", VerticalAlign::Sub),
    ("super", VerticalAlign::Super),
    ("text-top", VerticalAlign::TextTop),
    ("text-bottom", VerticalAlign::TextBottom),
    ("middle", VerticalAlign::Middle),
    ("top", VerticalAlign::Top),
    ("bottom", VerticalAlign::Bottom),
];

impl VerticalAlign {
    /// Parse a CSS `vertical-align` value.
    #[must_use]
    pub(in crate::css) fn parse(raw: &str, ctx: &LengthContext) -> Option<Self> {
        let t = raw.trim();
        let lower = t.to_ascii_lowercase();
        if let Some((_, kw)) = VALIGN_KW.iter().find(|(k, _)| *k == lower) {
            return Some(*kw);
        }
        match parse_length_percentage(t, ctx)? {
            Length::Px(px) => Some(Self::Px(px)),
            Length::Percent(pct) => Some(Self::Percent(pct)),
            other => other
                .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
                .map(Self::Px),
        }
    }

    /// Serialize for CSSOM `getComputedStyle().verticalAlign`.
    #[must_use]
    pub fn to_css_string(self) -> String {
        match self {
            Self::Px(px) => format!("{}px", format_num(px)),
            Self::Percent(pct) => format!("{}%", format_num(pct)),
            other => VALIGN_KW
                .iter()
                .find(|(_, v)| *v == other)
                .map_or("baseline", |(k, _)| *k)
                .to_owned(),
        }
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        let (tag, bits) = match *self {
            Self::Px(px) => (8u8, px.to_bits()),
            Self::Percent(pct) => (9, pct.to_bits()),
            other => (
                VALIGN_KW.iter().position(|(_, v)| *v == other).unwrap_or(0) as u8,
                0,
            ),
        };
        tag.hash(h);
        bits.hash(h);
    }
}

/// Single CSS `text-shadow` layer (`offset-x offset-y [blur] [color]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadow {
    /// Horizontal offset in CSS px.
    pub offset_x: f32,
    /// Vertical offset in CSS px.
    pub offset_y: f32,
    /// Blur radius in CSS px (`>= 0.0`).
    pub blur: f32,
    /// Shadow color (`None` uses element foreground `currentcolor`).
    pub color: Option<Color>,
}

impl TextShadow {
    /// Parse a comma-separated CSS `text-shadow` list (`none` returns `Some(vec![])`).
    #[must_use]
    pub(in crate::css) fn parse_list(
        raw: &str,
        ctx: &LengthContext,
        current_color: Option<Color>,
    ) -> Option<Vec<Self>> {
        let t = raw.trim();
        if t.is_empty() {
            return None;
        }
        if t.eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for item in split_top_level_commas(t).into_iter().take(MAX_TEXT_SHADOWS) {
            out.push(Self::parse_single(item, ctx, current_color)?);
        }
        (!out.is_empty()).then_some(out)
    }

    fn parse_single(item: &str, ctx: &LengthContext, current_color: Option<Color>) -> Option<Self> {
        let (mut lengths, mut color) = (Vec::with_capacity(3), None);
        for tok in split_top_level_whitespace(item.trim()) {
            if let Some(px) = parse_px_length(tok, ctx) {
                if lengths.len() >= 3 {
                    return None;
                }
                lengths.push(px);
            } else if color.is_none()
                && let Some(c) = parse_color_with_current(tok, current_color)
            {
                color = Some(c);
            } else {
                return None;
            }
        }
        let blur = lengths.get(2).copied().unwrap_or(0.0);
        if lengths.len() < 2 || blur < 0.0 {
            return None;
        }
        Some(Self {
            offset_x: lengths[0],
            offset_y: lengths[1],
            blur,
            color,
        })
    }

    /// Serialize for CSSOM `getComputedStyle().textShadow`.
    #[must_use]
    pub fn format_list(shadows: &[Self]) -> String {
        if shadows.is_empty() {
            return "none".to_owned();
        }
        shadows
            .iter()
            .map(|s| {
                let c = s
                    .color
                    .map_or_else(String::new, |c| format!("{} ", format_rgba(c)));
                format!(
                    "{c}{}px {}px {}px",
                    format_num(s.offset_x),
                    format_num(s.offset_y),
                    format_num(s.blur)
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.offset_x.to_bits().hash(h);
        self.offset_y.to_bits().hash(h);
        self.blur.to_bits().hash(h);
        self.color.hash(h);
    }

    /// Hash a slice of shadows into `h`.
    pub fn hash_slice<H: Hasher>(shadows: &[Self], h: &mut H) {
        shadows.len().hash(h);
        for s in shadows {
            s.hash_into(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext::default()
    }

    #[test]
    fn chrome_normal_line_height_rounds_components_separately() {
        assert_eq!(chrome_normal_line_height(14.5, -3.7, 0.0), 19.0);
        assert_eq!(chrome_normal_line_height(14.4, 3.6, 0.4), 18.0);
        assert_eq!(chrome_normal_line_height(12.2, -3.1, 1.8), 17.0);
        assert_eq!(chrome_normal_line_height(f32::NAN, -3.0, 0.0), 0.0);
    }

    #[test]
    fn line_height_parses_resolves_and_serializes() {
        assert_eq!(
            LineHeight::parse("normal", &ctx()),
            Some(LineHeight::Normal)
        );
        assert_eq!(
            LineHeight::parse("1.5", &ctx()),
            Some(LineHeight::Number(1.5))
        );
        assert_eq!(
            LineHeight::parse("24px", &ctx()),
            Some(LineHeight::Px(24.0))
        );
        assert_eq!(
            LineHeight::parse("125%", &ctx()),
            Some(LineHeight::Percent(125.0))
        );
        assert_eq!(LineHeight::parse("-1", &ctx()), None);
        assert_eq!(LineHeight::Number(1.5).resolve_px(16.0, 19.0), 24.0);
        assert_eq!(LineHeight::Percent(150.0).resolve_px(16.0, 19.0), 24.0);
        assert_eq!(LineHeight::Normal.resolve_px(16.0, 19.0), 19.0);
        assert_eq!(LineHeight::Px(20.0).to_css_string(), "20px");
        assert_eq!(LineHeight::Normal.to_computed_css_string(16.0), "normal");
        assert_eq!(
            LineHeight::Number(1.15).to_computed_css_string(16.0),
            "18.4px"
        );
        assert_eq!(
            LineHeight::Percent(150.0).to_computed_css_string(16.0),
            "24px"
        );
        assert_eq!(LineHeight::Px(20.0).to_computed_css_string(16.0), "20px");
    }

    #[test]
    fn text_transform_converts_casing_and_borrows_none() {
        assert!(matches!(
            apply_text_transform("Hello", TextTransform::None),
            Cow::Borrowed("Hello")
        ));
        assert_eq!(
            apply_text_transform("Hello World", TextTransform::Uppercase),
            "HELLO WORLD"
        );
        assert_eq!(
            apply_text_transform("Hello World", TextTransform::Lowercase),
            "hello world"
        );
        assert_eq!(
            apply_text_transform(
                "hello world don't stop-now (yes)",
                TextTransform::Capitalize
            ),
            "Hello World Don't Stop-Now (Yes)"
        );
    }

    #[test]
    fn text_align_offsets_respect_direction() {
        assert_eq!(TextAlign::Left.resolve_offset_x(200.0, 80.0, false), 0.0);
        assert_eq!(TextAlign::Right.resolve_offset_x(200.0, 80.0, false), 120.0);
        assert_eq!(TextAlign::Center.resolve_offset_x(200.0, 80.0, false), 60.0);
        assert_eq!(TextAlign::Start.resolve_offset_x(200.0, 80.0, true), 120.0);
        assert_eq!(TextAlign::End.resolve_offset_x(200.0, 80.0, true), 0.0);
    }

    #[test]
    fn text_decoration_shorthand_parses_all_components() {
        let dec = TextDecoration::parse("underline wavy #ff0000 2px", &ctx(), None).expect("valid");
        assert!(dec.line.underline && !dec.line.overline && !dec.line.line_through);
        assert_eq!(dec.style, TextDecorationStyle::Wavy);
        assert_eq!(
            dec.color,
            Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            })
        );
        assert_eq!(dec.thickness, Some(2.0));
        assert_eq!(TextDecoration::parse("none underline", &ctx(), None), None);
        assert!(
            TextDecoration::parse("none", &ctx(), None)
                .expect("none")
                .is_none()
        );
    }

    #[test]
    fn text_decoration_computed_serialization_matches_spec() {
        let fmt = |raw: &str| {
            TextDecoration::parse(
                raw,
                &ctx(),
                Some(Color {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255,
                }),
            )
            .expect(raw)
            .to_css_string()
        };
        assert_eq!(fmt("none"), "none");
        assert_eq!(fmt("line-through"), "line-through");
        assert_eq!(fmt("solid"), "none");
        assert_eq!(fmt("currentcolor"), "none");
        assert_eq!(
            fmt("double overline underline"),
            "underline overline double"
        );
        assert_eq!(
            fmt("underline overline line-through red"),
            "underline overline line-through rgb(255, 0, 0)"
        );
        assert_eq!(
            fmt("rgba(10, 20, 30, 0.4) dotted"),
            "dotted rgba(10, 20, 30, 0.4)"
        );
        assert_eq!(
            fmt("underline dashed rgb(0, 255, 0)"),
            "underline dashed rgb(0, 255, 0)"
        );
        assert_eq!(
            fmt("underline overline line-through blink"),
            "underline overline line-through blink"
        );
        assert_eq!(
            fmt("underline overline line-through blink red"),
            "underline overline line-through blink rgb(255, 0, 0)"
        );
        assert_eq!(fmt("auto"), "none");
        assert_eq!(fmt("from-font"), "from-font");
        assert_eq!(fmt("10px"), "10px");
        assert_eq!(
            fmt("underline red from-font"),
            "underline from-font rgb(255, 0, 0)"
        );
    }

    #[test]
    fn text_shadow_parses_multiple_layers_and_rejects_spread() {
        let shadows =
            TextShadow::parse_list("1px 2px 3px red, 0 1px #00ff00", &ctx(), None).expect("valid");
        assert_eq!(shadows.len(), 2);
        assert_eq!(
            (shadows[0].offset_x, shadows[0].offset_y, shadows[0].blur),
            (1.0, 2.0, 3.0)
        );
        assert_eq!(shadows[1].blur, 0.0);
        assert_eq!(TextShadow::parse_list("none", &ctx(), None), Some(vec![]));
        assert_eq!(
            TextShadow::parse_list("1px 2px 3px 4px red", &ctx(), None),
            None
        );
        let opaque = TextShadow::parse_list("1px 1px 1px green", &ctx(), None).expect("valid");
        assert_eq!(
            TextShadow::format_list(&opaque),
            "rgb(0, 128, 0) 1px 1px 1px"
        );
        let alpha = TextShadow::parse_list("1px 1px 1px rgba(0, 128, 0, 0.5)", &ctx(), None)
            .expect("valid");
        assert_eq!(
            TextShadow::format_list(&alpha),
            "rgba(0, 128, 0, 0.5) 1px 1px 1px"
        );
    }

    #[test]
    fn vertical_align_and_spacing_parse() {
        assert_eq!(
            VerticalAlign::parse("middle", &ctx()),
            Some(VerticalAlign::Middle)
        );
        assert_eq!(
            VerticalAlign::parse("-2px", &ctx()),
            Some(VerticalAlign::Px(-2.0))
        );
        assert_eq!(
            VerticalAlign::parse("50%", &ctx()),
            Some(VerticalAlign::Percent(50.0))
        );
        assert_eq!(parse_spacing("normal", &ctx()), Some(0.0));
        assert_eq!(parse_spacing("1.5px", &ctx()), Some(1.5));
        assert_eq!(parse_text_indent("2em", &ctx()), Some(Length::Px(32.0)));
    }

    #[test]
    fn computed_length_pct_preserves_percentages_and_simplifies_calc() {
        let fmt = |s: &str| format_computed_length_pct(s, &ctx());
        assert_eq!(fmt("auto"), None);
        assert_eq!(fmt("from-font"), None);
        assert_eq!(fmt("32px"), None);
        assert_eq!(fmt("2em"), None);
        assert_eq!(fmt("calc(10px - 8px)"), None);
        assert_eq!(fmt("calc(2em - 0.5em)"), None);
        assert_eq!(fmt("200%").as_deref(), Some("200%"));
        assert_eq!(fmt("calc(200% - 0px)").as_deref(), Some("200%"));
        assert_eq!(fmt("calc(50% - 0px)").as_deref(), Some("50%"));
        assert_eq!(fmt("calc(2em - 50%)").as_deref(), Some("calc(-50% + 32px)"));
        assert_eq!(fmt("calc(200% - 8px)").as_deref(), Some("calc(200% - 8px)"));
        assert_eq!(
            fmt("calc(200% - 0.5em)").as_deref(),
            Some("calc(200% - 8px)")
        );
        assert_eq!(fmt("calc(200% - 50%)").as_deref(), Some("150%"));
    }

    #[test]
    fn text_decoration_line_rejects_duplicates() {
        assert_eq!(TextDecorationLine::parse("underline underline"), None);
        assert_eq!(TextDecorationLine::parse("blink line-through blink"), None);
        assert_eq!(TextDecorationLine::parse("none underline"), None);
        let valid = TextDecorationLine::parse("underline overline").expect("valid");
        assert!(valid.underline && valid.overline && !valid.line_through);
    }
}
