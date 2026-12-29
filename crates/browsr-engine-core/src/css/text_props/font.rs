//! CSS `font-variant`, `font-feature-settings`, and `font` shorthand values.

use std::hash::{Hash, Hasher};

use super::super::flex_grid::split_top_level_whitespace;
use super::super::presentation::parse_font_family_list;
use super::super::units::LengthContext;
use super::super::values::split_top_level_commas;
use super::text::{LineHeight, resolve_font_length};

/// Maximum `font-feature-settings` entries retained per style.
pub const MAX_FONT_FEATURES: usize = 64;

/// Resolve a CSS absolute/relative font-size keyword to pixels.
#[must_use]
pub fn parse_font_size_keyword(kw: &str, parent_px: f32) -> Option<f32> {
    Some(match kw.trim().to_ascii_lowercase().as_str() {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => (parent_px / 1.2).max(1.0),
        "larger" => parent_px * 1.2,
        _ => return None,
    })
}

/// CSS `font-variant` keyword subset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FontVariant {
    /// Normal glyph variants.
    #[default]
    Normal,
    /// Disable optional variants/ligatures.
    None,
    /// Small-caps for lowercase letters.
    SmallCaps,
    /// Small-caps for both uppercase and lowercase letters.
    AllSmallCaps,
}

impl FontVariant {
    /// Parse a CSS `font-variant` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "none" => Some(Self::None),
            "small-caps" => Some(Self::SmallCaps),
            "all-small-caps" => Some(Self::AllSmallCaps),
            _ => None,
        }
    }

    /// Canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::None => "none",
            Self::SmallCaps => "small-caps",
            Self::AllSmallCaps => "all-small-caps",
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// Single OpenType feature override from CSS `font-feature-settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontFeatureSetting {
    /// 4-byte OpenType feature tag (for example `*b"liga"`, `*b"kern"`).
    pub tag: [u8; 4],
    /// Feature value (`0` disables, `1` enables, `>1` selects alternate index).
    pub value: u32,
}

impl FontFeatureSetting {
    /// Construct a new OpenType feature setting.
    #[must_use]
    pub const fn new(tag: [u8; 4], value: u32) -> Self {
        Self { tag, value }
    }

    /// Return raw `(tag, value)` tuple for shaping drivers.
    #[must_use]
    pub const fn as_tuple(self) -> ([u8; 4], u32) {
        (self.tag, self.value)
    }

    /// Return the 4-character tag string.
    #[must_use]
    pub fn tag_str(&self) -> &str {
        std::str::from_utf8(&self.tag).unwrap_or("????")
    }

    /// Parse a CSS `font-feature-settings` list (`normal` returns `Some(vec![])`).
    #[must_use]
    pub fn parse_list(raw: &str) -> Option<Vec<Self>> {
        let t = raw.trim();
        if t.is_empty() {
            return None;
        }
        if t.eq_ignore_ascii_case("normal") {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for item in split_top_level_commas(t)
            .into_iter()
            .take(MAX_FONT_FEATURES)
        {
            let parts = split_top_level_whitespace(item.trim());
            if parts.is_empty() || parts.len() > 2 {
                return None;
            }
            let unquoted = parts[0]
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| {
                    parts[0]
                        .strip_prefix('\'')
                        .and_then(|v| v.strip_suffix('\''))
                })?;
            let b = unquoted.as_bytes();
            if b.len() != 4 || !b.iter().all(|c| (0x20..=0x7E).contains(c)) {
                return None;
            }
            let value = match parts.get(1).copied() {
                None => 1,
                Some(v) if v.eq_ignore_ascii_case("on") => 1,
                Some(v) if v.eq_ignore_ascii_case("off") => 0,
                Some(v) => v.parse::<u32>().ok()?,
            };
            out.push(Self {
                tag: [b[0], b[1], b[2], b[3]],
                value,
            });
        }
        (!out.is_empty()).then_some(out)
    }

