//! Layout geometry, paint-ordered box records, and stacking-context hit testing.

use axp_browser_ipc::{MAX_NODES_PER_PATCH, WireGeometryScrollDelta};

use crate::css::{
    BorderRadii, BorderSides, BoxShadow, Color, ComputedStyle, LinearGradient, MaskSpec, Outline,
    TextDecoration, Transform2D,
};
use crate::raster::render_boxes_rgba;

/// Sentinel index in [`LayoutTree::by_slot`] marking a slot with no laid-out box.
const ABSENT_BOX_INDEX: u32 = u32::MAX;

/// Viewport dimensions and scroll offset in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Viewport width in CSS pixels.
    pub width: f32,
    /// Viewport height in CSS pixels.
    pub height: f32,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

/// Axis-aligned rectangle in document CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Rectangle width.
    pub width: f32,
    /// Rectangle height.
    pub height: f32,
}

impl Rect {
    /// Return `true` when `(px, py)` lies within `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.x + self.width
            && py >= self.y
            && py < self.y + self.height
    }

    /// Intersect this rectangle with `other`, returning `None` if disjoint or empty.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width).min(other.x + other.width);
        let y1 = (self.y + self.height).min(other.y + other.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }

    /// Convert to `[x, y, width, height]`.
    #[must_use]
    pub fn to_array(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    /// Return the smallest bounding rectangle covering both `self` and `other`.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.width).max(other.x + other.width);
        let y1 = (self.y + self.height).max(other.y + other.height);
        Self {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        }
    }
}

/// Stacking layer separating normal flow from top-layer dialogs and popovers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HitLayer {
    /// Normal document stacking layers.
    Normal,
    /// Top-layer modal `<dialog open>` and `[popover]` surfaces.
    TopLayer,
}

/// Single positioned text run inside an inline formatting context.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineRun {
    /// Source DOM text slot index (used to resolve element font family/weight/italic).
    pub slot_index: u32,
    /// Exact normalized text slice painted for this run on its line.
    pub text: String,
    /// Horizontal offset relative to the owning `LayoutBox`'s `bounds.x`.
    pub x: f32,
    /// Vertical offset (line top) relative to the owning `LayoutBox`'s `bounds.y`.
    pub y: f32,
    /// Measured horizontal advance width in CSS pixels.
    pub width: f32,
    /// Line height in CSS pixels.
    pub height: f32,
    /// Optional inline highlight background fill color.
    pub background: Option<Color>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Inherited font size in CSS pixels.
    pub font_size: f32,
    /// Inherited font weight (`100..=900`).
    pub font_weight: u16,
    /// Inherited italic/oblique flag.
    pub font_italic: bool,
    /// Inherited font stretch percentage.
    pub font_stretch: f32,
    /// Effective opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
    /// Effective text decoration (including ancestor inline/link propagation).
    pub text_decoration: TextDecoration,
}

/// Per-line rectangle emitted for an inline element box.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InlineElementFragment {
    /// Source DOM element slot index.
    pub dom_slot: u32,
    /// Per-line box rectangle relative to the owning `LayoutBox`'s `bounds`.
    pub rect: Rect,
}

/// Rare visual paint effects boxed lazily onto [`LayoutBox`].
///
/// Only allocated when at least one of `background_gradient`, `box_shadow`,
/// non-zero `border_radii`, a non-identity `transform`, `inline_runs`, or
/// `inline_fragments` is present.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoxPaintEffects {
    /// Optional `linear-gradient(...)` background fill.
    pub background_gradient: Option<LinearGradient>,
    /// Multi-layer `box-shadow` list (outer and `inset`).
    pub box_shadows: Vec<BoxShadow>,
    /// Per-side borders (`top`, `right`, `bottom`, `left`).
    pub border_sides: BorderSides,
    /// CSS `outline` and `outline-offset`.
    pub outline: Outline,
    /// Per-corner elliptical border radii in CSS pixels.
    pub border_radii: BorderRadii,
    /// Parsed 2D `transform` (`translate` / `scale`).
    pub transform: Transform2D,
    /// Optional CSS `mask-image` specification (retained for pseudo-elements).
    pub mask_image: Option<Box<MaskSpec>>,
    /// Optional SVG `<clipPath>` hit-test region in document coordinates.
    pub clip_shapes: Option<crate::svg::SvgClipRegion>,
    /// Positioned inline text runs owned by this container box.
    pub inline_runs: Vec<InlineRun>,
    /// Per-line rectangles for inline elements laid out inside this container box.
    pub inline_fragments: Vec<InlineElementFragment>,
}

