//! Typed CSS border, elliptical border-radius, outline, and box-shadow properties.

use std::hash::{Hash, Hasher};

use super::flex_grid::split_top_level_whitespace;
use super::types::Color;
use super::values::split_top_level_commas;

/// Default CSS `medium` border/outline width in CSS pixels.
pub const BORDER_WIDTH_MEDIUM: f32 = 3.0;
/// CSS `thin` border/outline width in CSS pixels.
pub const BORDER_WIDTH_THIN: f32 = 1.0;
/// CSS `thick` border/outline width in CSS pixels.
pub const BORDER_WIDTH_THICK: f32 = 5.0;

const BLACK: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};
const BORDER_NAMES: [&str; 10] = [
    "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];
const OUTLINE_NAMES: [&str; 10] = [
    "none", "auto", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];
const BORDER_ALL: [BorderSideStyle; 10] = [
    BorderSideStyle::None,
    BorderSideStyle::Hidden,
    BorderSideStyle::Dotted,
    BorderSideStyle::Dashed,
    BorderSideStyle::Solid,
    BorderSideStyle::Double,
    BorderSideStyle::Groove,
    BorderSideStyle::Ridge,
    BorderSideStyle::Inset,
    BorderSideStyle::Outset,
];
const OUTLINE_ALL: [OutlineStyle; 10] = [
    OutlineStyle::None,
    OutlineStyle::Auto,
    OutlineStyle::Dotted,
    OutlineStyle::Dashed,
    OutlineStyle::Solid,
    OutlineStyle::Double,
    OutlineStyle::Groove,
    OutlineStyle::Ridge,
    OutlineStyle::Inset,
    OutlineStyle::Outset,
];

/// Physical box border side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BorderSideKey {
    /// Top edge.
    Top,
    /// Right edge.
    Right,
    /// Bottom edge.
    Bottom,
    /// Left edge.
    Left,
}

/// CSS `border-*-style` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BorderSideStyle {
    /// No border; used width is `0`.
    #[default]
    None,
    /// Hidden border (wins in table collapse).
    Hidden,
    /// Round dots.
    Dotted,
    /// Short square-ended dashes.
    Dashed,
    /// Single solid line.
    Solid,
    /// Two parallel solid lines.
    Double,
    /// Carved-in 3D bevel.
    Groove,
    /// Extruded 3D bevel.
    Ridge,
    /// Embedded 3D bevel.
    Inset,
    /// Raised 3D bevel.
    Outset,
}
impl BorderSideStyle {
    /// Parse a CSS `border-*-style` keyword.
    #[must_use]
    pub fn parse(v: &str) -> Option<Self> {
        let s = v.trim();
        BORDER_NAMES
            .iter()
            .position(|k| k.eq_ignore_ascii_case(s))
            .map(|i| BORDER_ALL[i])
    }
    /// Return the canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        BORDER_NAMES[self as usize]
    }
    /// Return `true` when this style paints visibly.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        !matches!(self, Self::None | Self::Hidden)
    }
}

/// Computed border properties for one edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderSide {
    /// Specified width in CSS pixels (`>= 0.0`).
    pub width: f32,
    /// Line style.
    pub style: BorderSideStyle,
    /// Color, or `None` for `currentColor`.
    pub color: Option<Color>,
}
impl Default for BorderSide {
    fn default() -> Self {
        Self {
            width: BORDER_WIDTH_MEDIUM,
            style: BorderSideStyle::None,
            color: None,
        }
    }
}
impl BorderSide {
    /// Create a solid border side.
    #[must_use]
    pub const fn solid(width: f32, color: Color) -> Self {
        Self {
            width,
            style: BorderSideStyle::Solid,
            color: Some(color),
        }
    }
    /// Return used width (`0.0` when style is `none` or `hidden`).
    #[must_use]
    pub fn used_width(self) -> f32 {
        if self.style.is_visible() && self.width.is_finite() {
            self.width.max(0.0)
        } else {
            0.0
        }
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (self.width.to_bits(), self.style, self.color).hash(h);
    }
    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        (self.width.to_bits(), self.style, self.color) == (o.width.to_bits(), o.style, o.color)
    }
}

