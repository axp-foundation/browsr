//! CSS Color 4/5 color spaces, `light-dark()`, relative colors, and extended `color-mix()`.

use super::color::parse_color_base;
use super::types::Color;

const MAX_DEPTH: usize = 8;
const LAB_K: f64 = 24_389.0 / 27.0;
const LAB_E: f64 = 216.0 / 24_389.0;
const D50: [f64; 3] = [0.964_295_676_43, 1.0, 0.825_104_602_51];
const D50_TO_D65: [[f64; 3]; 3] = [
    [0.955_473_421_49, -0.023_098_454_95, 0.063_259_243_20],
    [-0.028_369_709_33, 1.009_995_398_08, 0.021_041_441_19],
    [0.012_314_014_86, -0.020_507_649_30, 1.330_365_926_24],
];
const D65_TO_D50: [[f64; 3]; 3] = [
    [1.047_929_792_54, 0.022_946_870_60, -0.050_192_266_29],
    [0.029_627_808_77, 0.990_434_426_75, -0.017_073_799_06],
    [-0.009_243_040_65, 0.015_055_191_49, 0.751_874_281_43],
];
const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.412_390_799_27, 0.357_584_339_38, 0.180_480_788_40],
    [0.212_639_005_87, 0.715_168_678_77, 0.072_192_315_36],
    [0.019_330_818_72, 0.119_194_779_79, 0.950_532_152_25],
];
const XYZ_TO_SRGB: [[f64; 3]; 3] = [
    [3.240_969_941_90, -1.537_383_177_57, -0.498_610_760_29],
    [-0.969_243_636_28, 1.875_967_501_51, 0.041_555_057_41],
    [0.055_630_079_70, -0.203_976_958_89, 1.056_971_514_24],
];

type F64C = ([f64; 3], f64, bool);

/// Interpolation color space accepted by CSS Color 4/5 `color-mix()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorInterpolationSpace {
    /// Gamma-encoded sRGB.
    Srgb,
    /// Linear-light sRGB.
    SrgbLinear,
    /// CIE Lab (D50).
    Lab,
    /// CIE LCH (D50).
    Lch,
    /// Björn Ottosson OKLab.
    Oklab,
    /// Polar OKLCH.
    Oklch,
    /// Cylindrical sRGB HSL.
    Hsl,
    /// Cylindrical sRGB HWB.
    Hwb,
}

impl ColorInterpolationSpace {
    /// Parse a CSS `<color-space>` keyword for `color-mix()`.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "srgb" => Some(Self::Srgb),
            "srgb-linear" => Some(Self::SrgbLinear),
            "lab" => Some(Self::Lab),
            "lch" => Some(Self::Lch),
            "oklab" => Some(Self::Oklab),
            "oklch" => Some(Self::Oklch),
            "hsl" => Some(Self::Hsl),
            "hwb" => Some(Self::Hwb),
            _ => None,
        }
    }

    /// Return whether this space uses a polar hue channel.
    #[must_use]
    pub const fn is_polar(self) -> bool {
        matches!(self, Self::Lch | Self::Oklch | Self::Hsl | Self::Hwb)
    }
}

/// Hue interpolation method for polar `color-mix()` color spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HueInterpolation {
    /// Shortest arc around the hue circle (default).
    #[default]
    Shorter,
    /// Longest arc around the hue circle.
    Longer,
    /// Always interpolate in the increasing angle direction.
    Increasing,
    /// Always interpolate in the decreasing angle direction.
    Decreasing,
}

impl HueInterpolation {
    /// Parse a CSS `<hue-interpolation-method>` keyword.
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.to_ascii_lowercase().as_str() {
            "shorter" => Some(Self::Shorter),
            "longer" => Some(Self::Longer),
            "increasing" => Some(Self::Increasing),
            "decreasing" => Some(Self::Decreasing),
            _ => None,
        }
    }
}

/// Contextual state for resolving `currentcolor` and `light-dark()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ColorParseContext {
    /// Inherited `currentcolor` value, if available.
    pub current_color: Option<Color>,
    /// Whether the active color scheme is dark (`true`) or light (`false`).
    pub is_dark: bool,
}

fn mul3(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}
fn srgb_to_lin(c: f64) -> f64 {
    let a = c.abs();
    if a <= 0.04045 {
        c / 12.92
    } else {
        c.signum() * ((a + 0.055) / 1.055).powf(2.4)
    }
}
fn lin_to_srgb(c: f64) -> f64 {
    let a = c.abs();
    if a <= 0.003_130_8 {
        12.92 * c
    } else {
        c.signum() * (1.055 * a.powf(1.0 / 2.4) - 0.055)
    }
}
fn to_u8(rgb: [f64; 3], a: f64) -> [u8; 4] {
    let u = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [u(rgb[0]), u(rgb[1]), u(rgb[2]), u(a)]
}
fn to_c(c: F64C) -> Color {
    let [r, g, b, a] = to_u8(c.0, c.1);
    Color { r, g, b, a }
}
fn from_c(c: Color) -> F64C {
    (
        [c.r, c.g, c.b].map(|x| f64::from(x) / 255.0),
        f64::from(c.a) / 255.0,
        false,
    )
}

