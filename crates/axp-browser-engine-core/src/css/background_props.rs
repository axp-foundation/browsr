//! Typed CSS background, replaced-element fit, clip-path, filter, mask, and border-image values.

use std::hash::{Hash, Hasher};

use super::border_props::BorderRadii;
use super::types::{Color, GradientStop, Length, LinearGradient};
use super::values_ext::ImageSetCandidate;

/// Shape keyword for CSS `radial-gradient(...)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RadialShape {
    /// Circular radial gradient.
    Circle,
    /// Elliptical radial gradient (default).
    #[default]
    Ellipse,
}

/// Extent sizing for CSS `radial-gradient(...)`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum RadialSize {
    /// Radius reaches the closest side of the box.
    ClosestSide,
    /// Radius reaches the farthest side of the box.
    FarthestSide,
    /// Radius reaches the closest corner of the box.
    ClosestCorner,
    /// Radius reaches the farthest corner of the box (default).
    #[default]
    FarthestCorner,
    /// Explicit horizontal and optional vertical radius.
    Explicit(Length, Option<Length>),
}

/// CSS `radial-gradient(...)` descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    /// Gradient shape (`circle` or `ellipse`).
    pub shape: RadialShape,
    /// Gradient extent or explicit radii.
    pub size: RadialSize,
    /// Gradient center position.
    pub center: BackgroundPosition,
    /// Canonical CSS Images 4 color interpolation method, or `None` when omitted/default.
    pub color_interpolation: Option<String>,
    /// Ordered color stops.
    pub stops: Vec<GradientStop>,
}

/// CSS `conic-gradient(...)` descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct ConicGradient {
    /// Starting angle in degrees (`0.0` = top, clockwise).
    pub angle_deg: f32,
    /// Gradient center position.
    pub center: BackgroundPosition,
    /// Canonical CSS Images 4 color interpolation method, or `None` when omitted/default.
    pub color_interpolation: Option<String>,
    /// Ordered color stops (`0.0..=1.0` maps `0deg..=360deg`).
    pub stops: Vec<GradientStop>,
}

/// One layer value for `background-image`, `mask-image`, `list-style-image`, or `border-image-source`.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum BackgroundImage {
    /// `none`.
    #[default]
    None,
    /// `url(...)`.
    Url(String),
    /// `linear-gradient(...)`.
    LinearGradient(LinearGradient),
    /// `radial-gradient(...)`.
    RadialGradient(RadialGradient),
    /// `conic-gradient(...)`.
    ConicGradient(ConicGradient),
    /// `image-set(...)` candidates.
    ImageSet(Vec<ImageSetCandidate>),
    /// `light-dark(<image>, <image>)` color-scheme conditional image.
    LightDark(Box<BackgroundImage>, Box<BackgroundImage>),
}

impl BackgroundImage {
    /// Return the resolved image URL for `Url` or `ImageSet` using `dpr`.
    #[must_use]
    pub fn resolved_url(&self, dpr: f32) -> Option<&str> {
        match self {
            Self::Url(u) => Some(u.as_str()),
            Self::ImageSet(cands) => select_image_set_candidate(cands, dpr),
            Self::LightDark(light, _) => light.resolved_url(dpr),
            _ => None,
        }
    }

    /// Return the resolved image URL using `dpr` and the active `color-scheme`.
    #[must_use]
    pub fn resolved_url_for_scheme(&self, dpr: f32, is_dark: bool) -> Option<&str> {
        match self {
            Self::LightDark(light, dark) => {
                if is_dark {
                    dark.resolved_url_for_scheme(dpr, is_dark)
                } else {
                    light.resolved_url_for_scheme(dpr, is_dark)
                }
            }
            other => other.resolved_url(dpr),
        }
    }

    /// Hash this image value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match self {
            Self::None => 0u8.hash(h),
            Self::Url(u) => {
                1u8.hash(h);
                u.hash(h);
            }
            Self::LinearGradient(g) => {
                2u8.hash(h);
                g.angle_deg.to_bits().hash(h);
                g.direction_keyword.hash(h);
                g.color_interpolation.hash(h);
                hash_stops(&g.stops, h);
            }
            Self::RadialGradient(g) => {
                3u8.hash(h);
                g.shape.hash(h);
                hash_radial_size(g.size, h);
                g.center.hash_into(h);
                g.color_interpolation.hash(h);
                hash_stops(&g.stops, h);
            }
            Self::ConicGradient(g) => {
                4u8.hash(h);
                g.angle_deg.to_bits().hash(h);
                g.center.hash_into(h);
                g.color_interpolation.hash(h);
                hash_stops(&g.stops, h);
            }
            Self::ImageSet(cands) => {
                5u8.hash(h);
                cands.len().hash(h);
                for c in cands {
                    c.url.hash(h);
                    c.resolution.to_bits().hash(h);
                    c.mime_type.hash(h);
                }
            }
            Self::LightDark(light, dark) => {
                6u8.hash(h);
                light.hash_into(h);
                dark.hash_into(h);
            }
        }
    }
}

