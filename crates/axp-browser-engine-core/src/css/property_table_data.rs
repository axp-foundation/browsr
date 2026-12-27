//! Static metadata table for CSS properties implemented by `axp-browser-engine-core`.

/// Value syntax family used to validate declarations against [`PROPERTY_TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PropertyValueKind {
    /// CSS `display` keyword.
    Display,
    /// CSS `visibility` keyword.
    Visibility,
    /// CSS `opacity` (`<number>` or `<percentage>`).
    Opacity,
    /// CSS `position` keyword.
    Position,
    /// CSS `z-index` (`auto` or `<integer>`).
    ZIndex,
    /// CSS `pointer-events` keyword.
    PointerEvents,
    /// CSS `overflow-x` / `overflow-y` keyword.
    Overflow,
    /// CSS `text-overflow` keyword (`clip` | `ellipsis`).
    TextOverflow,
    /// CSS `box-sizing` keyword (`content-box` | `border-box`).
    BoxSizing,
    /// Non-negative `<length-percentage>` or `auto` (`width`, `height`, `min-*`).
    Size,
    /// Non-negative `<length-percentage>` or `none` (`max-width`, `max-height`).
    MaxSize,
    /// `<length-percentage>` or `auto`, allowing negative values (`top`, `right`, `bottom`, `left`).
    Inset,
    /// `<length>` or `auto`, allowing negative values (`margin-*`).
    MarginSide,
    /// Non-negative `<length>` (`padding-*`, `border-width`).
    NonNegLength,
    /// Non-negative `<length-percentage>` or `normal` (`row-gap`, `column-gap`).
    Gap,
    /// `<color>` including `currentcolor`, CSS Color 4, and `color-mix()`.
    Color,
    /// CSS `background` shorthand.
    Background,
    /// CSS `background-image` (`none`, `linear-gradient(...)`, `url(...)`, `image-set(...)`).
    BackgroundImage,
    /// CSS `border` shorthand (`none` or width/style/color tokens).
    Border,
    /// 1-4 non-negative `<length-percentage>` values with optional `/` elliptical radii.
    BorderRadius,
    /// Single corner border radius (1-2 non-negative `<length-percentage>` values).
    CornerRadius,
    /// CSS `box-shadow` (`none` or comma-separated shadows).
    BoxShadow,
    /// CSS `font-size` keyword or non-negative `<length-percentage>`.
    FontSize,
    /// CSS `font-family` comma-separated list.
    FontFamily,
    /// CSS `font-weight` (`100..=900` or keyword).
    FontWeight,
    /// CSS `font-style` (`normal` | `italic` | `oblique`).
    FontStyle,
    /// CSS `font-stretch` keyword or percentage (`50%..=200%`).
    FontStretch,
    /// CSS `white-space` keyword.
    WhiteSpace,
    /// CSS `direction` (`ltr` | `rtl`).
    Direction,
    /// CSS `float` keyword.
    Float,
    /// CSS `text-transform` keyword.
    TextTransform,
    /// CSS `cursor` keyword with optional `url(...)` fallbacks.
    Cursor,
    /// CSS `-webkit-text-security` keyword.
    TextSecurity,
    /// CSS `isolation` keyword (`auto` | `isolate`).
    Isolation,
    /// CSS `transform` (`none` or valid transform function list).
    Transform,
    /// CSS `filter` (`none` or valid filter function list).
    Filter,
    /// CSS `clip-path` (`none`, geometry box, basic shape, or `url(...)`).
    ClipPath,
    /// CSS `contain` (`none` | `strict` | `content` | space-separated tokens).
    Contain,
    /// CSS `order` (`<integer>`).
    Order,
    /// CSS `aspect-ratio` (`auto || <ratio>`).
    AspectRatio,
    /// CSS `flex-direction` keyword.
    FlexDirection,
    /// CSS `flex-wrap` keyword.
    FlexWrap,
    /// Non-negative `<number>` (`flex-grow`, `flex-shrink`).
    NonNegNumber,
    /// CSS `flex-basis` (`auto` | `content` | non-negative `<length-percentage>`).
    FlexBasis,
    /// CSS `flex` shorthand.
    Flex,
    /// CSS `justify-content` alignment value.
    JustifyContent,
    /// CSS `align-content` alignment value.
    AlignContent,
    /// CSS `align-items` alignment value.
    AlignItems,
    /// CSS `justify-items` alignment value.
    JustifyItems,
    /// CSS `align-self` alignment value.
    AlignSelf,
    /// CSS `justify-self` alignment value.
    JustifySelf,
    /// CSS `grid-template-columns` / `grid-template-rows`.
    GridTemplate,
    /// CSS `grid-column-start/end` or `grid-row-start/end`.
    GridLine,
    /// CSS `container-type` (`normal` | `size` | `inline-size`).
    ContainerType,
    /// CSS `container-name` (`none` or identifier list).
    ContainerName,
    /// CSS `container` shorthand (`<name> [/ <type>]?`).
    Container,
    /// CSS `animation` shorthand.
    Animation,
    /// CSS `animation-name` (`none` or comma-separated names).
    AnimationName,
    /// CSS `animation-duration` (comma-separated non-negative times).
    AnimationDuration,
    /// CSS `animation-delay` (comma-separated times, negative allowed).
    AnimationDelay,
    /// CSS `animation-fill-mode` (`none` | `forwards` | `backwards` | `both`).
    AnimationFillMode,
    /// CSS `content` (`normal` | `none` | strings | functional tokens).
    Content,
    /// Validated directly by the Wave 1 typed CSS parser (`background-*`, `border-*`, `outline*`, text props).
    Wave1,
    /// Validated permissively for CSS-wide keywords or Wave 2 typed parsers.
    Wave2,
    /// Validated by the Wave 4 typed CSS parser (`mask-*`, `font-variant-*`, `rotate`, etc.).
    Wave4,
    /// Shorthand validated by expanding into longhands via `expand_shorthand`.
    Shorthand,
}

