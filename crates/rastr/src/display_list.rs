//! Pure backend-agnostic 2D `DisplayList` IR and [`RasterBackend`] trait.

use crate::error::RastrError;

/// Non-premultiplied RGBA8 sRGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

impl Color {
    /// Construct a color from `(r, g, b, a)` components.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// Axis-aligned rectangle in logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// Left X coordinate.
    pub x: f64,
    /// Top Y coordinate.
    pub y: f64,
    /// Rectangle width.
    pub width: f64,
    /// Rectangle height.
    pub height: f64,
}

impl Rect {
    /// Construct a rectangle from `(x, y, width, height)`.
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Per-corner radii for rounded rectangles.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadii {
    /// Top-left corner radius.
    pub top_left: f64,
    /// Top-right corner radius.
    pub top_right: f64,
    /// Bottom-right corner radius.
    pub bottom_right: f64,
    /// Bottom-left corner radius.
    pub bottom_left: f64,
}

/// 2D affine transform matrix `[a, b, c, d, e, f]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2D {
    /// Matrix coefficients matching SVG/Canvas/kurbo order.
    pub coeffs: [f64; 6],
}

impl Affine2D {
    /// Identity 2D transform.
    pub const IDENTITY: Self = Self {
        coeffs: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };

    /// Pure translation transform.
    #[must_use]
    pub const fn translate(dx: f64, dy: f64) -> Self {
        Self {
            coeffs: [1.0, 0.0, 0.0, 1.0, dx, dy],
        }
    }

    /// Scale transform by `(sx, sy)`.
    #[must_use]
    pub const fn scale(sx: f64, sy: f64) -> Self {
        Self {
            coeffs: [sx, 0.0, 0.0, sy, 0.0, 0.0],
        }
    }

    /// Rotation transform by `radians` counter-clockwise around the origin.
    #[must_use]
    pub fn rotate(radians: f64) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self {
            coeffs: [cos, sin, -sin, cos, 0.0, 0.0],
        }
    }

    /// Compose `self * other` (applies `other` first, then `self`).
    #[must_use]
    pub const fn multiply(self, other: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.coeffs;
        let [a2, b2, c2, d2, e2, f2] = other.coeffs;
        Self {
            coeffs: [
                a1 * a2 + c1 * b2,
                b1 * a2 + d1 * b2,
                a1 * c2 + c1 * d2,
                b1 * c2 + d1 * d2,
                a1 * e2 + c1 * f2 + e1,
                b1 * e2 + d1 * f2 + f1,
            ],
        }
    }
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Path fill winding rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FillRule {
    /// Non-zero winding rule.
    #[default]
    NonZero,
    /// Even-odd winding rule.
    EvenOdd,
}

/// Porter-Duff / CSS blend mode for composited layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BlendMode {
    /// Standard source-over compositing.
    #[default]
    Normal,
    /// Multiplicative blending.
    Multiply,
    /// Screen blending.
    Screen,
}

/// Single color stop in a linear or radial gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Normalized stop offset (`0.0..=1.0`).
    pub offset: f32,
    /// Stop color in non-premultiplied RGBA8 sRGB.
    pub color: Color,
}

/// Edge-extension behavior outside a gradient's nominal bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ExtendMode {
    /// Clamp to the first or last stop color.
    #[default]
    Pad,
    /// Tile the gradient periodically.
    Repeat,
    /// Mirror the gradient symmetrically.
    Reflect,
}

/// Paint source used for fills and strokes.
#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    /// Solid sRGB color.
    Solid(Color),
    /// Linear gradient between `start` and `end` in local coordinates.
    LinearGradient {
        /// Starting endpoint `(x, y)`.
        start: (f64, f64),
        /// Ending endpoint `(x, y)`.
        end: (f64, f64),
        /// Ordered gradient stops.
        stops: Vec<GradientStop>,
        /// Edge extension mode.
        extend: ExtendMode,
    },
    /// Radial gradient centered at `center` with `radius` in local coordinates.
    RadialGradient {
        /// Center point `(x, y)`.
        center: (f64, f64),
        /// Outer radius in logical pixels.
        radius: f64,
        /// Ordered gradient stops.
        stops: Vec<GradientStop>,
        /// Edge extension mode.
        extend: ExtendMode,
    },
}

/// Stroke width configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokeStyle {
    /// Stroke width in logical pixels.
    pub width: f64,
}

