//! Typed CSS float, clear, writing-mode, unicode-bidi, and multi-column properties.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use super::border_format::format_color_css;
use super::border_props::{BORDER_WIDTH_MEDIUM, BorderSideStyle, parse_border_width};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::presentation::Float;
use super::types::Color;
use super::units::{LengthContext, parse_px_length};

/// Maximum accepted explicit `column-count` value.
pub const MAX_COLUMN_COUNT: u32 = 1000;

fn fmt_num(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 1e-4 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r}")
    }
}

fn fmt_px(v: f32) -> String {
    format!("{}px", fmt_num(v))
}

fn parse_pos_int(raw: &str) -> Option<u32> {
    let n = raw.trim().parse::<i64>().ok()?;
    if n < 1 {
        return None;
    }
    Some(n.min(i64::from(MAX_COLUMN_COUNT)) as u32)
}

/// CSS `float` value with logical-to-physical resolution and hashing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FloatMode {
    /// Element does not float.
    #[default]
    None,
    /// Float to the physical left edge.
    Left,
    /// Float to the physical right edge.
    Right,
    /// Float to the inline-start edge (`left` in LTR, `right` in RTL).
    InlineStart,
    /// Float to the inline-end edge (`right` in LTR, `left` in RTL).
    InlineEnd,
}

