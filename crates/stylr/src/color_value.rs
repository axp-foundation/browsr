//! Lossless CSS Color 4 computed color representation, parsing, and serialization.

use super::color_convert::{
    XYZ65_TO_SRGB_LIN, hsl_to_srgb, hwb_to_srgb, lin_to_srgb, mul3, to_xyz65,
};
use super::color_spaces::ColorParseContext;
use super::color_types::{Color, format_color_css};
use super::color_value_parse::parse_computed_color_depth;

/// Color space tag for CSS Color 4 computed values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    /// Gamma-encoded sRGB (`color(srgb ...)`).
    Srgb,
    /// Linear-light sRGB (`color(srgb-linear ...)`).
    SrgbLinear,
    /// Gamma-encoded Display P3 (`color(display-p3 ...)`).
    DisplayP3,
    /// Linear-light Display P3 (`color(display-p3-linear ...)`).
    DisplayP3Linear,
    /// Adobe RGB 1998 (`color(a98-rgb ...)`).
    A98Rgb,
    /// ProPhoto RGB (`color(prophoto-rgb ...)`).
    ProphotoRgb,
    /// Rec. BT.2020 (`color(rec2020 ...)`).
    Rec2020,
    /// CIE XYZ D50 (`color(xyz-d50 ...)`).
    XyzD50,
    /// CIE XYZ D65 (`color(xyz-d65 ...)` / alias `xyz`).
    XyzD65,
    /// CIE Lab D50 (`lab(...)`).
    Lab,
    /// OKLab (`oklab(...)`).
    Oklab,
    /// CIE LCH D50 (`lch(...)`).
    Lch,
    /// OKLCH (`oklch(...)`).
    Oklch,
    /// Cylindrical sRGB HSL (`hsl(...)`).
    Hsl,
    /// Cylindrical sRGB HWB (`hwb(...)`).
    Hwb,
}

impl ColorSpace {
    /// Parse a predefined CSS `color()` `<color-space>` keyword.
    #[must_use]
    pub fn parse_color_fn_space(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "srgb" => Some(Self::Srgb),
            "srgb-linear" => Some(Self::SrgbLinear),
            "display-p3" => Some(Self::DisplayP3),
            "display-p3-linear" => Some(Self::DisplayP3Linear),
            "a98-rgb" => Some(Self::A98Rgb),
            "prophoto-rgb" => Some(Self::ProphotoRgb),
            "rec2020" => Some(Self::Rec2020),
            "xyz" | "xyz-d65" => Some(Self::XyzD65),
            "xyz-d50" => Some(Self::XyzD50),
            _ => None,
        }
    }

    /// Return the canonical lowercase CSS name for this color space.
    #[must_use]
    pub const fn as_css_name(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::SrgbLinear => "srgb-linear",
            Self::DisplayP3 => "display-p3",
            Self::DisplayP3Linear => "display-p3-linear",
            Self::A98Rgb => "a98-rgb",
            Self::ProphotoRgb => "prophoto-rgb",
            Self::Rec2020 => "rec2020",
            Self::XyzD50 => "xyz-d50",
            Self::XyzD65 => "xyz-d65",
            Self::Lab => "lab",
            Self::Oklab => "oklab",
            Self::Lch => "lch",
            Self::Oklch => "oklch",
            Self::Hsl => "hsl",
            Self::Hwb => "hwb",
        }
    }

    /// Return `true` for predefined spaces serialized with `color(<space> ...)`.
    #[must_use]
    pub const fn is_color_fn_space(self) -> bool {
        matches!(
            self,
            Self::Srgb
                | Self::SrgbLinear
                | Self::DisplayP3
                | Self::DisplayP3Linear
                | Self::A98Rgb
                | Self::ProphotoRgb
                | Self::Rec2020
                | Self::XyzD50
                | Self::XyzD65
        )
    }

    pub(super) const fn is_polar(self) -> bool {
        matches!(self, Self::Hsl | Self::Hwb | Self::Lch | Self::Oklch)
    }
}

/// Lossless CSS Color 4 computed color preserving color space, unbounded channels, and `none`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComputedColor {
    /// Color space of the computed value.
    pub space: ColorSpace,
    /// Three color channel values; `None` represents CSS `none` (missing or powerless).
    pub channels: [Option<f64>; 3],
    /// Alpha channel clamped to `0.0..=1.0`, or `None` for CSS `none`.
    pub alpha: Option<f64>,
    /// `true` when originated from legacy sRGB syntax (`rgb()`, `rgba()`, `#hex`, named).
    pub legacy_srgb: bool,
}

impl ComputedColor {
    /// Construct a legacy opaque/translucent sRGB `ComputedColor` from RGBA8 bytes.
    #[must_use]
    pub fn from_srgb_u8(c: Color) -> Self {
        Self {
            space: ColorSpace::Srgb,
            channels: [
                Some(f64::from(c.r) / 255.0),
                Some(f64::from(c.g) / 255.0),
                Some(f64::from(c.b) / 255.0),
            ],
            alpha: Some(f64::from(c.a) / 255.0),
            legacy_srgb: true,
        }
    }

    /// Convert this computed color into a clamped RGBA8 [`Color`] for raster painting.
    #[must_use]
    pub fn to_srgb_u8(self) -> Color {
        let srgb = self.to_srgb_f64();
        let a = self.alpha.unwrap_or(0.0).clamp(0.0, 1.0);
        let u = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color {
            r: u(srgb[0]),
            g: u(srgb[1]),
            b: u(srgb[2]),
            a: u(a),
        }
    }