/// Per-side borders (`top`, `right`, `bottom`, `left`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BorderSides {
    /// Top border.
    pub top: BorderSide,
    /// Right border.
    pub right: BorderSide,
    /// Bottom border.
    pub bottom: BorderSide,
    /// Left border.
    pub left: BorderSide,
}
impl BorderSides {
    /// Create uniform borders on all four edges.
    #[must_use]
    pub const fn uniform(s: BorderSide) -> Self {
        Self {
            top: s,
            right: s,
            bottom: s,
            left: s,
        }
    }
    /// Return `[top, right, bottom, left]` used widths in CSS pixels.
    #[must_use]
    pub fn used_widths(&self) -> [f32; 4] {
        [self.top, self.right, self.bottom, self.left].map(BorderSide::used_width)
    }
    /// Return `true` when all four edges share used width, style, and color.
    #[must_use]
    pub fn is_uniform(&self) -> bool {
        let [t, r, b, l] = self.used_widths();
        (t - r).abs() <= 0.001
            && (t - b).abs() <= 0.001
            && (t - l).abs() <= 0.001
            && [self.right, self.bottom, self.left]
                .iter()
                .all(|s| s.style == self.top.style && s.color == self.top.color)
    }
    /// Access one side by key.
    #[must_use]
    pub const fn side(&self, k: BorderSideKey) -> BorderSide {
        match k {
            BorderSideKey::Top => self.top,
            BorderSideKey::Right => self.right,
            BorderSideKey::Bottom => self.bottom,
            BorderSideKey::Left => self.left,
        }
    }
    /// Mutably access one side by key.
    pub const fn side_mut(&mut self, k: BorderSideKey) -> &mut BorderSide {
        match k {
            BorderSideKey::Top => &mut self.top,
            BorderSideKey::Right => &mut self.right,
            BorderSideKey::Bottom => &mut self.bottom,
            BorderSideKey::Left => &mut self.left,
        }
    }
    /// Hash all four sides bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        [self.top, self.right, self.bottom, self.left]
            .iter()
            .for_each(|s| s.hash_into(h));
    }
    /// Compare all four sides using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .iter()
            .zip([o.top, o.right, o.bottom, o.left])
            .all(|(a, b)| a.eq_bits(&b))
    }
}

/// Elliptical corner radius `(rx, ry)` in CSS pixels with optional box-percentage terms.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CornerRadius {
    /// Horizontal semi-axis radius in CSS pixels (`>= 0.0`).
    pub rx: f32,
    /// Vertical semi-axis radius in CSS pixels (`>= 0.0`).
    pub ry: f32,
    /// Horizontal semi-axis percentage of border-box width (`>= 0.0`).
    pub rx_pct: f32,
    /// Vertical semi-axis percentage of border-box height (`>= 0.0`).
    pub ry_pct: f32,
}
impl CornerRadius {
    /// Create a circular corner radius.
    #[must_use]
    pub const fn circular(r: f32) -> Self {
        Self {
            rx: r,
            ry: r,
            rx_pct: 0.0,
            ry_pct: 0.0,
        }
    }
    /// Create an elliptical corner radius.
    #[must_use]
    pub const fn elliptical(rx: f32, ry: f32) -> Self {
        Self {
            rx,
            ry,
            rx_pct: 0.0,
            ry_pct: 0.0,
        }
    }
    /// Create an elliptical corner radius with pixel and percentage components.
    #[must_use]
    pub const fn with_percent(rx: f32, ry: f32, rx_pct: f32, ry_pct: f32) -> Self {
        Self {
            rx,
            ry,
            rx_pct,
            ry_pct,
        }
    }
    /// Resolve pixel and percentage components against border-box size `(w, h)`.
    #[must_use]
    pub fn resolve(self, w: f32, h: f32) -> (f32, f32) {
        let rx = self.rx + w * self.rx_pct / 100.0;
        let ry = self.ry + h * self.ry_pct / 100.0;
        (
            if rx.is_finite() { rx.max(0.0) } else { 0.0 },
            if ry.is_finite() { ry.max(0.0) } else { 0.0 },
        )
    }
    /// Return `true` when either axis is effectively zero.
    #[must_use]
    pub fn is_zero(self) -> bool {
        let has_x = (self.rx.is_finite() && self.rx > 0.01)
            || (self.rx_pct.is_finite() && self.rx_pct > 0.001);
        let has_y = (self.ry.is_finite() && self.ry > 0.01)
            || (self.ry_pct.is_finite() && self.ry_pct > 0.001);
        !(has_x && has_y)
    }
    /// Return `true` when `rx` and `ry` match within tolerance.
    #[must_use]
    pub fn is_circular(self) -> bool {
        (self.rx - self.ry).abs() <= 0.001 && (self.rx_pct - self.ry_pct).abs() <= 0.001
    }
}