impl FloatMode {
    /// Parse a CSS `float` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "inline-start" => Some(Self::InlineStart),
            "inline-end" => Some(Self::InlineEnd),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::InlineStart => "inline-start",
            Self::InlineEnd => "inline-end",
        }
    }

    /// Convert from legacy [`Float`].
    #[must_use]
    pub const fn from_legacy(value: Float) -> Self {
        match value {
            Float::None => Self::None,
            Float::Left => Self::Left,
            Float::Right => Self::Right,
            Float::InlineStart => Self::InlineStart,
            Float::InlineEnd => Self::InlineEnd,
        }
    }

    /// Convert to legacy [`Float`].
    #[must_use]
    pub const fn to_legacy(self) -> Float {
        match self {
            Self::None => Float::None,
            Self::Left => Float::Left,
            Self::Right => Float::Right,
            Self::InlineStart => Float::InlineStart,
            Self::InlineEnd => Float::InlineEnd,
        }
    }

    /// Resolve logical sides against inline direction (`is_rtl`), returning `None` for `none`.
    #[must_use]
    pub const fn resolve_is_right(self, is_rtl: bool) -> Option<bool> {
        match self {
            Self::None => None,
            Self::Left => Some(false),
            Self::Right => Some(true),
            Self::InlineStart => Some(is_rtl),
            Self::InlineEnd => Some(!is_rtl),
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `clear` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ClearMode {
    /// Do not clear prior floats.
    #[default]
    None,
    /// Clear left-floated boxes.
    Left,
    /// Clear right-floated boxes.
    Right,
    /// Clear both left- and right-floated boxes.
    Both,
    /// Clear floats on the inline-start side.
    InlineStart,
    /// Clear floats on the inline-end side.
    InlineEnd,
}

impl ClearMode {
    /// Parse a CSS `clear` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "both" => Some(Self::Both),
            "inline-start" => Some(Self::InlineStart),
            "inline-end" => Some(Self::InlineEnd),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::Both => "both",
            Self::InlineStart => "inline-start",
            Self::InlineEnd => "inline-end",
        }
    }

    /// Resolve logical sides against inline direction (`is_rtl`) into physical flags `(left, right)`.
    #[must_use]
    pub const fn resolve_physical(self, is_rtl: bool) -> (bool, bool) {
        match self {
            Self::None => (false, false),
            Self::Left => (true, false),
            Self::Right => (false, true),
            Self::Both => (true, true),
            Self::InlineStart => (!is_rtl, is_rtl),
            Self::InlineEnd => (is_rtl, !is_rtl),
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `writing-mode` keyword (CSS Writing Modes Level 3/4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WritingMode {
    /// Horizontal inline lines, top-to-bottom block progression.
    #[default]
    HorizontalTb,
    /// Vertical inline lines, right-to-left block progression.
    VerticalRl,
    /// Vertical inline lines, left-to-right block progression.
    VerticalLr,
    /// Sideways vertical lines, right-to-left block progression.
    SidewaysRl,
    /// Sideways vertical lines, left-to-right block progression.
    SidewaysLr,
}

impl WritingMode {
    /// Parse a CSS `writing-mode` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "horizontal-tb" => Some(Self::HorizontalTb),
            "vertical-rl" => Some(Self::VerticalRl),
            "vertical-lr" => Some(Self::VerticalLr),
            "sideways-rl" => Some(Self::SidewaysRl),
            "sideways-lr" => Some(Self::SidewaysLr),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HorizontalTb => "horizontal-tb",
            Self::VerticalRl => "vertical-rl",
            Self::VerticalLr => "vertical-lr",
            Self::SidewaysRl => "sideways-rl",
            Self::SidewaysLr => "sideways-lr",
        }
    }

    /// Return `true` for vertical writing modes (`vertical-*` and `sideways-*`).
    #[must_use]
    pub const fn is_vertical(self) -> bool {
        !matches!(self, Self::HorizontalTb)
    }

    /// Return `true` when block progression runs right-to-left.
    #[must_use]
    pub const fn is_block_rtl(self) -> bool {
        matches!(self, Self::VerticalRl | Self::SidewaysRl)
    }

    /// Return `true` when inline progression runs bottom-to-top (`sideways-lr`).
    #[must_use]
    pub const fn is_inline_reversed(self) -> bool {
        matches!(self, Self::SidewaysLr)
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `unicode-bidi` keyword (CSS Writing Modes Level 3 §2.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum UnicodeBidi {
    /// No additional embedding level.
    #[default]
    Normal,
    /// Open an additional directional embedding level.
    Embed,
    /// Isolate inline content from surrounding bidi context.
    Isolate,
    /// Force character ordering per `direction`.
    BidiOverride,
    /// Isolate and force character ordering per `direction`.
    IsolateOverride,
    /// Determine paragraph base direction from content per UAX #9.
    Plaintext,
}

impl UnicodeBidi {
    /// Parse a CSS `unicode-bidi` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "embed" => Some(Self::Embed),
            "isolate" => Some(Self::Isolate),
            "bidi-override" => Some(Self::BidiOverride),
            "isolate-override" => Some(Self::IsolateOverride),
            "plaintext" => Some(Self::Plaintext),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Embed => "embed",
            Self::Isolate => "isolate",
            Self::BidiOverride => "bidi-override",
            Self::IsolateOverride => "isolate-override",
            Self::Plaintext => "plaintext",
        }
    }

    /// Return `true` when this mode isolates inline content from siblings.
    #[must_use]
    pub const fn creates_isolate(self) -> bool {
        matches!(
            self,
            Self::Isolate | Self::IsolateOverride | Self::Plaintext
        )
    }

    /// Return `true` when this mode overrides implicit character directionality.
    #[must_use]
    pub const fn is_override(self) -> bool {
        matches!(self, Self::BidiOverride | Self::IsolateOverride)
    }

    /// Return `true` when this mode opens an embedding level.
    #[must_use]
    pub const fn is_embed(self) -> bool {
        matches!(self, Self::Embed | Self::BidiOverride)
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `column-span` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ColumnSpan {
    /// Element stays inside a single column.
    #[default]
    None,
    /// Element spans across all columns.
    All,
}

impl ColumnSpan {
    /// Parse a CSS `column-span` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::All => "all",
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `column-fill` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ColumnFill {
    /// Distribute content evenly across columns.
    #[default]
    Balance,
    /// Fill columns sequentially up to container height.
    Auto,
}

impl ColumnFill {
    /// Parse a CSS `column-fill` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "balance" => Some(Self::Balance),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    /// Canonical CSS serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balance => "balance",
            Self::Auto => "auto",
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `column-rule` declaration (`width`, `style`, and optional `color`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnRule {
    /// Rule width in CSS pixels (`>= 0.0`).
    pub width: f32,
    /// Rule line style.
    pub style: BorderSideStyle,
    /// Explicit rule color (`None` uses `currentcolor`).
    pub color: Option<Color>,
}

impl Default for ColumnRule {
    fn default() -> Self {
        Self {
            width: BORDER_WIDTH_MEDIUM,
            style: BorderSideStyle::None,
            color: None,
        }
    }
}

impl ColumnRule {
    /// Effective stroke width (`0.0` when style is `none` or `hidden`).
    #[must_use]
    pub fn used_width(self) -> f32 {
        if self.style.is_visible() && self.width.is_finite() {
            self.width.max(0.0)
        } else {
            0.0
        }
    }

    /// Parse a CSS `column-rule` shorthand (`width`, `style`, `color` in any order).
    #[must_use]
    pub(in crate::css) fn parse(
        raw: &str,
        cur: Option<Color>,
        ctx: &LengthContext,
    ) -> Option<Self> {
        let tokens = split_top_level_whitespace(raw.trim());
        if tokens.is_empty() || tokens.len() > 3 {
            return None;
        }
        let pl = |s: &str| parse_px_length(s, ctx);
        let mut out = Self::default();
        let (mut saw_w, mut saw_s, mut saw_c) = (false, false, false);
        for tok in tokens {
            if !saw_s && let Some(style) = BorderSideStyle::parse(tok) {
                out.style = style;
                saw_s = true;
            } else if !saw_w && let Some(width) = parse_border_width(tok, &pl) {
                out.width = width;
                saw_w = true;
            } else if !saw_c && tok.eq_ignore_ascii_case("currentcolor") {
                out.color = cur;
                saw_c = true;
            } else if !saw_c && let Some(color) = parse_color_with_current(tok, cur) {
                out.color = Some(color);
                saw_c = true;
            } else {
                return None;
            }
        }
        Some(out)
    }

    /// Serialize for CSSOM `getComputedStyle().columnRule`.
    #[must_use]
    pub fn to_css_string(self, cur: Color) -> String {
        format!(
            "{} {} {}",
            fmt_px(self.used_width()),
            self.style.as_str(),
            format_color_css(self.color.unwrap_or(cur))
        )
    }

    /// Compare all fields bit-exact.
    #[must_use]
    pub fn eq_bits(self, other: Self) -> bool {
        self.width.to_bits() == other.width.to_bits()
            && self.style == other.style
            && self.color == other.color
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.width.to_bits().hash(h);
        self.style.hash(h);
        self.color.hash(h);
    }
}

/// Combined CSS Multi-column Layout Level 1 specification.
#[derive(Debug, Clone, PartialEq)]
pub struct MulticolSpec {
    /// Explicit `column-count` (`None` = `auto`).
    pub column_count: Option<u32>,
    /// Explicit `column-width` in CSS px (`None` = `auto`).
    pub column_width: Option<f32>,
    /// Explicit `column-gap` in CSS px (`None` = `normal`).
    pub column_gap: Option<f32>,
    /// `column-rule` styling between adjacent columns.
    pub column_rule: ColumnRule,
    /// `column-span` mode.
    pub column_span: ColumnSpan,
    /// `column-fill` balancing mode.
    pub column_fill: ColumnFill,
}

impl Default for MulticolSpec {
    fn default() -> Self {
        Self {
            column_count: None,
            column_width: None,
            column_gap: None,
            column_rule: ColumnRule::default(),
            column_span: ColumnSpan::None,
            column_fill: ColumnFill::Balance,
        }
    }
}

impl MulticolSpec {
    /// Return `true` when this element establishes a multi-column container.
    #[must_use]
    pub fn is_multicol(&self) -> bool {
        self.column_count.is_some() || self.column_width.is_some()
    }

    /// Parse CSS `column-count` (`auto` or positive integer).
    #[must_use]
    pub fn parse_column_count(raw: &str) -> Option<Option<u32>> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("auto") {
            Some(None)
        } else {
            parse_pos_int(t).map(Some)
        }
    }

    /// Parse CSS `column-width` (`auto` or non-negative `<length>`).
    #[must_use]
    pub(in crate::css) fn parse_column_width(
        raw: &str,
        ctx: &LengthContext,
    ) -> Option<Option<f32>> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("auto") {
            return Some(None);
        }
        parse_px_length(t, ctx).filter(|&px| px >= 0.0).map(Some)
    }

    /// Parse CSS `column-gap` (`normal` or non-negative `<length>`).
    #[must_use]
    pub(in crate::css) fn parse_column_gap(raw: &str, ctx: &LengthContext) -> Option<Option<f32>> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("normal") {
            return Some(None);
        }
        parse_px_length(t, ctx).filter(|&px| px >= 0.0).map(Some)
    }

    /// Parse CSS `columns` shorthand (`<column-width> || <column-count>`).
    #[must_use]
    pub(in crate::css) fn parse_columns_shorthand(
        raw: &str,
        ctx: &LengthContext,
    ) -> Option<(Option<f32>, Option<u32>)> {
        let tokens = split_top_level_whitespace(raw.trim());
        if tokens.is_empty() || tokens.len() > 2 {
            return None;
        }
        let mut width: Option<f32> = None;
        let mut count: Option<u32> = None;
        let (mut saw_w, mut saw_c, mut autos) = (false, false, 0u8);
        for tok in tokens {
            if tok.eq_ignore_ascii_case("auto") {
                autos += 1;
            } else if !saw_c && let Some(n) = parse_pos_int(tok) {
                count = Some(n);
                saw_c = true;
            } else if !saw_w && let Some(px) = parse_px_length(tok, ctx).filter(|&v| v >= 0.0) {
                width = Some(px);
                saw_w = true;
            } else {
                return None;
            }
        }
        if usize::from(autos) + usize::from(saw_w) + usize::from(saw_c) > 2 {
            return None;
        }
        Some((width, count))
    }

    /// Serialize `column-count` for CSSOM.
    #[must_use]
    pub fn format_column_count(count: Option<u32>) -> String {
        count.map_or_else(|| "auto".to_owned(), |n| n.to_string())
    }

    /// Serialize `column-width` for CSSOM.
    #[must_use]
    pub fn format_column_width(width: Option<f32>) -> String {
        width.map_or_else(|| "auto".to_owned(), fmt_px)
    }

    /// Serialize `column-gap` for CSSOM.
    #[must_use]
    pub fn format_column_gap(gap: Option<f32>) -> String {
        gap.map_or_else(|| "normal".to_owned(), fmt_px)
    }

    /// Serialize the `columns` shorthand for CSSOM.
    #[must_use]
    pub fn format_columns_shorthand(&self) -> String {
        let mut out = Self::format_column_width(self.column_width);
        let _ = write!(out, " {}", Self::format_column_count(self.column_count));
        out
    }

    /// Compare all fields bit-exact.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.column_count == other.column_count
            && self.column_width.map(f32::to_bits) == other.column_width.map(f32::to_bits)
            && self.column_gap.map(f32::to_bits) == other.column_gap.map(f32::to_bits)
            && self.column_rule.eq_bits(other.column_rule)
            && self.column_span == other.column_span
            && self.column_fill == other.column_fill
    }

    /// Hash bit-exact value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.column_count.hash(h);
        self.column_width.map(f32::to_bits).hash(h);
        self.column_gap.map(f32::to_bits).hash(h);
        self.column_rule.hash_into(h);
        self.column_span.hash(h);
        self.column_fill.hash(h);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn ctx() -> LengthContext {
        LengthContext::default()
    }

    fn hash_of(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
        let mut h = DefaultHasher::new();
        f(&mut h);
        h.finish()
    }

    #[test]
    fn float_and_clear_modes_parse_serialize_and_resolve_logical() {
        assert_eq!(
            FloatMode::parse("inline-start"),
            Some(FloatMode::InlineStart)
        );
        assert_eq!(FloatMode::InlineStart.as_str(), "inline-start");
        assert_eq!(FloatMode::InlineStart.resolve_is_right(false), Some(false));
        assert_eq!(FloatMode::InlineStart.resolve_is_right(true), Some(true));
        assert_eq!(FloatMode::InlineEnd.resolve_is_right(true), Some(false));
        assert_eq!(FloatMode::None.resolve_is_right(false), None);
        assert_eq!(FloatMode::parse("center"), None);

        assert_eq!(ClearMode::parse("BOTH"), Some(ClearMode::Both));
        assert_eq!(ClearMode::Both.as_str(), "both");
        assert_eq!(
            ClearMode::InlineStart.resolve_physical(false),
            (true, false)
        );
        assert_eq!(ClearMode::InlineStart.resolve_physical(true), (false, true));
        assert_eq!(ClearMode::InlineEnd.resolve_physical(true), (true, false));
        assert_eq!(ClearMode::None.resolve_physical(false), (false, false));
        assert_eq!(ClearMode::parse("middle"), None);
    }

    #[test]
    fn writing_mode_parses_serializes_and_hashes() {
        let cases = [
            ("horizontal-tb", WritingMode::HorizontalTb, false, false),
            ("vertical-rl", WritingMode::VerticalRl, true, true),
            ("vertical-lr", WritingMode::VerticalLr, true, false),
            ("sideways-rl", WritingMode::SidewaysRl, true, true),
            ("sideways-lr", WritingMode::SidewaysLr, true, false),
        ];
        for (raw, mode, vertical, block_rtl) in cases {
            assert_eq!(WritingMode::parse(raw), Some(mode));
            assert_eq!(mode.as_str(), raw);
            assert_eq!(mode.is_vertical(), vertical);
            assert_eq!(mode.is_block_rtl(), block_rtl);
        }
        assert!(WritingMode::SidewaysLr.is_inline_reversed());
        assert!(!WritingMode::VerticalLr.is_inline_reversed());
        assert_eq!(WritingMode::parse("diagonal-tb"), None);
        assert_ne!(
            hash_of(|h| WritingMode::HorizontalTb.hash_into(h)),
            hash_of(|h| WritingMode::VerticalRl.hash_into(h))
        );
    }

    #[test]
    fn unicode_bidi_parses_serializes_and_reports_flags() {
        let cases = [
            ("normal", UnicodeBidi::Normal, false, false, false),
            ("embed", UnicodeBidi::Embed, false, false, true),
            ("isolate", UnicodeBidi::Isolate, true, false, false),
            (
                "bidi-override",
                UnicodeBidi::BidiOverride,
                false,
                true,
                true,
            ),
            (
                "isolate-override",
                UnicodeBidi::IsolateOverride,
                true,
                true,
                false,
            ),
            ("plaintext", UnicodeBidi::Plaintext, true, false, false),
        ];
        for (raw, mode, isolate, ovr, embed) in cases {
            assert_eq!(UnicodeBidi::parse(raw), Some(mode));
            assert_eq!(mode.as_str(), raw);
            assert_eq!(mode.creates_isolate(), isolate);
            assert_eq!(mode.is_override(), ovr);
            assert_eq!(mode.is_embed(), embed);
        }
        assert_eq!(UnicodeBidi::parse("rtl"), None);
    }

    #[test]
    fn multicol_spec_parses_formats_and_hashes() {
        assert_eq!(MulticolSpec::parse_column_count("auto"), Some(None));
        assert_eq!(MulticolSpec::parse_column_count("3"), Some(Some(3)));
        assert_eq!(MulticolSpec::parse_column_count("0"), None);
        assert_eq!(
            MulticolSpec::parse_column_width("200px", &ctx()),
            Some(Some(200.0))
        );
        assert_eq!(MulticolSpec::parse_column_width("auto", &ctx()), Some(None));
        assert_eq!(MulticolSpec::parse_column_gap("normal", &ctx()), Some(None));
        assert_eq!(
            MulticolSpec::parse_column_gap("24px", &ctx()),
            Some(Some(24.0))
        );
        assert_eq!(
            MulticolSpec::parse_columns_shorthand("2 150px", &ctx()),
            Some((Some(150.0), Some(2)))
        );
        assert_eq!(
            MulticolSpec::parse_columns_shorthand("auto auto", &ctx()),
            Some((None, None))
        );
        assert_eq!(MulticolSpec::parse_columns_shorthand("1 2 3", &ctx()), None);

        let black = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let rule = ColumnRule::parse("2px solid #ff0000", Some(black), &ctx()).expect("rule");
        assert_eq!(rule.used_width(), 2.0);
        assert_eq!(rule.style, BorderSideStyle::Solid);
        assert_eq!(rule.to_css_string(black), "2px solid rgb(255, 0, 0)");

        let spec = MulticolSpec {
            column_count: Some(3),
            column_width: Some(180.0),
            column_gap: Some(16.0),
            column_rule: rule,
            column_span: ColumnSpan::parse("all").expect("span"),
            column_fill: ColumnFill::parse("auto").expect("fill"),
        };
        assert!(spec.is_multicol());
        assert_eq!(spec.format_columns_shorthand(), "180px 3");
        assert!(spec.eq_bits(&spec.clone()));
        assert_ne!(
            hash_of(|h| spec.hash_into(h)),
            hash_of(|h| MulticolSpec::default().hash_into(h))
        );
    }
}
