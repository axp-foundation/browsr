//! Single authoritative table of all supported CSS longhand properties.
//!
//! Every entry defines the canonical kebab-case property name, its initial
//! serialized computed value, whether it inherits, and how its value is
//! normalized for `getComputedStyle`.

/// Value normalization category for a CSS longhand property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LonghandKind {
    /// Keyword or discrete identifier value.
    Keyword,
    /// Color value normalized to `rgb(r, g, b)` or `rgba(r, g, b, a)`.
    Color,
    /// Length value normalized to `<n>px` when expressed in pixel-like units.
    Length,
    /// Length value or `auto`.
    LengthOrAuto,
    /// Length value or `none`.
    LengthOrNone,
    /// Unitless number value.
    Number,
    /// 2D/3D transform list normalized to `matrix(...)`, `matrix3d(...)`, or `none`.
    Transform,
    /// Arbitrary CSS syntax serialized verbatim after whitespace trimming.
    Raw,
}

/// Static descriptor for a single CSS longhand property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LonghandDef {
    /// Canonical kebab-case property name.
    pub name: &'static str,
    /// Canonical serialized initial value returned by `getComputedStyle`.
    pub initial: &'static str,
    /// Whether the property inherits from its parent element by default.
    pub inherited: bool,
    /// Value normalization category used during cascade and serialization.
    pub kind: LonghandKind,
}

const fn lh(
    name: &'static str,
    initial: &'static str,
    inherited: bool,
    kind: LonghandKind,
) -> LonghandDef {
    LonghandDef {
        name,
        initial,
        inherited,
        kind,
    }
}