impl BoxPaintEffects {
    /// Move the text of the box by `(dx, dy)`.
    pub(super) fn move_text(&mut self, dx: f32, dy: f32) {
        for run in &mut self.inline_runs {
            run.x += dx;
            run.y += dy;
        }
        for part in &mut self.inline_fragments {
            part.rect.x += dx;
            part.rect.y += dy;
        }
    }

    /// Build boxed paint effects from `style`, returning `None` when all effects are absent/default.
    #[must_use]
    pub fn from_style(style: &ComputedStyle) -> Option<Box<Self>> {
        let has_effects = style.background_gradient.is_some()
            || !style.box_shadows.is_empty()
            || style.box_shadow.is_some()
            || style.border_sides.used_widths().iter().any(|&w| w > 0.0)
            || style.outline.is_visible()
            || !style.border_radii.is_zero()
            || !style.transform.is_identity()
            || style.mask_image.as_ref().is_some_and(|m| m.has_image());
        has_effects.then(|| {
            let box_shadows = if !style.box_shadows.is_empty() {
                style.box_shadows.clone()
            } else {
                style.box_shadow.into_iter().collect()
            };
            Box::new(Self {
                background_gradient: style.background_gradient.clone(),
                box_shadows,
                border_sides: style.border_sides,
                outline: style.outline,
                border_radii: style.border_radii,
                transform: style.transform,
                mask_image: style.mask_image.clone(),
                clip_shapes: None,
                inline_runs: Vec::new(),
                inline_fragments: Vec::new(),
            })
        })
    }
}

/// Laid-out box stored in paint order inside `LayoutTree`.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    /// Slab slot index.
    pub slot_index: u32,
    /// Slab slot generation.
    pub slot_generation: u32,
    /// Parent layout box slot index, if any.
    pub parent_slot: Option<u32>,
    /// Nearest positioned ancestor slot index (`offsetParent`), if any.
    pub offset_parent_slot: Option<u32>,
    /// Document-space border box bounds.
    pub bounds: Rect,
    /// Optional ancestor `overflow: hidden` clip rectangle.
    pub clip_rect: Option<Rect>,
    /// Stacking layer (`Normal` or `TopLayer`).
    pub layer: HitLayer,
    /// Effective stacking context `z-index`.
    pub z_index: i32,
    /// Ascending paint order assigned during tree walk.
    pub paint_order: u32,
    /// Whether `visibility` is `Visible`.
    pub visible: bool,
    /// Whether `pointer-events: none` excludes this box from hit testing.
    pub pointer_events_none: bool,
    /// Whether this box represents a raw text node (excluded from direct hit-test targeting).
    pub is_text: bool,
    /// Whether this box represents a generated `::before`, `::after`, or `::marker` pseudo-element.
    pub is_pseudo: bool,
    /// Whether this box is `disabled` or lies inside an `inert` subtree.
    pub inert_or_disabled: bool,
    /// Whether this box holds password or `-webkit-text-security` content requiring redaction.
    pub is_sensitive: bool,
    /// Whether `position: sticky` clamped this box.
    pub is_sticky: bool,
    /// Whether `position: fixed` anchored this box to the viewport.
    pub is_fixed: bool,
    /// Optional background fill color.
    pub background: Option<Color>,
    /// Inherited text foreground color.
    pub color: Option<Color>,
    /// Optional border stroke color.
    pub border_color: Option<Color>,
    /// Uniform border stroke width in CSS pixels.
    pub border_width: f32,
    /// Uniform border corner radius in CSS pixels.
    pub border_radius: f32,
    /// Inherited font size in CSS pixels.
    pub font_size: f32,
    /// Effective opacity clamped to `0.0..=1.0`.
    pub opacity: f32,
    /// Optional boxed rare paint effects (`None` when gradient, shadow, radii, and transform are absent/default).
    pub effects: Option<Box<BoxPaintEffects>>,
}

impl LayoutBox {
    /// Return the optional `linear-gradient(...)` background fill.
    #[must_use]
    pub fn background_gradient(&self) -> Option<&LinearGradient> {
        self.effects
            .as_deref()
            .and_then(|e| e.background_gradient.as_ref())
    }