/// Parse any CSS Color 4/5 value into an sRGB [`Color`] with context.
#[must_use]
pub fn parse_color_ext_with_context(value: &str, ctx: ColorParseContext) -> Option<Color> {
    parse_any(value, ctx, 0).map(to_c)
}

/// Parse only extended CSS Color 4/5 forms without re-entering base color parsers.
#[must_use]
pub fn parse_extended_color_fn(value: &str, ctx: ColorParseContext) -> Option<Color> {
    parse_ext(value.trim(), ctx, 0).flatten().map(to_c)
}

fn parse_any(value: &str, ctx: ColorParseContext, depth: usize) -> Option<F64C> {
    let v = (depth < MAX_DEPTH).then(|| value.trim())?;
    if let Some(parsed) = parse_ext(v, ctx, depth) {
        return parsed;
    }
    parse_srgb_f64(v).or_else(|| parse_color_base(v, ctx.current_color).map(from_c))
}

fn parse_ext(v: &str, ctx: ColorParseContext, depth: usize) -> Option<Option<F64C>> {
    let (raw_name, rest) = v.split_once('(')?;
    let inner = rest.strip_suffix(')')?;
    let name = raw_name.to_ascii_lowercase();
    let t = inner.trim_start();
    let is_from = t.get(..4).is_some_and(|k| k.eq_ignore_ascii_case("from"))
        && t.as_bytes().get(4).is_some_and(u8::is_ascii_whitespace);
    let rel_kind = match name.as_str() {
        "rgb" | "rgba" => Some(0), "hsl" | "hsla" => Some(1), "oklch" => Some(2),
        "hwb" => Some(3), "lab" => Some(4), "oklab" => Some(5), "lch" => Some(6), _ => None,
    };
    if let Some(kind) = rel_kind && is_from {
        return Some(parse_rel(inner, kind, ctx, depth));
    }
    let res = match name.as_str() {
        "light-dark" => match split_top(inner, ',').as_slice() {
            [l, d] => {
                let (a, b) = (parse_any(l, ctx, depth + 1), parse_any(d, ctx, depth + 1));
                a.zip(b).map(|(x, y)| if ctx.is_dark { y } else { x })
            }
            _ => None,
        },
        "color-mix" => parse_color_mix(inner, ctx, depth),
        "hwb" | "lab" | "oklab" | "lch" | "oklch" => parse_space(&name, inner),
        _ => return None,
    };
    Some(res)
}

fn parse_alpha(tok: Option<&str>) -> Option<f64> {
    tok.map_or(Some(1.0), |t| num_pct(t, 1.0).map(|v| v.clamp(0.0, 1.0)))
}

fn parse_hue_tok(tok: &str) -> Option<(f64, bool)> {
    if tok.eq_ignore_ascii_case("none") {
        Some((0.0, true))
    } else {
        Some((parse_angle(tok)?.rem_euclid(360.0), false))
    }
}

fn parse_srgb_f64(v: &str) -> Option<F64C> {
    let (raw_name, rest) = v.split_once('(')?;
    let name = raw_name.to_ascii_lowercase();
    if !matches!(name.as_str(), "hsl" | "hsla" | "rgb" | "rgba") {
        return None;
    }
    let (lhs, a_tok) = split_slash(rest.strip_suffix(')')?.trim());
    let has_comma = lhs.contains(',');
    let parts = split_top(lhs, if has_comma { ',' } else { ' ' });
    let (ch, alpha_tok) = match parts.as_slice() {
        [a, b, c] if !(has_comma && a_tok.is_some()) => ([*a, *b, *c], a_tok),
        [a, b, c, d] if has_comma && a_tok.is_none() => ([*a, *b, *c], Some(*d)),
        _ => return None,
    };
    if has_comma && (ch.iter().chain(&alpha_tok).any(|t| t.eq_ignore_ascii_case("none"))
        || if name.starts_with("rgb") {
            ch.iter().any(|t| t.ends_with('%')) && ch.iter().any(|t| !t.ends_with('%'))
        } else { !ch[1].ends_with('%') || !ch[2].ends_with('%') })
    { return None; }
    let alpha = parse_alpha(alpha_tok)?;
    if name.starts_with("rgb") {
        let r = num_pct(ch[0], 255.0)?.clamp(0.0, 255.0) / 255.0;
        let g = num_pct(ch[1], 255.0)?.clamp(0.0, 255.0) / 255.0;
        let b = num_pct(ch[2], 255.0)?.clamp(0.0, 255.0) / 255.0;
        return Some(([r, g, b], alpha, false));
    }
    let (h, miss) = parse_hue_tok(ch[0])?;
    let s = (num_pct(ch[1], 100.0)? / 100.0).clamp(0.0, 1.0);
    let l = (num_pct(ch[2], 100.0)? / 100.0).clamp(0.0, 1.0);
    Some((hsl_to_srgb(h, s, l), alpha, miss))
}

