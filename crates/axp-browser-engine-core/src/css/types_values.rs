//! Primitive CSS style value enums and structs shared across layout and cascade.

/// CSS `display` keyword supported by the core layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Display {
    /// Element and subtree are excluded from layout, projection, and hit testing.
    None,
    /// Block-level container.
    Block,
    /// Inline-level box or text run.
    Inline,
    /// Single-axis flex container.
    Flex,
    /// Two-dimensional CSS Grid container.
    Grid,
    /// Table wrapper container.
    Table,
    /// Horizontal table row container.
    TableRow,
    /// Table cell container.
    TableCell,
    /// Box-less wrapper whose children participate directly in the parent box tree (`display: contents`).
    Contents,
    /// Block container that establishes a new block formatting context (`display: flow-root`).
    FlowRoot,
}

/// CSS `visibility` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// Box is painted and eligible for hit testing and projection.
    Visible,
    /// Box occupies layout space but is omitted from painting, hit testing, and projection.
    Hidden,
}

/// CSS `position` scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Position {
    /// Normal document flow.
    Static,
    /// Offset relative to normal flow position.
    Relative,
    /// Positioned relative to the containing block.
    Absolute,
    /// Positioned relative to the viewport.
    Fixed,
    /// Clamped to the viewport top edge while scrolling.
    Sticky,
}

/// CSS length value for box dimensions and offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    /// Automatic sizing or offset.
    Auto,
    /// Length in CSS pixels.
    Px(f32),
    /// Percentage relative to the containing block dimension (`0.0..=100.0`).
    Percent(f32),
    /// Percentage of the viewport width (`vw`, `svw`, `lvw`, `dvw`).
    Vw(f32),
    /// Percentage of the viewport height (`vh`, `svh`, `lvh`, `dvh`).
    Vh(f32),
    /// Percentage of the smaller viewport dimension (`vmin`, `svmin`, `lvmin`, `dvmin`).
    Vmin(f32),
    /// Percentage of the larger viewport dimension (`vmax`, `svmax`, `lvmax`, `dvmax`).
    Vmax(f32),
    /// Linear `calc()` expression combining a pixel offset and a percentage basis.
    Calc {
        /// Constant CSS pixel term.
        px: f32,
        /// Percentage term relative to the containing block (`0.0..=100.0`).
        pct: f32,
    },
}

impl Length {
    /// Resolve viewport-relative length units (`vw`, `vh`, `vmin`, `vmax`) into CSS pixels.
    #[must_use]
    pub fn resolve_viewport_px(self, viewport_w: f32, viewport_h: f32) -> Option<f32> {
        match self {
            Self::Vw(v) => Some(viewport_w * v / 100.0),
            Self::Vh(v) => Some(viewport_h * v / 100.0),
            Self::Vmin(v) => Some(viewport_w.min(viewport_h) * v / 100.0),
            Self::Vmax(v) => Some(viewport_w.max(viewport_h) * v / 100.0),
            _ => None,
        }
    }
}

/// Single color stop inside a [`LinearGradient`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// Stop color.
    pub color: Color,
    /// Normalized stop position along the gradient axis (`0.0..=1.0`).
    pub position: f32,
}

/// CSS `linear-gradient(...)` background descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    /// CSS gradient angle in degrees (`0.0` = to top, `90.0` = to right, `180.0` = to bottom).
    pub angle_deg: f32,
    /// Optional side/corner direction keyword (e.g. `to right bottom`), preserved for serialization.
    pub direction_keyword: Option<String>,
    /// Canonical CSS Images 4 color interpolation method (e.g. `oklab`, `hsl longer hue`).
    pub color_interpolation: Option<String>,
    /// Ordered color stops (at least two).
    pub stops: Vec<GradientStop>,
}

/// 2D CSS `transform` combining translation and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform2D {
    /// Horizontal translation in CSS pixels.
    pub translate_x: f32,
    /// Vertical translation in CSS pixels.
    pub translate_y: f32,
    /// Horizontal translation in percent of the border-box width.
    pub translate_pct_x: f32,
    /// Vertical translation in percent of the border-box height.
    pub translate_pct_y: f32,
    /// Horizontal scale factor (default `1.0`).
    pub scale_x: f32,
    /// Vertical scale factor (default `1.0`).
    pub scale_y: f32,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            translate_pct_x: 0.0,
            translate_pct_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
        }
    }
}

impl Transform2D {
    /// Return the translation in CSS pixels for a border box of `width` by `height`.
    #[must_use]
    pub fn translation(self, width: f32, height: f32) -> (f32, f32) {
        (
            self.translate_x + self.translate_pct_x * width / 100.0,
            self.translate_y + self.translate_pct_y * height / 100.0,
        )
    }

    /// Return `true` when this transform is the identity matrix.
    #[must_use]
    pub fn is_identity(self) -> bool {
        self.translate_x.abs() <= 0.001
            && self.translate_y.abs() <= 0.001
            && self.translate_pct_x.abs() <= 0.001
            && self.translate_pct_y.abs() <= 0.001
            && (self.scale_x - 1.0).abs() <= 0.001
            && (self.scale_y - 1.0).abs() <= 0.001
    }
}