    /// Return the optional primary `box-shadow`.
    #[must_use]
    pub fn box_shadow(&self) -> Option<BoxShadow> {
        self.effects
            .as_deref()
            .and_then(|e| e.box_shadows.first().copied())
    }

    /// Return all `box-shadow` layers (outer and `inset`).
    #[must_use]
    pub fn box_shadows(&self) -> &[BoxShadow] {
        self.effects
            .as_deref()
            .map_or(&[], |e| e.box_shadows.as_slice())
    }

    /// Return per-side borders if paint effects are attached.
    #[must_use]
    pub fn border_sides(&self) -> Option<BorderSides> {
        self.effects.as_deref().map(|e| e.border_sides)
    }

    /// Return the box `outline` (default hidden when unset).
    #[must_use]
    pub fn outline(&self) -> Outline {
        self.effects
            .as_deref()
            .map_or_else(Outline::default, |e| e.outline)
    }

    /// Return the per-corner border radii (zero when no paint effects are set).
    #[must_use]
    pub fn border_radii(&self) -> BorderRadii {
        self.effects
            .as_deref()
            .map_or_else(BorderRadii::default, |e| e.border_radii)
    }

    /// Return the parsed 2D `transform` (identity when no paint effects are set).
    #[must_use]
    pub fn transform(&self) -> Transform2D {
        self.effects
            .as_deref()
            .map_or_else(Transform2D::default, |e| e.transform)
    }

    /// Return the optional CSS `mask-image` specification stored on this box.
    #[must_use]
    pub fn mask_image(&self) -> Option<&MaskSpec> {
        self.effects
            .as_deref()
            .and_then(|e| e.mask_image.as_deref())
    }

    /// Return positioned inline text runs owned by this container box.
    #[must_use]
    pub fn inline_runs(&self) -> &[InlineRun] {
        self.effects
            .as_deref()
            .map_or(&[], |e| e.inline_runs.as_slice())
    }

    /// Return mutable positioned inline text runs owned by this container box.
    pub(crate) fn inline_runs_mut(&mut self) -> &mut [InlineRun] {
        self.effects
            .as_deref_mut()
            .map_or(&mut [], |e| e.inline_runs.as_mut_slice())
    }

    /// Return per-line inline element fragments owned by this container box.
    #[must_use]
    pub fn inline_fragments(&self) -> &[InlineElementFragment] {
        self.effects
            .as_deref()
            .map_or(&[], |e| e.inline_fragments.as_slice())
    }

    /// Return `true` when `(x, y)` passes any attached SVG `<clipPath>` hit-test region.
    #[must_use]
    pub fn clip_shapes_contain(&self, x: f32, y: f32) -> bool {
        self.effects
            .as_deref()
            .and_then(|e| e.clip_shapes.as_ref())
            .is_none_or(|region| region.contains(x, y))
    }
}

/// Result of a stacking-context hit test at a document coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTestOutcome {
    /// Hit landed on a live, interactive box.
    Hit {
        /// Slot index of the hit box.
        slot_index: u32,
    },
    /// Hit landed on an `inert` or `disabled` box, blocking click-through.
    BlockedByInert {
        /// Slot index of the blocking inert or disabled box.
        slot_index: u32,
    },
    /// No visible, pointer-event-eligible box covered the point.
    Miss,
}

/// Flat parent-to-child box index built lazily for `scroll_metrics`.
#[derive(Debug, Clone, Default)]
pub(super) struct ChildIndex {
    first_child: Vec<u32>,
    next_sibling: Vec<u32>,
}

impl ChildIndex {
    fn build(boxes: &[LayoutBox], slot_len: usize) -> Self {
        let mut first_child = vec![ABSENT_BOX_INDEX; slot_len];
        let mut next_sibling = vec![ABSENT_BOX_INDEX; boxes.len()];
        for (idx, item) in boxes.iter().enumerate() {
            let Some(parent) = item.parent_slot else {
                continue;
            };
            let Ok(box_idx) = u32::try_from(idx) else {
                continue;
            };
            if let Some(head) = first_child.get_mut(parent as usize) {
                next_sibling[idx] = *head;
                *head = box_idx;
            }
        }
        Self {
            first_child,
            next_sibling,
        }
    }