    /// Serialize for CSSOM `getComputedStyle().fontFeatureSettings`.
    #[must_use]
    pub fn format_list(features: &[Self]) -> String {
        if features.is_empty() {
            return "normal".to_owned();
        }
        features
            .iter()
            .map(|f| {
                if f.value == 1 {
                    format!("\"{}\"", f.tag_str())
                } else {
                    format!("\"{}\" {}", f.tag_str(), f.value)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }

    /// Hash a slice of feature settings into `h`.
    pub fn hash_slice<H: Hasher>(features: &[Self], h: &mut H) {
        features.hash(h);
    }
}

/// Parsed CSS `font` shorthand declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct FontShorthand {
    /// Whether `font-style` is `italic` or `oblique`.
    pub style_italic: bool,
    /// Parsed `font-variant`.
    pub variant: FontVariant,
    /// Numeric `font-weight` (`1..=1000`).
    pub weight: u16,
    /// Numeric `font-stretch` percentage (`50.0..=200.0`).
    pub stretch: f32,
    /// Resolved `font-size` in CSS px.
    pub size_px: f32,
    /// Parsed `line-height`.
    pub line_height: LineHeight,
    /// Parsed `font-family` list string.
    pub family: Option<String>,
}

const STRETCH_KW: &[(&str, f32)] = &[
    ("ultra-condensed", 50.0),
    ("extra-condensed", 62.5),
    ("condensed", 75.0),
    ("semi-condensed", 87.5),
    ("semi-expanded", 112.5),
    ("expanded", 125.0),
    ("extra-expanded", 150.0),
    ("ultra-expanded", 200.0),
];

impl FontShorthand {
    /// Parse a CSS `font` shorthand value against `ctx` and `parent_weight`.
    #[must_use]
    pub fn parse(raw: &str, ctx: &LengthContext, parent_weight: u16) -> Option<Self> {
        let trimmed = raw.trim();
        let tokens = tokenize_font_shorthand(trimmed);
        if tokens.len() < 2 {
            return None;
        }
        let mut out = Self {
            style_italic: false,
            variant: FontVariant::Normal,
            weight: 400,
            stretch: 100.0,
            size_px: 0.0,
            line_height: LineHeight::Normal,
            family: None,
        };
        let (mut idx, mut saw_oblique) = (0usize, false);
        while idx < tokens.len() {
            let tok = tokens[idx];
            if let Some((sz, lh_inline)) = split_top_level_slash(tok)
                && let Some(px) = parse_font_size_keyword(sz, ctx.font_size)
                    .or_else(|| resolve_font_length(sz, ctx).filter(|&p| p > 0.0))
            {
                out.size_px = px;
                idx += 1;
                let sctx = LengthContext {
                    font_size: px,
                    ..*ctx
                };
                if let Some(lh_tok) = lh_inline {
                    out.line_height = LineHeight::parse(lh_tok, &sctx)?;
                } else if tokens.get(idx) == Some(&"/") {
                    out.line_height = LineHeight::parse(tokens.get(idx + 1)?, &sctx)?;
                    idx += 2;
                }
                break;
            }
            if !apply_font_prefix_tok(&mut out, tok, parent_weight, &mut saw_oblique) {
                return None;
            }
            idx += 1;
        }
        if out.size_px <= 0.0 {
            return None;
        }
        let offset = (*tokens.get(idx)?).as_ptr() as usize - trimmed.as_ptr() as usize;
        out.family = Some(parse_font_family_list(trimmed.get(offset..)?)?);
        Some(out)
    }
}

fn apply_font_prefix_tok(
    out: &mut FontShorthand,
    tok: &str,
    parent_weight: u16,
    saw_oblique: &mut bool,
) -> bool {
    let lower = tok.to_ascii_lowercase();
    let is_angle = ["deg", "rad", "turn", "grad"]
        .iter()
        .any(|u| lower.ends_with(u));
    if *saw_oblique && is_angle {
        *saw_oblique = false;
        return true;
    }
    *saw_oblique = lower == "oblique";
    match lower.as_str() {
        "italic" | "oblique" => out.style_italic = true,
        "normal" => {}
        "bold" => out.weight = 700,
        "bolder" => {
            out.weight = if parent_weight < 400 {
                400
            } else if parent_weight < 600 {
                700
            } else {
                900
            };
        }
        "lighter" => {
            out.weight = if parent_weight > 700 {
                700
            } else if parent_weight > 500 {
                400
            } else {
                100
            };
        }
        _ => {
            if let Some((_, s)) = STRETCH_KW.iter().find(|(k, _)| *k == lower) {
                out.stretch = *s;
            } else if let Some(v) = FontVariant::parse(&lower) {
                out.variant = v;
            } else if let Some(w) = lower
                .parse::<u16>()
                .ok()
                .filter(|&w| (1..=1000).contains(&w))
            {
                out.weight = w;
            } else if let Some(p) = lower.strip_suffix('%').and_then(|s| s.parse::<f32>().ok())
                && p.is_finite()
                && p > 0.0
            {
                out.stretch = p.clamp(50.0, 200.0);
            } else {
                return false;
            }
        }
    }
    true
}

fn split_top_level_slash(tok: &str) -> Option<(&str, Option<&str>)> {
    let mut depth = 0usize;
    for (idx, b) in tok.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'/' if depth == 0 => {
                let (sz, lh) = (&tok[..idx], &tok[idx + 1..]);
                return (!sz.is_empty() && !lh.is_empty()).then_some((sz, Some(lh)));
            }
            _ => {}
        }
    }
    Some((tok, None))
}