fn split_slash(s: &str) -> (&str, Option<&str>) {
    let mut d = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => d += 1,
            ')' => d = d.saturating_sub(1),
            '/' if d == 0 => return (s[..i].trim(), Some(s[i + 1..].trim())),
            _ => {}
        }
    }
    (s.trim(), None)
}

fn split_top(s: &str, sep: char) -> Vec<&str> {
    let (mut out, mut d, mut st) = (Vec::new(), 0usize, 0usize);
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => d += 1,
            ')' => d = d.saturating_sub(1),
            c if d == 0 && (c == sep || (sep == ' ' && c.is_ascii_whitespace())) => {
                if !s[st..i].trim().is_empty() {
                    out.push(s[st..i].trim());
                }
                st = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    if !s[st..].trim().is_empty() {
        out.push(s[st..].trim());
    }
    out
}

fn parse_angle(tok: &str) -> Option<f64> {
    let l = tok.trim().to_ascii_lowercase();
    let (n, m) = if let Some(v) = l.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = l.strip_suffix("turn") {
        (v, 360.0)
    } else if let Some(v) = l.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else if let Some(v) = l.strip_suffix("grad") {
        (v, 0.9)
    } else {
        (l.as_str(), 1.0)
    };
    Some(n.trim().parse::<f64>().ok()? * m).filter(|v| v.is_finite())
}

fn num_pct(tok: &str, scale: f64) -> Option<f64> {
    if tok.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let v = match tok.strip_suffix('%') {
        Some(p) => p.trim().parse::<f64>().ok()? * (scale / 100.0),
        None => tok.parse().ok()?,
    };
    v.is_finite().then_some(v)
}

fn polar_to_ab(c: f64, h: f64) -> (f64, f64) {
    let r = h.to_radians();
    (c * r.cos(), c * r.sin())
}

fn parse_space(name: &str, inner: &str) -> Option<F64C> {
    let (lhs, a_tok) = split_slash(inner.trim());
    let p: Vec<&str> = lhs.split_ascii_whitespace().collect();
    if p.len() != 3 {
        return None;
    }
    let alpha = parse_alpha(a_tok)?;
    if name == "hwb" {
        let (h, m) = parse_hue_tok(p[0])?;
        let w = num_pct(p[1], 100.0)? / 100.0;
        let b = num_pct(p[2], 100.0)? / 100.0;
        return Some((hwb_to_srgb(h, w, b), alpha, m));
    }
    let ok = name.starts_with("ok");
    let lm = if ok { 1.0 } else { 100.0 };
    let l = num_pct(p[0], lm)?.clamp(0.0, lm);
    let (a, b, m) = if name.ends_with("ch") {
        let (h, m) = parse_hue_tok(p[2])?;
        let (pa, pb) = polar_to_ab(num_pct(p[1], if ok { 0.4 } else { 150.0 })?.max(0.0), h);
        (pa, pb, m)
    } else {
        let ab = if ok { 0.4 } else { 125.0 };
        (num_pct(p[1], ab)?, num_pct(p[2], ab)?, false)
    };
    let rgb = if ok {
        oklab_to_srgb(l, a, b)
    } else {
        lab_to_srgb(l, a, b)
    };
    Some((rgb, alpha, m))
}

fn rel_origin(kind: u8, o: F64C) -> ([f64; 3], [f64; 3], [&'static str; 3], Option<usize>) {
    let [r, g, b] = o.0;
    let polar_lch = |lab: [f64; 3], eps, sc: [f64; 3]| {
        let (c, h) = rect_to_polar(lab[1], lab[2], eps);
        ([lab[0], c, h.unwrap_or(0.0)], sc, ["l", "c", "h"], Some(2))
    };
    match kind {
        0 => (o.0.map(|v| v * 255.0), [255.0; 3], ["r", "g", "b"], None),
        1 => {
            let (h, s, l) = srgb_to_hsl(r, g, b);
            (
                [h.unwrap_or(0.0), s * 100.0, l * 100.0],
                [360.0, 100.0, 100.0],
                ["h", "s", "l"],
                Some(0),
            )
        }
        3 => {
            let [h, w, b] = srgb_to_hwb(r, g, b);
            (
                [h, w * 100.0, b * 100.0],
                [360.0, 100.0, 100.0],
                ["h", "w", "b"],
                Some(0),
            )
        }
        4 => (
            srgb_to_lab(r, g, b),
            [100.0, 125.0, 125.0],
            ["l", "a", "b"],
            None,
        ),
        5 => (
            srgb_to_oklab(r, g, b),
            [1.0, 0.4, 0.4],
            ["l", "a", "b"],
            None,
        ),
        6 => polar_lch(srgb_to_lab(r, g, b), 1e-4, [100.0, 150.0, 360.0]),
        _ => polar_lch(srgb_to_oklab(r, g, b), 1e-6, [1.0, 0.4, 360.0]),
    }
}

fn parse_rel(inner: &str, kind: u8, ctx: ColorParseContext, depth: usize) -> Option<F64C> {
    let (lhs, a_tok) = split_slash(inner.trim().get(4..)?.trim_start());
    let t = split_top(lhs, ' ');
    let o = parse_any((t.len() == 4).then_some(t[0])?, ctx, depth + 1)?;
    let (ch, sc, nm, hi) = rel_origin(kind, o);
    let vars = [
        (nm[0], ch[0]),
        (nm[1], ch[1]),
        (nm[2], ch[2]),
        ("alpha", o.1),
    ];
    let c = [0, 1, 2].map(|i| eval_ch(t[i + 1], &vars, sc[i]));
    let [c0, c1, c2] = [c[0]?, c[1]?, c[2]?];
    let a = a_tok
        .map_or(Some(o.1), |tok| eval_ch(tok, &vars, 1.0))?
        .clamp(0.0, 1.0);
    let (pa, pb) = polar_to_ab(c1.max(0.0), c2);
    let rgb = match kind {
        0 => [c0, c1, c2].map(|v| v.clamp(0.0, 255.0) / 255.0),
        1 => hsl_to_srgb(
            c0,
            (c1 / 100.0).clamp(0.0, 1.0),
            (c2 / 100.0).clamp(0.0, 1.0),
        ),
        3 => hwb_to_srgb(c0, c1 / 100.0, c2 / 100.0),
        4 => lab_to_srgb(c0.clamp(0.0, 100.0), c1, c2),
        5 => oklab_to_srgb(c0.clamp(0.0, 1.0), c1, c2),
        6 => lab_to_srgb(c0.clamp(0.0, 100.0), pa, pb),
        _ => oklab_to_srgb(c0.clamp(0.0, 1.0), pa, pb),
    };
    let miss = hi.is_some_and(|i| t[i + 1].eq_ignore_ascii_case("none"));
    Some((rgb, a, miss))
}

fn eval_ch(tok: &str, vars: &[(&str, f64)], scale: f64) -> Option<f64> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let atom = |k: &str| {
        vars.iter()
            .find_map(|(n, v)| n.eq_ignore_ascii_case(k).then_some(*v))
            .or_else(|| parse_angle(k))
            .or_else(|| num_pct(k, scale))
    };
    match t
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("calc("))
        .and_then(|_| t[5..].strip_suffix(')'))
    {
        Some(inner) => eval_calc(inner, &atom),
        None => atom(t),
    }
}

