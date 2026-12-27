//! Typed CSS transform, origin, 3D context, blend-mode, isolation, and scroll-behavior properties.

#![allow(dead_code)]

use std::hash::{Hash, Hasher};

use super::background_props_parse::{find_closing_paren, parse_angle_deg};
use super::flex_grid::split_top_level_whitespace;
use super::types::Length;
use super::units::{LengthContext, parse_length_percentage, parse_number};
use super::values::split_top_level_commas;

macro_rules! kw_enum {
    ($(#[$doc:meta])* $vis:vis enum $name:ident { $($(#[$vdoc:meta])* $var:ident => $kw:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
        $vis enum $name { #[default] $($(#[$vdoc])* $var,)+ }
        impl $name {
            /// Parse a canonical CSS keyword (ASCII case-insensitive).
            #[must_use]
            pub fn parse(value: &str) -> Option<Self> {
                match value.trim().to_ascii_lowercase().as_str() {
                    $($kw => Some(Self::$var),)+
                    _ => None,
                }
            }
            /// Return the canonical CSS keyword.
            #[must_use]
            pub const fn as_str(self) -> &'static str { match self { $(Self::$var => $kw,)+ } }
            /// Hash discriminant into `h`.
            pub fn hash_into<H: Hasher>(&self, h: &mut H) { (*self as u8).hash(h); }
        }
    };
}

/// Single CSS transform function parsed from the `transform` property.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransformOp {
    /// 2D affine matrix `matrix(a, b, c, d, tx, ty)`.
    Matrix([f64; 6]),
    /// 4x4 column-major matrix `matrix3d(m0..m15)`.
    Matrix3d([f64; 16]),
    /// `translate(x, y)` (single-arg sets `y` to `0px`).
    Translate(Length, Length),
    /// `translateX(x)`.
    TranslateX(Length),
    /// `translateY(y)`.
    TranslateY(Length),
    /// `translateZ(z)` in CSS pixels.
    TranslateZ(f32),
    /// `translate3d(x, y, z)` with `z` in CSS pixels.
    Translate3d(Length, Length, f32),
    /// `scale(sx, sy)` (single-arg sets `sy = sx`).
    Scale(f64, f64),
    /// `scaleX(sx)`.
    ScaleX(f64),
    /// `scaleY(sy)`.
    ScaleY(f64),
    /// `scaleZ(sz)`.
    ScaleZ(f64),
    /// `scale3d(sx, sy, sz)`.
    Scale3d(f64, f64, f64),
    /// 2D rotation `rotate(angle)` in degrees.
    Rotate(f64),
    /// 3D rotation `rotateX(angle)` in degrees.
    RotateX(f64),
    /// 3D rotation `rotateY(angle)` in degrees.
    RotateY(f64),
    /// 3D rotation `rotateZ(angle)` in degrees.
    RotateZ(f64),
    /// 3D rotation `rotate3d(x, y, z, angle_deg)`.
    Rotate3d(f64, f64, f64, f64),
    /// 2D skew `skew(ax, ay)` in degrees (single-arg sets `ay = 0`).
    Skew(f64, f64),
    /// 2D skew `skewX(ax)` in degrees.
    SkewX(f64),
    /// 2D skew `skewY(ay)` in degrees.
    SkewY(f64),
    /// `perspective(d)` distance in CSS pixels (`>= 0`).
    Perspective(f64),
}

impl TransformOp {
    /// Return `true` when this operation uses a 3D component or perspective.
    #[must_use]
    pub fn is_3d(&self) -> bool {
        use TransformOp as O;
        matches!(
            self,
            O::Matrix3d(_)
                | O::TranslateZ(_)
                | O::Translate3d(..)
                | O::ScaleZ(_)
                | O::Scale3d(..)
                | O::RotateX(_)
                | O::RotateY(_)
                | O::Rotate3d(..)
                | O::Perspective(_)
        )
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        let (tag, n, buf) = self.key_bits();
        tag.hash(h);
        if let Some(s) = buf.get(..usize::from(n)) {
            s.hash(h);
        }
    }
    /// Compare two operations using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.key_bits() == other.key_bits()
    }
    fn key_bits(&self) -> (u8, u8, [u64; 16]) {
        use TransformOp as O;
        let b = f64::to_bits;
        match *self {
            O::Matrix(m) => pack_key(0, &m.map(b)),
            O::Matrix3d(m) => pack_key(1, &m.map(b)),
            O::Translate(x, y) => pack_key(2, &pack_len2(x, y)),
            O::TranslateX(x) => pack_key(3, &pack_len(x)),
            O::TranslateY(y) => pack_key(4, &pack_len(y)),
            O::TranslateZ(z) => pack_key(5, &[u64::from(z.to_bits())]),
            O::Translate3d(x, y, z) => {
                let [a0, a1, b0, b1] = pack_len2(x, y);
                pack_key(6, &[a0, a1, b0, b1, u64::from(z.to_bits())])
            }
            O::Scale(x, y) => pack_key(7, &[b(x), b(y)]),
            O::ScaleX(x) => pack_key(8, &[b(x)]),
            O::ScaleY(y) => pack_key(9, &[b(y)]),
            O::ScaleZ(z) => pack_key(10, &[b(z)]),
            O::Scale3d(x, y, z) => pack_key(11, &[b(x), b(y), b(z)]),
            O::Rotate(a) => pack_key(12, &[b(a)]),
            O::RotateX(a) => pack_key(13, &[b(a)]),
            O::RotateY(a) => pack_key(14, &[b(a)]),
            O::RotateZ(a) => pack_key(15, &[b(a)]),
            O::Rotate3d(x, y, z, a) => pack_key(16, &[b(x), b(y), b(z), b(a)]),
            O::Skew(x, y) => pack_key(17, &[b(x), b(y)]),
            O::SkewX(x) => pack_key(18, &[b(x)]),
            O::SkewY(y) => pack_key(19, &[b(y)]),
            O::Perspective(d) => pack_key(20, &[b(d)]),
        }
    }
}

