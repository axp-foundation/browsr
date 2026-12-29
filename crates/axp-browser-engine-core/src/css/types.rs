//! Core CSS style value types and `ComputedStyle` record.

use std::sync::Arc;

pub use super::alignment::{AlignKeyword, Alignment};
use super::at_rules_ext::{ContainerQuery, ScopeRule};
use super::background_props::{
    BackgroundImage, BackgroundLayer, BackgroundLonghandLists, BorderImageSpec, ClipPath,
    CssFilter, MaskSpec, ObjectFit, ObjectPosition,
};
use super::border_props::{BorderRadii, BorderSides, BoxShadow, Outline};
use super::flex_grid::{GridAutoFlow, GridTemplateAreas};
use super::keyframes::AnimationSpec;
pub use super::presentation::{Cursor, Float, TextTransform, WhiteSpace};
use super::pseudo_props::{ContentValue, CounterOp, ListStylePosition, ListStyleType, QuotesSpec};
use super::rare_style::RareStyle;
use super::selector::Selector;
use super::table_props::TableStyleProps;
use super::text_props::{
    FontFeatureSetting, FontVariant, LineHeight, TextAlign, TextDecoration, TextShadow,
    VerticalAlign,
};
use super::transform_props::{
    BackfaceVisibility, Isolation, MixBlendMode, OverscrollBehaviorPair, ScrollBehavior,
    TransformOp, TransformOrigin, TransformStyle,
};
use super::transitions::TransitionSpec;
use super::units::LengthContext;
use super::writing_bidi::{ClearMode, MulticolSpec, UnicodeBidi, WritingMode};

pub use super::types_values::*;

