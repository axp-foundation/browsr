//! Lossless CSS Color 4 computed color representation, parsing, and serialization.

use super::color_convert::{
    XYZ65_TO_SRGB_LIN, convert_with_powerless, hsl_to_srgb, hwb_to_srgb, interp_hue, lin_to_srgb,
    mul3, to_xyz65,
};
use super::color_spaces::{ColorParseContext, HueInterpolation};
use super::types::Color;

const MAX_DEPTH: usize = 8;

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

    const fn is_polar(self) -> bool {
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
            let c = self.to_srgb_u8();
            if c.a == 255 {
                return format!("rgb({}, {}, {})", c.r, c.g, c.b);
            }
            let a = fmt_f64(f64::from(c.a) / 255.0);
            return format!("rgba({}, {}, {}, {a})", c.r, c.g, c.b);
        }
        let c0 = fmt_opt_chan(self.channels[0], false);
        let pct = matches!(self.space, ColorSpace::Hsl | ColorSpace::Hwb);
        let c1 = fmt_opt_chan(self.channels[1], pct);
        let c2 = fmt_opt_chan(self.channels[2], pct);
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
            format!(
                "{}({c0} {c1} {c2}{alpha_suffix})",
                self.space.as_css_name()
            )
        }
    }
}

/// Parse any CSS Color 4 value into a lossless [`ComputedColor`].
#[must_use]
pub fn parse_computed_color(value: &str, ctx: ColorParseContext) -> Option<ComputedColor> {
    parse_computed_color_depth(value.trim(), ctx, 16.0, 0)
}

/// Parse and serialize a CSS Color 4 value to its canonical computed-value string.
#[must_use]
pub fn format_computed_color(value: &str, ctx: ColorParseContext) -> Option<String> {
    parse_computed_color(value, ctx).map(ComputedColor::to_css_string)
}

fn parse_computed_color_depth(
    v: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
    depth: usize,
) -> Option<ComputedColor> {
    if depth >= MAX_DEPTH || v.is_empty() {
        return None;
    }
    if let Some((raw_name, rest)) = v.split_once('(')
        && let Some(inner) = rest.strip_suffix(')')
    {
        let name = raw_name.trim().to_ascii_lowercase();
        let t = inner.trim_start();
        let is_from = t.get(..4).is_some_and(|k| k.eq_ignore_ascii_case("from"))
            && t.as_bytes().get(4).is_some_and(u8::is_ascii_whitespace);
        if is_from {
            return parse_relative_color(&name, inner, ctx, font_size_px, depth);
        }
        return match name.as_str() {
            "color" => parse_color_fn_lossless(inner, font_size_px),
            "lab" => parse_lab_fn(inner, false, font_size_px),
            "oklab" => parse_lab_fn(inner, true, font_size_px),
            "lch" => parse_lch_fn(inner, false, font_size_px),
            "oklch" => parse_lch_fn(inner, true, font_size_px),
            "color-mix" => parse_color_mix_lossless(inner, ctx, font_size_px, depth),
            _ => super::color::parse_color_base(v, ctx.current_color)
                .map(ComputedColor::from_srgb_u8),
        };
    }
    super::color::parse_color_base(v, ctx.current_color).map(ComputedColor::from_srgb_u8)
}

fn parse_color_fn_lossless(inner: &str, font_size_px: f64) -> Option<ComputedColor> {
    let (lhs, a_tok) = split_slash(inner.trim());
    let parts = split_top_ws(lhs);
    if parts.len() != 4 {
        return None;
    }
    let space = ColorSpace::parse_color_fn_space(parts[0])?;
    let c = [
        parse_chan(parts[1], 1.0, font_size_px, false)?,
        parse_chan(parts[2], 1.0, font_size_px, false)?,
        parse_chan(parts[3], 1.0, font_size_px, false)?,
    ];
    let alpha = parse_opt_alpha(a_tok, font_size_px)?;
    Some(ComputedColor {
        space,
        channels: c,
        alpha,
        legacy_srgb: false,
    })
}