/// Hash a slice of [`TransformOp`] values bit-exactly into `h`.
pub fn hash_transform_ops<H: Hasher>(ops: &[TransformOp], h: &mut H) {
    ops.len().hash(h);
    for op in ops {
        op.hash_into(h);
    }
}

/// Compare two [`TransformOp`] slices using float bit equality.
#[must_use]
pub fn transform_ops_eq_bits(a: &[TransformOp], b: &[TransformOp]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.eq_bits(y))
}

/// Computed CSS `transform-origin` coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformOrigin {
    /// Horizontal origin offset (default `50%`).
    pub x: Length,
    /// Vertical origin offset (default `50%`).
    pub y: Length,
    /// Depth origin offset in CSS pixels (default `0`).
    pub z: f32,
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self {
            x: Length::Percent(50.0),
            y: Length::Percent(50.0),
            z: 0.0,
        }
    }
}

impl TransformOrigin {
    /// Resolve `(ox, oy, oz)` in CSS pixels relative to a `(box_w, box_h)` border box.
    #[must_use]
    pub fn resolve(self, box_w: f64, box_h: f64) -> (f64, f64, f64) {
        (
            resolve_axis(self.x, box_w),
            resolve_axis(self.y, box_h),
            finite(f64::from(self.z)),
        )
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (pack_len(self.x), pack_len(self.y), self.z.to_bits()).hash(h);
    }
    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        (pack_len(self.x), pack_len(self.y), self.z.to_bits())
            == (pack_len(o.x), pack_len(o.y), o.z.to_bits())
    }
}

kw_enum!(/// CSS `transform-style` keyword.
pub enum TransformStyle {
    /// Children lie flattened in the element's plane.
    Flat => "flat",
    /// Children preserve their 3D position.
    Preserve3d => "preserve-3d",
});
kw_enum!(/// CSS `backface-visibility` keyword.
pub enum BackfaceVisibility {
    /// Back face of a 3D-rotated element is visible.
    Visible => "visible",
    /// Back face of a 3D-rotated element is hidden.
    Hidden => "hidden",
});
kw_enum!(/// CSS `mix-blend-mode` keyword (Compositing and Blending Level 1).
pub enum MixBlendMode {
    /// Default source-over blending.
    Normal => "normal",
    /// Multiplies backdrop and source colors.
    Multiply => "multiply",
    /// Multiplies complements and complements the result.
    Screen => "screen",
    /// Multiplies or screens based on backdrop luminance.
    Overlay => "overlay",
    /// Selects the darker color per channel.
    Darken => "darken",
    /// Selects the lighter color per channel.
    Lighten => "lighten",
    /// Brightens backdrop to reflect source.
    ColorDodge => "color-dodge",
    /// Darkens backdrop to reflect source.
    ColorBurn => "color-burn",
    /// Multiplies or screens based on source luminance.
    HardLight => "hard-light",
    /// Softened spotlight blend based on source.
    SoftLight => "soft-light",
    /// Absolute difference per channel.
    Difference => "difference",
    /// Lower-contrast difference blend.
    Exclusion => "exclusion",
    /// Source hue with backdrop saturation and luminosity.
    Hue => "hue",
    /// Source saturation with backdrop hue and luminosity.
    Saturation => "saturation",
    /// Source hue and saturation with backdrop luminosity.
    Color => "color",
    /// Source luminosity with backdrop hue and saturation.
    Luminosity => "luminosity",
});