/// Computed style properties attached to a DOM node slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    /// Box generation type.
    pub display: Display,
    /// Canonical CSS Display 3 computed keyword string when specified via Display 3 syntax.
    pub display_computed: Option<Box<str>>,
    /// Inherited visibility state.
    pub visibility: Visibility,
    /// Opacity multiplier clamped to `0.0..=1.0`.
    pub opacity: f32,
    /// Positioning scheme.
    pub position: Position,
    /// Explicit `z-index` integer, or `None` for `auto`.
    pub z_index: Option<i32>,
    /// Inherited `pointer-events: none` flag.
    pub pointer_events_none: bool,
    /// Horizontal overflow behavior.
    pub overflow_x: Overflow,
    /// Vertical overflow behavior.
    pub overflow_y: Overflow,
    /// Whether `text-overflow: ellipsis` truncates overflowing single-line text.
    pub text_overflow_ellipsis: bool,
    /// Preferred box width.
    pub width: Length,
    /// Preferred box height.
    pub height: Length,
    /// Minimum box width constraint.
    pub min_width: Length,
    /// Maximum box width constraint.
    pub max_width: Length,
    /// Minimum box height constraint.
    pub min_height: Length,
    /// Maximum box height constraint.
    pub max_height: Length,
    /// Top positioning offset.
    pub top: Length,
    /// Right positioning offset.
    pub right: Length,
    /// Bottom positioning offset.
    pub bottom: Length,
    /// Left positioning offset.
    pub left: Length,
    /// Outer margin edges.
    pub margin: BoxEdges,
    /// Outer margin edges preserving `%`, `calc()`, viewport, and `auto` units (`[top, right, bottom, left]`).
    pub margin_lengths: [Length; 4],
    /// Per-edge `auto` flags for outer margins.
    pub margin_auto: MarginAuto,
    /// Inner padding edges.
    pub padding: BoxEdges,
    /// Inner padding edges preserving `%`, `calc()`, and viewport units (`[top, right, bottom, left]`).
    pub padding_lengths: [Length; 4],
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Optional `linear-gradient(...)` background fill.
    pub background_gradient: Option<LinearGradient>,
    /// Multi-layer CSS `background-image` stack (front-to-back, CSS order).
    pub background_layers: Vec<BackgroundLayer>,
    /// Independent canonical computed-value lists for CSS background longhands.
    pub background_longhands: Option<Box<BackgroundLonghandLists>>,
    /// Replaced-element `object-fit` keyword (default `fill`).
    pub object_fit: ObjectFit,
    /// Replaced-element `object-position` coordinates (default `50% 50%`).
    pub object_position: ObjectPosition,
    /// Basic-shape CSS `clip-path`.
    pub clip_path: ClipPath,
    /// Legacy CSS `clip: rect(top, right, bottom, left)` offsets in CSS pixels (`None` = `auto`).
    pub clip_rect: Option<[Option<f32>; 4]>,
    /// Ordered CSS `filter` function list.
    pub filters: Vec<CssFilter>,
    /// Ordered CSS `backdrop-filter` function list.
    pub backdrop_filters: Vec<CssFilter>,
    /// Optional boxed CSS `mask-image` / `mask` spec.
    pub mask_image: Option<Box<MaskSpec>>,
    /// Optional boxed CSS `border-image` 9-slice spec.
    pub border_image: Option<Box<BorderImageSpec>>,
    /// Optional boxed CSS `list-style-image`.
    pub list_style_image: Option<Box<BackgroundImage>>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Optional border stroke color (synced from `border_sides`).
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels (synced from `border_sides`).
    pub border_width: f32,
    /// Per-side borders (`top`, `right`, `bottom`, `left`).
    pub border_sides: BorderSides,
    /// CSS `outline` and `outline-offset`.
    pub outline: Outline,
    /// Uniform border corner radius in CSS pixels (synced from `border_radii`).
    pub border_radius: f32,
    /// Per-corner elliptical border radii in CSS pixels.
    pub border_radii: BorderRadii,
    /// Optional primary outer `box-shadow` (synced from `box_shadows`).
    pub box_shadow: Option<BoxShadow>,
    /// Multi-layer CSS `box-shadow` stack (outer and `inset`).
    pub box_shadows: Vec<BoxShadow>,
    /// Inherited font size in CSS pixels (default `16.0`).
    pub font_size: f32,
    /// Font size of the root element in CSS pixels, the basis of `rem` (default `16.0`).
    pub root_font_size: f32,
    /// Inherited primary font family name, or `None` for the default face.
    pub font_family: Option<String>,
    /// Inherited CSS font weight (`100..=900`, default `400`).
    pub font_weight: u16,
    /// Inherited italic/oblique font style flag (default `false`).
    pub font_italic: bool,
    /// Inherited CSS font stretch percentage (`50.0..=200.0`, default `100.0`).
    pub font_stretch: f32,
    /// Inherited CSS `font-variant` keyword.
    pub font_variant: FontVariant,
    /// Inherited OpenType `font-feature-settings` overrides.
    pub font_feature_settings: Vec<FontFeatureSetting>,
    /// Inherited CSS `line-height`.
    pub line_height: LineHeight,
    /// Inherited CSS `text-align`.
    pub text_align: TextAlign,
    /// Inherited CSS `letter-spacing` in CSS pixels.
    pub letter_spacing: f32,
    /// Inherited CSS `word-spacing` in CSS pixels.
    pub word_spacing: f32,
    /// Inherited CSS `text-indent`.
    pub text_indent: Length,
    /// CSS `text-decoration` line, style, color, thickness, and underline offset.
    pub text_decoration: TextDecoration,
    /// CSS `vertical-align` alignment mode.
    pub vertical_align: VerticalAlign,
    /// Inherited CSS `text-shadow` layers.
    pub text_shadows: Vec<TextShadow>,
    /// Inherited `white-space` mode (default `normal`).
    pub white_space: WhiteSpace,
    /// Inherited explicit text direction from CSS `direction` or HTML `dir` (`None` = auto).
    pub direction: Option<crate::text_shaping::TextDirection>,
    /// Floating alignment mode (non-inherited, default `none`).
    pub float: Float,
    /// Float clearance mode (non-inherited, default `none`).
    pub clear: ClearMode,
    /// Inherited CSS `writing-mode`.
    pub writing_mode: WritingMode,
    /// CSS `unicode-bidi` algorithm override.
    pub unicode_bidi: UnicodeBidi,
    /// Optional boxed CSS Multi-column layout spec.
    pub multicol: Option<Box<MulticolSpec>>,
    /// Canonical CSS Color 4 serializations for color properties that cannot serialize losslessly as `rgb()`.
    pub computed_colors: Option<Box<std::collections::BTreeMap<String, String>>>,
    /// Inherited `text-transform` mode (default `none`).
    pub text_transform: TextTransform,
    /// Inherited `cursor` keyword (default `auto`).
    pub cursor: Cursor,
    /// Inherited `-webkit-text-security` flag marking masked sensitive input text.
    pub webkit_text_security: bool,
    /// Inherited `interpolate-size: allow-keywords` flag (default `false` for `numeric-only`).
    pub interpolate_size_allow_keywords: bool,
    /// Whether `width` and `height` include padding and border (`box-sizing: border-box`).
    pub border_box_sizing: bool,
    /// Bitmask of size-constraint properties set to `stretch` / `-webkit-fill-available`:
    /// bit 0 `min-width`, bit 1 `max-width`, bit 2 `min-height`, bit 3 `max-height`.
    pub stretch_size_flags: u8,
    /// Packed intrinsic sizing keywords (`0`=none, `1`=`min-content`, `2`=`max-content`,
    /// `3`=`fit-content`), 3 bits each: `width` (0), `height` (3), `min-width` (6),
    /// `max-width` (9), `min-height` (12), `max-height` (15).
    pub intrinsic_size_flags: u32,
    /// Whether generated `::after` content ends with collapsible ASCII whitespace.
    pub after_ends_with_space: bool,
    /// Whether `isolation: isolate` creates a stacking context.
    pub isolation_isolate: bool,
    /// Whether a non-`none` `transform` creates a stacking context.
    pub has_transform: bool,
    /// Parsed 2D `transform` (`translate` / `scale`).
    pub transform: Transform2D,
    /// Ordered 2D/3D CSS `transform` operations.
    pub transform_ops: Vec<TransformOp>,
    /// CSS `transform-origin` pivot point.
    pub transform_origin: TransformOrigin,
    /// CSS `transform-style` (`flat` or `preserve-3d`).
    pub transform_style: TransformStyle,
    /// CSS `perspective` distance in CSS px (`None` = `none`).
    pub perspective: Option<f32>,
    /// CSS `backface-visibility` (`visible` or `hidden`).
    pub backface_visibility: BackfaceVisibility,
    /// CSS `mix-blend-mode` compositing mode.
    pub mix_blend_mode: MixBlendMode,
    /// CSS `isolation` mode (`auto` or `isolate`).
    pub isolation: Isolation,
    /// CSS `scroll-behavior` (`auto` or `smooth`).
    pub scroll_behavior: ScrollBehavior,
    /// CSS `overscroll-behavior` X/Y pair.
    pub overscroll_behavior: OverscrollBehaviorPair,
    /// Whether a non-`none` `filter` creates a stacking context.
    pub has_filter: bool,
    /// Whether a non-`none` `clip-path` creates a stacking context.
    pub has_clip_path: bool,
    /// Whether `contain: paint` (or `strict`/`content`) creates a stacking context.
    pub contain_paint: bool,
    /// Whether `contain: size` (or `strict`) applies size containment.
    pub contain_size: bool,
    /// CSS `content-visibility` keyword (`visible`, `auto`, `hidden`).
    pub content_visibility: ContentVisibility,
    /// CSS `contain-intrinsic-width` intrinsic sizing override.
    pub contain_intrinsic_width: ContainIntrinsicAxis,
    /// CSS `contain-intrinsic-height` intrinsic sizing override.
    pub contain_intrinsic_height: ContainIntrinsicAxis,
    /// Main-axis direction for flex containers.
    pub flex_direction: FlexDirection,
    /// Line-wrapping mode for flex containers.
    pub flex_wrap: FlexWrap,
    /// Main-axis distribution for flex and grid containers.
    pub justify_content: Alignment,
    /// Cross-axis or block-axis distribution of flex lines and grid tracks.
    pub align_content: Alignment,
    /// Cross-axis alignment for flex and grid containers.
    pub align_items: Alignment,
    /// Default inline-axis alignment of grid items.
    pub justify_items: Alignment,
    /// Cross-axis or block-axis alignment of this item (default `auto`).
    pub align_self: Alignment,
    /// Inline-axis alignment of this grid item (default `auto`).
    pub justify_self: Alignment,
    /// Position of this item among its flex or grid siblings (default `0`).
    pub order: i32,
    /// Preferred width-to-height ratio.
    pub aspect_ratio: Option<AspectRatio>,
    /// Flex item grow factor (default `0.0`).
    pub flex_grow: f32,
    /// Flex item shrink factor (default `1.0`).
    pub flex_shrink: f32,
    /// Flex item initial main size (default `auto`).
    pub flex_basis: Length,
    /// Row gap between flex/grid rows in CSS pixels.
    pub row_gap: f32,
    /// Whether `row-gap` is the `normal` keyword (distinct from explicit `0px`).
    pub row_gap_is_normal: bool,
    /// Column gap between flex/grid columns in CSS pixels.
    pub column_gap: f32,
    /// Whether `column-gap` is the `normal` keyword (distinct from explicit `0px`).
    pub column_gap_is_normal: bool,
    /// Optional boxed explicit CSS Grid column and row track definitions.
    pub grid_tracks: Option<Box<GridTracks>>,
    /// Implicit CSS Grid row tracks (`grid-auto-rows`).
    pub grid_auto_rows: Vec<GridTrack>,
    /// Implicit CSS Grid column tracks (`grid-auto-columns`).
    pub grid_auto_columns: Vec<GridTrack>,
    /// CSS Grid auto-placement flow (`grid-auto-flow`).
    pub grid_auto_flow: GridAutoFlow,
    /// Optional boxed named CSS Grid template areas (`grid-template-areas`).
    pub grid_template_areas: Option<Box<GridTemplateAreas>>,
    /// CSS Grid item column placement (`grid-column`).
    pub grid_column: GridPlacement,
    /// CSS Grid item row placement (`grid-row`).
    pub grid_row: GridPlacement,
    /// Named CSS Grid area placement (`grid-area: <ident>`).
    pub grid_area: Option<Box<str>>,
    /// Optional raw `<grid-line>` tokens for placements referencing named lines.
    pub grid_named_lines: Option<Box<super::grid_lines::GridNamedLineRefs>>,
    /// Grouped CSS table formatting properties.
    pub table_props: TableStyleProps,
    /// Optional CSS `container-type` (`normal`, `size`, `inline-size`).
    pub container_type: Option<String>,
    /// Optional CSS `container-name` identifier.
    pub container_name: Option<String>,
    /// Optional CSS `animation` shorthand/longhand state for forwards-fill keyframes.
    pub animation: Option<Box<AnimationSpec>>,
    /// Lazily allocated copy-on-write rare longhand property overrides (`None` for common nodes).
    pub(crate) rare: Option<Arc<RareStyle>>,
    /// CSS `transition` specifications.
    pub transitions: Vec<TransitionSpec>,
    /// CSS `content` value for pseudo-elements.
    pub content: ContentValue,
    /// CSS `counter-reset` operations.
    pub counter_reset: Vec<CounterOp>,
    /// CSS `counter-increment` operations.
    pub counter_increment: Vec<CounterOp>,
    /// CSS `counter-set` operations.
    pub counter_set: Vec<CounterOp>,
    /// CSS `list-style-type` counter/marker style.
    pub list_style_type: ListStyleType,
    /// CSS `list-style-position` (`inside` or `outside`).
    pub list_style_position: ListStylePosition,
    /// CSS `quotes` pair list or `auto`/`none`.
    pub quotes: QuotesSpec,
}