fn eval_calc(s: &str, atom: &impl Fn(&str) -> Option<f64>) -> Option<f64> {
    let split = |src: &str, ops: &[u8]| {
        let mut d = 0usize;
        for (i, &b) in src.as_bytes().iter().enumerate().rev() {
            match b {
                b')' => d += 1,
                b'(' => d = d.saturating_sub(1),
                c if d == 0 && ops.contains(&c) => {
                    let ok = src[..i]
                        .trim_end()
                        .ends_with(|x: char| x.is_ascii_alphanumeric() || matches!(x, ')' | '%'));
                    if ok {
                        return Some((i, c));
                    }
                }
                _ => {}
            }
        }
        None
    };
    let s = s.trim();
    match split(s, b"+-").or_else(|| split(s, b"*/")) {
        Some((i, op)) => {
            let (l, r) = (eval_calc(&s[..i], atom)?, eval_calc(&s[i + 1..], atom)?);
            match op {
                b'+' => Some(l + r),
                b'-' => Some(l - r),
                b'*' => Some(l * r),
                _ if r != 0.0 => Some(l / r),
                _ => None,
            }
        }
        None => match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            Some(inner) => eval_calc(inner, atom),
            None => s.strip_prefix('-').map_or_else(
                || atom(s.strip_prefix('+').unwrap_or(s)),
                |r| eval_calc(r, atom).map(|v| -v),
            ),
        },
    }
}