fn parse_lab_fn(inner: &str, ok: bool, font_size_px: f64) -> Option<ComputedColor> {
    let (lhs, a_tok) = split_slash(inner.trim());
    let parts = split_top_ws(lhs);
    if parts.len() != 3 {
        return None;
    }
    let l_max = if ok { 1.0 } else { 100.0 };
    let ab_scale = if ok { 0.4 } else { 125.0 };
    let l = parse_chan(parts[0], l_max, font_size_px, false)?
        .map(|v| sanitize_nan(v).clamp(0.0, l_max));
    let a = parse_chan(parts[1], ab_scale, font_size_px, false)?;
    let b = parse_chan(parts[2], ab_scale, font_size_px, false)?;
    let alpha = parse_opt_alpha(a_tok, font_size_px)?;
    Some(ComputedColor {
        space: if ok { ColorSpace::Oklab } else { ColorSpace::Lab },
        channels: [l, a, b],
        alpha,
        legacy_srgb: false,
    })
}

fn parse_lch_fn(inner: &str, ok: bool, font_size_px: f64) -> Option<ComputedColor> {
    let (lhs, a_tok) = split_slash(inner.trim());
    let parts = split_top_ws(lhs);
    if parts.len() != 3 {
        return None;
    }
    let l_max = if ok { 1.0 } else { 100.0 };
    let c_scale = if ok { 0.4 } else { 150.0 };
    let l = parse_chan(parts[0], l_max, font_size_px, false)?
        .map(|v| sanitize_nan(v).clamp(0.0, l_max));
    let c = parse_chan(parts[1], c_scale, font_size_px, false)?.map(|v| sanitize_nan(v).max(0.0));
    let h = parse_chan(parts[2], 360.0, font_size_px, true)?.map(normalize_hue);
    let alpha = parse_opt_alpha(a_tok, font_size_px)?;
    Some(ComputedColor {
        space: if ok { ColorSpace::Oklch } else { ColorSpace::Lch },
        channels: [l, c, h],
        alpha,
        legacy_srgb: false,
    })
}

fn parse_relative_color(
    name: &str,
    inner: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
    depth: usize,
) -> Option<ComputedColor> {
    let after_from = inner.trim().get(4..)?.trim_start();
    let (lhs, a_tok) = split_slash(after_from);
    let toks = split_top_ws(lhs);
    if name == "color" {
        if toks.len() != 5 {
            return None;
        }
        let origin = parse_computed_color_depth(toks[0], ctx, font_size_px, depth + 1)?;
        let space = ColorSpace::parse_color_fn_space(toks[1])?;
        let (ov, _) = convert_with_powerless(origin, space);
        let vars = [("r", ov[0]), ("g", ov[1]), ("b", ov[2]), ("alpha", origin.alpha)];
        let c = [2, 3, 4].map(|i| eval_rel_chan(toks[i], &vars, 1.0, font_size_px, false));
        let alpha = eval_opt_rel_alpha(a_tok, &vars, origin.alpha, font_size_px)?;
        return Some(ComputedColor {
            space,
            channels: [c[0]?, c[1]?, c[2]?],
            alpha,
            legacy_srgb: false,
        });
    }
    let target = match name {
        "hsl" | "hsla" => ColorSpace::Hsl,
        "hwb" => ColorSpace::Hwb,
        "lab" => ColorSpace::Lab,
        "oklab" => ColorSpace::Oklab,
        "lch" => ColorSpace::Lch,
        "oklch" => ColorSpace::Oklch,
        _ => return None,
    };
    if toks.len() != 4 {
        return None;
    }
    let origin = parse_computed_color_depth(toks[0], ctx, font_size_px, depth + 1)?;
    let (ov, powerless) = convert_with_powerless(origin, target);
    let names = space_var_names(target);
    let vars = [
        (names[0], ov[0]),
        (names[1], ov[1]),
        (names[2], ov[2]),
        ("alpha", origin.alpha),
    ];
    let scales = space_scales(target);
    let mut out = [
        eval_rel_chan(toks[1], &vars, scales[0], font_size_px, matches!(target, ColorSpace::Hsl | ColorSpace::Hwb))?,
        eval_rel_chan(toks[2], &vars, scales[1], font_size_px, false)?,
        eval_rel_chan(toks[3], &vars, scales[2], font_size_px, matches!(target, ColorSpace::Lch | ColorSpace::Oklch))?,
    ];
    for (i, is_p) in powerless.into_iter().enumerate() {
        if is_p && toks[i + 1].eq_ignore_ascii_case(names[i]) {
            out[i] = None;
        }
    }
    let alpha = eval_opt_rel_alpha(a_tok, &vars, origin.alpha, font_size_px)?;
    Some(maybe_collapse_cylindrical(target, out, alpha))
}