/// CSS `content-visibility` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ContentVisibility {
    /// Normal rendering (`visible`).
    #[default]
    Visible,
    /// Skip contents when off-screen (`auto`).
    Auto,
    /// Skip contents and apply size containment (`hidden`).
    Hidden,
}

/// Single axis of CSS `contain-intrinsic-size`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ContainIntrinsicAxis {
    /// No explicit intrinsic size (`none`).
    #[default]
    None,
    /// Explicit intrinsic size in CSS pixels (`<length>`).
    Px(f32),
    /// Use last remembered size when available, falling back to `<length>` (`auto <length>`).
    AutoPx(f32),
}

impl ContainIntrinsicAxis {
    /// Return the explicit fallback size in CSS pixels (`0.0` for `none`).
    #[must_use]
    pub fn fallback_px(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Px(px) | Self::AutoPx(px) => px.max(0.0),
        }
    }

    /// Return `true` when this axis uses `auto` (last remembered size).
    #[must_use]
    pub fn is_auto(self) -> bool {
        matches!(self, Self::AutoPx(_))
    }
}

/// CSS `aspect-ratio` with an explicit ratio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AspectRatio {
    /// Width divided by height.
    pub ratio: f32,
    /// Whether a replaced element uses its natural ratio instead (`auto <ratio>`).
    pub auto: bool,
}