fn mix_weights(p1: Option<f64>, p2: Option<f64>) -> Option<(f64, f64, f64)> {
    let (w1, w2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (Some(a), None) => (a, 100.0 - a),
        (None, Some(b)) => (100.0 - b, b),
        (Some(a), Some(b)) => (a, b),
    };
    let s = w1 + w2;
    (s > 0.0 && s.is_finite()).then_some((w1 / s, w2 / s, (s / 100.0).min(1.0)))
}

fn parse_color_mix(inner: &str, ctx: ColorParseContext, depth: usize) -> Option<F64C> {
    let p = split_top(inner, ',');
    let m: Vec<&str> = p.first()?.split_ascii_whitespace().collect();
    if p.len() != 3 || m.first().is_none_or(|k| !k.eq_ignore_ascii_case("in")) {
        return None;
    }
    let space = ColorInterpolationSpace::parse(m.get(1)?)?;
    let hue = match m.len() {
        2 => HueInterpolation::Shorter,
        4 if space.is_polar() && m[3].eq_ignore_ascii_case("hue") => HueInterpolation::parse(m[2])?,
        _ => return None,
    };
    let arg = |raw: &str| {
        let pct = |s: &str| {
            s.strip_suffix('%')?
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| (0.0..=100.0).contains(v))
        };
        match split_top(raw, ' ').as_slice() {
            [only] => Some((parse_any(only, ctx, depth + 1)?, None)),
            [a, b] => {
                let (c, x) = pct(b).map(|x| (a, x)).or_else(|| pct(a).map(|x| (b, x)))?;
                Some((parse_any(c, ctx, depth + 1)?, Some(x)))
            }
            _ => None,
        }
    };
    let ((c1, p1), (c2, p2)) = (arg(p[1])?, arg(p[2])?);
    let (w1, w2, am) = mix_weights(p1, p2)?;
    Some(interp_f64(c1, c2, w1, w2, am, space, hue))
}

/// Mix two colors with optional CSS percentage weights in the given space.
#[must_use]
pub fn mix_colors(
    c1: Color,
    p1: Option<f64>,
    c2: Color,
    p2: Option<f64>,
    space: ColorInterpolationSpace,
    hue: HueInterpolation,
) -> Option<Color> {
    let (w1, w2, am) = mix_weights(p1, p2)?;
    Some(to_c(interp_f64(
        from_c(c1),
        from_c(c2),
        w1,
        w2,
        am,
        space,
        hue,
    )))
}

fn interp_f64(
    c1: F64C,
    c2: F64C,
    w1: f64,
    w2: f64,
    am: f64,
    space: ColorInterpolationSpace,
    hue: HueInterpolation,
) -> F64C {
    let ma = c1.1 * w1 + c2.1 * w2;
    if ma <= 0.0 || ma * am <= 0.0 {
        return ([0.0; 3], 0.0, false);
    }
    let (v1, v2) = (to_space(c1, space), to_space(c2, space));
    let is_hue = |i: usize| {
        use ColorInterpolationSpace as S;
        matches!((space, i), (S::Lch | S::Oklch, 2) | (S::Hsl | S::Hwb, 0))
    };
    let out = [0, 1, 2].map(|i| {
        if is_hue(i) {
            match (v1[i], v2[i]) {
                (Some(a), Some(b)) => interp_hue(a, b, w1, w2, hue),
                (Some(h), None) | (None, Some(h)) => h,
                _ => 0.0,
            }
        } else {
            (v1[i].or(v2[i]).unwrap_or(0.0) * c1.1 * w1
                + v2[i].or(v1[i]).unwrap_or(0.0) * c2.1 * w2)
                / ma
        }
    });
    (from_space(out, space), (ma * am).clamp(0.0, 1.0), false)
}

fn to_space(c: F64C, space: ColorInterpolationSpace) -> [Option<f64>; 3] {
    use ColorInterpolationSpace as S;
    let [r, g, b] = c.0;
    let polar = |[l, a, b]: [f64; 3], eps| {
        let (ch, h) = rect_to_polar(a, b, eps);
        [Some(l), Some(ch), h.filter(|_| !c.2)]
    };
    match space {
        S::Srgb => c.0.map(Some),
        S::SrgbLinear => c.0.map(|v| Some(srgb_to_lin(v))),
        S::Lab => srgb_to_lab(r, g, b).map(Some),
        S::Oklab => srgb_to_oklab(r, g, b).map(Some),
        S::Lch => polar(srgb_to_lab(r, g, b), 1e-4),
        S::Oklch => polar(srgb_to_oklab(r, g, b), 1e-6),
        S::Hsl => {
            let (h, s, l) = srgb_to_hsl(r, g, b);
            [h.filter(|_| !c.2), Some(s), Some(l)]
        }
        S::Hwb => {
            let h = srgb_to_hsl(r, g, b).0.filter(|_| !c.2);
            [h, Some(r.min(g).min(b)), Some(1.0 - r.max(g).max(b))]
        }
    }
}