/// CSS `background-size` value for one layer.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum BackgroundSize {
    /// Intrinsic image size (`auto auto`).
    #[default]
    Auto,
    /// Scale uniformly to cover the entire positioning area.
    Cover,
    /// Scale uniformly to fit inside the positioning area.
    Contain,
    /// Explicit `(width, height)` (`Length::Auto` preserves aspect ratio).
    Explicit {
        /// Horizontal size.
        width: Length,
        /// Vertical size.
        height: Length,
    },
}

impl BackgroundSize {
    /// Hash this size value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match *self {
            Self::Auto => 0u8.hash(h),
            Self::Cover => 1u8.hash(h),
            Self::Contain => 2u8.hash(h),
            Self::Explicit { width, height } => {
                3u8.hash(h);
                hash_length(width, h);
                hash_length(height, h);
            }
        }
    }
}

/// CSS 2D position pair (`background-position`, gradient center, clip-path center).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackgroundPosition {
    /// Horizontal offset (`Length::Percent(0.0)` = left, `50.0` = center, `100.0` = right).
    pub x: Length,
    /// Vertical offset (`Length::Percent(0.0)` = top, `50.0` = center, `100.0` = bottom).
    pub y: Length,
}

impl Default for BackgroundPosition {
    fn default() -> Self {
        Self {
            x: Length::Percent(0.0),
            y: Length::Percent(0.0),
        }
    }
}

impl BackgroundPosition {
    /// Centered position (`50% 50%`).
    #[must_use]
    pub const fn center() -> Self {
        Self {
            x: Length::Percent(50.0),
            y: Length::Percent(50.0),
        }
    }

    /// Hash this position into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        hash_length(self.x, h);
        hash_length(self.y, h);
    }
}

/// Single-axis CSS `background-repeat` mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BackgroundRepeatMode {
    /// Tile repeatedly, clipping at edges.
    #[default]
    Repeat,
    /// Tile as many whole copies as fit, spacing evenly.
    Space,
    /// Tile and scale so a whole number of copies fill the axis.
    Round,
    /// Paint a single copy without tiling.
    NoRepeat,
}

/// Two-axis CSS `background-repeat` descriptor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct BackgroundRepeat {
    /// Horizontal repeat mode.
    pub x: BackgroundRepeatMode,
    /// Vertical repeat mode.
    pub y: BackgroundRepeatMode,
}

impl BackgroundRepeat {
    /// Hash this repeat value into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// Box keyword for `background-origin` and `background-clip`.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BackgroundBox {
    /// Border box.
    BorderBox,
    /// Padding box (default for `background-origin`).
    #[default]
    PaddingBox,
    /// Content box.
    ContentBox,
}

impl BackgroundBox {
    /// Hash this box keyword into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// Independent canonical computed-value lists for CSS background longhands.
///
/// Per CSS Backgrounds 3, each longhand keeps its own layer count independent
/// of `background-image`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct BackgroundLonghandLists {
    /// Canonical `background-attachment` list (e.g. `"local, fixed, scroll"`).
    pub attachment: Option<String>,
    /// Canonical `background-clip` list (including `border-area`, `text`, `border-area text`).
    pub clip: Option<String>,
    /// Canonical `background-origin` list.
    pub origin: Option<String>,
    /// Canonical `background-position-x` list (resolved with element `LengthContext`).
    pub position_x: Option<String>,
    /// Canonical `background-position-y` list (resolved with element `LengthContext`).
    pub position_y: Option<String>,
    /// Canonical `background-position` list (when set directly).
    pub position: Option<String>,
    /// Canonical `background-repeat` list.
    pub repeat: Option<String>,
    /// Canonical `background-size` list.
    pub size: Option<String>,
}