impl ComputedStyle {
    /// Resolve the cascaded CSS `baseline-source` keyword for this style.
    #[must_use]
    pub fn baseline_source(&self) -> BaselineSource {
        match self
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("baseline-source"))
            .map(String::as_str)
        {
            Some("first") => BaselineSource::First,
            Some("last") => BaselineSource::Last,
            _ => BaselineSource::Auto,
        }
    }

    /// Intrinsic sizing keyword code: none.
    pub const INTRINSIC_NONE: u32 = 0;
    /// Intrinsic sizing keyword code: `min-content`.
    pub const INTRINSIC_MIN_CONTENT: u32 = 1;
    /// Intrinsic sizing keyword code: `max-content`.
    pub const INTRINSIC_MAX_CONTENT: u32 = 2;
    /// Intrinsic sizing keyword code: `fit-content`.
    pub const INTRINSIC_FIT_CONTENT: u32 = 3;
    /// Intrinsic sizing keyword code: `stretch` / `-webkit-fill-available`.
    pub const INTRINSIC_STRETCH: u32 = 4;

    /// Return the intrinsic sizing keyword code packed at bit `shift`.
    #[must_use]
    pub fn intrinsic_size_for(&self, shift: u32) -> u32 {
        (self.intrinsic_size_flags >> shift) & 0b111
    }

    /// Set the intrinsic sizing keyword code packed at bit `shift`.
    pub fn set_intrinsic_size_for(&mut self, shift: u32, kind: u32) {
        let mask = 0b111u32 << shift;
        self.intrinsic_size_flags = (self.intrinsic_size_flags & !mask) | ((kind & 0b111) << shift);
    }

    /// Return `(bit_shift, stretch_bit)` for sizing properties that support intrinsic keywords.
    pub(super) fn intrinsic_size_slot(property: &str) -> Option<(u32, Option<u8>)> {
        match property {
            "width" => Some((0, None)),
            "height" => Some((3, None)),
            "min-width" => Some((6, Some(0))),
            "max-width" => Some((9, Some(1))),
            "min-height" => Some((12, Some(2))),
            "max-height" => Some((15, Some(3))),
            _ => None,
        }
    }

    /// Apply `min-content`/`max-content`/`fit-content` to `property`, or clear its flag otherwise.
    ///
    /// Returns `true` when an intrinsic keyword was applied and no further parsing is needed.
    pub(super) fn apply_intrinsic_size_keyword(
        &mut self,
        property: &str,
        normalized_value: &str,
    ) -> bool {
        let Some((shift, stretch_bit)) = Self::intrinsic_size_slot(property) else {
            return false;
        };
        let kind = match normalized_value {
            "min-content" => Self::INTRINSIC_MIN_CONTENT,
            "max-content" => Self::INTRINSIC_MAX_CONTENT,
            "fit-content" => Self::INTRINSIC_FIT_CONTENT,
            "stretch" | "-webkit-fill-available" | "-moz-available" if stretch_bit.is_none() => {
                Self::INTRINSIC_STRETCH
            }
            _ => {
                self.set_intrinsic_size_for(shift, Self::INTRINSIC_NONE);
                return false;
            }
        };
        self.set_intrinsic_size_for(shift, kind);
        if let Some(bit) = stretch_bit {
            self.stretch_size_flags &= !(1 << bit);
        }
        let len = match kind {
            Self::INTRINSIC_MIN_CONTENT => Length::MinContent,
            Self::INTRINSIC_MAX_CONTENT => Length::MaxContent,
            Self::INTRINSIC_FIT_CONTENT => Length::FitContent(None),
            _ => Length::Auto,
        };
        match property {
            "width" => self.width = len,
            "height" => self.height = len,
            "min-width" => self.min_width = len,
            "max-width" => self.max_width = len,
            "min-height" => self.min_height = len,
            "max-height" => self.max_height = len,
            _ => {}
        }
        true
    }

    /// Return `true` when `content-visibility: hidden` or `contain: size` applies size containment.
    #[must_use]
    pub fn is_size_contained(&self) -> bool {
        self.content_visibility == ContentVisibility::Hidden || self.contain_size
    }

    /// Return `true` when overflow on either axis clips descendants to the box.
    #[must_use]
    pub fn clips_overflow(&self) -> bool {
        self.overflow_x != Overflow::Visible || self.overflow_y != Overflow::Visible
    }

    /// Return explicit CSS Grid column tracks, or an empty slice when unset.
    #[must_use]
    pub fn grid_template_columns(&self) -> &[GridTrack] {
        self.grid_tracks
            .as_deref()
            .map_or(&[], |tracks| tracks.columns.as_slice())
    }

    /// Return explicit CSS Grid row tracks, or an empty slice when unset.
    #[must_use]
    pub fn grid_template_rows(&self) -> &[GridTrack] {
        self.grid_tracks
            .as_deref()
            .map_or(&[], |tracks| tracks.rows.as_slice())
    }
}