/// Authoritative metadata for a single canonical CSS property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertyMeta {
    /// Canonical ASCII-lowercase property name.
    pub name: &'static str,
    /// Whether this property inherits from parent elements by default.
    pub inherited: bool,
    /// Spec initial value serialized as canonical CSS text.
    pub initial_value: &'static str,
    /// Whether this property is a CSS shorthand.
    pub is_shorthand: bool,
    /// Value validator kind for declaration parsing and CSSOM checks.
    pub kind: PropertyValueKind,
}

const fn prop(
    name: &'static str,
    inherited: bool,
    initial_value: &'static str,
    is_shorthand: bool,
    kind: PropertyValueKind,
) -> PropertyMeta {
    PropertyMeta {
        name,
        inherited,
        initial_value,
        is_shorthand,
        kind,
    }
}

use PropertyValueKind as K;

/// Sorted authoritative table of CSS properties implemented by this engine.
///
/// Entries MUST remain strictly sorted in ASCII lexicographical order by `name`
/// for binary search lookup.
pub const PROPERTY_TABLE: &[PropertyMeta] = &[
    prop(
        "-webkit-text-security",
        true,
        "none",
        false,
        K::TextSecurity,
    ),
    prop("align-content", false, "normal", false, K::AlignContent),
    prop("align-items", false, "normal", false, K::AlignItems),
    prop("align-self", false, "auto", false, K::AlignSelf),
    prop("all", false, "", true, K::Wave2),
    prop("animation", false, "none", true, K::Animation),
    prop("animation-delay", false, "0s", false, K::AnimationDelay),
    prop("animation-direction", false, "normal", false, K::Wave2),
    prop(
        "animation-duration",
        false,
        "0s",
        false,
        K::AnimationDuration,
    ),
    prop(
        "animation-fill-mode",
        false,
        "none",
        false,
        K::AnimationFillMode,
    ),
    prop("animation-iteration-count", false, "1", false, K::Wave2),
    prop("animation-name", false, "none", false, K::AnimationName),
    prop("animation-play-state", false, "running", false, K::Wave2),
    prop("animation-timing-function", false, "ease", false, K::Wave2),
    prop("aspect-ratio", false, "auto", false, K::AspectRatio),
    prop("backdrop-filter", false, "none", false, K::Filter),
    prop("backface-visibility", false, "visible", false, K::Wave2),
    prop("background", false, "none", true, K::Background),
    prop("background-attachment", false, "scroll", false, K::Wave4),
    prop("background-blend-mode", false, "normal", false, K::Wave4),
    prop("background-clip", false, "border-box", false, K::Wave1),
    prop("background-color", false, "transparent", false, K::Color),
    prop("background-image", false, "none", false, K::BackgroundImage),
    prop("background-origin", false, "padding-box", false, K::Wave1),
    prop("background-position", false, "0% 0%", true, K::Wave1),
    prop("background-position-x", false, "0%", false, K::Wave1),
    prop("background-position-y", false, "0%", false, K::Wave1),
    prop("background-repeat", false, "repeat", false, K::Wave1),
    prop("background-size", false, "auto", false, K::Wave1),
    prop("block-size", false, "auto", false, K::Size),
    prop("border", false, "none", true, K::Border),
    prop("border-bottom", false, "none", true, K::Wave1),
    prop(
        "border-bottom-color",
        false,
        "currentcolor",
        false,
        K::Wave1,
    ),
    prop(
        "border-bottom-left-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop(
        "border-bottom-right-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop("border-bottom-style", false, "none", false, K::Wave1),
    prop("border-bottom-width", false, "medium", false, K::Wave1),
    prop("border-collapse", false, "separate", false, K::Wave2),
    prop("border-color", false, "currentcolor", true, K::Color),
    prop(
        "border-end-end-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop(
        "border-end-start-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop("border-image", false, "none", true, K::Wave1),
    prop("border-image-outset", false, "0", false, K::Wave1),
    prop("border-image-repeat", false, "stretch", false, K::Wave1),
    prop("border-image-slice", false, "100%", false, K::Wave1),
    prop("border-image-source", false, "none", false, K::Wave1),
    prop("border-image-width", false, "1", false, K::Wave1),
    prop("border-left", false, "none", true, K::Wave1),
    prop("border-left-color", false, "currentcolor", false, K::Wave1),
    prop("border-left-style", false, "none", false, K::Wave1),
    prop("border-left-width", false, "medium", false, K::Wave1),
    prop("border-radius", false, "0px", true, K::BorderRadius),
    prop("border-right", false, "none", true, K::Wave1),
    prop("border-right-color", false, "currentcolor", false, K::Wave1),
    prop("border-right-style", false, "none", false, K::Wave1),
    prop("border-right-width", false, "medium", false, K::Wave1),
    prop("border-spacing", true, "0px 0px", false, K::Wave2),
    prop(
        "border-start-end-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop(
        "border-start-start-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop("border-style", false, "none", true, K::Wave1),
    prop("border-top", false, "none", true, K::Wave1),
    prop("border-top-color", false, "currentcolor", false, K::Wave1),
    prop(
        "border-top-left-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop(
        "border-top-right-radius",
        false,
        "0px",
        false,
        K::CornerRadius,
    ),
    prop("border-top-style", false, "none", false, K::Wave1),
    prop("border-top-width", false, "medium", false, K::Wave1),
    prop("border-width", false, "0px", true, K::NonNegLength),
    prop("bottom", false, "auto", false, K::Inset),
    prop("box-shadow", false, "none", false, K::BoxShadow),
    prop("box-sizing", false, "content-box", false, K::BoxSizing),
    prop("caption-side", true, "top", false, K::Wave2),
    prop("clear", false, "none", false, K::Wave2),
    prop("clip", false, "auto", false, K::Wave4),
    prop("clip-path", false, "none", false, K::ClipPath),
    prop("color", true, "rgb(0, 0, 0)", false, K::Color),
    prop("column-count", false, "auto", false, K::Wave2),
    prop("column-fill", false, "balance", false, K::Wave2),
    prop("column-gap", false, "normal", false, K::Gap),
    prop(
        "column-rule",
        false,
        "medium none currentcolor",
        true,
        K::Wave2,
    ),
    prop("column-rule-color", false, "currentcolor", false, K::Color),
    prop("column-rule-style", false, "none", false, K::Wave2),
    prop("column-rule-width", false, "medium", false, K::NonNegLength),
    prop("column-span", false, "none", false, K::Wave2),
    prop("column-width", false, "auto", false, K::Size),
    prop("columns", false, "auto auto", true, K::Wave2),
    prop("contain", false, "none", false, K::Contain),
    prop("container", false, "none", true, K::Container),
    prop("container-name", false, "none", false, K::ContainerName),
    prop("container-type", false, "normal", false, K::ContainerType),
    prop("content", false, "normal", false, K::Content),
    prop("counter-increment", false, "none", false, K::Wave2),
    prop("counter-reset", false, "none", false, K::Wave2),
    prop("counter-set", false, "none", false, K::Wave2),
    prop("cursor", true, "auto", false, K::Cursor),
    prop("direction", true, "ltr", false, K::Direction),
    prop("display", false, "inline", false, K::Display),
    prop("empty-cells", true, "show", false, K::Wave2),
    prop("filter", false, "none", false, K::Filter),
    prop("flex", false, "0 1 auto", true, K::Flex),
    prop("flex-basis", false, "auto", false, K::FlexBasis),
    prop("flex-direction", false, "row", false, K::FlexDirection),
    prop("flex-flow", false, "row nowrap", true, K::Shorthand),
    prop("flex-grow", false, "0", false, K::NonNegNumber),
    prop("flex-shrink", false, "1", false, K::NonNegNumber),
    prop("flex-wrap", false, "nowrap", false, K::FlexWrap),
    prop("float", false, "none", false, K::Float),
    prop("flood-color", false, "rgb(0, 0, 0)", false, K::Wave4),
    prop("font", true, "medium sans-serif", true, K::Wave1),
    prop("font-family", true, "sans-serif", false, K::FontFamily),
    prop("font-feature-settings", true, "normal", false, K::Wave1),
    prop("font-kerning", true, "auto", false, K::Wave4),
    prop("font-optical-sizing", true, "auto", false, K::Wave4),
    prop("font-size", true, "medium", false, K::FontSize),
    prop("font-stretch", true, "100%", false, K::FontStretch),
    prop("font-style", true, "normal", false, K::FontStyle),
    prop(
        "font-synthesis",
        true,
        "weight style small-caps",
        true,
        K::Wave4,
    ),
    prop("font-synthesis-position", true, "auto", false, K::Wave4),
    prop("font-synthesis-small-caps", true, "auto", false, K::Wave4),
    prop("font-synthesis-style", true, "auto", false, K::Wave4),
    prop("font-synthesis-weight", true, "auto", false, K::Wave4),
    prop("font-variant", true, "normal", false, K::Wave1),
    prop("font-variant-caps", true, "normal", false, K::Wave4),
    prop("font-variant-east-asian", true, "normal", false, K::Wave4),
    prop("font-variant-ligatures", true, "normal", false, K::Wave4),
    prop("font-variant-numeric", true, "normal", false, K::Wave4),
    prop("font-variant-position", true, "normal", false, K::Wave4),
    prop("font-weight", true, "400", false, K::FontWeight),
    prop("gap", false, "normal", true, K::Shorthand),
    prop("grid-area", false, "auto", true, K::Shorthand),
    prop("grid-auto-columns", false, "auto", false, K::Wave2),
    prop("grid-auto-flow", false, "row", false, K::Wave2),
    prop("grid-auto-rows", false, "auto", false, K::Wave2),
    prop("grid-column", false, "auto", true, K::Shorthand),
    prop("grid-column-end", false, "auto", false, K::GridLine),
    prop("grid-column-start", false, "auto", false, K::GridLine),
    prop("grid-row", false, "auto", true, K::Shorthand),
    prop("grid-row-end", false, "auto", false, K::GridLine),
    prop("grid-row-start", false, "auto", false, K::GridLine),
    prop("grid-template-areas", false, "none", false, K::Wave2),
    prop(
        "grid-template-columns",
        false,
        "none",
        false,
        K::GridTemplate,
    ),
    prop("grid-template-rows", false, "none", false, K::GridTemplate),
    prop("height", false, "auto", false, K::Size),
    prop("inline-size", false, "auto", false, K::Size),
    prop("inset", false, "auto", true, K::Shorthand),
    prop("inset-block", false, "auto", true, K::Shorthand),
    prop("inset-block-end", false, "auto", false, K::Inset),
    prop("inset-block-start", false, "auto", false, K::Inset),
    prop("inset-inline", false, "auto", true, K::Shorthand),
    prop("inset-inline-end", false, "auto", false, K::Inset),
    prop("inset-inline-start", false, "auto", false, K::Inset),
    prop("isolation", false, "auto", false, K::Isolation),
    prop("justify-content", false, "normal", false, K::JustifyContent),
    prop("justify-items", false, "normal", false, K::JustifyItems),
    prop("justify-self", false, "auto", false, K::JustifySelf),
    prop("left", false, "auto", false, K::Inset),
    prop("letter-spacing", true, "normal", false, K::Wave1),
    prop("lighting-color", false, "rgb(255, 255, 255)", false, K::Wave4),
    prop("line-height", true, "normal", false, K::Wave1),
    prop("list-style", true, "disc outside none", true, K::Wave2),
    prop("list-style-image", true, "none", false, K::Wave1),
    prop("list-style-position", true, "outside", false, K::Wave2),
    prop("list-style-type", true, "disc", false, K::Wave2),
    prop("margin", false, "0px", true, K::Shorthand),
    prop("margin-block", false, "0px", true, K::Shorthand),
    prop("margin-block-end", false, "0px", false, K::MarginSide),
    prop("margin-block-start", false, "0px", false, K::MarginSide),
    prop("margin-bottom", false, "0px", false, K::MarginSide),
    prop("margin-inline", false, "0px", true, K::Shorthand),
    prop("margin-inline-end", false, "0px", false, K::MarginSide),
    prop("margin-inline-start", false, "0px", false, K::MarginSide),
    prop("margin-left", false, "0px", false, K::MarginSide),
    prop("margin-right", false, "0px", false, K::MarginSide),
    prop("margin-top", false, "0px", false, K::MarginSide),
    prop("mask", false, "none", true, K::Wave1),
    prop("mask-border", false, "none", true, K::Wave4),
    prop("mask-border-outset", false, "0", false, K::Wave4),
    prop("mask-border-repeat", false, "stretch", false, K::Wave4),
    prop("mask-border-slice", false, "0", false, K::Wave4),
    prop("mask-border-source", false, "none", false, K::Wave4),
    prop("mask-border-width", false, "auto", false, K::Wave4),
    prop("mask-clip", false, "border-box", false, K::Wave4),
    prop("mask-composite", false, "add", false, K::Wave4),
    prop("mask-image", false, "none", false, K::Wave1),
    prop("mask-mode", false, "match-source", false, K::Wave4),
    prop("mask-origin", false, "border-box", false, K::Wave4),
    prop("mask-position", false, "0% 0%", false, K::Wave4),
    prop("mask-repeat", false, "repeat", false, K::Wave4),
    prop("mask-size", false, "auto", false, K::Wave4),
    prop("max-block-size", false, "none", false, K::MaxSize),
    prop("max-height", false, "none", false, K::MaxSize),
    prop("max-inline-size", false, "none", false, K::MaxSize),
    prop("max-width", false, "none", false, K::MaxSize),
    prop("min-block-size", false, "auto", false, K::Size),
    prop("min-height", false, "auto", false, K::Size),
    prop("min-inline-size", false, "auto", false, K::Size),
    prop("min-width", false, "auto", false, K::Size),
    prop("mix-blend-mode", false, "normal", false, K::Wave2),
    prop("object-fit", false, "fill", false, K::Wave1),
    prop("object-position", false, "50% 50%", false, K::Wave1),
    prop("opacity", false, "1", false, K::Opacity),
    prop("order", false, "0", false, K::Order),
    prop("outline", false, "none", true, K::Wave1),
    prop("outline-color", false, "invert", false, K::Wave1),
    prop("outline-offset", false, "0px", false, K::Wave1),
    prop("outline-style", false, "none", false, K::Wave1),
    prop("outline-width", false, "medium", false, K::Wave1),
    prop("overflow", false, "visible", true, K::Shorthand),
    prop("overflow-block", false, "visible", false, K::Overflow),
    prop("overflow-inline", false, "visible", false, K::Overflow),
    prop("overflow-x", false, "visible", false, K::Overflow),
    prop("overflow-y", false, "visible", false, K::Overflow),
    prop("overscroll-behavior", false, "auto auto", true, K::Wave2),
    prop("overscroll-behavior-x", false, "auto", false, K::Wave2),
    prop("overscroll-behavior-y", false, "auto", false, K::Wave2),
    prop("padding", false, "0px", true, K::Shorthand),
    prop("padding-block", false, "0px", true, K::Shorthand),
    prop("padding-block-end", false, "0px", false, K::NonNegLength),
    prop("padding-block-start", false, "0px", false, K::NonNegLength),
    prop("padding-bottom", false, "0px", false, K::NonNegLength),
    prop("padding-inline", false, "0px", true, K::Shorthand),
    prop("padding-inline-end", false, "0px", false, K::NonNegLength),
    prop("padding-inline-start", false, "0px", false, K::NonNegLength),
    prop("padding-left", false, "0px", false, K::NonNegLength),
    prop("padding-right", false, "0px", false, K::NonNegLength),
    prop("padding-top", false, "0px", false, K::NonNegLength),
    prop("perspective-origin", false, "50% 50%", false, K::Wave4),
    prop("place-content", false, "normal", true, K::Shorthand),
    prop("place-items", false, "normal", true, K::Shorthand),
    prop("place-self", false, "auto", true, K::Shorthand),
    prop("pointer-events", true, "auto", false, K::PointerEvents),
    prop("position", false, "static", false, K::Position),
    prop("quotes", true, "auto", false, K::Wave2),
    prop("right", false, "auto", false, K::Inset),
    prop("rotate", false, "none", false, K::Wave4),
    prop("row-gap", false, "normal", false, K::Gap),
    prop("scroll-behavior", false, "auto", false, K::Wave2),
    prop("table-layout", false, "auto", false, K::Wave2),
    prop("text-align", true, "start", false, K::Wave1),
    prop("text-decoration", false, "none", true, K::Wave1),
    prop(
        "text-decoration-color",
        false,
        "currentcolor",
        false,
        K::Wave1,
    ),
    prop("text-decoration-line", false, "none", false, K::Wave1),
    prop("text-decoration-style", false, "solid", false, K::Wave1),
    prop("text-decoration-thickness", false, "auto", false, K::Wave1),
    prop("text-indent", true, "0px", false, K::Wave1),
    prop("text-overflow", false, "clip", false, K::TextOverflow),
    prop("text-shadow", true, "none", false, K::Wave1),
    prop("text-transform", true, "none", false, K::TextTransform),
    prop("text-underline-offset", true, "auto", false, K::Wave1),
    prop("top", false, "auto", false, K::Inset),
    prop("transform", false, "none", false, K::Transform),
    prop("transform-origin", false, "50% 50%", false, K::Wave2),
    prop("transform-style", false, "flat", false, K::Wave2),
    prop("transition", false, "all 0s ease 0s", true, K::Wave2),
    prop("transition-behavior", false, "normal", false, K::Wave2),
    prop("transition-delay", false, "0s", false, K::Wave2),
    prop("transition-duration", false, "0s", false, K::Wave2),
    prop("transition-property", false, "all", false, K::Wave2),
    prop("transition-timing-function", false, "ease", false, K::Wave2),
    prop("unicode-bidi", false, "normal", false, K::Wave2),
    prop("vertical-align", false, "baseline", false, K::Wave1),
    prop("visibility", true, "visible", false, K::Visibility),
    prop("white-space", true, "normal", false, K::WhiteSpace),
    prop("width", false, "auto", false, K::Size),
    prop("word-spacing", true, "normal", false, K::Wave1),
    prop("writing-mode", true, "horizontal-tb", false, K::Wave2),
    prop("z-index", false, "auto", false, K::ZIndex),
];