/// Four-corner elliptical border radii (`tl`, `tr`, `br`, `bl`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BorderRadii {
    /// Top-left corner radius.
    pub top_left: CornerRadius,
    /// Top-right corner radius.
    pub top_right: CornerRadius,
    /// Bottom-right corner radius.
    pub bottom_right: CornerRadius,
    /// Bottom-left corner radius.
    pub bottom_left: CornerRadius,
}
impl BorderRadii {
    /// All corners sharp (`0`).
    pub const ZERO: Self = Self::uniform(0.0);
    /// Create uniform circular corner radii.
    #[must_use]
    pub const fn uniform(r: f32) -> Self {
        Self::elliptical(r, r)
    }
    /// Create uniform elliptical corner radii `(rx, ry)`.
    #[must_use]
    pub const fn elliptical(rx: f32, ry: f32) -> Self {
        let c = CornerRadius::elliptical(rx, ry);
        Self {
            top_left: c,
            top_right: c,
            bottom_right: c,
            bottom_left: c,
        }
    }
    /// Return all four corners in clockwise CSS order.
    #[must_use]
    pub const fn corners(self) -> [CornerRadius; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }
    /// Return `true` when all four corners are sharp.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.corners().into_iter().all(CornerRadius::is_zero)
    }
    /// Return `true` when every corner is circular.
    #[must_use]
    pub fn is_circular(self) -> bool {
        self.corners().into_iter().all(CornerRadius::is_circular)
    }
    /// Reduce overlapping corner radii per CSS Backgrounds & Borders L3 §5.5.
    #[must_use]
    pub fn scale_to_fit(self, w: f32, h: f32) -> Self {
        let pos = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        let (w, h) = (pos(w), pos(h));
        let [tl, tr, br, bl] = self.corners().map(|c| {
            let (rx, ry) = c.resolve(w, h);
            CornerRadius::elliptical(rx, ry)
        });
        let r = |lim: f32, s: f32| if s > 0.0 { lim / s } else { 1.0 };
        let f = 1.0_f32
            .min(r(w, tl.rx + tr.rx))
            .min(r(w, bl.rx + br.rx))
            .min(r(h, tl.ry + bl.ry))
            .min(r(h, tr.ry + br.ry));
        let sc = |c: CornerRadius| CornerRadius::elliptical(c.rx * f, c.ry * f);
        Self {
            top_left: sc(tl),
            top_right: sc(tr),
            bottom_right: sc(br),
            bottom_left: sc(bl),
        }
    }
    /// Hash all four corners bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.corners()
            .map(|c| {
                (
                    c.rx.to_bits(),
                    c.ry.to_bits(),
                    c.rx_pct.to_bits(),
                    c.ry_pct.to_bits(),
                )
            })
            .hash(h);
    }
    /// Compare all four corners using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        self.corners().map(|c| {
            (
                c.rx.to_bits(),
                c.ry.to_bits(),
                c.rx_pct.to_bits(),
                c.ry_pct.to_bits(),
            )
        }) == o.corners().map(|c| {
            (
                c.rx.to_bits(),
                c.ry.to_bits(),
                c.rx_pct.to_bits(),
                c.ry_pct.to_bits(),
            )
        })
    }
}