impl Default for ComputedStyle {
    #[allow(clippy::too_many_lines)]
    fn default() -> Self {
        Self {
            display: Display::Block,
            display_computed: None,
            visibility: Visibility::Visible,
            opacity: 1.0,
            position: Position::Static,
            z_index: None,
            pointer_events_none: false,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            text_overflow_ellipsis: false,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            top: Length::Auto,
            right: Length::Auto,
            bottom: Length::Auto,
            left: Length::Auto,
            margin: BoxEdges::default(),
            margin_lengths: [Length::Px(0.0); 4],
            margin_auto: MarginAuto::default(),
            padding: BoxEdges::default(),
            padding_lengths: [Length::Px(0.0); 4],
            background: None,
            background_gradient: None,
            background_layers: Vec::new(),
            background_longhands: None,
            object_fit: ObjectFit::Fill,
            object_position: ObjectPosition::center(),
            clip_path: ClipPath::None,
            clip_rect: None,
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
            mask_image: None,
            border_image: None,
            list_style_image: None,
            color: None,
            border_color: None,
            border_width: 0.0,
            border_sides: BorderSides::default(),
            outline: Outline::default(),
            border_radius: 0.0,
            border_radii: BorderRadii::default(),
            box_shadow: None,
            box_shadows: Vec::new(),
            font_size: 16.0,
            root_font_size: 16.0,
            font_family: None,
            font_weight: 400,
            font_italic: false,
            font_stretch: 100.0,
            font_variant: FontVariant::Normal,
            font_feature_settings: Vec::new(),
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            text_indent: Length::Px(0.0),
            text_decoration: TextDecoration::default(),
            vertical_align: VerticalAlign::Baseline,
            text_shadows: Vec::new(),
            white_space: WhiteSpace::Normal,
            direction: None,
            float: Float::None,
            clear: ClearMode::None,
            writing_mode: WritingMode::HorizontalTb,
            unicode_bidi: UnicodeBidi::Normal,
            multicol: None,
            computed_colors: None,
            text_transform: TextTransform::None,
            cursor: Cursor::Auto,
            webkit_text_security: false,
            interpolate_size_allow_keywords: false,
            border_box_sizing: false,
            stretch_size_flags: 0,
            intrinsic_size_flags: 0,
            after_ends_with_space: false,
            isolation_isolate: false,
            has_transform: false,
            transform: Transform2D::default(),
            transform_ops: Vec::new(),
            transform_origin: TransformOrigin::default(),
            transform_style: TransformStyle::Flat,
            perspective: None,
            backface_visibility: BackfaceVisibility::Visible,
            mix_blend_mode: MixBlendMode::Normal,
            isolation: Isolation::Auto,
            scroll_behavior: ScrollBehavior::Auto,
            overscroll_behavior: OverscrollBehaviorPair::default(),
            has_filter: false,
            has_clip_path: false,
            contain_paint: false,
            contain_size: false,
            content_visibility: ContentVisibility::Visible,
            contain_intrinsic_width: ContainIntrinsicAxis::None,
            contain_intrinsic_height: ContainIntrinsicAxis::None,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: Alignment::default(),
            align_content: Alignment::default(),
            align_items: Alignment::default(),
            justify_items: Alignment::default(),
            align_self: Alignment::new(AlignKeyword::Auto),
            justify_self: Alignment::new(AlignKeyword::Auto),
            order: 0,
            aspect_ratio: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            row_gap: 0.0,
            row_gap_is_normal: true,
            column_gap: 0.0,
            column_gap_is_normal: true,
            grid_tracks: None,
            grid_auto_rows: Vec::new(),
            grid_auto_columns: Vec::new(),
            grid_auto_flow: GridAutoFlow::default(),
            grid_template_areas: None,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            grid_area: None,
            grid_named_lines: None,
            table_props: TableStyleProps::default(),
            container_type: None,
            container_name: None,
            animation: None,
            rare: None,
            transitions: Vec::new(),
            content: ContentValue::Normal,
            counter_reset: Vec::new(),
            counter_increment: Vec::new(),
            counter_set: Vec::new(),
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            quotes: QuotesSpec::Auto,
        }
    }
}