fn parse_color_mix_lossless(
    inner: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
    depth: usize,
) -> Option<ComputedColor> {
    let parts = super::values::split_top_level_commas(inner);
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let method_toks = split_top_ws(parts[0]);
    if !method_toks
        .first()
        .is_some_and(|k| k.eq_ignore_ascii_case("in"))
    {
        return None;
    }
    let space_tok = method_toks.get(1)?;
    let space = ColorSpace::parse_color_fn_space(space_tok).or_else(|| {
        match space_tok.to_ascii_lowercase().as_str() {
            "lab" => Some(ColorSpace::Lab),
            "oklab" => Some(ColorSpace::Oklab),
            "lch" => Some(ColorSpace::Lch),
            "oklch" => Some(ColorSpace::Oklch),
            "hsl" => Some(ColorSpace::Hsl),
            "hwb" => Some(ColorSpace::Hwb),
            _ => None,
        }
    })?;
    let hue_mode = match method_toks.len() {
        2 => HueInterpolation::Shorter,
        4 if space.is_polar() && method_toks[3].eq_ignore_ascii_case("hue") => {
            HueInterpolation::parse(method_toks[2])?
        }
        _ => return None,
    };
    let (c1, p1) = parse_mix_arg(parts[1], ctx, font_size_px, depth + 1)?;
    if parts.len() == 2 {
        let (v, _) = convert_with_powerless(c1, space);
        return Some(maybe_collapse_cylindrical(space, v, c1.alpha));
    }
    let (c2, p2) = parse_mix_arg(parts[2], ctx, font_size_px, depth + 1)?;
    let (w1, w2, am) = mix_weights(p1, p2)?;
    let (v1, _) = convert_with_powerless(c1, space);
    let (v2, _) = convert_with_powerless(c2, space);
    let (a1, a2) = (c1.alpha.unwrap_or(0.0), c2.alpha.unwrap_or(0.0));
    let mixed_a = a1 * w1 + a2 * w2;
    let hue_idx = match space {
        ColorSpace::Hsl | ColorSpace::Hwb => Some(0),
        ColorSpace::Lch | ColorSpace::Oklch => Some(2),
        _ => None,
    };
    let out = [0, 1, 2].map(|i| {
        if hue_idx == Some(i) {
            match (v1[i], v2[i]) {
                (Some(h1), Some(h2)) => Some(interp_hue(h1, h2, w1, w2, hue_mode)),
                (Some(h), None) | (None, Some(h)) => Some(h),
                (None, None) => None,
            }
        } else if mixed_a <= 0.0 {
            None
        } else {
            match (v1[i], v2[i]) {
                (None, None) => None,
                (a, b) => Some(
                    (a.or(b).unwrap_or(0.0) * a1 * w1 + b.or(a).unwrap_or(0.0) * a2 * w2)
                        / mixed_a,
                ),
            }
        }
    });
    let alpha = if c1.alpha.is_none() && c2.alpha.is_none() {
        None
    } else {
        Some((mixed_a * am).clamp(0.0, 1.0))
    };
    Some(maybe_collapse_cylindrical(space, out, alpha))
}

fn maybe_collapse_cylindrical(
    space: ColorSpace,
    channels: [Option<f64>; 3],
    alpha: Option<f64>,
) -> ComputedColor {
    let has_none = channels.iter().any(Option::is_none) || alpha.is_none();
    if matches!(space, ColorSpace::Hsl | ColorSpace::Hwb) && !has_none {
        let srgb = ComputedColor {
            space,
            channels,
            alpha,
            legacy_srgb: false,
        }
        .to_srgb_f64();
        return ComputedColor {
            space: ColorSpace::Srgb,
            channels: srgb.map(Some),
            alpha,
            legacy_srgb: false,
        };
    }
    ComputedColor {
        space,
        channels,
        alpha,
        legacy_srgb: false,
    }
}