/// Live pointer and focus state used to match `:hover`, `:focus`, and `:active` pseudo-classes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InteractionState {
    /// Currently hovered DOM slot index, if any.
    pub hovered_slot: Option<u32>,
    /// Currently focused DOM slot index, if any.
    pub focused_slot: Option<u32>,
    /// Currently pressed/active DOM slot index, if any.
    pub active_slot: Option<u32>,
}

/// Four-sided box edge lengths in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BoxEdges {
    /// Top edge in CSS pixels.
    pub top: f32,
    /// Right edge in CSS pixels.
    pub right: f32,
    /// Bottom edge in CSS pixels.
    pub bottom: f32,
    /// Left edge in CSS pixels.
    pub left: f32,
}

/// Flags indicating which margin edges are set to `auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MarginAuto {
    /// Whether `margin-top` is `auto`.
    pub top: bool,
    /// Whether `margin-right` is `auto`.
    pub right: bool,
    /// Whether `margin-bottom` is `auto`.
    pub bottom: bool,
    /// Whether `margin-left` is `auto`.
    pub left: bool,
}

/// Maximum number of explicit CSS Grid tracks retained per axis.
pub const MAX_GRID_TRACKS: usize = 32;

/// CSS `flex-direction` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FlexDirection {
    /// Items flow left to right.
    #[default]
    Row,
    /// Items flow top to bottom.
    Column,
    /// Items flow right to left.
    RowReverse,
    /// Items flow bottom to top.
    ColumnReverse,
}

/// CSS `flex-wrap` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FlexWrap {
    /// Keep all flex items on a single line.
    #[default]
    NoWrap,
    /// Allow flex items to wrap onto multiple lines.
    Wrap,
    /// Allow flex items to wrap onto multiple lines in reverse cross order.
    WrapReverse,
}

/// CSS `overflow-x` or `overflow-y` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Overflow {
    /// Content paints outside the box.
    #[default]
    Visible,
    /// Content clips and scripts can scroll it.
    Hidden,
    /// Content clips and never scrolls.
    Clip,
    /// Content clips and scrolls.
    Scroll,
    /// Content clips and scrolls when it overflows.
    Auto,
}

impl Overflow {
    pub(super) fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "visible" => Self::Visible,
            "hidden" => Self::Hidden,
            "clip" => Self::Clip,
            "scroll" => Self::Scroll,
            "auto" | "overlay" => Self::Auto,
            _ => return None,
        })
    }

    /// Return the CSS keyword.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
            Self::Clip => "clip",
            Self::Scroll => "scroll",
            Self::Auto => "auto",
        }
    }

    /// Return `true` when the box is a scroll container on this axis.
    #[must_use]
    pub fn is_scroll_container(self) -> bool {
        matches!(self, Self::Hidden | Self::Scroll | Self::Auto)
    }
}

/// Single explicit CSS Grid track sizing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrack {
    /// Fixed track size in CSS pixels.
    Px(f32),
    /// Flexible fraction of remaining free space.
    Fr(f32),
    /// Content-based automatic track size.
    Auto,
    /// Range `minmax(min, max)` track sizing function.
    MinMax {
        /// Minimum track size bound.
        min: GridTrackBound,
        /// Maximum track size bound.
        max: GridTrackBound,
    },
}

/// Bound inside a CSS Grid `minmax(min, max)` track sizing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrackBound {
    /// Fixed track bound in CSS pixels.
    Px(f32),
    /// Percentage track bound (`0.0..=100.0`).
    Percent(f32),
    /// Flexible fraction bound (valid in the `max` slot of `minmax()`).
    Fr(f32),
    /// Content-based automatic track bound.
    Auto,
}

/// CSS Grid line placement token (`auto`, integer line, or `span N`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GridLine {
    /// Automatic placement.
    #[default]
    Auto,
    /// Explicit 1-based (or negative) grid line index.
    Line(i16),
    /// Span across `N` grid tracks.
    Span(u16),
}

/// Start and end line placements for a grid item along one axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct GridPlacement {
    /// Starting grid line or span.
    pub start: GridLine,
    /// Ending grid line or span.
    pub end: GridLine,
}

/// Boxed explicit CSS Grid track lists attached lazily to [`super::types::ComputedStyle`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTracks {
    /// Explicit CSS Grid column track definitions (capped at `MAX_GRID_TRACKS`).
    pub columns: Vec<GridTrack>,
    /// Explicit CSS Grid row track definitions (capped at `MAX_GRID_TRACKS`).
    pub rows: Vec<GridTrack>,
    /// Optional column template preserving named lines and deferred `auto-fit`/`auto-fill`.
    pub col_template: Option<super::grid_lines::GridTrackTemplate>,
    /// Optional row template preserving named lines and deferred `auto-fit`/`auto-fill`.
    pub row_template: Option<super::grid_lines::GridTrackTemplate>,
}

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