/// CSS Inline 3 `baseline-source` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BaselineSource {
    /// Use `last` for `inline-block` and `first` for other inline-level boxes.
    #[default]
    Auto,
    /// Use the box's first baseline set.
    First,
    /// Use the box's last baseline set.
    Last,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct InheritedFlags {
    pub(super) visibility_set: bool,
    pub(super) pointer_events_set: bool,
    pub(super) text_security_set: bool,
    pub(super) interpolate_size_set: bool,
    pub(super) color_set: bool,
    pub(super) color_scheme_set: bool,
    pub(super) caret_color_set: bool,
    pub(super) font_size_set: bool,
    pub(super) white_space_set: bool,
    pub(super) direction_set: bool,
    pub(super) writing_mode_set: bool,
    pub(super) text_transform_set: bool,
    pub(super) cursor_set: bool,
    pub(super) line_height_set: bool,
    pub(super) text_align_set: bool,
    pub(super) letter_spacing_set: bool,
    pub(super) word_spacing_set: bool,
    pub(super) text_indent_set: bool,
    pub(super) text_shadows_set: bool,
    pub(super) font_variant_set: bool,
    pub(super) font_feature_settings_set: bool,
    pub(super) list_style_position_set: bool,
    pub(super) list_style_type_set: bool,
    /// Values that relative length units in the current declarations resolve against.
    pub(super) lengths: LengthContext,
}