/// Alphabetically sorted table of all supported CSS longhand properties.
pub const LONGHAND_PROPERTIES: &[LonghandDef] = &[
    lh("accent-color", "auto", true, LonghandKind::Color),
    lh("align-content", "normal", false, LonghandKind::Keyword),
    lh("align-items", "stretch", false, LonghandKind::Keyword),
    lh("align-self", "auto", false, LonghandKind::Keyword),
    lh("animation-delay", "0s", false, LonghandKind::Raw),
    lh(
        "animation-direction",
        "normal",
        false,
        LonghandKind::Keyword,
    ),
    lh("animation-duration", "0s", false, LonghandKind::Raw),
    lh("animation-fill-mode", "none", false, LonghandKind::Keyword),
    lh("animation-iteration-count", "1", false, LonghandKind::Raw),
    lh("animation-name", "none", false, LonghandKind::Raw),
    lh(
        "animation-play-state",
        "running",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "animation-timing-function",
        "ease",
        false,
        LonghandKind::Raw,
    ),
    lh("appearance", "none", false, LonghandKind::Keyword),
    lh("aspect-ratio", "auto", false, LonghandKind::Raw),
    lh("backdrop-filter", "none", false, LonghandKind::Raw),
    lh(
        "backface-visibility",
        "visible",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "background-attachment",
        "scroll",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "background-blend-mode",
        "normal",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "background-clip",
        "border-box",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "background-color",
        "rgba(0, 0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("background-image", "none", false, LonghandKind::Raw),
    lh(
        "background-origin",
        "padding-box",
        false,
        LonghandKind::Keyword,
    ),
    lh("background-position-x", "0%", false, LonghandKind::Raw),
    lh("background-position-y", "0%", false, LonghandKind::Raw),
    lh("background-repeat", "repeat", false, LonghandKind::Keyword),
    lh("background-size", "auto", false, LonghandKind::Raw),
    lh(
        "border-bottom-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh(
        "border-bottom-left-radius",
        "0px",
        false,
        LonghandKind::Length,
    ),
    lh(
        "border-bottom-right-radius",
        "0px",
        false,
        LonghandKind::Length,
    ),
    lh("border-bottom-style", "none", false, LonghandKind::Keyword),
    lh("border-bottom-width", "0px", false, LonghandKind::Length),
    lh("border-collapse", "separate", true, LonghandKind::Keyword),
    lh("border-image-outset", "0", false, LonghandKind::Raw),
    lh(
        "border-image-repeat",
        "stretch",
        false,
        LonghandKind::Keyword,
    ),
    lh("border-image-slice", "100%", false, LonghandKind::Raw),
    lh("border-image-source", "none", false, LonghandKind::Raw),
    lh("border-image-width", "1", false, LonghandKind::Raw),
    lh(
        "border-left-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("border-left-style", "none", false, LonghandKind::Keyword),
    lh("border-left-width", "0px", false, LonghandKind::Length),
    lh(
        "border-right-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("border-right-style", "none", false, LonghandKind::Keyword),
    lh("border-right-width", "0px", false, LonghandKind::Length),
    lh("border-spacing", "0px 0px", true, LonghandKind::Raw),
    lh(
        "border-top-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("border-top-left-radius", "0px", false, LonghandKind::Length),
    lh(
        "border-top-right-radius",
        "0px",
        false,
        LonghandKind::Length,
    ),
    lh("border-top-style", "none", false, LonghandKind::Keyword),
    lh("border-top-width", "0px", false, LonghandKind::Length),
    lh("bottom", "auto", false, LonghandKind::LengthOrAuto),
    lh("box-shadow", "none", false, LonghandKind::Raw),
    lh("box-sizing", "content-box", false, LonghandKind::Keyword),
    lh("break-after", "auto", false, LonghandKind::Keyword),
    lh("break-before", "auto", false, LonghandKind::Keyword),
    lh("break-inside", "auto", false, LonghandKind::Keyword),
    lh("caption-side", "top", true, LonghandKind::Keyword),
    lh("caret-color", "auto", true, LonghandKind::Color),
    lh("clear", "none", false, LonghandKind::Keyword),
    lh("clip", "auto", false, LonghandKind::Raw),
    lh("clip-path", "none", false, LonghandKind::Raw),
    lh("color", "rgb(0, 0, 0)", true, LonghandKind::Color),
    lh("color-scheme", "normal", true, LonghandKind::Keyword),
    lh("column-count", "auto", false, LonghandKind::Raw),
    lh("column-fill", "balance", false, LonghandKind::Keyword),
    lh("column-gap", "0px", false, LonghandKind::LengthOrAuto),
    lh(
        "column-rule-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("column-rule-style", "none", false, LonghandKind::Keyword),
    lh("column-rule-width", "0px", false, LonghandKind::Length),
    lh("column-span", "none", false, LonghandKind::Keyword),
    lh("column-width", "auto", false, LonghandKind::LengthOrAuto),
    lh("contain", "none", false, LonghandKind::Keyword),
    lh("content", "normal", false, LonghandKind::Raw),
    lh("cursor", "auto", true, LonghandKind::Keyword),
    lh("direction", "ltr", true, LonghandKind::Keyword),
    lh("display", "block", false, LonghandKind::Keyword),
    lh("empty-cells", "show", true, LonghandKind::Keyword),
    lh("filter", "none", false, LonghandKind::Raw),
    lh("flex-basis", "auto", false, LonghandKind::LengthOrAuto),
    lh("flex-direction", "row", false, LonghandKind::Keyword),
    lh("flex-grow", "0", false, LonghandKind::Number),
    lh("flex-shrink", "1", false, LonghandKind::Number),
    lh("flex-wrap", "nowrap", false, LonghandKind::Keyword),
    lh("float", "none", false, LonghandKind::Keyword),
    lh("font-family", "sans-serif", true, LonghandKind::Raw),
    lh("font-feature-settings", "normal", true, LonghandKind::Raw),
    lh("font-kerning", "auto", true, LonghandKind::Keyword),
    lh("font-size", "16px", true, LonghandKind::Length),
    lh("font-stretch", "100%", true, LonghandKind::Raw),
    lh("font-style", "normal", true, LonghandKind::Keyword),
    lh("font-variant-caps", "normal", true, LonghandKind::Keyword),
    lh(
        "font-variant-ligatures",
        "normal",
        true,
        LonghandKind::Keyword,
    ),
    lh(
        "font-variant-numeric",
        "normal",
        true,
        LonghandKind::Keyword,
    ),
    lh("font-weight", "400", true, LonghandKind::Raw),
    lh("grid-auto-columns", "auto", false, LonghandKind::Raw),
    lh("grid-auto-flow", "row", false, LonghandKind::Keyword),
    lh("grid-auto-rows", "auto", false, LonghandKind::Raw),
    lh("grid-column-end", "auto", false, LonghandKind::Raw),
    lh("grid-column-start", "auto", false, LonghandKind::Raw),
    lh("grid-row-end", "auto", false, LonghandKind::Raw),
    lh("grid-row-start", "auto", false, LonghandKind::Raw),
    lh("grid-template-areas", "none", false, LonghandKind::Raw),
    lh("grid-template-columns", "none", false, LonghandKind::Raw),
    lh("grid-template-rows", "none", false, LonghandKind::Raw),
    lh("height", "auto", false, LonghandKind::LengthOrAuto),
    lh("hyphens", "manual", true, LonghandKind::Keyword),
    lh("image-rendering", "auto", true, LonghandKind::Keyword),
    lh("isolation", "auto", false, LonghandKind::Keyword),
    lh(
        "justify-content",
        "flex-start",
        false,
        LonghandKind::Keyword,
    ),
    lh("justify-items", "normal", false, LonghandKind::Keyword),
    lh("justify-self", "auto", false, LonghandKind::Keyword),
    lh("left", "auto", false, LonghandKind::LengthOrAuto),
    lh("letter-spacing", "normal", true, LonghandKind::Length),
    lh("line-break", "auto", true, LonghandKind::Keyword),
    lh("line-height", "normal", true, LonghandKind::Raw),
    lh("list-style-image", "none", true, LonghandKind::Raw),
    lh(
        "list-style-position",
        "outside",
        true,
        LonghandKind::Keyword,
    ),
    lh("list-style-type", "disc", true, LonghandKind::Keyword),
    lh("margin-bottom", "0px", false, LonghandKind::LengthOrAuto),
    lh("margin-left", "0px", false, LonghandKind::LengthOrAuto),
    lh("margin-right", "0px", false, LonghandKind::LengthOrAuto),
    lh("margin-top", "0px", false, LonghandKind::LengthOrAuto),
    lh("mask-image", "none", false, LonghandKind::Raw),
    lh("max-height", "none", false, LonghandKind::LengthOrNone),
    lh("max-width", "none", false, LonghandKind::LengthOrNone),
    lh("min-height", "auto", false, LonghandKind::LengthOrAuto),
    lh("min-width", "auto", false, LonghandKind::LengthOrAuto),
    lh("mix-blend-mode", "normal", false, LonghandKind::Keyword),
    lh("object-fit", "fill", false, LonghandKind::Keyword),
    lh("object-position", "50% 50%", false, LonghandKind::Raw),
    lh("offset-path", "none", false, LonghandKind::Raw),
    lh("opacity", "1", false, LonghandKind::Number),
    lh("order", "0", false, LonghandKind::Number),
    lh("orphans", "2", true, LonghandKind::Number),
    lh("outline-color", "rgb(0, 0, 0)", false, LonghandKind::Color),
    lh("outline-offset", "0px", false, LonghandKind::Length),
    lh("outline-style", "none", false, LonghandKind::Keyword),
    lh("outline-width", "0px", false, LonghandKind::Length),
    lh("overflow-anchor", "auto", false, LonghandKind::Keyword),
    lh("overflow-wrap", "normal", true, LonghandKind::Keyword),
    lh("overflow-x", "visible", false, LonghandKind::Keyword),
    lh("overflow-y", "visible", false, LonghandKind::Keyword),
    lh(
        "overscroll-behavior-x",
        "auto",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "overscroll-behavior-y",
        "auto",
        false,
        LonghandKind::Keyword,
    ),
    lh("padding-bottom", "0px", false, LonghandKind::Length),
    lh("padding-left", "0px", false, LonghandKind::Length),
    lh("padding-right", "0px", false, LonghandKind::Length),
    lh("padding-top", "0px", false, LonghandKind::Length),
    lh("perspective", "none", false, LonghandKind::LengthOrNone),
    lh("perspective-origin", "50% 50%", false, LonghandKind::Raw),
    lh("pointer-events", "auto", true, LonghandKind::Keyword),
    lh("position", "static", false, LonghandKind::Keyword),
    lh("resize", "none", false, LonghandKind::Keyword),
    lh("right", "auto", false, LonghandKind::LengthOrAuto),
    lh("rotate", "none", false, LonghandKind::Raw),
    lh("row-gap", "0px", false, LonghandKind::LengthOrAuto),
    lh("scale", "none", false, LonghandKind::Raw),
    lh("scroll-behavior", "auto", false, LonghandKind::Keyword),
    lh("scroll-margin-top", "0px", false, LonghandKind::Length),
    lh(
        "scroll-padding-top",
        "auto",
        false,
        LonghandKind::LengthOrAuto,
    ),
    lh("scroll-snap-align", "none", false, LonghandKind::Keyword),
    lh("scroll-snap-type", "none", false, LonghandKind::Keyword),
    lh("scrollbar-color", "auto", true, LonghandKind::Raw),
    lh("scrollbar-width", "auto", false, LonghandKind::Keyword),
    lh("tab-size", "8", true, LonghandKind::Raw),
    lh("table-layout", "auto", false, LonghandKind::Keyword),
    lh("text-align", "start", true, LonghandKind::Keyword),
    lh("text-align-last", "auto", true, LonghandKind::Keyword),
    lh(
        "text-decoration-color",
        "rgb(0, 0, 0)",
        false,
        LonghandKind::Color,
    ),
    lh("text-decoration-line", "none", false, LonghandKind::Keyword),
    lh(
        "text-decoration-style",
        "solid",
        false,
        LonghandKind::Keyword,
    ),
    lh(
        "text-decoration-thickness",
        "auto",
        false,
        LonghandKind::LengthOrAuto,
    ),
    lh("text-indent", "0px", true, LonghandKind::Length),
    lh("text-overflow", "clip", false, LonghandKind::Keyword),
    lh("text-rendering", "auto", true, LonghandKind::Keyword),
    lh("text-shadow", "none", true, LonghandKind::Raw),
    lh("text-transform", "none", true, LonghandKind::Keyword),
    lh(
        "text-underline-offset",
        "auto",
        true,
        LonghandKind::LengthOrAuto,
    ),
    lh(
        "text-underline-position",
        "auto",
        true,
        LonghandKind::Keyword,
    ),
    lh("top", "auto", false, LonghandKind::LengthOrAuto),
    lh("touch-action", "auto", false, LonghandKind::Keyword),
    lh("transform", "none", false, LonghandKind::Transform),
    lh("transform-origin", "50% 50%", false, LonghandKind::Raw),
    lh("transform-style", "flat", false, LonghandKind::Keyword),
    lh("transition-delay", "0s", false, LonghandKind::Raw),
    lh("transition-duration", "0s", false, LonghandKind::Raw),
    lh("transition-property", "all", false, LonghandKind::Raw),
    lh(
        "transition-timing-function",
        "ease",
        false,
        LonghandKind::Raw,
    ),
    lh("translate", "none", false, LonghandKind::Raw),
    lh("unicode-bidi", "normal", false, LonghandKind::Keyword),
    lh("user-select", "auto", true, LonghandKind::Keyword),
    lh("vertical-align", "baseline", false, LonghandKind::Raw),
    lh("visibility", "visible", true, LonghandKind::Keyword),
    lh("white-space", "normal", true, LonghandKind::Keyword),
    lh("widows", "2", true, LonghandKind::Number),
    lh("width", "auto", false, LonghandKind::LengthOrAuto),
    lh("will-change", "auto", false, LonghandKind::Raw),
    lh("word-break", "normal", true, LonghandKind::Keyword),
    lh("word-spacing", "0px", true, LonghandKind::Length),
    lh("writing-mode", "horizontal-tb", true, LonghandKind::Keyword),
    lh("z-index", "auto", false, LonghandKind::Raw),
    lh("zoom", "1", true, LonghandKind::Number),
];

/// Look up a longhand property by canonical kebab-case name in `O(log n)`.
#[must_use]
pub fn lookup_longhand(name: &str) -> Option<(usize, &'static LonghandDef)> {
    let idx = LONGHAND_PROPERTIES
        .binary_search_by_key(&name, |def| def.name)
        .ok()?;
    Some((idx, LONGHAND_PROPERTIES.get(idx)?))
}

/// Look up a longhand table index by canonical kebab-case name in `O(log n)`.
#[must_use]
pub(super) fn lookup_longhand_id(name: &str) -> Option<u16> {
    let idx = LONGHAND_PROPERTIES
        .binary_search_by_key(&name, |def| def.name)
        .ok()?;
    u16::try_from(idx).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longhand_table_is_strictly_sorted_and_unique() {
        assert_eq!(LONGHAND_PROPERTIES.len(), 201);
        for pair in LONGHAND_PROPERTIES.windows(2) {
            assert!(
                pair[0].name < pair[1].name,
                "table not strictly sorted: {} vs {}",
                pair[0].name,
                pair[1].name
            );
            assert!(
                !pair[0].initial.is_empty(),
                "empty initial for {}",
                pair[0].name
            );
        }
        assert!(
            !LONGHAND_PROPERTIES
                .last()
                .expect("non-empty")
                .initial
                .is_empty()
        );
    }

    #[test]
    fn lookup_longhand_finds_entries_and_misses_unknowns() {
        let (idx, def) = lookup_longhand("color").expect("color");
        assert!(def.inherited);
        assert_eq!(LONGHAND_PROPERTIES.get(idx), Some(def));
        assert!(lookup_longhand("not-a-real-property").is_none());
    }
}