fn from_space(v: [f64; 3], space: ColorInterpolationSpace) -> [f64; 3] {
    use ColorInterpolationSpace as S;
    match space {
        S::Srgb => v,
        S::SrgbLinear => v.map(lin_to_srgb),
        S::Lab => lab_to_srgb(v[0], v[1], v[2]),
        S::Lch => {
            let (a, b) = polar_to_ab(v[1], v[2]);
            lab_to_srgb(v[0], a, b)
        }
        S::Oklab => oklab_to_srgb(v[0], v[1], v[2]),
        S::Oklch => {
            let (a, b) = polar_to_ab(v[1], v[2]);
            oklab_to_srgb(v[0], a, b)
        }
        S::Hsl => hsl_to_srgb(v[0], v[1], v[2]),
        S::Hwb => hwb_to_srgb(v[0], v[1], v[2]),
    }
}

fn interp_hue(h1: f64, h2: f64, w1: f64, w2: f64, method: HueInterpolation) -> f64 {
    let (mut a, mut b) = (h1.rem_euclid(360.0), h2.rem_euclid(360.0));
    let d = b - a;
    match method {
        HueInterpolation::Shorter if d > 180.0 => a += 360.0,
        HueInterpolation::Shorter if d < -180.0 => b += 360.0,
        HueInterpolation::Longer if d > 0.0 && d < 180.0 => a += 360.0,
        HueInterpolation::Longer if d > -180.0 && d <= 0.0 => b += 360.0,
        HueInterpolation::Increasing if b < a => b += 360.0,
        HueInterpolation::Decreasing if a < b => a += 360.0,
        _ => {}
    }
    (a * w1 + b * w2).rem_euclid(360.0)
}

fn rect_to_polar(a: f64, b: f64, eps: f64) -> (f64, Option<f64>) {
    let c = a.hypot(b);
    (
        c,
        (c > eps).then(|| b.atan2(a).to_degrees().rem_euclid(360.0)),
    )
}

fn hsl_to_srgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    let a = s * l.min(1.0 - l);
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