/// CSS `outline-style` keyword (CSS Basic UI L4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OutlineStyle {
    /// No outline; used width is `0`.
    #[default]
    None,
    /// User-agent focus ring.
    Auto,
    /// Round dots.
    Dotted,
    /// Short square-ended dashes.
    Dashed,
    /// Single solid line.
    Solid,
    /// Two parallel solid lines.
    Double,
    /// Carved-in 3D bevel.
    Groove,
    /// Extruded 3D bevel.
    Ridge,
    /// Embedded 3D bevel.
    Inset,
    /// Raised 3D bevel.
    Outset,
}
impl OutlineStyle {
    /// Parse a CSS `outline-style` keyword (`hidden` is invalid).
    #[must_use]
    pub fn parse(v: &str) -> Option<Self> {
        let s = v.trim();
        OUTLINE_NAMES
            .iter()
            .position(|k| k.eq_ignore_ascii_case(s))
            .map(|i| OUTLINE_ALL[i])
    }
    /// Return the canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        OUTLINE_NAMES[self as usize]
    }
}

/// Computed CSS `outline` and `outline-offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    /// Specified width in CSS pixels (`>= 0.0`).
    pub width: f32,
    /// Line style.
    pub style: OutlineStyle,
    /// Color, or `None` for `currentColor` / UA accent.
    pub color: Option<Color>,
    /// Offset from border edge (may be negative).
    pub offset: f32,
}
impl Default for Outline {
    fn default() -> Self {
        Self {
            width: BORDER_WIDTH_MEDIUM,
            style: OutlineStyle::None,
            color: None,
            offset: 0.0,
        }
    }
}
impl Outline {
    /// Return used outline width (`0.0` when style is `none`).
    #[must_use]
    pub fn used_width(self) -> f32 {
        if self.style != OutlineStyle::None && self.width.is_finite() {
            self.width.max(0.0)
        } else {
            0.0
        }
    }
    /// Return `true` when the outline paints visibly.
    #[must_use]
    pub fn is_visible(self) -> bool {
        self.used_width() > 0.0
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (
            self.width.to_bits(),
            self.style,
            self.color,
            self.offset.to_bits(),
        )
            .hash(h);
    }
    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        (
            self.width.to_bits(),
            self.style,
            self.color,
            self.offset.to_bits(),
        ) == (o.width.to_bits(), o.style, o.color, o.offset.to_bits())
    }
}

/// Single CSS `box-shadow` layer (outer or `inset`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    /// `true` for an `inset` shadow painted inside the padding box.
    pub inset: bool,
    /// Horizontal offset in CSS pixels.
    pub offset_x: f32,
    /// Vertical offset in CSS pixels.
    pub offset_y: f32,
    /// Blur radius in CSS pixels (`>= 0.0`).
    pub blur: f32,
    /// Spread radius in CSS pixels.
    pub spread: f32,
    /// Shadow fill color.
    pub color: Color,
}
impl BoxShadow {
    fn key(self) -> (bool, u32, u32, u32, u32, Color) {
        (
            self.inset,
            self.offset_x.to_bits(),
            self.offset_y.to_bits(),
            self.blur.to_bits(),
            self.spread.to_bits(),
            self.color,
        )
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.key().hash(h);
    }
    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        self.key() == o.key()
    }
}

/// Hash a slice of [`BoxShadow`] layers bit-exactly into `h`.
pub fn hash_box_shadows<H: Hasher>(shadows: &[BoxShadow], h: &mut H) {
    shadows.len().hash(h);
    shadows.iter().for_each(|s| s.hash_into(h));
}
/// Compare two [`BoxShadow`] slices using float bit equality.
#[must_use]
pub fn box_shadows_eq_bits(a: &[BoxShadow], b: &[BoxShadow]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_bits(y))
}