/// Complete resolved descriptor for one CSS background layer.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundLayer {
    /// Layer image or gradient.
    pub image: BackgroundImage,
    /// Layer sizing rule.
    pub size: BackgroundSize,
    /// Layer anchor position.
    pub position: BackgroundPosition,
    /// Layer repeat rule.
    pub repeat: BackgroundRepeat,
    /// Positioning area (`background-origin`).
    pub origin: BackgroundBox,
    /// Painting clip area (`background-clip`).
    pub clip: BackgroundBox,
}

impl Default for BackgroundLayer {
    fn default() -> Self {
        Self {
            image: BackgroundImage::None,
            size: BackgroundSize::Auto,
            position: BackgroundPosition::default(),
            repeat: BackgroundRepeat::default(),
            origin: BackgroundBox::PaddingBox,
            clip: BackgroundBox::BorderBox,
        }
    }
}

impl BackgroundLayer {
    /// Hash this layer into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.image.hash_into(h);
        self.size.hash_into(h);
        self.position.hash_into(h);
        self.repeat.hash_into(h);
        self.origin.hash_into(h);
        self.clip.hash_into(h);
    }
}

/// CSS `object-fit` keyword for replaced elements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ObjectFit {
    /// Stretch to fill the content box (default).
    #[default]
    Fill,
    /// Scale uniformly to fit inside the content box.
    Contain,
    /// Scale uniformly to cover the content box, clipping overflow.
    Cover,
    /// Keep natural size, clipping overflow.
    None,
    /// Smaller of `None` and `Contain`.
    ScaleDown,
}

impl ObjectFit {
    /// Hash this `object-fit` keyword into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
}

/// CSS `object-position` value (default `50% 50%`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectPosition {
    /// Horizontal position.
    pub x: Length,
    /// Vertical position.
    pub y: Length,
}

impl Default for ObjectPosition {
    fn default() -> Self {
        Self {
            x: Length::Percent(50.0),
            y: Length::Percent(50.0),
        }
    }
}

impl ObjectPosition {
    /// Centered position (`50% 50%`).
    #[must_use]
    pub const fn center() -> Self {
        Self {
            x: Length::Percent(50.0),
            y: Length::Percent(50.0),
        }
    }

    /// Hash this `object-position` into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        hash_length(self.x, h);
        hash_length(self.y, h);
    }
}

/// CSS `clip-path` basic shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ClipPath {
    /// No clipping (`none`).
    #[default]
    None,
    /// `inset(top right bottom left [round radii])`.
    Inset {
        /// Top inset.
        top: Length,
        /// Right inset.
        right: Length,
        /// Bottom inset.
        bottom: Length,
        /// Left inset.
        left: Length,
        /// Optional corner radii in CSS pixels.
        radii: BorderRadii,
    },
    /// `circle([radius] [at pos])`.
    Circle {
        /// Explicit radius (`Length::Auto` = `closest-side`).
        radius: Length,
        /// Circle center.
        center: BackgroundPosition,
    },
    /// `ellipse([rx ry] [at pos])`.
    Ellipse {
        /// Horizontal radius (`Length::Auto` = `closest-side`).
        rx: Length,
        /// Vertical radius (`Length::Auto` = `closest-side`).
        ry: Length,
        /// Ellipse center.
        center: BackgroundPosition,
    },
    /// `polygon([evenodd|nonzero,] x1 y1, ...)`.
    Polygon {
        /// `true` when `evenodd` fill rule was specified.
        even_odd: bool,
        /// Vertex coordinates.
        points: Vec<(Length, Length)>,
    },
    /// `url(#id)` SVG `<clipPath>` reference.
    Url(String),
}

impl ClipPath {
    /// Return `true` when a basic shape clip is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// Hash this clip path into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match self {
            Self::None => 0u8.hash(h),
            Self::Inset {
                top,
                right,
                bottom,
                left,
                radii,
            } => {
                1u8.hash(h);
                for len in [*top, *right, *bottom, *left] {
                    hash_length(len, h);
                }
                radii.hash_into(h);
            }
            Self::Circle { radius, center } => {
                2u8.hash(h);
                hash_length(*radius, h);
                center.hash_into(h);
            }
            Self::Ellipse { rx, ry, center } => {
                3u8.hash(h);
                hash_length(*rx, h);
                hash_length(*ry, h);
                center.hash_into(h);
            }
            Self::Polygon { even_odd, points } => {
                4u8.hash(h);
                even_odd.hash(h);
                points.len().hash(h);
                for &(px, py) in points {
                    hash_length(px, h);
                    hash_length(py, h);
                }
            }
            Self::Url(url) => {
                5u8.hash(h);
                url.hash(h);
            }
        }
    }
}