fn srgb_to_hsl(r: f64, g: f64, b: f64) -> (Option<f64>, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (d, l) = (max - min, 0.5 * (max + min));
    if d <= 1e-6 {
        return (None, 0.0, l);
    }
    let s = if l > 0.0 && l < 1.0 {
        (max - l) / l.min(1.0 - l)
    } else {
        0.0
    };
    let h = if (max - r).abs() <= 1e-9 {
        ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() <= 1e-9 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (Some((h * 60.0).rem_euclid(360.0)), s, l)
}

fn hwb_to_srgb(h: f64, w: f64, b: f64) -> [f64; 3] {
    if w + b >= 1.0 {
        [w / (w + b); 3]
    } else {
        hsl_to_srgb(h, 1.0, 0.5).map(|v| v * (1.0 - w - b) + w)
    }
}

/// Convert sRGB channels (`0.0..=1.0`) to HWB `[hue_deg, whiteness, blackness]`.
#[must_use]
pub fn srgb_to_hwb(r: f64, g: f64, b: f64) -> [f64; 3] {
    [
        srgb_to_hsl(r, g, b).0.unwrap_or(0.0),
        r.min(g).min(b),
        1.0 - r.max(g).max(b),
    ]
}

/// Convert HWB (`h` in degrees, `w`/`b`/`a` in `0.0..=1.0`) to RGBA bytes.
#[must_use]
pub fn hwb_to_srgb_u8(h: f64, w: f64, b: f64, a: f64) -> [u8; 4] {
    to_u8(hwb_to_srgb(h, w, b), a)
}

fn lab_to_srgb(l: f64, a_ch: f64, b_ch: f64) -> [f64; 3] {
    let f1 = (l + 16.0) / 116.0;
    let fi = |t: f64| {
        if t * t * t > LAB_E {
            t * t * t
        } else {
            (116.0 * t - 16.0) / LAB_K
        }
    };
    let y = if l > LAB_K * LAB_E {
        f1.powi(3)
    } else {
        l / LAB_K
    };
    let d50 = [
        fi(a_ch / 500.0 + f1) * D50[0],
        y * D50[1],
        fi(f1 - b_ch / 200.0) * D50[2],
    ];
    mul3(&XYZ_TO_SRGB, mul3(&D50_TO_D65, d50)).map(lin_to_srgb)
}

/// Convert sRGB channels (`0.0..=1.0`) to D50 CIE Lab `[L, a, b]`.
#[must_use]
pub fn srgb_to_lab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let d50 = mul3(&D65_TO_D50, mul3(&SRGB_TO_XYZ, [r, g, b].map(srgb_to_lin)));
    let f = |t: f64| {
        if t > LAB_E {
            t.cbrt()
        } else {
            (LAB_K * t + 16.0) / 116.0
        }
    };
    let [fx, fy, fz] = [0, 1, 2].map(|i| f(d50[i] / D50[i]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Convert D50 CIE Lab (`L` in `0..=100`, `alpha` in `0..=1`) to RGBA bytes.
#[must_use]
pub fn lab_to_srgb_u8(l: f64, a_ch: f64, b_ch: f64, alpha: f64) -> [u8; 4] {
    to_u8(lab_to_srgb(l, a_ch, b_ch), alpha)
}

/// Convert D50 CIE LCH (`L` in `0..=100`, `H` in degrees, `alpha` in `0..=1`) to RGBA bytes.
#[must_use]
pub fn lch_to_srgb_u8(l: f64, c: f64, h: f64, alpha: f64) -> [u8; 4] {
    let (a, b) = polar_to_ab(c, h);
    to_u8(lab_to_srgb(l, a, b), alpha)
}

/// Convert sRGB channels (`0.0..=1.0`) to Björn Ottosson OKLab `[L, a, b]`.
#[must_use]
pub fn srgb_to_oklab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let [lr, lg, lb] = [r, g, b].map(srgb_to_lin);
    let l = (0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb).cbrt();
    let m = (0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb).cbrt();
    let s = (0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

fn oklab_to_srgb(l_in: f64, a_ch: f64, b_ch: f64) -> [f64; 3] {
    let l = (l_in + 0.396_337_777_4 * a_ch + 0.215_803_757_3 * b_ch).powi(3);
    let m = (l_in - 0.105_561_345_8 * a_ch - 0.063_854_172_8 * b_ch).powi(3);
    let s = (l_in - 0.089_484_177_5 * a_ch - 1.291_485_548_0 * b_ch).powi(3);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ]
    .map(lin_to_srgb)
}

/// Convert OKLab (`L` in `0..=1`, `alpha` in `0..=1`) to RGBA bytes.
#[must_use]
pub fn oklab_to_srgb_u8(l: f64, a_ch: f64, b_ch: f64, alpha: f64) -> [u8; 4] {
    to_u8(oklab_to_srgb(l, a_ch, b_ch), alpha)
}

/// Convert OKLCH (`L` in `0..=1`, `H` in degrees, `alpha` in `0..=1`) to RGBA bytes.
#[must_use]
pub fn oklch_to_srgb_u8(l: f64, c: f64, h: f64, alpha: f64) -> [u8; 4] {
    let (a, b) = polar_to_ab(c, h);
    to_u8(oklab_to_srgb(l, a, b), alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(got: Option<[u8; 4]>, expected: [u8; 4]) {
        let got = got.expect("expected valid parsed color");
        for i in 0..4 {
            assert!(
                got[i].abs_diff(expected[i]) <= 1,
                "ch {i}: {got:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn parses_hwb_lab_lch_oklab_oklch() {
        let parse_rgba = |s: &str, dark: bool| {
            parse_color_ext_with_context(
                s,
                ColorParseContext {
                    current_color: None,
                    is_dark: dark,
                },
            )
            .map(|c| [c.r, c.g, c.b, c.a])
        };
        assert_close(parse_rgba("hwb(120 0% 0%)", false), [0, 255, 0, 255]);
        assert_close(parse_rgba("hwb(0 50% 50%)", false), [128, 128, 128, 255]);
        assert_close(
            parse_rgba("hwb(120 20% 20% / 50%)", false),
            [51, 204, 51, 128],
        );
        assert_close(parse_rgba("lab(100 0 0)", false), [255, 255, 255, 255]);
        assert_close(
            parse_rgba("lab(54.2905 80.8049 69.891)", false),
            [255, 0, 0, 255],
        );
        assert_close(
            parse_rgba("lab(46.2777 -47.5524 48.5863)", false),
            [0, 128, 0, 255],
        );
        assert_close(
            parse_rgba("lab(29.5683 68.2874 -112.0297)", false),
            [0, 0, 255, 255],
        );
        assert_close(
            parse_rgba("lch(54.2917 106.839 40.8526)", false),
            [255, 0, 0, 255],
        );
        assert_close(parse_rgba("lch(50 50 180)", false), [0, 140, 117, 255]);
        assert_close(
            parse_rgba("oklab(0.62796 0.22486 0.12585)", false),
            [255, 0, 0, 255],
        );
        assert_close(
            parse_rgba("oklab(0.45201 -0.03246 -0.31153)", false),
            [0, 0, 255, 255],
        );
        assert_close(parse_rgba("oklch(0.7 0.15 180)", false), [0, 188, 162, 255]);
        assert_close(
            parse_rgba("oklch(70% 0.15 0.5turn / 50%)", false),
            [0, 188, 162, 128],
        );
        assert_close(parse_rgba("oklch(0.6 0.2 30)", false), [222, 62, 45, 255]);
        assert_close(
            parse_rgba("oklch(0.8 0.1 240)", false),
            [128, 199, 248, 255],
        );
    }

    #[test]
    fn parses_light_dark_and_relative_colors() {
        let parse_rgba = |s: &str, dark: bool| {
            parse_color_ext_with_context(
                s,
                ColorParseContext {
                    current_color: None,
                    is_dark: dark,
                },
            )
            .map(|c| [c.r, c.g, c.b, c.a])
        };
        assert_close(
            parse_rgba("light-dark(#112233, oklch(0.8 0.1 240))", false),
            [17, 34, 51, 255],
        );
        assert_close(
            parse_rgba("light-dark(#112233, oklch(0.8 0.1 240))", true),
            [128, 199, 248, 255],
        );
        assert_eq!(parse_rgba("light-dark(red, bogus)", false), None);
        assert_close(
            parse_rgba("rgb(from #ff8000 r g calc(b + 50))", false),
            [255, 128, 50, 255],
        );
        assert_close(
            parse_rgba(
                "rgb(from rgb(100 150 200 / 0.5) r g b / calc(alpha * 2))",
                false,
            ),
            [100, 150, 200, 255],
        );
        assert_close(
            parse_rgba("hsl(from #ff0000 calc(h + 120) s l)", false),
            [0, 255, 0, 255],
        );
        assert_close(
            parse_rgba(
                "oklch(from oklch(0.7 0.15 180) calc(l + 0.1) c h / 0.5)",
                false,
            ),
            oklch_to_srgb_u8(0.8, 0.15, 180.0, 0.5),
        );
        assert_close(
            parse_rgba("hsl(from hsl(180 0.001% 50%) h calc(s * 1000) l)", false),
            [126, 129, 129, 255],
        );
        assert_close(
            parse_rgba("hwb(from hwb(0 25% 25%) h w b)", false),
            [191, 64, 64, 255],
        );
        assert_close(
            parse_rgba("lch(from lch(50 50 180) l c h)", false),
            [0, 140, 117, 255],
        );
    }

    #[test]
    fn parses_color_mix_spaces_and_hue_modes() {
        let parse_rgba = |s: &str, dark: bool| {
            parse_color_ext_with_context(
                s,
                ColorParseContext {
                    current_color: None,
                    is_dark: dark,
                },
            )
            .map(|c| [c.r, c.g, c.b, c.a])
        };
        assert_close(
            parse_rgba("color-mix(in oklch shorter hue, red, blue)", false),
            [186, 0, 194, 255],
        );
        assert_close(
            parse_rgba("color-mix(in oklch longer hue, red, blue)", false),
            [0, 147, 0, 255],
        );
        assert_close(
            parse_rgba("color-mix(in oklch increasing hue, red, blue)", false),
            [0, 147, 0, 255],
        );
        assert_close(
            parse_rgba("color-mix(in oklch decreasing hue, red, blue)", false),
            [186, 0, 194, 255],
        );
        assert_close(
            parse_rgba("color-mix(in srgb-linear, black, white)", false),
            [188, 188, 188, 255],
        );
        assert_close(
            parse_rgba("color-mix(in oklch, red 20%, blue 20%)", false),
            [186, 0, 194, 102],
        );
        assert_eq!(
            parse_rgba("color-mix(in srgb shorter hue, red, blue)", false),
            None
        );
        for expr in [
            "color-mix(in oklab, red, blue)",
            "color-mix(in lab, red, blue)",
            "color-mix(in lch longer hue, red, blue)",
            "color-mix(in hsl shorter hue, red, blue)",
            "color-mix(in hwb, red, white)",
        ] {
            assert!(parse_rgba(expr, false).is_some(), "failed: {expr}");
        }
        let pink = parse_rgba("color-mix(in oklch, red, white)", false).expect("pink");
        assert!(pink[0] > pink[1] && pink[0] > pink[2], "got {pink:?}");
    }
}