/// Parse a border/outline width keyword (`thin`/`medium`/`thick`) or non-negative length.
#[must_use]
pub fn parse_border_width(v: &str, len_fn: &dyn Fn(&str) -> Option<f32>) -> Option<f32> {
    match v.trim().to_ascii_lowercase().as_str() {
        "thin" => Some(BORDER_WIDTH_THIN),
        "medium" => Some(BORDER_WIDTH_MEDIUM),
        "thick" => Some(BORDER_WIDTH_THICK),
        other => len_fn(other).filter(|px| px.is_finite() && *px >= 0.0),
    }
}

fn parse_line<S>(
    val: &str,
    cur: Option<Color>,
    inv: bool,
    st_fn: &dyn Fn(&str) -> Option<S>,
    len_fn: &dyn Fn(&str) -> Option<f32>,
    col_fn: &dyn Fn(&str) -> Option<Color>,
) -> Option<(f32, Option<S>, Option<Color>)> {
    if val.trim().is_empty() {
        return None;
    }
    let (mut w, mut st, mut col) = (None, None, None);
    for t in split_top_level_whitespace(val.trim()) {
        if let Some(s) = st_fn(t) {
            if st.replace(s).is_some() {
                return None;
            }
        } else if t.eq_ignore_ascii_case("currentcolor")
            || (inv && t.eq_ignore_ascii_case("invert"))
        {
            if col.replace(cur).is_some() {
                return None;
            }
        } else if let Some(c) = col_fn(t) {
            if col.replace(Some(c)).is_some() {
                return None;
            }
        } else {
            let px = parse_border_width(t, len_fn)?;
            if w.replace(px).is_some() {
                return None;
            }
        }
    }
    Some((w.unwrap_or(BORDER_WIDTH_MEDIUM), st, col.unwrap_or(None)))
}

/// Parse a `border` or `border-<side>` shorthand value.
#[must_use]
pub fn parse_border_side_shorthand(
    val: &str,
    cur: Option<Color>,
    lf: &dyn Fn(&str) -> Option<f32>,
    cf: &dyn Fn(&str) -> Option<Color>,
) -> Option<BorderSide> {
    let (width, st, color) = parse_line(val, cur, false, &BorderSideStyle::parse, lf, cf)?;
    Some(BorderSide {
        width,
        style: st.unwrap_or(BorderSideStyle::None),
        color,
    })
}

/// Parse a CSS `outline` shorthand value.
#[must_use]
pub fn parse_outline_shorthand(
    val: &str,
    cur: Option<Color>,
    lf: &dyn Fn(&str) -> Option<f32>,
    cf: &dyn Fn(&str) -> Option<Color>,
) -> Option<Outline> {
    let (width, st, color) = parse_line(val, cur, true, &OutlineStyle::parse, lf, cf)?;
    Some(Outline {
        width,
        style: st.unwrap_or(OutlineStyle::None),
        color,
        offset: 0.0,
    })
}

/// Parse one corner radius preserving `(px, pct)` components.
pub(crate) fn parse_corner_radius_spec(
    val: &str,
    px: &dyn Fn(&str) -> Option<(f32, f32)>,
    py: &dyn Fn(&str) -> Option<(f32, f32)>,
) -> Option<CornerRadius> {
    let ok = |v: &(f32, f32)| v.0.is_finite() && v.0 >= 0.0 && v.1.is_finite() && v.1 >= 0.0;
    let [x, y] = match split_top_level_whitespace(val.trim()).as_slice() {
        [s] => [*s, *s],
        [a, b] => [*a, *b],
        _ => return None,
    };
    let (rx, rx_pct) = px(x).filter(ok)?;
    let (ry, ry_pct) = py(y).filter(ok)?;
    Some(CornerRadius::with_percent(rx, ry, rx_pct, ry_pct))
}

