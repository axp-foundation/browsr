//! Shared pure CSS color and top-level comma splitting primitives.

/// Straight RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

/// Format an RGBA8 [`Color`] using CSSOM `rgb(...)` / `rgba(...)` serialization.
#[must_use]
pub fn format_color_css(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, fmt_alpha(c.a))
    }
}

/// Format an 8-bit alpha with two decimals when they round-trip, and with three otherwise.
fn fmt_alpha(alpha: u8) -> String {
    let exact = f32::from(alpha) / 255.0;
    let short = (exact * 100.0).round() / 100.0;
    let round_trips = (short * 255.0).round() == f32::from(alpha);
    let rounded = if round_trips {
        short
    } else {
        (exact * 1000.0).round() / 1000.0
    };
    let s = if round_trips {
        format!("{rounded:.2}")
    } else {
        format!("{rounded:.3}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Split `src` on commas at parenthesis depth `0`, trimming each segment.
#[must_use]
pub fn split_top_level_commas(src: &str) -> Vec<&str> {
    if !src.as_bytes().contains(&b',') {
        return vec![src.trim()];
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(src[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(src[start..].trim());
    out
}
