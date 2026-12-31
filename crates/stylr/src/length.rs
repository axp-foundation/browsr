//! Pure CSS length unit representation, parsing, formatting, and pixel resolution.

/// CSS length and percentage unit tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LengthUnit {
    /// CSS pixels (`px`).
    Px,
    /// Element font-size relative (`em`).
    Em,
    /// Root element font-size relative (`rem`).
    Rem,
    /// Viewport width percent (`vw`).
    Vw,
    /// Viewport height percent (`vh`).
    Vh,
    /// Minimum of viewport width and height percent (`vmin`).
    Vmin,
    /// Maximum of viewport width and height percent (`vmax`).
    Vmax,
    /// Advance measure of `'0'` (`ch`, approximated as `0.5em`).
    Ch,
    /// Percentage relative to container basis (`%`).
    Pct,
    /// Centimeters (`cm`).
    Cm,
    /// Millimeters (`mm`).
    Mm,
    /// Inches (`in`).
    In,
    /// Points (`pt`, `1/72 in`).
    Pt,
    /// Picas (`pc`, `1/6 in`).
    Pc,
}

impl LengthUnit {
    /// Return the canonical lowercase CSS unit suffix.
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Px => "px",
            Self::Em => "em",
            Self::Rem => "rem",
            Self::Vw => "vw",
            Self::Vh => "vh",
            Self::Vmin => "vmin",
            Self::Vmax => "vmax",
            Self::Ch => "ch",
            Self::Pct => "%",
            Self::Cm => "cm",
            Self::Mm => "mm",
            Self::In => "in",
            Self::Pt => "pt",
            Self::Pc => "pc",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "px" => Some(Self::Px),
            "em" => Some(Self::Em),
            "rem" => Some(Self::Rem),
            "vw" => Some(Self::Vw),
            "vh" => Some(Self::Vh),
            "vmin" => Some(Self::Vmin),
            "vmax" => Some(Self::Vmax),
            "ch" => Some(Self::Ch),
            "%" => Some(Self::Pct),
            "cm" => Some(Self::Cm),
            "mm" => Some(Self::Mm),
            "in" => Some(Self::In),
            "pt" => Some(Self::Pt),
            "pc" => Some(Self::Pc),
            _ => None,
        }
    }
}

/// Parsed CSS length or percentage value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CssLength {
    /// Numeric scalar value.
    pub value: f64,
    /// Unit suffix.
    pub unit: LengthUnit,
}

impl CssLength {
    /// Construct a new CSS length.
    #[must_use]
    pub const fn new(value: f64, unit: LengthUnit) -> Self {
        Self { value, unit }
    }
}

/// Resolution basis for converting relative [`CssLength`] values to CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LengthContext {
    /// Viewport width in CSS pixels.
    pub viewport_width: f64,
    /// Viewport height in CSS pixels.
    pub viewport_height: f64,
    /// Root element font size in CSS pixels.
    pub root_font_size: f64,
    /// Current element font size in CSS pixels.
    pub elem_font_size: f64,
    /// Container reference basis used to resolve `%`.
    pub container_basis: f64,
}

impl Default for LengthContext {
    fn default() -> Self {
        Self {
            viewport_width: 1280.0,
            viewport_height: 720.0,
            root_font_size: 16.0,
            elem_font_size: 16.0,
            container_basis: 0.0,
        }
    }
}

fn find_number_end(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    while matches!(bytes.get(i), Some(b'0'..=b'9')) {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if matches!(bytes.get(j), Some(b'0'..=b'9')) {
            i = j + 1;
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
    }
    i
}

/// Parse a CSS length or percentage token (for example `"16px"`, `"1.5rem"`, `"50%"`, or `"0"`).
#[must_use]
pub fn parse_css_length(raw: &str) -> Option<CssLength> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let split = find_number_end(s);
    if split == 0 {
        return None;
    }
    let num_str = s.get(..split)?;
    let unit_str = s.get(split..)?.trim();
    let value = num_str.parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    if unit_str.is_empty() {
        return (value == 0.0).then_some(CssLength::new(0.0, LengthUnit::Px));
    }
    let unit = LengthUnit::parse(unit_str)?;
    Some(CssLength::new(value, unit))
}

/// Format a [`CssLength`] into its canonical CSS string representation.
#[must_use]
pub fn format_css_length(len: CssLength) -> String {
    let v = if len.value.abs() < 1e-12 {
        0.0
    } else {
        len.value
    };
    let num = if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    };
    format!("{num}{}", len.unit.suffix())
}

/// Resolve `len` into CSS pixels under `ctx`.
#[must_use]
pub fn resolve_px(len: CssLength, ctx: LengthContext) -> f64 {
    match len.unit {
        LengthUnit::Px => len.value,
        LengthUnit::Em => len.value * ctx.elem_font_size,
        LengthUnit::Rem => len.value * ctx.root_font_size,
        LengthUnit::Vw => len.value * ctx.viewport_width / 100.0,
        LengthUnit::Vh => len.value * ctx.viewport_height / 100.0,
        LengthUnit::Vmin => len.value * ctx.viewport_width.min(ctx.viewport_height) / 100.0,
        LengthUnit::Vmax => len.value * ctx.viewport_width.max(ctx.viewport_height) / 100.0,
        LengthUnit::Ch => len.value * ctx.elem_font_size * 0.5,
        LengthUnit::Pct => len.value * ctx.container_basis / 100.0,
        LengthUnit::In => len.value * 96.0,
        LengthUnit::Cm => len.value * (96.0 / 2.54),
        LengthUnit::Mm => len.value * (96.0 / 25.4),
        LengthUnit::Pt => len.value * (96.0 / 72.0),
        LengthUnit::Pc => len.value * 16.0,
    }
}