impl InheritedFlags {
    /// Mark every inherited flag except `direction_set` and `writing_mode_set`.
    pub(super) fn mark_all_except_direction(&mut self) {
        let (dir, wm, lengths) = (self.direction_set, self.writing_mode_set, self.lengths);
        *self = Self {
            visibility_set: true,
            pointer_events_set: true,
            text_security_set: true,
            interpolate_size_set: true,
            color_set: true,
            color_scheme_set: true,
            caret_color_set: true,
            font_size_set: true,
            white_space_set: true,
            direction_set: dir,
            writing_mode_set: wm,
            text_transform_set: true,
            cursor_set: true,
            line_height_set: true,
            text_align_set: true,
            letter_spacing_set: true,
            word_spacing_set: true,
            text_indent_set: true,
            text_shadows_set: true,
            font_variant_set: true,
            font_feature_settings_set: true,
            list_style_position_set: true,
            list_style_type_set: true,
            lengths,
        };
    }
}

/// Sentinel value for [`Declaration::longhand_id`] when a property has no longhand table entry.
pub(super) const NO_LONGHAND: u16 = u16::MAX;

/// Pre-parsed CSS-wide keyword attached to a [`Declaration`] at parse time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum CssWideKeyword {
    None = 0,
    Initial = 1,
    Inherit = 2,
    Unset = 3,
}