/// Parameters for CSS `filter: drop-shadow(...)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropShadowSpec {
    /// Horizontal offset in CSS pixels.
    pub offset_x: f32,
    /// Vertical offset in CSS pixels.
    pub offset_y: f32,
    /// Blur radius in CSS pixels (`>= 0.0`).
    pub blur: f32,
    /// Shadow color.
    pub color: Color,
}

/// Single CSS `filter` or `backdrop-filter` function.
#[derive(Debug, Clone, PartialEq)]
pub enum CssFilter {
    /// `blur(<length>)` radius in CSS pixels.
    Blur(f32),
    /// `brightness(<number-percentage>)` multiplier.
    Brightness(f32),
    /// `contrast(<number-percentage>)` multiplier.
    Contrast(f32),
    /// `grayscale(<number-percentage>)` amount in `0.0..=1.0`.
    Grayscale(f32),
    /// `opacity(<number-percentage>)` amount in `0.0..=1.0`.
    Opacity(f32),
    /// `saturate(<number-percentage>)` multiplier.
    Saturate(f32),
    /// `sepia(<number-percentage>)` amount in `0.0..=1.0`.
    Sepia(f32),
    /// `invert(<number-percentage>)` amount in `0.0..=1.0`.
    Invert(f32),
    /// `hue-rotate(<angle>)` in degrees.
    HueRotate(f32),
    /// `drop-shadow(...)` with explicit color.
    DropShadow(DropShadowSpec),
    /// `drop-shadow(...)` whose color resolves to `currentcolor`.
    DropShadowCurrent {
        /// Horizontal offset in CSS pixels.
        offset_x: f32,
        /// Vertical offset in CSS pixels.
        offset_y: f32,
        /// Blur radius in CSS pixels (`>= 0.0`).
        blur: f32,
    },
    /// `url(...)` SVG filter reference.
    Url(String),
}

impl CssFilter {
    /// Hash this filter function into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match self {
            Self::Blur(v) => hash_tag_f32(0, *v, h),
            Self::Brightness(v) => hash_tag_f32(1, *v, h),
            Self::Contrast(v) => hash_tag_f32(2, *v, h),
            Self::Grayscale(v) => hash_tag_f32(3, *v, h),
            Self::Opacity(v) => hash_tag_f32(4, *v, h),
            Self::Saturate(v) => hash_tag_f32(5, *v, h),
            Self::Sepia(v) => hash_tag_f32(6, *v, h),
            Self::Invert(v) => hash_tag_f32(7, *v, h),
            Self::HueRotate(v) => hash_tag_f32(8, *v, h),
            Self::DropShadow(s) => {
                9u8.hash(h);
                s.offset_x.to_bits().hash(h);
                s.offset_y.to_bits().hash(h);
                s.blur.to_bits().hash(h);
                s.color.hash(h);
            }
            Self::Url(u) => {
                10u8.hash(h);
                u.hash(h);
            }
            Self::DropShadowCurrent {
                offset_x,
                offset_y,
                blur,
            } => {
                11u8.hash(h);
                offset_x.to_bits().hash(h);
                offset_y.to_bits().hash(h);
                blur.to_bits().hash(h);
            }
        }
    }
}

/// CSS `mask-image` layer specification.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MaskSpec {
    /// Ordered mask image layers.
    pub images: Vec<BackgroundImage>,
}

impl MaskSpec {
    /// Return `true` when at least one non-`none` mask image is present.
    #[must_use]
    pub fn has_image(&self) -> bool {
        self.images
            .iter()
            .any(|i| !matches!(i, BackgroundImage::None))
    }

    /// Hash this mask specification into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.images.len().hash(h);
        for img in &self.images {
            img.hash_into(h);
        }
    }
}

/// Edge tiling keyword for `border-image-repeat`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BorderImageRepeat {
    /// Stretch image slice to fill edge (default).
    #[default]
    Stretch,
    /// Repeat image slice without scaling.
    Repeat,
    /// Scale image slice so an integer number fit.
    Round,
    /// Space whole image slices evenly.
    Space,
}

