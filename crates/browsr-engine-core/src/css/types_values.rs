//! Primitive CSS style value enums and structs shared across layout and cascade.

use super::calc_expr::{CalcId, eval_calc};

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
    /// Table row, row group, column, or column group is collapsed (`visibility: collapse`).
    Collapse,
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
    /// Deferred CSS math expression (`min`, `max`, `clamp`, nested `calc`) preserving `%` + `px`.
    Math(CalcId),
    /// Intrinsic minimum content sizing keyword (`min-content`).
    MinContent,
    /// Intrinsic maximum content sizing keyword (`max-content`).
    MaxContent,
    /// Intrinsic fit-content sizing keyword (`fit-content` or `fit-content(<length-percentage>)`).
    FitContent(Option<CalcId>),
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

    /// Resolve a length against a containing-block `base` in CSS pixels.
    ///
    /// Returns `0.0` for `auto`, intrinsic sizing keywords, and unresolved viewport units.
    #[must_use]
    pub fn resolve(self, base: f32) -> f32 {
        let val = match self {
            Self::Px(px) => px,
            Self::Percent(pct) => base * pct / 100.0,
            Self::Calc { px, pct } => base * pct / 100.0 + px,
            Self::Math(id) => eval_calc(id, base),
            Self::Auto
            | Self::MinContent
            | Self::MaxContent
            | Self::FitContent(_)
            | Self::Vw(_)
            | Self::Vh(_)
            | Self::Vmin(_)
            | Self::Vmax(_) => 0.0,
        };
        if val.is_finite() { val } else { 0.0 }
    }

    /// Resolve a length against `base` and viewport dimensions, returning `None` for keywords.
    #[must_use]
    pub fn resolve_with_viewport(self, base: f32, viewport_w: f32, viewport_h: f32) -> Option<f32> {
        let val = match self {
            Self::Px(px) => px,
            Self::Percent(pct) => base * pct / 100.0,
            Self::Calc { px, pct } => base * pct / 100.0 + px,
            Self::Math(id) => eval_calc(id, base),
            Self::Vw(_) | Self::Vh(_) | Self::Vmin(_) | Self::Vmax(_) => {
                self.resolve_viewport_px(viewport_w, viewport_h)?
            }
            Self::Auto | Self::MinContent | Self::MaxContent | Self::FitContent(_) => return None,
        };
        val.is_finite().then_some(val)
    }

    /// Return `true` when this value is `min-content`, `max-content`, or `fit-content(...)`.
    #[must_use]
    pub const fn is_intrinsic_keyword(self) -> bool {
        matches!(
            self,
            Self::MinContent | Self::MaxContent | Self::FitContent(_)
        )
    }

    /// Format `Math` or intrinsic sizing keyword variants for CSSOM serialization.
    #[must_use]
    pub fn format_keyword_or_math(self) -> Option<String> {
        match self {
            Self::Math(id) => Some(super::calc_expr::format_calc(id)),
            Self::MinContent => Some("min-content".to_owned()),
            Self::MaxContent => Some("max-content".to_owned()),
            Self::FitContent(None) => Some("fit-content".to_owned()),
            Self::FitContent(Some(id)) => Some(format!(
                "fit-content({})",
                super::calc_expr::format_calc(id)
            )),
            _ => None,
        }
    }

    /// Return a stable 128-bit bit-exact key for hashing and equality.
    #[must_use]
    pub const fn hash_key(self) -> [u64; 2] {
        match self {
            Self::Auto => [0, 0],
            Self::Px(v) => [1, v.to_bits() as u64],
            Self::Percent(v) => [2, v.to_bits() as u64],
            Self::Vw(v) => [3, v.to_bits() as u64],
            Self::Vh(v) => [4, v.to_bits() as u64],
            Self::Vmin(v) => [5, v.to_bits() as u64],
            Self::Vmax(v) => [6, v.to_bits() as u64],
            Self::Calc { px, pct } => [7, (px.to_bits() as u64) | ((pct.to_bits() as u64) << 32)],
            Self::Math(id) => [8, id.raw() as u64],
            Self::MinContent => [9, 0],
            Self::MaxContent => [10, 0],
            Self::FitContent(None) => [11, 0],
            Self::FitContent(Some(id)) => [12, id.raw() as u64],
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
    /// Whether the focused element shows its focus. A text field always does.
    pub shows_focus: bool,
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
    /// Linear `calc(pct% + px)` track bound.
    Calc {
        /// Constant pixel offset.
        px: f32,
        /// Percentage term.
        pct: f32,
    },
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

/// CSS Grid auto-repetition mode (`auto-fill` or `auto-fit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GridAutoRepeatKind {
    /// `repeat(auto-fill, ...)` keeps empty repeated tracks.
    AutoFill,
    /// `repeat(auto-fit, ...)` collapses empty repeated tracks.
    AutoFit,
}

/// Repeated track list attached to `repeat(auto-fill | auto-fit, ...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct GridAutoRepeat {
    /// Repetition mode (`auto-fill` or `auto-fit`).
    pub kind: GridAutoRepeatKind,
    /// Track sizing functions inside the repeat block.
    pub tracks: Vec<GridTrack>,
}

/// Boxed explicit CSS Grid track lists attached lazily to [`super::types::ComputedStyle`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTracks {
    /// Explicit CSS Grid column track definitions (capped at `MAX_GRID_TRACKS`).
    pub columns: Vec<GridTrack>,
    /// Explicit CSS Grid row track definitions (capped at `MAX_GRID_TRACKS`).
    pub rows: Vec<GridTrack>,
    /// Optional `repeat(auto-fill | auto-fit, ...)` column repetition and insertion index.
    pub columns_auto_repeat: Option<(usize, GridAutoRepeat)>,
    /// Optional `repeat(auto-fill | auto-fit, ...)` row repetition and insertion index.
    pub rows_auto_repeat: Option<(usize, GridAutoRepeat)>,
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