    pub(super) fn first_child(&self, parent_slot: u32) -> Option<usize> {
        let &idx = self.first_child.get(parent_slot as usize)?;
        (idx != ABSENT_BOX_INDEX).then_some(idx as usize)
    }

    pub(super) fn next_sibling(&self, box_idx: usize) -> Option<usize> {
        let &idx = self.next_sibling.get(box_idx)?;
        (idx != ABSENT_BOX_INDEX).then_some(idx as usize)
    }
}

/// An element that scrolls its content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollArea {
    /// Scroll offset, within the limits.
    pub(crate) offset: (f32, f32),
    /// Smallest horizontal offset. It is below zero when the content starts at the right.
    pub(crate) min_x: f32,
    /// Largest offset.
    pub(crate) max: (f32, f32),
    /// Padding box, relative to the border box.
    pub(crate) port: Rect,
    /// Axes that can scroll at all.
    pub(crate) axes: (bool, bool),
    /// Width and height of the content.
    pub(crate) content: (f32, f32),
    /// Axes that the user can scroll. Scripts can scroll both.
    pub(crate) user: (bool, bool),
    /// Axes on which the area around this one scrolls when this one is at its end.
    pub(crate) chains: (bool, bool),
}

impl ScrollArea {
    /// Return what the area shows when its border box stands at `(x, y)`.
    pub(crate) fn scrolled_at(&self, (x, y): (f32, f32)) -> super::scroll_bars::Scrolled {
        super::scroll_bars::Scrolled {
            port: Rect {
                x: x + self.port.x,
                y: y + self.port.y,
                ..self.port
            },
            offset: self.offset,
            min: (self.min_x, 0.0),
            max: self.max,
        }
    }

    /// Return `to` within the limits.
    pub(crate) fn clamp(&self, to: (f32, f32)) -> (f32, f32) {
        (
            to.0.clamp(self.min_x, self.max.0),
            to.1.clamp(0.0, self.max.1),
        )
    }
}

/// Computed layout tree sorted in paint order.
#[derive(Debug, Clone, Default)]
pub struct LayoutTree {
    viewport: Viewport,
    boxes: Vec<LayoutBox>,
    by_slot: Vec<u32>,
    inline_fragments: std::collections::HashMap<u32, Vec<Rect>>,
    child_index: std::sync::OnceLock<ChildIndex>,
    calc_size_resolved: std::collections::HashMap<(u32, bool), f32>,
    scroll_areas: std::collections::HashMap<u32, ScrollArea>,
    reach: (f32, f32),
    page_user_axes: (bool, bool),
    scroll_end_margins: crate::opentype_cache::FxHashMap<u32, f32>,
    scroll_overflow_heights: crate::opentype_cache::FxHashMap<u32, f32>,
}

impl LayoutTree {
    pub(crate) fn new(viewport: Viewport, boxes: Vec<LayoutBox>, slot_capacity: usize) -> Self {
        let max_slot = boxes
            .iter()
            .map(|b| b.slot_index as usize)
            .max()
            .map_or(0, |m| m.saturating_add(1));
        let len = slot_capacity.max(max_slot);
        let mut by_slot = vec![ABSENT_BOX_INDEX; len];
        for (idx, b) in boxes.iter().enumerate() {
            if !b.is_pseudo
                && let Ok(box_idx) = u32::try_from(idx)
                && box_idx != ABSENT_BOX_INDEX
                && let Some(entry) = by_slot.get_mut(b.slot_index as usize)
                && *entry == ABSENT_BOX_INDEX
            {
                *entry = box_idx;
            }
        }
        Self {
            viewport,
            boxes,
            by_slot,
            inline_fragments: std::collections::HashMap::new(),
            child_index: std::sync::OnceLock::new(),
            calc_size_resolved: std::collections::HashMap::new(),
            scroll_areas: std::collections::HashMap::new(),
            reach: (0.0, 0.0),
            page_user_axes: (true, true),
            scroll_end_margins: crate::opentype_cache::FxHashMap::default(),
            scroll_overflow_heights: crate::opentype_cache::FxHashMap::default(),
        }
    }