/// Parse `border-radius`, supporting optional `/` elliptical vertical radii.
#[must_use]
pub fn parse_border_radii(
    val: &str,
    px: &dyn Fn(&str) -> Option<f32>,
    py: &dyn Fn(&str) -> Option<f32>,
) -> Option<BorderRadii> {
    let parts: Vec<&str> = val.trim().split('/').collect();
    if val.trim().is_empty() || parts.len() > 2 {
        return None;
    }
    let four = |p: &str, f: &dyn Fn(&str) -> Option<f32>| -> Option<[f32; 4]> {
        let mut out = [0.0; 4];
        for (d, t) in out.iter_mut().zip(expand_four_tokens(p)?) {
            *d = f(t).filter(|n| n.is_finite() && *n >= 0.0)?;
        }
        Some(out)
    };
    let h = four(parts[0], px)?;
    let v = four(parts.get(1).copied().unwrap_or(parts[0]), py)?;
    let c = |i: usize| CornerRadius::elliptical(h[i], v[i]);
    Some(BorderRadii {
        top_left: c(0),
        top_right: c(1),
        bottom_right: c(2),
        bottom_left: c(3),
    })
}

/// Parse `border-radius` preserving `(px, pct)` components and optional `/`.
pub(crate) fn parse_border_radii_spec(
    val: &str,
    px: &dyn Fn(&str) -> Option<(f32, f32)>,
    py: &dyn Fn(&str) -> Option<(f32, f32)>,
) -> Option<BorderRadii> {
    let parts: Vec<&str> = val.trim().split('/').collect();
    if val.trim().is_empty() || parts.len() > 2 {
        return None;
    }
    let four = |p: &str, f: &dyn Fn(&str) -> Option<(f32, f32)>| -> Option<[(f32, f32); 4]> {
        let mut out = [(0.0, 0.0); 4];
        for (d, t) in out.iter_mut().zip(expand_four_tokens(p)?) {
            *d = f(t).filter(|n| n.0.is_finite() && n.0 >= 0.0 && n.1.is_finite() && n.1 >= 0.0)?;
        }
        Some(out)
    };
    let h = four(parts[0], px)?;
    let v = four(parts.get(1).copied().unwrap_or(parts[0]), py)?;
    let c = |i: usize| CornerRadius::with_percent(h[i].0, v[i].0, h[i].1, v[i].1);
    Some(BorderRadii {
        top_left: c(0),
        top_right: c(1),
        bottom_right: c(2),
        bottom_left: c(3),
    })
}

/// Parse one `box-shadow` layer (`[inset] <ox> <oy> [<blur>] [<spread>] [<color>]`).
#[must_use]
pub fn parse_box_shadow(
    val: &str,
    cur: Option<Color>,
    lf: &dyn Fn(&str) -> Option<f32>,
    cf: &dyn Fn(&str) -> Option<Color>,
) -> Option<BoxShadow> {
    let (mut inset, mut s_in, mut s_col, mut closed) = (false, false, false, false);
    let (mut color, mut lens) = (None, Vec::with_capacity(4));
    for t in split_top_level_whitespace(val.trim()) {
        if t.eq_ignore_ascii_case("inset") {
            if s_in {
                return None;
            }
            (s_in, inset, closed) = (true, true, closed || !lens.is_empty());
        } else if let Some(c) = cf(t) {
            if s_col {
                return None;
            }
            (s_col, color, closed) = (true, Some(c), closed || !lens.is_empty());
        } else {
            let px = lf(t).filter(|n| n.is_finite())?;
            if closed || lens.len() >= 4 {
                return None;
            }
            lens.push(px);
        }
    }
    let blur = lens.get(2).copied().unwrap_or(0.0);
    if lens.len() < 2 || blur < 0.0 {
        return None;
    }
    Some(BoxShadow {
        inset,
        offset_x: lens[0],
        offset_y: lens[1],
        blur,
        spread: lens.get(3).copied().unwrap_or(0.0),
        color: color.or(cur).unwrap_or(BLACK),
    })
}