    /// Convert this computed color to unbounded sRGB `f64` channels (`0.0..=1.0` inside gamut).
    #[must_use]
    pub fn to_srgb_f64(self) -> [f64; 3] {
        let v = self.channels.map(|c| c.unwrap_or(0.0));
        match self.space {
            ColorSpace::Srgb => v,
            ColorSpace::SrgbLinear => v.map(lin_to_srgb),
            ColorSpace::Hsl => hsl_to_srgb(v[0], v[1] / 100.0, v[2] / 100.0),
            ColorSpace::Hwb => hwb_to_srgb(v[0], v[1] / 100.0, v[2] / 100.0),
            _ => {
                let xyz65 = to_xyz65(self.space, v);
                mul3(&XYZ65_TO_SRGB_LIN, xyz65).map(lin_to_srgb)
            }
        }
    }

    /// Serialize this color according to CSS Color 4 computed-value serialization rules.
    #[must_use]
    pub fn to_css_string(self) -> String {
        if self.legacy_srgb {
            return format_color_css(self.to_srgb_u8());
        }
        let c0 = fmt_opt_chan(self.channels[0], false);
        let pct = matches!(self.space, ColorSpace::Hsl | ColorSpace::Hwb);
        let c1 = fmt_opt_chan(self.channels[1], pct);
        let c2 = if matches!(self.space, ColorSpace::Lch | ColorSpace::Oklch) {
            match self.channels[2] {
                None => "none".to_owned(),
                Some(f) if f.is_infinite() && f.is_sign_positive() => "calc(infinity)".to_owned(),
                Some(f) => fmt_hue_f64(f),
            }
        } else {
            fmt_opt_chan(self.channels[2], pct)
        };
        let alpha_suffix = match self.alpha {
            None => " / none".to_owned(),
            Some(a) if (a - 1.0).abs() < 1e-9 => String::new(),
            Some(a) => format!(" / {}", fmt_f64(a.clamp(0.0, 1.0))),
        };
        if self.space.is_color_fn_space() {
            format!(
                "color({} {c0} {c1} {c2}{alpha_suffix})",
                self.space.as_css_name()
            )
        } else {
            format!("{}({c0} {c1} {c2}{alpha_suffix})", self.space.as_css_name())
        }
    }
}

/// Parse any CSS Color 4 value into a lossless [`ComputedColor`].
#[must_use]
pub fn parse_computed_color(value: &str, ctx: ColorParseContext) -> Option<ComputedColor> {
    parse_computed_color_depth(value.trim(), ctx, 16.0, None, 0)
}

/// Parse and serialize a CSS Color 4 value using an explicit element `font-size` in pixels.
#[must_use]
pub fn format_computed_color_with_font_size(
    value: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
) -> Option<String> {
    let fs = if font_size_px.is_finite() && font_size_px > 0.0 {
        font_size_px
    } else {
        16.0
    };
    parse_computed_color_depth(value.trim(), ctx, fs, None, 0).map(ComputedColor::to_css_string)
}

/// Parse and serialize a CSS Color 4 value using explicit `font-size` and container size in pixels.
#[must_use]
pub fn parse_computed_color_with_container(
    value: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
    container: (f64, f64),
) -> Option<ComputedColor> {
    let fs = if font_size_px.is_finite() && font_size_px > 0.0 {
        font_size_px
    } else {
        16.0
    };
    parse_computed_color_depth(value.trim(), ctx, fs, Some(container), 0)
}

fn fmt_opt_chan(v: Option<f64>, percent: bool) -> String {
    match v {
        None => "none".to_owned(),
        Some(f) if f.is_infinite() && f.is_sign_positive() => "calc(infinity)".to_owned(),
        Some(f) if percent => format!("{}%", fmt_f64(f)),
        Some(f) => fmt_f64(f),
    }
}

fn fmt_f64(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.8}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn fmt_hue_f64(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub(super) fn parse_angle_f64(tok: &str) -> Option<f64> {
    let l = tok.trim().to_ascii_lowercase();
    let (num, mul) = if let Some(v) = l.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = l.strip_suffix("turn") {
        (v, 360.0)
    } else if let Some(v) = l.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else {
        let v = l.strip_suffix("grad")?;
        (v, 0.9)
    };
    let v = num.trim().parse::<f64>().ok()? * mul;
    v.is_finite().then_some(v)
}

pub(super) fn strip_fn<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() > prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        s.get(prefix.len()..)?.strip_suffix(')')
    } else {
        None
    }
}

pub(super) fn split_slash(s: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => return (s[..i].trim(), Some(s[i + 1..].trim())),
            _ => {}
        }
    }
    (s.trim(), None)
}

/// Split `s` on ASCII whitespace at parenthesis depth `0`, omitting empty parts.
pub fn split_top_ws(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 && c.is_ascii_whitespace() => {
                let p = s[start..i].trim();
                if !p.is_empty() {
                    out.push(p);
                }
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

pub(super) fn space_var_names(space: ColorSpace) -> [&'static str; 3] {
    match space {
        ColorSpace::Hsl => ["h", "s", "l"],
        ColorSpace::Hwb => ["h", "w", "b"],
        ColorSpace::Lab | ColorSpace::Oklab => ["l", "a", "b"],
        ColorSpace::Lch | ColorSpace::Oklch => ["l", "c", "h"],
        _ => ["r", "g", "b"],
    }
}

pub(super) fn space_scales(space: ColorSpace) -> [f64; 3] {
    match space {
        ColorSpace::Hsl | ColorSpace::Hwb => [360.0, 100.0, 100.0],
        ColorSpace::Lab => [100.0, 125.0, 125.0],
        ColorSpace::Oklab => [1.0, 0.4, 0.4],
        ColorSpace::Lch => [100.0, 150.0, 360.0],
        ColorSpace::Oklch => [1.0, 0.4, 360.0],
        _ => [1.0, 1.0, 1.0],
    }
}