fn tokenize_font_shorthand(raw: &str) -> Vec<&str> {
    let (mut out, bytes, mut i) = (Vec::new(), raw.as_bytes(), 0usize);
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'/' {
            out.push(&raw[i..i + 1]);
            i += 1;
            continue;
        }
        let (start, mut depth, mut quote) = (i, 0usize, None::<u8>);
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && b.is_ascii_whitespace() {
                break;
            }
            i += 1;
        }
        out.push(&raw[start..i]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext::default()
    }

    #[test]
    fn font_feature_settings_parses_tags_and_values() {
        let feats = FontFeatureSetting::parse_list(r#""liga" 1, "kern" 1, "dlig" off, 'smcp' 2"#)
            .expect("valid");
        assert_eq!(
            feats,
            vec![
                FontFeatureSetting::new(*b"liga", 1),
                FontFeatureSetting::new(*b"kern", 1),
                FontFeatureSetting::new(*b"dlig", 0),
                FontFeatureSetting::new(*b"smcp", 2),
            ]
        );
        assert_eq!(FontFeatureSetting::parse_list("normal"), Some(vec![]));
        assert_eq!(FontFeatureSetting::parse_list(r#""lig" 1"#), None);
        assert_eq!(
            FontFeatureSetting::format_list(&feats),
            r#""liga", "kern", "dlig" 0, "smcp" 2"#
        );
    }

    #[test]
    fn font_shorthand_parses_full_and_compact_forms() {
        let f = FontShorthand::parse(
            r#"italic small-caps bold 18px/1.5 "Inter", sans-serif"#,
            &ctx(),
            400,
        )
        .expect("valid");
        assert!(
            f.style_italic
                && f.variant == FontVariant::SmallCaps
                && f.weight == 700
                && f.size_px == 18.0
        );
        assert_eq!(f.line_height, LineHeight::Number(1.5));
        assert_eq!(f.family.as_deref(), Some("Inter, sans-serif"));
        let spaced = FontShorthand::parse("600 14px / 20px Arial", &ctx(), 400).expect("spaced");
        assert_eq!(
            (spaced.weight, spaced.size_px, spaced.line_height),
            (600, 14.0, LineHeight::Px(20.0))
        );
        assert_eq!(spaced.family.as_deref(), Some("Arial"));
        let obq =
            FontShorthand::parse("oblique 12deg 16px sans-serif", &ctx(), 400).expect("oblique");
        assert!(obq.style_italic && obq.size_px == 16.0);
    }
}