    /// Attach the scrolling elements, how far the boxes reach, and the axes of the page that the
    /// user can scroll.
    pub(super) fn with_scrolling(
        mut self,
        scroll_areas: std::collections::HashMap<u32, ScrollArea>,
        reach: (f32, f32),
        page_user_axes: (bool, bool),
    ) -> Self {
        self.scroll_areas = scroll_areas;
        self.reach = reach;
        self.page_user_axes = page_user_axes;
        self
    }

    /// Return the scroll limits of the element `slot`. Return `None` when it never scrolls.
    pub(crate) fn scroll_area(&self, slot: u32) -> Option<&ScrollArea> {
        self.scroll_areas.get(&slot)
    }

    /// Return all elements that scroll.
    pub(crate) fn scroll_areas(&self) -> impl Iterator<Item = (u32, &ScrollArea)> {
        self.scroll_areas.iter().map(|(&slot, area)| (slot, area))
    }

    /// Return the right and bottom edge of the visible boxes in the page.
    pub(crate) fn reach(&self) -> (f32, f32) {
        self.reach
    }

    /// Return the axes on which the user can scroll the page.
    pub(crate) fn page_user_axes(&self) -> (bool, bool) {
        self.page_user_axes
    }

    /// Return the scrolling elements that move `slot`, from inner to outer, with `slot` itself.
    pub(crate) fn scroll_areas_around(&self, slot: u32) -> Vec<(u32, ScrollArea)> {
        let mut around = Vec::new();
        if self.scroll_areas.is_empty() {
            return around;
        }
        let mut next = Some(slot);
        for _ in 0..self.boxes.len() {
            let Some(slot) = next else {
                break;
            };
            if let Some(area) = self.scroll_areas.get(&slot) {
                around.push((slot, *area));
            }
            // A box that is fixed to the window does not move with the areas around it.
            next = self
                .get(slot)
                .filter(|b| !b.is_fixed)
                .and_then(|b| b.parent_slot)
                .filter(|&p| p != slot);
        }
        around
    }

    pub(super) fn with_scroll_overflow_heights(
        mut self,
        heights: crate::opentype_cache::FxHashMap<u32, f32>,
    ) -> Self {
        self.scroll_overflow_heights = heights;
        self
    }

    pub(super) fn scroll_overflow_height(&self, slot: u32) -> f32 {
        self.scroll_overflow_heights
            .get(&slot)
            .copied()
            .unwrap_or(0.0)
    }

    pub(super) fn set_scroll_end_margins(
        &mut self,
        margins: crate::opentype_cache::FxHashMap<u32, f32>,
    ) {
        self.scroll_end_margins = margins;
    }

    pub(super) fn scroll_end_margin(&self, slot: u32) -> f32 {
        self.scroll_end_margins.get(&slot).copied().unwrap_or(0.0)
    }

    pub(super) fn with_inline_fragments(
        mut self,
        inline_fragments: std::collections::HashMap<u32, Vec<Rect>>,
    ) -> Self {
        self.inline_fragments = inline_fragments;
        self
    }

    /// Return the per-line document-space fragments for an inline element `slot_index`.
    #[must_use]
    pub fn inline_fragments(&self, slot_index: u32) -> &[Rect] {
        self.inline_fragments
            .get(&slot_index)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn child_index(&self) -> &ChildIndex {
        self.child_index
            .get_or_init(|| ChildIndex::build(&self.boxes, self.by_slot.len()))
    }

    /// Attach exact unrounded `calc-size()` resolved pixel values keyed by `(slot, horizontal)`.
    #[allow(dead_code)]
    pub(super) fn with_calc_size_resolved(
        mut self,
        calc_size_resolved: std::collections::HashMap<(u32, bool), f32>,
    ) -> Self {
        self.calc_size_resolved = calc_size_resolved;
        self
    }

    /// Return the unrounded resolved `calc-size()` pixel value for `slot_index` on the given axis.
    #[must_use]
    pub fn calc_size_px(&self, slot_index: u32, horizontal: bool) -> Option<f32> {
        self.calc_size_resolved
            .get(&(slot_index, horizontal))
            .copied()
    }

    /// Return the viewport used to compute this layout tree.
    #[must_use]
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Return all laid-out boxes in ascending paint order.
    #[must_use]
    pub fn boxes(&self) -> &[LayoutBox] {
        &self.boxes
    }

    /// Return the `LayoutBox` for `slot_index` if rendered.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&LayoutBox> {
        let &box_idx = self.by_slot.get(slot_index as usize)?;
        if box_idx == ABSENT_BOX_INDEX {
            return None;
        }
        self.boxes.get(box_idx as usize)
    }