/// Parse a comma-separated `box-shadow` list (`none` returns `Some(Vec::new())`).
#[must_use]
pub fn parse_box_shadows(
    val: &str,
    cur: Option<Color>,
    lf: &dyn Fn(&str) -> Option<f32>,
    cf: &dyn Fn(&str) -> Option<Color>,
) -> Option<Vec<BoxShadow>> {
    let t = val.trim();
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    split_top_level_commas(t)
        .into_iter()
        .map(|s| parse_box_shadow(s, cur, lf, cf))
        .collect()
}

fn expand_four_tokens(v: &str) -> Option<[&str; 4]> {
    Some(match split_top_level_whitespace(v.trim()).as_slice() {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d] => [*a, *b, *c, *d],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;
    use crate::css::border_format::{
        apply_border_property, apply_outline_property, format_border_radii, format_box_shadows,
        format_outline, format_outline_offset,
    };
    use crate::css::color::parse_color_with_current;
    use crate::css::units::{LengthContext, parse_px_length};

    fn hash_of<T>(item: &T, f: impl FnOnce(&T, &mut DefaultHasher)) -> u64 {
        let mut h = DefaultHasher::new();
        f(item, &mut h);
        h.finish()
    }
    fn px_len(s: &str) -> Option<f32> {
        parse_px_length(s, &LengthContext::default())
    }
    fn css_color(s: &str) -> Option<Color> {
        parse_color_with_current(s, None)
    }

    #[test]
    fn parses_all_ten_border_styles_and_rejects_unknown() {
        for kw in BORDER_NAMES {
            assert_eq!(BorderSideStyle::parse(kw).expect("valid").as_str(), kw);
        }
        assert_eq!(BorderSideStyle::parse("auto"), None);
        assert_eq!(BorderSideStyle::parse("wavy"), None);
        assert_eq!(OutlineStyle::parse("auto"), Some(OutlineStyle::Auto));
        assert_eq!(OutlineStyle::parse("hidden"), None);
    }

    #[test]
    fn parses_and_serializes_elliptical_border_radii() {
        let radii =
            parse_border_radii("10px 20px / 5px 15px", &px_len, &px_len).expect("elliptical");
        assert_eq!(radii.top_left, CornerRadius::elliptical(10.0, 5.0));
        assert_eq!(radii.top_right, CornerRadius::elliptical(20.0, 15.0));
        assert_eq!(radii.bottom_right, CornerRadius::elliptical(10.0, 5.0));
        assert_eq!(radii.bottom_left, CornerRadius::elliptical(20.0, 15.0));
        assert_eq!(format_border_radii(radii), "10px 20px / 5px 15px");
        let four =
            parse_border_radii("1px 2px 3px 4px / 5px 6px 7px 8px", &px_len, &px_len).expect("4x4");
        assert_eq!(
            format_border_radii(four),
            "1px 2px 3px 4px / 5px 6px 7px 8px"
        );
        assert_eq!(
            format_border_radii(parse_border_radii("8px", &px_len, &px_len).expect("8px")),
            "8px"
        );
        assert_eq!(
            parse_border_radii("10px / 5px / 2px", &px_len, &px_len),
            None
        );
        assert_eq!(parse_border_radii("-4px", &px_len, &px_len), None);
        assert_eq!(
            parse_border_radii("1px 2px 3px 4px 5px", &px_len, &px_len),
            None
        );
    }

    #[test]
    fn scale_to_fit_reduces_overlapping_elliptical_radii() {
        let fitted = BorderRadii::elliptical(80.0, 60.0).scale_to_fit(100.0, 80.0);
        assert!((fitted.top_left.rx - 50.0).abs() < 0.01);
        assert!((fitted.top_left.ry - 37.5).abs() < 0.01);
    }

    #[test]
    fn applies_per_side_border_shorthands_and_longhands() {
        let ctx = LengthContext::default();
        let mut sides = BorderSides::default();
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        assert!(apply_border_property(
            &mut sides,
            "border-top",
            "2px dashed #ff0000",
            Some(red),
            &ctx
        ));
        assert!(apply_border_property(
            &mut sides,
            "border-right-width",
            "thick",
            Some(red),
            &ctx
        ));
        assert!(apply_border_property(
            &mut sides,
            "border-right-style",
            "double",
            Some(red),
            &ctx
        ));
        assert!(apply_border_property(
            &mut sides,
            "border-bottom",
            "thin dotted blue",
            Some(red),
            &ctx
        ));
        assert!(apply_border_property(
            &mut sides,
            "border-left",
            "4px groove currentcolor",
            Some(red),
            &ctx
        ));
        assert_eq!(
            (sides.top.width, sides.top.style),
            (2.0, BorderSideStyle::Dashed)
        );
        assert_eq!(
            (sides.right.used_width(), sides.right.style),
            (5.0, BorderSideStyle::Double)
        );
        assert_eq!(
            (sides.bottom.used_width(), sides.bottom.style),
            (1.0, BorderSideStyle::Dotted)
        );
        assert_eq!(sides.left.color, Some(red));
        assert!(!sides.is_uniform());
    }

    #[test]
    fn parses_outline_and_offset() {
        let ctx = LengthContext::default();
        let mut outline = Outline::default();
        let black = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        assert!(apply_outline_property(
            &mut outline,
            "outline",
            "3px dashed #0080ff",
            Some(black),
            &ctx
        ));
        assert!(apply_outline_property(
            &mut outline,
            "outline-offset",
            "-2px",
            Some(black),
            &ctx
        ));
        assert_eq!(
            format_outline(outline, black),
            "rgb(0, 128, 255) dashed 3px"
        );
        assert_eq!(format_outline_offset(outline.offset), "-2px");
        assert!(!apply_outline_property(
            &mut outline,
            "outline-style",
            "hidden",
            Some(black),
            &ctx
        ));
    }

    #[test]
    fn parses_and_serializes_multiple_and_inset_box_shadows() {
        let raw = "0 2px 4px rgba(0, 0, 0, 0.5), inset 1px 2px 3px 4px #ff0000";
        let shadows = parse_box_shadows(raw, None, &px_len, &css_color).expect("shadows");
        assert_eq!(shadows.len(), 2);
        assert!(!shadows[0].inset && shadows[1].inset);
        assert_eq!(
            format_box_shadows(&shadows),
            "rgba(0, 0, 0, 0.5) 0px 2px 4px 0px, rgb(255, 0, 0) 1px 2px 3px 4px inset"
        );
        assert_eq!(
            parse_box_shadows("none", None, &px_len, &css_color),
            Some(Vec::new())
        );
        assert_eq!(format_box_shadows(&[]), "none");
        assert_eq!(
            parse_box_shadows("0 2px -1px black", None, &px_len, &css_color),
            None
        );
        assert_eq!(
            parse_box_shadows("inset inset 1px 2px black", None, &px_len, &css_color),
            None
        );
        let mut altered = shadows.clone();
        altered[1].inset = false;
        assert_ne!(
            hash_of(&shadows, |s, h| hash_box_shadows(s, h)),
            hash_of(&altered, |s, h| hash_box_shadows(s, h))
        );
        assert!(!box_shadows_eq_bits(&shadows, &altered));
    }

    #[test]
    fn hashes_and_compares_border_sides_and_radii() {
        let s1 = BorderSides::uniform(BorderSide::solid(
            2.0,
            Color {
                r: 10,
                g: 20,
                b: 30,
                a: 255,
            },
        ));
        let mut s2 = s1;
        s2.left.width = 4.0;
        assert_ne!(
            hash_of(&s1, |s, h| s.hash_into(h)),
            hash_of(&s2, |s, h| s.hash_into(h))
        );
        assert!(!s1.eq_bits(&s2));
        let r1 = BorderRadii::elliptical(10.0, 5.0);
        let mut r2 = r1;
        r2.bottom_right.ry = 6.0;
        assert_ne!(
            hash_of(&r1, |r, h| r.hash_into(h)),
            hash_of(&r2, |r, h| r.hash_into(h))
        );
        assert!(!r1.eq_bits(&r2));
    }
}