/// Combined CSS `border-image-*` specification.
#[derive(Debug, Clone, PartialEq)]
pub struct BorderImageSpec {
    /// `border-image-source`.
    pub source: BackgroundImage,
    /// `border-image-slice` values (`top, right, bottom, left`).
    pub slice: [f32; 4],
    /// Whether each `slice` value is a percentage (`true`) or number (`false`).
    pub slice_pct: [bool; 4],
    /// Whether `fill` keyword was specified on `border-image-slice`.
    pub slice_fill: bool,
    /// `border-image-width` (`top, right, bottom, left`).
    pub width: [Length; 4],
    /// `border-image-outset` in CSS pixels (`top, right, bottom, left`).
    pub outset: [f32; 4],
    /// Horizontal edge repeat mode.
    pub repeat_x: BorderImageRepeat,
    /// Vertical edge repeat mode.
    pub repeat_y: BorderImageRepeat,
}

impl Default for BorderImageSpec {
    fn default() -> Self {
        Self {
            source: BackgroundImage::None,
            slice: [100.0; 4],
            slice_pct: [true; 4],
            slice_fill: false,
            width: [Length::Px(1.0); 4],
            outset: [0.0; 4],
            repeat_x: BorderImageRepeat::Stretch,
            repeat_y: BorderImageRepeat::Stretch,
        }
    }
}

impl BorderImageSpec {
    /// Hash this border-image specification into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.source.hash_into(h);
        for v in self.slice {
            v.to_bits().hash(h);
        }
        self.slice_pct.hash(h);
        self.slice_fill.hash(h);
        for w in self.width {
            hash_length(w, h);
        }
        for o in self.outset {
            o.to_bits().hash(h);
        }
        self.repeat_x.hash(h);
        self.repeat_y.hash(h);
    }
}

/// Hash a slice of [`BackgroundLayer`] values into `h`.
pub fn hash_background_layers<H: Hasher>(layers: &[BackgroundLayer], h: &mut H) {
    layers.len().hash(h);
    for layer in layers {
        layer.hash_into(h);
    }
}

/// Hash a slice of [`CssFilter`] values into `h`.
pub fn hash_filters<H: Hasher>(filters: &[CssFilter], h: &mut H) {
    filters.len().hash(h);
    for f in filters {
        f.hash_into(h);
    }
}

pub(super) fn select_image_set_candidate(cands: &[ImageSetCandidate], dpr: f32) -> Option<&str> {
    let target = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    cands
        .iter()
        .filter(|c| c.resolution >= target)
        .min_by(|a, b| a.resolution.total_cmp(&b.resolution))
        .or_else(|| {
            cands
                .iter()
                .max_by(|a, b| a.resolution.total_cmp(&b.resolution))
        })
        .map(|c| c.url.as_str())
}

fn hash_tag_f32<H: Hasher>(tag: u8, v: f32, h: &mut H) {
    tag.hash(h);
    v.to_bits().hash(h);
}

fn hash_length<H: Hasher>(len: Length, h: &mut H) {
    match len {
        Length::Auto => 0u8.hash(h),
        Length::Px(v) => hash_tag_f32(1, v, h),
        Length::Percent(v) => hash_tag_f32(2, v, h),
        Length::Vw(v) => hash_tag_f32(3, v, h),
        Length::Vh(v) => hash_tag_f32(4, v, h),
        Length::Vmin(v) => hash_tag_f32(5, v, h),
        Length::Vmax(v) => hash_tag_f32(6, v, h),
        Length::Calc { px, pct } => {
            7u8.hash(h);
            px.to_bits().hash(h);
            pct.to_bits().hash(h);
        }
        Length::Math(id) => {
            8u8.hash(h);
            id.hash(h);
        }
        Length::MinContent => 9u8.hash(h),
        Length::MaxContent => 10u8.hash(h),
        Length::FitContent(bound) => {
            11u8.hash(h);
            bound.hash(h);
        }
    }
}

fn hash_radial_size<H: Hasher>(size: RadialSize, h: &mut H) {
    match size {
        RadialSize::ClosestSide => 0u8.hash(h),
        RadialSize::FarthestSide => 1u8.hash(h),
        RadialSize::ClosestCorner => 2u8.hash(h),
        RadialSize::FarthestCorner => 3u8.hash(h),
        RadialSize::Explicit(rx, ry) => {
            4u8.hash(h);
            hash_length(rx, h);
            match ry {
                None => 0u8.hash(h),
                Some(y) => {
                    1u8.hash(h);
                    hash_length(y, h);
                }
            }
        }
    }
}

fn hash_stops<H: Hasher>(stops: &[GradientStop], h: &mut H) {
    stops.len().hash(h);
    for s in stops {
        s.color.hash(h);
        s.position.to_bits().hash(h);
    }
}