impl MixBlendMode {
    /// Return `true` when this blend mode is `normal`.
    #[must_use]
    pub const fn is_normal(self) -> bool {
        matches!(self, Self::Normal)
    }
    /// Return `true` when this blend mode creates a stacking context.
    #[must_use]
    pub const fn creates_stacking_context(self) -> bool {
        !self.is_normal()
    }
}

kw_enum!(/// CSS `isolation` keyword.
pub enum Isolation {
    /// Blend with ancestor backdrop unless another property isolates.
    Auto => "auto",
    /// Create an isolated stacking context and compositing group.
    Isolate => "isolate",
});
kw_enum!(/// CSS `scroll-behavior` keyword.
pub enum ScrollBehavior {
    /// Jump immediately to scroll target.
    Auto => "auto",
    /// Animate smoothly to scroll target.
    Smooth => "smooth",
});
kw_enum!(/// Single-axis CSS `overscroll-behavior` keyword.
pub enum OverscrollBehavior {
    /// Default browser scroll chaining and boundary affordance.
    Auto => "auto",
    /// Prevent scroll chaining to ancestors; keep local affordance.
    Contain => "contain",
    /// Prevent scroll chaining and local boundary affordance.
    None => "none",
});

/// Two-axis CSS `overscroll-behavior` pair (`x`, `y`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct OverscrollBehaviorPair {
    /// Horizontal overscroll behavior.
    pub x: OverscrollBehavior,
    /// Vertical overscroll behavior.
    pub y: OverscrollBehavior,
}

impl OverscrollBehaviorPair {
    /// Parse a 1- or 2-value `overscroll-behavior` shorthand.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match split_top_level_whitespace(value.trim()).as_slice() {
            [b] => {
                let v = OverscrollBehavior::parse(b)?;
                Some(Self { x: v, y: v })
            }
            [x, y] => Some(Self {
                x: OverscrollBehavior::parse(x)?,
                y: OverscrollBehavior::parse(y)?,
            }),
            _ => None,
        }
    }
    /// Serialize to CSS text.
    #[must_use]
    pub fn to_css_string(self) -> String {
        if self.x == self.y {
            self.x.as_str().to_owned()
        } else {
            format!("{} {}", self.x.as_str(), self.y.as_str())
        }
    }
    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.x.hash_into(h);
        self.y.hash_into(h);
    }
}

/// Parse a CSS `transform` value into ordered [`TransformOp`]s (`Some(vec![])` for `none`).
pub(super) fn parse_transform_list(value: &str, ctx: &LengthContext) -> Option<Vec<TransformOp>> {
    let mut rest = value.trim();
    if rest.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    if rest.is_empty() {
        return None;
    }
    let mut ops = Vec::new();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let close = open + find_closing_paren(rest.get(open..)?)?;
        let name = rest.get(..open)?.trim().to_ascii_lowercase();
        ops.push(parse_op(
            &name,
            &split_top_level_commas(rest.get(open + 1..close)?),
            ctx,
        )?);
        rest = rest.get(close + 1..)?.trim_start();
    }
    Some(ops)
}

