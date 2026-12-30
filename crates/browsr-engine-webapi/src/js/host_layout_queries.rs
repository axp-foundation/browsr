//! Pure synchronous layout query trait decoupling WebAPI bindings from layout internals.

use crate::css::Display;

/// Viewport-relative axis-aligned rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LayoutRect {
    /// Left edge in CSS pixels.
    pub x: f32,
    /// Top edge in CSS pixels.
    pub y: f32,
    /// Width in CSS pixels.
    pub width: f32,
    /// Height in CSS pixels.
    pub height: f32,
}

/// Element `offset*` metrics relative to its nearest positioned ancestor (`offsetParent`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OffsetMetricsDto {
    /// Vertical distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_top: f32,
    /// Horizontal distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_left: f32,
    /// Border-box width in CSS pixels.
    pub offset_width: f32,
    /// Border-box height in CSS pixels.
    pub offset_height: f32,
    /// Slot index of the nearest positioned ancestor, if any.
    pub offset_parent_slot: Option<u32>,
}

/// Element `client*` metrics describing border width and inner padding-box dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClientMetricsDto {
    /// Top border thickness in CSS pixels.
    pub client_top: f32,
    /// Left border thickness in CSS pixels.
    pub client_left: f32,
    /// Inner width excluding borders in CSS pixels.
    pub client_width: f32,
    /// Inner height excluding borders in CSS pixels.
    pub client_height: f32,
}

/// Element `scroll*` metrics describing scrollable content dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollMetricsDto {
    /// Scrollable width in CSS pixels (at least `client_width`).
    pub scroll_width: f32,
    /// Scrollable height in CSS pixels (at least `client_height`).
    pub scroll_height: f32,
}

/// Lightweight computed style summary returned across the synchronous layout query seam.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyleSummary {
    /// Resolved CSS `display` keyword.
    pub display: Display,
    /// Computed `font-size` in CSS pixels.
    pub font_size_px: f32,
    /// Computed `opacity` in `[0.0, 1.0]`.
    pub opacity: f32,
    /// Optional computed `display` string when distinct from the enum variant.
    pub display_computed: Option<String>,
}

/// Narrow synchronous interface through which JS/WebAPI bindings query style and layout state.
///
/// The engine coordinator owns the concrete implementation so WebAPI code never imports layout
/// box-tree internals directly.
pub trait HostLayoutQueries {
    /// Recompute dirty styles and layout before servicing a geometry query.
    fn flush_styles_and_layout(&mut self);

    /// Return the viewport-relative border box (`getBoundingClientRect`) for `slot`.
    fn bounding_client_rect(&mut self, slot: u32) -> Option<LayoutRect>;

    /// Return per-fragment client rectangles (`getClientRects`) for `slot`.
    fn client_rects(&mut self, slot: u32) -> Vec<LayoutRect>;

    /// Return `offsetTop`, `offsetLeft`, `offsetWidth`, `offsetHeight`, and `offsetParent`.
    fn offset_metrics(&mut self, slot: u32) -> Option<OffsetMetricsDto>;

    /// Return `clientTop`, `clientLeft`, `clientWidth`, and `clientHeight`.
    fn client_metrics(&mut self, slot: u32) -> Option<ClientMetricsDto>;

    /// Return `scrollWidth` and `scrollHeight`.
    fn scroll_metrics(&mut self, slot: u32) -> Option<ScrollMetricsDto>;

    /// Return a compact computed style summary for `slot`.
    fn computed_style_summary(&mut self, slot: u32) -> Option<ComputedStyleSummary>;

    /// Hit-test `(x, y)` in viewport CSS pixels and return `(slot_index, offset)`.
    fn caret_position_from_point(&mut self, x: f32, y: f32) -> Option<(u32, usize)>;

    /// Extract rendered `innerText` for the subtree rooted at `slot`.
    fn inner_text(&mut self, slot: u32) -> Option<String>;
}