    /// Return the `LayoutBox` for `slot_index` if rendered.
    #[must_use]
    pub fn box_for_slot(&self, slot_index: u32) -> Option<&LayoutBox> {
        self.get(slot_index)
    }

    /// Return `[x, y, width, height]` bounds for `slot_index` if present in the layout tree.
    #[must_use]
    pub fn bounds(&self, slot_index: u32) -> Option<[f32; 4]> {
        self.get(slot_index).map(|b| b.bounds.to_array())
    }

    /// Return `true` when `slot_index` is laid out and `visible`.
    #[must_use]
    pub fn is_rendered(&self, slot_index: u32) -> bool {
        self.get(slot_index).is_some_and(|b| b.visible)
    }

    /// Hit-test `(x, y)` in reverse paint order (`TopLayer` > `Normal`, `z_index` desc, `paint_order` desc).
    #[must_use]
    pub fn hit_test_point(&self, x: f32, y: f32) -> HitTestOutcome {
        for b in self.boxes.iter().rev() {
            if !b.visible || b.pointer_events_none || b.is_text {
                continue;
            }
            if let Some(clip) = b.clip_rect
                && !clip.contains(x, y)
            {
                continue;
            }
            if !b.clip_shapes_contain(x, y) {
                continue;
            }
            if b.bounds.contains(x, y) {
                if b.inert_or_disabled {
                    return HitTestOutcome::BlockedByInert {
                        slot_index: b.slot_index,
                    };
                }
                return HitTestOutcome::Hit {
                    slot_index: b.slot_index,
                };
            }
        }
        HitTestOutcome::Miss
    }

    /// Emit bounded `WireGeometryScrollDelta` entries for the current viewport scroll state.
    #[must_use]
    pub fn geometry_scroll_deltas(
        &self,
        scroll_x: f32,
        scroll_y: f32,
    ) -> Vec<WireGeometryScrollDelta> {
        self.boxes
            .iter()
            .take(MAX_NODES_PER_PATCH)
            .map(|b| WireGeometryScrollDelta {
                slot_index: b.slot_index,
                slot_generation: b.slot_generation,
                scroll_x,
                scroll_y,
                bounds: b.bounds.to_array(),
            })
            .collect()
    }

    /// Render the visible viewport into an RGBA8 buffer capped at `(max_width, max_height)`.
    ///
    /// Sensitive boxes (`input[type=password]` and `-webkit-text-security`) are
    /// overwritten with opaque `[0x18, 0x18, 0x18, 0xFF]`.
    #[must_use]
    pub fn render_rgba(&self, max_width: u32, max_height: u32) -> (u32, u32, Vec<u8>) {
        render_boxes_rgba(&self.boxes, self.viewport, max_width, max_height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_box(slot_index: u32, width: f32, height: f32, is_pseudo: bool) -> LayoutBox {
        LayoutBox {
            slot_index,
            slot_generation: 0,
            parent_slot: None,
            offset_parent_slot: None,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            clip_rect: None,
            layer: HitLayer::Normal,
            z_index: 0,
            paint_order: 0,
            visible: true,
            pointer_events_none: false,
            is_text: false,
            is_pseudo,
            inert_or_disabled: false,
            is_sensitive: false,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: None,
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: 16.0,
            opacity: 1.0,
            effects: None,
        }
    }

    #[test]
    fn by_slot_keeps_first_non_pseudo_box() {
        let boxes = vec![
            test_box(7, 58.68, 50.40, false),
            test_box(7, 42.68, 18.40, false),
            test_box(8, 10.0, 10.0, true),
            test_box(8, 20.0, 20.0, false),
        ];
        let tree = LayoutTree::new(Viewport::default(), boxes, 16);
        let b7 = tree.box_for_slot(7).expect("slot 7 present");
        assert!((b7.bounds.width - 58.68).abs() < 1e-4);
        assert!((b7.bounds.height - 50.40).abs() < 1e-4);
        let b8 = tree.box_for_slot(8).expect("slot 8 present");
        assert!((b8.bounds.width - 20.0).abs() < 1e-4);
        assert!((b8.bounds.height - 20.0).abs() < 1e-4);
    }
}