/// Positioned glyph reference emitted in [`DisplayOp::DrawGlyphRun`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedGlyph {
    /// Font glyph ID.
    pub glyph_id: u32,
    /// X position in logical pixels.
    pub x: f64,
    /// Y baseline position in logical pixels.
    pub y: f64,
}

/// Single command inside a [`DisplayList`].
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayOp {
    /// Push a rectangular clip region onto the clip stack.
    PushClip {
        /// Clip rectangle in current coordinate space.
        rect: Rect,
        /// Optional rounded-corner radii.
        radii: CornerRadii,
    },
    /// Pop the most recent clip region from the clip stack.
    PopClip,
    /// Push a compositing layer with transform, opacity, and blend mode.
    PushLayer {
        /// Local-to-parent transform.
        transform: Affine2D,
        /// Layer opacity in `0.0..=1.0`.
        opacity: f32,
        /// Layer blend mode.
        blend: BlendMode,
    },
    /// Pop the most recent compositing layer.
    PopLayer,
    /// Fill an axis-aligned rectangle.
    FillRect {
        /// Target rectangle.
        rect: Rect,
        /// Fill paint.
        paint: Paint,
    },
    /// Stroke an axis-aligned rectangle.
    StrokeRect {
        /// Target rectangle.
        rect: Rect,
        /// Stroke configuration.
        stroke: StrokeStyle,
        /// Stroke paint.
        paint: Paint,
    },
    /// Fill a rounded rectangle.
    FillRoundedRect {
        /// Target rectangle.
        rect: Rect,
        /// Corner radii.
        radii: CornerRadii,
        /// Fill paint.
        paint: Paint,
    },
    /// Fill an arbitrary SVG path data string (`d` attribute syntax).
    FillPath {
        /// SVG path data string.
        svg_path: String,
        /// Fill winding rule.
        rule: FillRule,
        /// Fill paint.
        paint: Paint,
    },
    /// Stroke an arbitrary SVG path data string (`d` attribute syntax).
    StrokePath {
        /// SVG path data string.
        svg_path: String,
        /// Stroke configuration.
        stroke: StrokeStyle,
        /// Stroke paint.
        paint: Paint,
    },
    /// Draw a decoded RGBA8 image scaled to `rect`.
    DrawImage {
        /// Source image width in pixels.
        src_width: u32,
        /// Source image height in pixels.
        src_height: u32,
        /// Row-major RGBA8 pixel buffer.
        rgba: Vec<u8>,
        /// Destination rectangle.
        rect: Rect,
    },
    /// Draw a shaped glyph run referencing an external font identifier.
    DrawGlyphRun {
        /// Caller-owned font identifier.
        font_id: u64,
        /// Font size in logical pixels.
        font_size: f32,
        /// Run transform.
        transform: Affine2D,
        /// Positioned glyphs.
        glyphs: Vec<PositionedGlyph>,
        /// Fill paint.
        paint: Paint,
    },
    /// Draw a soft drop shadow under a rounded rectangle.
    DrawShadow {
        /// Shadow base rectangle.
        rect: Rect,
        /// Corner radii.
        radii: CornerRadii,
        /// Offset `(dx, dy)` in logical pixels.
        offset: (f64, f64),
        /// Blur radius in logical pixels.
        blur: f64,
        /// Shadow color.
        color: Color,
    },
}

/// Ordered sequence of backend-agnostic 2D drawing commands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayList {
    /// Recorded display operations in painter's order.
    pub ops: Vec<DisplayOp>,
}

impl DisplayList {
    /// Construct an empty display list.
    #[must_use]
    pub const fn new() -> Self {
        Self { ops: Vec::new() }
    }

    /// Construct an empty display list pre-allocated for `capacity` commands.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ops: Vec::with_capacity(capacity),
        }
    }

    /// Remove all recorded commands while keeping allocated capacity for reuse.
    pub fn clear(&mut self) {
        self.ops.clear();
    }

    /// Append one command to the display list.
    pub fn push(&mut self, op: DisplayOp) {
        self.ops.push(op);
    }

    /// Return the number of recorded commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Return `true` when no commands are recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

/// Renderer backend consuming a [`DisplayList`].
pub trait RasterBackend {
    /// Backend-specific rendered output (for example RGBA8 bytes or PDF document bytes).
    type Output;

    /// Render `list` at `size` (`width`, `height`) and display `scale` factor.
    fn render(
        &mut self,
        list: &DisplayList,
        size: (u32, u32),
        scale: f32,
    ) -> Result<Self::Output, RastrError>;
}