impl CssWideKeyword {
    pub(super) fn parse(normalized_value: &str) -> Self {
        match normalized_value {
            "initial" => Self::Initial,
            "inherit" => Self::Inherit,
            "unset" | "revert" | "revert-layer" => Self::Unset,
            _ => Self::None,
        }
    }
}

/// Compact pre-resolved metadata flags for a [`Declaration`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DeclFlags(u8);

impl DeclFlags {
    pub(super) const IS_CUSTOM: u8 = 1 << 0;
    pub(super) const IS_SHORTHAND: u8 = 1 << 1;
    pub(super) const IS_CORE_ONLY: u8 = 1 << 2;
    pub(super) const IS_ANIMATION: u8 = 1 << 3;
    pub(super) const RARE_USE_RAW: u8 = 1 << 4;
    pub(super) const IS_INLINE: u8 = 1 << 5;
    pub(super) const HAS_CQ_UNIT: u8 = 1 << 6;
    pub(super) const IS_REVERT_LAYER: u8 = 1 << 7;

    pub(super) const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    pub(super) const fn with(self, bit: u8) -> Self {
        Self(self.0 | bit)
    }

    pub(super) const fn has(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}

/// Pre-parsed segment of a CSS declaration value containing `var()` calls.
#[derive(Debug, Clone)]
pub(super) enum VarPart {
    /// Literal text outside any `var()` call.
    Text(Arc<str>),
    /// A `var(--name[, fallback])` reference with an optional pre-parsed fallback template.
    Ref {
        name: Arc<str>,
        fallback: Option<Arc<[VarPart]>>,
    },
    /// Malformed `var()` syntax; resolution returns `None` immediately.
    Invalid,
}

#[derive(Debug, Clone)]
pub(super) struct Declaration {
    pub(super) property: Arc<str>,
    pub(super) value: Arc<str>,
    pub(super) normalized_value: Arc<str>,
    pub(super) important: bool,
    pub(super) has_var: bool,
    pub(super) var_template: Option<Arc<[VarPart]>>,
    #[allow(dead_code)]
    pub(super) wide: CssWideKeyword,
    pub(super) flags: DeclFlags,
    pub(super) longhand_id: u16,
}

#[derive(Debug, Clone)]
pub(super) struct StyleRule {
    pub(super) selector: Arc<Selector>,
    pub(super) declarations: Arc<[Declaration]>,
    pub(super) has_custom_decls: bool,
    pub(super) layer_rank: Option<usize>,
    pub(super) container_query: Option<ContainerQuery>,
    pub(super) scope: Option<ScopeRule>,
    pub(super) shadow_root: Option<u32>,
    pub(super) is_starting_style: bool,
    pub(super) order: usize,
}