/// Parse a CSS `transform` value using explicit font and viewport metrics.
#[must_use]
pub fn parse_transform_list_str(
    value: &str,
    font_size: f32,
    root_font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<Vec<TransformOp>> {
    parse_transform_list(
        value,
        &lctx(font_size, root_font_size, viewport_w, viewport_h),
    )
}

/// Parse a CSS `transform-origin` value (`1`, `2`, or `3` tokens).
pub(super) fn parse_transform_origin(value: &str, ctx: &LengthContext) -> Option<TransformOrigin> {
    let c = Length::Percent(50.0);
    let (x, y, z) = match split_top_level_whitespace(value.trim()).as_slice() {
        [one] => match one.to_ascii_lowercase().as_str() {
            "left" => (Length::Percent(0.0), c, 0.0),
            "right" => (Length::Percent(100.0), c, 0.0),
            "center" => (c, c, 0.0),
            "top" => (c, Length::Percent(0.0), 0.0),
            "bottom" => (c, Length::Percent(100.0), 0.0),
            _ => (tlen(one, ctx)?, c, 0.0),
        },
        [a, b] => {
            let (x, y) = parse_origin_two(a, b, ctx)?;
            (x, y, 0.0)
        }
        [a, b, d] => {
            let (x, y) = parse_origin_two(a, b, ctx)?;
            (x, y, strict_px(d, ctx)?)
        }
        _ => return None,
    };
    Some(TransformOrigin { x, y, z })
}

/// Parse a CSS `transform-origin` value using explicit font and viewport metrics.
#[must_use]
pub fn parse_transform_origin_str(
    value: &str,
    font_size: f32,
    root_font_size: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<TransformOrigin> {
    parse_transform_origin(
        value,
        &lctx(font_size, root_font_size, viewport_w, viewport_h),
    )
}

fn lctx(
    font_size: f32,
    root_font_size: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> LengthContext {
    LengthContext {
        font_size,
        root_font_size,
        viewport_width,
        viewport_height,
    }
}

fn parse_op(name: &str, args: &[&str], ctx: &LengthContext) -> Option<TransformOp> {
    use TransformOp as O;
    let f = num_f64;
    match (name, args) {
        ("matrix", [a, b, c, d, e, g]) => {
            Some(O::Matrix([f(a)?, f(b)?, f(c)?, f(d)?, f(e)?, f(g)?]))
        }
        ("matrix3d", l) if l.len() == 16 => Some(O::Matrix3d(
            l.iter()
                .map(|s| f(s))
                .collect::<Option<Vec<_>>>()?
                .try_into()
                .ok()?,
        )),
        ("translate", [x]) => Some(O::Translate(tlen(x, ctx)?, Length::Px(0.0))),
        ("translate", [x, y]) => Some(O::Translate(tlen(x, ctx)?, tlen(y, ctx)?)),
        ("translatex", [x]) => Some(O::TranslateX(tlen(x, ctx)?)),
        ("translatey", [y]) => Some(O::TranslateY(tlen(y, ctx)?)),
        ("translatez", [z]) => Some(O::TranslateZ(strict_px(z, ctx)?)),
        ("translate3d", [x, y, z]) => Some(O::Translate3d(
            tlen(x, ctx)?,
            tlen(y, ctx)?,
            strict_px(z, ctx)?,
        )),
        _ => parse_op_ext(name, args, ctx),
    }
}

fn parse_op_ext(name: &str, args: &[&str], ctx: &LengthContext) -> Option<TransformOp> {
    use TransformOp as O;
    let (s, a) = (scale_f64, angle_f64);
    match (name, args) {
        ("scale", [v]) => s(v).map(|k| O::Scale(k, k)),
        ("scale", [x, y]) => Some(O::Scale(s(x)?, s(y)?)),
        ("scalex", [x]) => s(x).map(O::ScaleX),
        ("scaley", [y]) => s(y).map(O::ScaleY),
        ("scalez", [z]) => s(z).map(O::ScaleZ),
        ("scale3d", [x, y, z]) => Some(O::Scale3d(s(x)?, s(y)?, s(z)?)),
        ("rotate", [v]) => a(v).map(O::Rotate),
        ("rotatex", [v]) => a(v).map(O::RotateX),
        ("rotatey", [v]) => a(v).map(O::RotateY),
        ("rotatez", [v]) => a(v).map(O::RotateZ),
        ("rotate3d", [x, y, z, v]) => {
            Some(O::Rotate3d(num_f64(x)?, num_f64(y)?, num_f64(z)?, a(v)?))
        }
        ("skew", [x]) => a(x).map(|v| O::Skew(v, 0.0)),
        ("skew", [x, y]) => Some(O::Skew(a(x)?, a(y)?)),
        ("skewx", [x]) => a(x).map(O::SkewX),
        ("skewy", [y]) => a(y).map(O::SkewY),
        ("perspective", [d]) => {
            if d.trim().eq_ignore_ascii_case("none") {
                return Some(O::Perspective(f64::INFINITY));
            }
            let px = f64::from(strict_px(d, ctx)?);
            (px >= 0.0).then_some(O::Perspective(px))
        }
        _ => None,
    }
}

fn parse_origin_two(first: &str, second: &str, ctx: &LengthContext) -> Option<(Length, Length)> {
    let (a, b) = (first.to_ascii_lowercase(), second.to_ascii_lowercase());
    let (x1, y1, c1) = (
        kw(&a, "left", "right"),
        kw(&a, "top", "bottom"),
        a == "center",
    );
    let (x2, y2, c2) = (
        kw(&b, "left", "right"),
        kw(&b, "top", "bottom"),
        b == "center",
    );
    let c = Length::Percent(50.0);
    if y1.is_some() && (x2.is_some() || c2) {
        return Some((x2.unwrap_or(c), y1.unwrap_or(c)));
    }
    if c1 && x2.is_some() {
        return Some((x2.unwrap_or(c), c));
    }
    Some((
        x1.or(c1.then_some(c)).or_else(|| tlen(&a, ctx))?,
        y2.or(c2.then_some(c)).or_else(|| tlen(&b, ctx))?,
    ))
}

fn kw(s: &str, lo: &str, hi: &str) -> Option<Length> {
    if s == lo {
        Some(Length::Percent(0.0))
    } else if s == hi {
        Some(Length::Percent(100.0))
    } else {
        None
    }
}

fn tlen(tok: &str, ctx: &LengthContext) -> Option<Length> {
    match parse_length_percentage(tok, ctx)? {
        Length::Auto => None,
        l @ (Length::Px(_) | Length::Percent(_) | Length::Calc { .. }) => Some(l),
        o => o
            .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
            .map(Length::Px),
    }
}

fn strict_px(tok: &str, ctx: &LengthContext) -> Option<f32> {
    match parse_length_percentage(tok, ctx)? {
        Length::Px(px) if px.is_finite() => Some(px),
        o => o
            .resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
            .filter(|v| v.is_finite()),
    }
}

fn num_f64(tok: &str) -> Option<f64> {
    parse_number(tok.trim())
        .map(f64::from)
        .filter(|v| v.is_finite())
}
fn angle_f64(tok: &str) -> Option<f64> {
    let t = tok.trim();
    if t == "0" || t == "+0" || t == "-0" {
        return Some(0.0);
    }
    parse_angle_deg(t).map(f64::from)
}
fn scale_f64(tok: &str) -> Option<f64> {
    let t = tok.trim();
    t.strip_suffix('%')
        .map_or_else(|| num_f64(t), |p| num_f64(p).map(|n| n / 100.0))
        .filter(|v| v.is_finite())
}

const IDENTITY_MAT4: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];
const fn proj2d(m: [f64; 16]) -> [f64; 6] {
    [m[0], m[1], m[4], m[5], m[12], m[13]]
}

/// Compose `ops` around `origin` into `[a, b, c, d, tx, ty]` (`T(origin) * M_ops * T(-origin)`).
#[must_use]
pub fn compose_affine(
    ops: &[TransformOp],
    box_w: f64,
    box_h: f64,
    origin: TransformOrigin,
) -> [f64; 6] {
    if ops.is_empty() {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    } else {
        proj2d(compose_matrix3d_with_origin(ops, box_w, box_h, origin))
    }
}

/// Compose `ops` into `[a, b, c, d, tx, ty]` without `transform-origin` shift.
#[must_use]
pub fn compose_affine_unpivoted(ops: &[TransformOp], box_w: f64, box_h: f64) -> [f64; 6] {
    proj2d(compose_matrix3d(ops, box_w, box_h))
}

/// Compose `ops` around `origin` into a column-major 4x4 matrix.
#[must_use]
pub fn compose_matrix3d_with_origin(
    ops: &[TransformOp],
    box_w: f64,
    box_h: f64,
    origin: TransformOrigin,
) -> [f64; 16] {
    if ops.is_empty() {
        return IDENTITY_MAT4;
    }
    let (ox, oy, oz) = origin.resolve(box_w, box_h);
    let m = ops.iter().fold(tr_mat4(ox, oy, oz), |acc, op| {
        mul_mat4(acc, op_to_mat4(*op, box_w, box_h))
    });
    mul_mat4(m, tr_mat4(-ox, -oy, -oz))
}

/// Compose `ops` into a column-major 4x4 matrix without `transform-origin` shift.
#[must_use]
pub fn compose_matrix3d(ops: &[TransformOp], box_w: f64, box_h: f64) -> [f64; 16] {
    ops.iter().fold(IDENTITY_MAT4, |m, op| {
        mul_mat4(m, op_to_mat4(*op, box_w, box_h))
    })
}

/// Return `true` when a column-major 4x4 matrix represents a pure 2D affine transform.
#[must_use]
pub fn is_2d_matrix3d(m: &[f64; 16]) -> bool {
    const E: f64 = 1e-6;
    [m[2], m[3], m[6], m[7], m[8], m[9], m[11], m[14]]
        .iter()
        .all(|v| v.abs() <= E)
        && (m[10] - 1.0).abs() <= E
        && (m[15] - 1.0).abs() <= E
}

/// Serialize resolved `transform` for CSSOM `getComputedStyle`.
#[must_use]
pub fn format_transform_matrix(ops: &[TransformOp], box_w: f64, box_h: f64) -> String {
    if ops.is_empty() {
        return "none".to_owned();
    }
    let m = compose_matrix3d(ops, box_w, box_h);
    if is_2d_matrix3d(&m) {
        format_matrix(proj2d(m))
    } else {
        format_matrix3d(m)
    }
}

/// Format a 2D affine matrix `[a, b, c, d, tx, ty]` as `matrix(...)`.
#[must_use]
pub fn format_matrix(m: [f64; 6]) -> String {
    fmt_mat("matrix", &m)
}
/// Format a column-major 4x4 matrix as `matrix3d(...)`.
#[must_use]
pub fn format_matrix3d(m: [f64; 16]) -> String {
    fmt_mat("matrix3d", &m)
}
fn fmt_mat(name: &str, vals: &[f64]) -> String {
    format!(
        "{name}({})",
        vals.iter()
            .copied()
            .map(fmt_num)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Serialize resolved `transform-origin` for CSSOM `getComputedStyle`.
#[must_use]
pub fn format_transform_origin(origin: TransformOrigin, box_w: f64, box_h: f64) -> String {
    let (ox, oy, oz) = origin.resolve(box_w, box_h);
    if oz.abs() <= 1e-6 {
        format!("{}px {}px", fmt_num(ox), fmt_num(oy))
    } else {
        format!("{}px {}px {}px", fmt_num(ox), fmt_num(oy), fmt_num(oz))
    }
}

fn op_to_mat4(op: TransformOp, bw: f64, bh: f64) -> [f64; 16] {
    use TransformOp as O;
    match op {
        O::Matrix([a, b, c, d, e, f]) => [a, b, 0., 0., c, d, 0., 0., 0., 0., 1., 0., e, f, 0., 1.],
        O::Matrix3d(m) => m,
        O::Translate(x, y) => tr_mat4(resolve_axis(x, bw), resolve_axis(y, bh), 0.0),
        O::TranslateX(x) => tr_mat4(resolve_axis(x, bw), 0.0, 0.0),
        O::TranslateY(y) => tr_mat4(0.0, resolve_axis(y, bh), 0.0),
        O::TranslateZ(z) => tr_mat4(0.0, 0.0, f64::from(z)),
        O::Translate3d(x, y, z) => tr_mat4(resolve_axis(x, bw), resolve_axis(y, bh), f64::from(z)),
        O::Scale(x, y) => sc_mat4(x, y, 1.0),
        O::ScaleX(x) => sc_mat4(x, 1.0, 1.0),
        O::ScaleY(y) => sc_mat4(1.0, y, 1.0),
        O::ScaleZ(z) => sc_mat4(1.0, 1.0, z),
        O::Scale3d(x, y, z) => sc_mat4(x, y, z),
        O::Rotate(a) | O::RotateZ(a) => rot_mat4(0.0, 0.0, 1.0, a),
        O::RotateX(a) => rot_mat4(1.0, 0.0, 0.0, a),
        O::RotateY(a) => rot_mat4(0.0, 1.0, 0.0, a),
        O::Rotate3d(x, y, z, a) => rot_mat4(x, y, z, a),
        O::Skew(x, y) => sk_mat4(x, y),
        O::SkewX(x) => sk_mat4(x, 0.0),
        O::SkewY(y) => sk_mat4(0.0, y),
        O::Perspective(d) => {
            let mut m = IDENTITY_MAT4;
            if d.is_finite() && d > 0.0 {
                m[11] = -1.0 / d;
            }
            m
        }
    }
}

fn tr_mat4(tx: f64, ty: f64, tz: f64) -> [f64; 16] {
    let mut m = IDENTITY_MAT4;
    (m[12], m[13], m[14]) = (tx, ty, tz);
    m
}
fn sc_mat4(sx: f64, sy: f64, sz: f64) -> [f64; 16] {
    let mut m = IDENTITY_MAT4;
    (m[0], m[5], m[10]) = (sx, sy, sz);
    m
}
fn sk_mat4(ax: f64, ay: f64) -> [f64; 16] {
    let mut m = IDENTITY_MAT4;
    (m[1], m[4]) = (ay.to_radians().tan(), ax.to_radians().tan());
    m
}

fn rot_mat4(x: f64, y: f64, z: f64, deg: f64) -> [f64; 16] {
    let len = (x * x + y * y + z * z).sqrt();
    if !len.is_finite() || len <= 1e-12 || !deg.is_finite() {
        return IDENTITY_MAT4;
    }
    let (nx, ny, nz) = (x / len, y / len, z / len);
    let (s, c) = (deg.to_radians() * 0.5).sin_cos();
    let (sc, sq) = (s * c, s * s);
    let (xy, xz, yz) = (2. * nx * ny * sq, 2. * nx * nz * sq, 2. * ny * nz * sq);
    let (xs, ys, zs) = (2. * nx * sc, 2. * ny * sc, 2. * nz * sc);
    let mut m = IDENTITY_MAT4;
    (m[0], m[1], m[2]) = (1. - 2. * (ny * ny + nz * nz) * sq, xy + zs, xz - ys);
    (m[4], m[5], m[6]) = (xy - zs, 1. - 2. * (nx * nx + nz * nz) * sq, yz + xs);
    (m[8], m[9], m[10]) = (xz + ys, yz - xs, 1. - 2. * (nx * nx + ny * ny) * sq);
    m
}

fn mul_mat4(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

fn resolve_axis(len: Length, basis: f64) -> f64 {
    let b = finite(basis);
    finite(match len {
        Length::Px(px) => f64::from(px),
        Length::Percent(pct) => f64::from(pct) * b / 100.0,
        Length::Calc { px, pct } => f64::from(px) + f64::from(pct) * b / 100.0,
        _ => 0.0,
    })
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}
fn fmt_num(n: f64) -> String {
    if !n.is_finite() || n.abs() < 5e-7 {
        return "0".to_owned();
    }
    let s = format!("{n:.6}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t == "-0" || t.is_empty() {
        "0".to_owned()
    } else {
        t.to_owned()
    }
}

fn pack_key(tag: u8, vals: &[u64]) -> (u8, u8, [u64; 16]) {
    let mut buf = [0u64; 16];
    let n = vals.len().min(16);
    if let (Some(dst), Some(src)) = (buf.get_mut(..n), vals.get(..n)) {
        dst.copy_from_slice(src);
    }
    (tag, n as u8, buf)
}
const fn pack_len2(x: Length, y: Length) -> [u64; 4] {
    let (a, b) = (pack_len(x), pack_len(y));
    [a[0], a[1], b[0], b[1]]
}
const fn pack_len(len: Length) -> [u64; 2] {
    match len {
        Length::Auto => [0, 0],
        Length::Px(v) => [1, v.to_bits() as u64],
        Length::Percent(v) => [2, v.to_bits() as u64],
        Length::Vw(v) => [3, v.to_bits() as u64],
        Length::Vh(v) => [4, v.to_bits() as u64],
        Length::Vmin(v) => [5, v.to_bits() as u64],
        Length::Vmax(v) => [6, v.to_bits() as u64],
        Length::Calc { px, pct } => [7, (px.to_bits() as u64) | ((pct.to_bits() as u64) << 32)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_mat(a: [f64; 6], b: [f64; 6]) {
        for i in 0..6 {
            assert!((a[i] - b[i]).abs() < 1e-4, "idx {i}: {a:?} != {b:?}");
        }
    }

    #[test]
    fn parses_all_2d_and_3d_transform_functions() {
        let ctx = LengthContext::default();
        let parts = [
            "translate(10px, 20%)",
            "translateX(5px)",
            "translateY(2px)",
            "translateZ(8px)",
            "translate3d(1px, 2px, 3px)",
            "scale(2)",
            "scaleX(0.5)",
            "scaleY(150%)",
            "scaleZ(3)",
            "scale3d(1, 2, 3)",
            "rotate(90deg)",
            "rotateX(0.25turn)",
            "rotateY(100grad)",
            "rotateZ(0)",
            "rotate3d(0, 0, 1, 45deg)",
            "skew(10deg, 5deg)",
            "skewX(15deg)",
            "skewY(5deg)",
            "perspective(500px)",
            "matrix(1, 0, 0, 1, 3, 4)",
        ];
        for p in parts {
            assert!(
                parse_transform_list(p, &ctx).is_some(),
                "failed to parse: {p}"
            );
        }
        let ops = parse_transform_list(&parts.join(" "), &ctx).expect("valid transform list");
        assert_eq!(ops.len(), 20);
        assert!(ops.iter().any(TransformOp::is_3d));
        let m3d = parse_transform_list("matrix3d(1,0,0,0,0,1,0,0,0,0,1,0,10,20,30,1)", &ctx)
            .expect("valid matrix3d");
        assert_eq!(
            format_transform_matrix(&m3d, 100.0, 100.0),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 10, 20, 30, 1)"
        );
        assert_eq!(parse_transform_list("none", &ctx), Some(vec![]));
        assert_eq!(parse_transform_list("", &ctx), None);
        assert_eq!(parse_transform_list("translateZ(50%)", &ctx), None);
        assert_eq!(parse_transform_list("perspective(-10px)", &ctx), None);
    }

    #[test]
    fn composes_affine_and_serializes_matrix() {
        let ctx = LengthContext::default();
        let o0 = TransformOrigin {
            x: Length::Px(0.0),
            y: Length::Px(0.0),
            z: 0.0,
        };
        let rot = parse_transform_list("rotate(90deg)", &ctx).expect("rotate");
        approx_mat(
            compose_affine(&rot, 100.0, 50.0, o0),
            [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
        );
        assert_eq!(
            format_transform_matrix(&rot, 100.0, 50.0),
            "matrix(0, 1, -1, 0, 0, 0)"
        );

        let st = parse_transform_list("scale(2) translateX(5px)", &ctx).expect("scale tx");
        approx_mat(
            compose_affine(&st, 100.0, 50.0, o0),
            [2.0, 0.0, 0.0, 2.0, 10.0, 0.0],
        );
        assert_eq!(
            format_transform_matrix(&st, 100.0, 50.0),
            "matrix(2, 0, 0, 2, 10, 0)"
        );

        let sk = parse_transform_list("skew(45deg, 0deg)", &ctx).expect("skew");
        approx_mat(
            compose_affine(&sk, 100.0, 50.0, o0),
            [1.0, 0.0, 1.0, 1.0, 0.0, 0.0],
        );
        assert_eq!(format_transform_matrix(&[], 100.0, 50.0), "none");
    }

    #[test]
    fn transform_origin_pivots_and_parses_keyword_orders() {
        let ctx = LengthContext::default();
        let scale = parse_transform_list("scale(2)", &ctx).expect("scale");
        let m = compose_affine(&scale, 100.0, 80.0, TransformOrigin::default());
        approx_mat(m, [2.0, 0.0, 0.0, 2.0, -50.0, -40.0]);
        assert!((m[0] * 50.0 + m[2] * 40.0 + m[4] - 50.0).abs() < 1e-4);
        assert!((m[1] * 50.0 + m[3] * 40.0 + m[5] - 40.0).abs() < 1e-4);
        assert_eq!(
            format_transform_origin(
                parse_transform_origin("top left", &ctx).expect("tl"),
                200.0,
                100.0
            ),
            "0px 0px"
        );
        assert_eq!(
            format_transform_origin(
                parse_transform_origin("top center", &ctx).expect("tc"),
                200.0,
                100.0
            ),
            "100px 0px"
        );
        assert_eq!(
            format_transform_origin(
                parse_transform_origin("center left", &ctx).expect("cl"),
                200.0,
                100.0
            ),
            "0px 50px"
        );
        assert_eq!(
            format_transform_origin(
                parse_transform_origin("right 20px 10px", &ctx).expect("3d"),
                200.0,
                100.0
            ),
            "200px 20px 10px"
        );
        assert_eq!(parse_transform_origin("top 10px", &ctx), None);
        assert_eq!(parse_transform_origin("top bottom", &ctx), None);
        assert_eq!(parse_transform_origin("left right", &ctx), None);
    }

    #[test]
    fn parses_blend_isolation_and_scroll_keywords() {
        assert_eq!(
            MixBlendMode::parse("multiply"),
            Some(MixBlendMode::Multiply)
        );
        assert_eq!(
            MixBlendMode::parse("COLOR-DODGE"),
            Some(MixBlendMode::ColorDodge)
        );
        assert_eq!(MixBlendMode::ColorBurn.as_str(), "color-burn");
        assert_eq!(MixBlendMode::parse("bogus"), None);
        assert_eq!(Isolation::parse("isolate"), Some(Isolation::Isolate));
        assert_eq!(
            TransformStyle::parse("preserve-3d"),
            Some(TransformStyle::Preserve3d)
        );
        assert_eq!(
            BackfaceVisibility::parse("hidden"),
            Some(BackfaceVisibility::Hidden)
        );
        assert_eq!(
            ScrollBehavior::parse("smooth"),
            Some(ScrollBehavior::Smooth)
        );
        assert_eq!(
            OverscrollBehaviorPair::parse("contain none")
                .expect("ov")
                .to_css_string(),
            "contain none"
        );
    }
}