fn mix_weights(p1: Option<f64>, p2: Option<f64>) -> Option<(f64, f64, f64)> {
    match (p1, p2) {
        (None, None) => Some((0.5, 0.5, 1.0)),
        (Some(a), None) => Some((a / 100.0, 1.0 - a / 100.0, 1.0)),
        (None, Some(b)) => Some((1.0 - b / 100.0, b / 100.0, 1.0)),
        (Some(a), Some(b)) => {
            let sum = a + b;
            (sum > 0.0).then_some((a / sum, b / sum, (sum / 100.0).min(1.0)))
        }
    }
}

fn parse_mix_arg(
    raw: &str,
    ctx: ColorParseContext,
    font_size_px: f64,
    depth: usize,
) -> Option<(ComputedColor, Option<f64>)> {
    let toks = split_top_ws(raw);
    let pct = |s: &str| {
        s.strip_suffix('%')?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
    };
    match toks.as_slice() {
        [only] => Some((parse_computed_color_depth(only, ctx, font_size_px, depth)?, None)),
        [a, b] => {
            if let Some(p) = pct(b) {
                Some((parse_computed_color_depth(a, ctx, font_size_px, depth)?, Some(p)))
            } else if let Some(p) = pct(a) {
                Some((parse_computed_color_depth(b, ctx, font_size_px, depth)?, Some(p)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn sanitize_nan(v: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v }
}

fn normalize_hue(h: f64) -> f64 {
    if !h.is_finite() {
        0.0
    } else {
        h.rem_euclid(360.0)
    }
}

fn parse_opt_alpha(tok: Option<&str>, font_size_px: f64) -> Option<Option<f64>> {
    match tok {
        None => Some(Some(1.0)),
        Some(t) => Some(
            parse_chan(t, 1.0, font_size_px, false)?.map(|v| sanitize_nan(v).clamp(0.0, 1.0)),
        ),
    }
}

fn parse_chan(tok: &str, scale: f64, font_size_px: f64, is_hue: bool) -> Option<Option<f64>> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    if let Some(inner) = strip_fn(t, "calc(") {
        let v = eval_color_calc(inner, scale, font_size_px, is_hue, &[])?;
        return Some(Some(sanitize_nan(v)));
    }
    if is_hue && let Some(deg) = parse_angle_f64(t) {
        return Some(Some(deg));
    }
    if let Some(p) = t.strip_suffix('%') {
        let n = p.trim().parse::<f64>().ok()?;
        return n.is_finite().then_some(Some(n * (scale / 100.0)));
    }
    let n = t.parse::<f64>().ok()?;
    n.is_finite().then_some(Some(n))
}

fn eval_rel_chan(
    tok: &str,
    vars: &[(&str, Option<f64>)],
    scale: f64,
    font_size_px: f64,
    is_hue: bool,
) -> Option<Option<f64>> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    for &(name, val) in vars {
        if t.eq_ignore_ascii_case(name) {
            return Some(val);
        }
    }
    if let Some(inner) = strip_fn(t, "calc(") {
        let v = eval_color_calc(inner, scale, font_size_px, is_hue, vars)?;
        return Some(Some(sanitize_nan(v)));
    }
    parse_chan(t, scale, font_size_px, is_hue)
}

fn eval_opt_rel_alpha(
    tok: Option<&str>,
    vars: &[(&str, Option<f64>)],
    origin_alpha: Option<f64>,
    font_size_px: f64,
) -> Option<Option<f64>> {
    match tok {
        None => Some(origin_alpha),
        Some(t) => Some(
            eval_rel_chan(t, vars, 1.0, font_size_px, false)?
                .map(|v| sanitize_nan(v).clamp(0.0, 1.0)),
        ),
    }
}

fn eval_color_calc(
    expr: &str,
    scale: f64,
    font_size_px: f64,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
) -> Option<f64> {
    let s = expr.trim();
    if let Some(inner) = strip_fn(s, "sign(") {
        let v = eval_color_calc(inner, 1.0, font_size_px, false, vars)?;
        return Some(if v > 0.0 { 1.0 } else if v < 0.0 { -1.0 } else { 0.0 });
    }
    if let Some((i, op)) = find_split_op(s, b"+-").or_else(|| find_split_op(s, b"*/")) {
        let l = eval_color_calc(&s[..i], scale, font_size_px, is_hue, vars)?;
        let r = eval_color_calc(&s[i + 1..], scale, font_size_px, is_hue, vars)?;
        return Some(match op {
            b'+' => l + r,
            b'-' => l - r,
            b'*' => l * r,
            _ => l / r,
        });
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        return eval_color_calc(inner, scale, font_size_px, is_hue, vars);
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_color_calc(rest, scale, font_size_px, is_hue, vars).map(|v| -v);
    }
    if let Some(rest) = s.strip_prefix('+') {
        return eval_color_calc(rest, scale, font_size_px, is_hue, vars);
    }
    if s.eq_ignore_ascii_case("nan") {
        return Some(f64::NAN);
    }
    if s.eq_ignore_ascii_case("infinity") {
        return Some(f64::INFINITY);
    }
    if s.eq_ignore_ascii_case("-infinity") {
        return Some(f64::NEG_INFINITY);
    }
    for &(name, val) in vars {
        if s.eq_ignore_ascii_case(name) {
            return Some(val.unwrap_or(0.0));
        }
    }
    if let Some(px) = s.strip_suffix("px") {
        return px.trim().parse::<f64>().ok();
    }
    if let Some(em) = s.strip_suffix("em") {
        return em.trim().parse::<f64>().ok().map(|v| v * font_size_px);
    }
    if is_hue && let Some(deg) = parse_angle_f64(s) {
        return Some(deg);
    }
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<f64>().ok().map(|v| v * (scale / 100.0));
    }
    s.parse::<f64>().ok()
}

fn find_split_op(src: &str, ops: &[u8]) -> Option<(usize, u8)> {
    let mut depth = 0usize;
    let bytes = src.as_bytes();
    for (i, &b) in bytes.iter().enumerate().rev() {
        match b {
            b')' => depth += 1,
            b'(' => depth = depth.saturating_sub(1),
            c if depth == 0 && ops.contains(&c) => {
                let prev = src[..i].trim_end();
                if prev.ends_with(|x: char| x.is_ascii_alphanumeric() || matches!(x, ')' | '%'))
                    && (c != b'+' && c != b'-' || i > 0 && bytes[i - 1].is_ascii_whitespace())
                {
                    return Some((i, c));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_angle_f64(tok: &str) -> Option<f64> {
    let l = tok.trim().to_ascii_lowercase();
    let (num, mul) = if let Some(v) = l.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = l.strip_suffix("turn") {
        (v, 360.0)
    } else if let Some(v) = l.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else if let Some(v) = l.strip_suffix("grad") {
        (v, 0.9)
    } else {
        return None;
    };
    let v = num.trim().parse::<f64>().ok()? * mul;
    v.is_finite().then_some(v)
}

fn strip_fn<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() > prefix.len()
        && s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        s.get(prefix.len()..)?.strip_suffix(')')
    } else {
        None
    }
}

fn split_slash(s: &str) -> (&str, Option<&str>) {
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

fn split_top_ws(s: &str) -> Vec<&str> {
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

fn space_var_names(space: ColorSpace) -> [&'static str; 3] {
    match space {
        ColorSpace::Hsl => ["h", "s", "l"],
        ColorSpace::Hwb => ["h", "w", "b"],
        ColorSpace::Lab | ColorSpace::Oklab => ["l", "a", "b"],
        ColorSpace::Lch | ColorSpace::Oklch => ["l", "c", "h"],
        _ => ["r", "g", "b"],
    }
}

fn space_scales(space: ColorSpace) -> [f64; 3] {
    match space {
        ColorSpace::Hsl | ColorSpace::Hwb => [360.0, 100.0, 100.0],
        ColorSpace::Lab => [100.0, 125.0, 125.0],
        ColorSpace::Oklab => [1.0, 0.4, 0.4],
        ColorSpace::Lch => [100.0, 150.0, 360.0],
        ColorSpace::Oklch => [1.0, 0.4, 360.0],
        _ => [1.0, 1.0, 1.0],
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(input: &str) -> String {
        format_computed_color(input, ColorParseContext::default())
            .unwrap_or_else(|| panic!("failed to parse {input}"))
    }

    #[test]
    fn color_function_computed_serialization() {
        assert_eq!(fmt("color(srgb 0% 0% 0%)"), "color(srgb 0 0 0)");
        assert_eq!(fmt("color(srgb .2 .2 25%)"), "color(srgb 0.2 0.2 0.25)");
        assert_eq!(fmt("color(srgb 1 0 0 / 1)"), "color(srgb 1 0 0)");
        assert_eq!(fmt("color(srgb 20% 0 10/50%)"), "color(srgb 0.2 0 10 / 0.5)");
        assert_eq!(fmt("color(srgb 0 0 0 / -10%)"), "color(srgb 0 0 0 / 0)");
        assert_eq!(fmt("color(srgb 0 0 0 / 110%)"), "color(srgb 0 0 0)");
        assert_eq!(
            fmt("color(display-p3-linear 1.00 50% 0.2)"),
            "color(display-p3-linear 1 0.5 0.2)"
        );
        assert_eq!(
            fmt("color(a98-rgb none none none / none)"),
            "color(a98-rgb none none none / none)"
        );
        assert_eq!(
            fmt("color(prophoto-rgb 200% -200% 0)"),
            "color(prophoto-rgb 2 -2 0)"
        );
        assert_eq!(fmt("color(rec2020 calc(NaN) 0 0)"), "color(rec2020 0 0 0)");
        assert_eq!(fmt("color(xyz 1.00 0.50 0.200)"), "color(xyz-d65 1 0.5 0.2)");
        assert_eq!(
            fmt("color(xyz-d50 0.2 none none / none)"),
            "color(xyz-d50 0.2 none none / none)"
        );
        assert_eq!(
            fmt("color(srgb calc(50% + (sign(1em - 10px) * 10%)) 0 0 / 0.5)"),
            "color(srgb 0.6 0 0 / 0.5)"
        );
    }

    #[test]
    fn lab_and_lch_computed_serialization() {
        assert_eq!(fmt("lab(20% -50% 90%/0.5)"), "lab(20 -62.5 112.5 / 0.5)");
        assert_eq!(fmt("lab(400 0 10/50%)"), "lab(100 0 10 / 0.5)");
        assert_eq!(fmt("lab(none none none / none)"), "lab(none none none / none)");
        assert_eq!(fmt("oklab(20% 70% -80%/0.5)"), "oklab(0.2 0.28 -0.32 / 0.5)");
        assert_eq!(fmt("oklab(-0.4 0 0)"), "oklab(0 0 0)");
        assert_eq!(fmt("lch(10 20 380deg)"), "lch(10 20 20)");
        assert_eq!(fmt("lch(10 20 -340deg)"), "lch(10 20 20)");
        assert_eq!(fmt("lch(20% 80% 10/0.5)"), "lch(20 120 10 / 0.5)");
        assert_eq!(fmt("lch(50 calc(infinity) 0)"), "lch(50 calc(infinity) 0)");
        assert_eq!(fmt("lch(50 10 calc(NaN))"), "lch(50 10 0)");
        assert_eq!(fmt("oklch(20% 60% 10/0.5)"), "oklch(0.2 0.24 10 / 0.5)");
        assert_eq!(fmt("oklch(calc(infinity) 0 0)"), "oklch(1 0 0)");
    }

    #[test]
    fn powerless_relative_colors() {
        assert_eq!(fmt("hsl(from hwb(180 100% 25%) h s l)"), "hsl(none 0% 80%)");
        assert_eq!(fmt("hsl(from rgb(0 0 0) h s l)"), "hsl(none 0% 0%)");
        assert_eq!(fmt("hwb(from rgb(0 0 0) h w b)"), "hwb(none 0% 100%)");
        assert_eq!(fmt("lch(from rgb(0 0 0) l c h)"), "lch(0 0 none)");
        assert_eq!(fmt("oklch(from oklab(0 0 0) l c h)"), "oklch(0 0 none)");
    }
}
