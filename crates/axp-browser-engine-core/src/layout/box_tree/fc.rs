//! Common formatting-context interface, float exclusion space, and `LayoutTree` bridge.

use crate::css::{ClearMode, ComputedStyle, Overflow, Position, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{
    BoxPaintEffects, HitLayer, InlineRun, LayoutBox, LayoutTree, Rect, Viewport,
};

use super::tree::{BoxId, BoxKind, BoxTree};

/// Available space along one axis supplied to a formatting context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AvailableSize {
    /// Fixed available space in CSS pixels.
    Definite(f32),
    /// Shrink to minimum content contribution.
    MinContent,
    /// Grow to maximum content contribution.
    MaxContent,
    /// Unconstrained space.
    Indefinite,
}

impl AvailableSize {
    /// Return the definite size in CSS pixels, if any.
    #[must_use]
    pub const fn to_definite(self) -> Option<f32> {
        match self {
            Self::Definite(px) => Some(px),
            Self::MinContent | Self::MaxContent | Self::Indefinite => None,
        }
    }

    /// Return the definite size or `fallback`.
    #[must_use]
    pub const fn unwrap_or(self, fallback: f32) -> f32 {
        match self {
            Self::Definite(px) => px,
            Self::MinContent | Self::MaxContent | Self::Indefinite => fallback,
        }
    }
}

/// Intrinsic or normal sizing mode for a formatting-context layout pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SizingMode {
    /// Normal layout pass.
    #[default]
    Normal,
    /// Compute minimum intrinsic content size.
    MinContent,
    /// Compute maximum intrinsic content size.
    MaxContent,
    /// Compute shrink-to-fit content size clamped to available space.
    FitContent,
}

/// Input constraints passed to every formatting context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConstraintSpace {
    /// Available inline width.
    pub available_width: AvailableSize,
    /// Available block height.
    pub available_height: AvailableSize,
    /// Percentage base for inline-axis lengths (`width`, `padding`, `margin`).
    pub pct_base_width: Option<f32>,
    /// Percentage base for block-axis lengths (`height`).
    pub pct_base_height: Option<f32>,
    /// Sizing mode (`Normal`, `MinContent`, `MaxContent`, `FitContent`).
    pub sizing_mode: SizingMode,
    /// Document viewport dimensions and scroll offset.
    pub viewport: Viewport,
}

impl ConstraintSpace {
    /// Build a normal-mode constraint space from definite viewport dimensions.
    #[must_use]
    pub const fn from_viewport(viewport: Viewport) -> Self {
        Self {
            available_width: AvailableSize::Definite(viewport.width),
            available_height: AvailableSize::Definite(viewport.height),
            pct_base_width: Some(viewport.width),
            pct_base_height: Some(viewport.height),
            sizing_mode: SizingMode::Normal,
            viewport,
        }
    }

    /// Derive a child constraint space with definite width and optional definite height.
    #[must_use]
    pub const fn for_child(&self, width: f32, height: Option<f32>) -> Self {
        Self {
            available_width: AvailableSize::Definite(width),
            available_height: match height {
                Some(h) => AvailableSize::Definite(h),
                None => AvailableSize::Indefinite,
            },
            pct_base_width: Some(width),
            pct_base_height: height,
            sizing_mode: SizingMode::Normal,
            viewport: self.viewport,
        }
    }
}

/// Placed child fragment relative to its parent's border box.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedChild {
    /// Box id in the [`BoxTree`].
    pub box_id: BoxId,
    /// Horizontal offset relative to parent border-box left edge.
    pub x: f32,
    /// Vertical offset relative to parent border-box top edge.
    pub y: f32,
    /// Laid-out child fragment.
    pub fragment: Fragment,
}

/// Output geometry produced by any formatting context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    /// Border-box width in CSS pixels.
    pub width: f32,
    /// Border-box height in CSS pixels.
    pub height: f32,
    /// First baseline offset from border-box top edge, if any.
    pub baseline: Option<f32>,
    /// Maximum horizontal overflow extent relative to border-box left edge.
    pub overflow_width: f32,
    /// Maximum vertical overflow extent relative to border-box top edge.
    pub overflow_height: f32,
    /// Collapsed top margin propagated out of this fragment.
    pub margin_collapsed_top: f32,
    /// Collapsed bottom margin propagated out of this fragment.
    pub margin_collapsed_bottom: f32,
    /// Positioned inline text runs owned directly by this fragment.
    pub inline_runs: Vec<InlineRun>,
    /// Placed child fragments.
    pub children: Vec<PlacedChild>,
}

/// Physical side of an active float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSide {
    /// Float anchored to the left edge.
    Left,
    /// Float anchored to the right edge.
    Right,
}

/// Exclusion rectangle stored in [`FloatSpace`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatRect {
    /// Left coordinate in BFC content space.
    pub x: f32,
    /// Top coordinate in BFC content space.
    pub y: f32,
    /// Margin-box width in CSS pixels.
    pub width: f32,
    /// Margin-box height in CSS pixels.
    pub height: f32,
    /// Physical float side.
    pub side: FloatSide,
}

impl FloatRect {
    /// Bottom edge coordinate (`y + height`).
    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Right edge coordinate (`x + width`).
    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }
}

/// Active left/right float exclusion list for a Block Formatting Context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FloatSpace {
    floats: Vec<FloatRect>,
}

impl FloatSpace {
    /// Create an empty float exclusion list.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `true` when no floats are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.floats.is_empty()
    }

    /// Record a placed float rectangle.
    pub fn push(&mut self, rect: FloatRect) {
        self.floats.push(rect);
    }

    /// Return all recorded float rectangles.
    #[must_use]
    pub fn floats(&self) -> &[FloatRect] {
        &self.floats
    }

    /// Advance `y` below active floats matching `clear`.
    #[must_use]
    pub fn clear_y(&self, clear: ClearMode, y: f32, is_rtl: bool) -> f32 {
        let (clr_left, clr_right) = clear.resolve_physical(is_rtl);
        if !clr_left && !clr_right {
            return y;
        }
        y.max(self.max_bottom(clr_left, clr_right))
    }

    /// Return the lowest bottom edge among floats matching `left` / `right`.
    #[must_use]
    pub fn max_bottom(&self, left: bool, right: bool) -> f32 {
        let mut bottom = 0.0f32;
        for f in &self.floats {
            let matches =
                (left && f.side == FloatSide::Left) || (right && f.side == FloatSide::Right);
            if matches && f.bottom() > bottom {
                bottom = f.bottom();
            }
        }
        bottom
    }

    /// Return the lowest bottom edge among all active floats.
    #[must_use]
    pub fn max_any_bottom(&self) -> f32 {
        self.max_bottom(true, true)
    }

    /// Return `(left_edge, right_edge)` available inside `[0.0, container_w]` for vertical band `[y, y + height)`.
    #[must_use]
    pub fn band_edges(&self, y: f32, height: f32, container_w: f32) -> (f32, f32) {
        let band_bottom = y + height.max(0.001);
        let mut left = 0.0f32;
        let mut right = container_w.max(0.0);
        for f in &self.floats {
            if f.y < band_bottom && f.bottom() > y {
                match f.side {
                    FloatSide::Left => left = left.max(f.right()),
                    FloatSide::Right => right = right.min(f.x),
                }
            }
        }
        (left, right.max(left))
    }

    /// Find the highest `(x, y)` position `>= start_y` where a float of `(w, h)` fits inside `container_w`.
    #[must_use]
    pub fn place_float(
        &self,
        side: FloatSide,
        start_y: f32,
        w: f32,
        h: f32,
        container_w: f32,
    ) -> (f32, f32) {
        let mut y = start_y;
        let max_iters = self.floats.len().saturating_add(1);
        for _ in 0..max_iters {
            let (left, right) = self.band_edges(y, h, container_w);
            if right - left >= w || (left <= 0.0 && right >= container_w) {
                let x = match side {
                    FloatSide::Left => left,
                    FloatSide::Right => (right - w).max(left),
                };
                return (x, y);
            }
            let next_y = self
                .floats
                .iter()
                .filter(|f| f.bottom() > y)
                .map(FloatRect::bottom)
                .fold(f32::INFINITY, f32::min);
            if !next_y.is_finite() || next_y <= y {
                break;
            }
            y = next_y;
        }
        let x = match side {
            FloatSide::Left => 0.0,
            FloatSide::Right => (container_w - w).max(0.0),
        };
        (x, y)
    }
}

/// Convert a laid-out [`Fragment`] tree into the existing paint-ordered [`LayoutTree`].
///
/// Uses an explicit stack so deeply nested documents never overflow the call stack.
#[must_use]
pub fn fragment_to_layout_tree(
    tree: &BoxTree,
    root: &PlacedChild,
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
) -> LayoutTree {
    struct WalkFrame<'a> {
        placed: &'a PlacedChild,
        parent_x: f32,
        parent_y: f32,
        parent_slot: Option<u32>,
        offset_parent: Option<u32>,
        clip: Option<Rect>,
    }

    let mut boxes = Vec::with_capacity(tree.len());
    let mut paint_order = 0u32;
    let mut stack = vec![WalkFrame {
        placed: root,
        parent_x: 0.0,
        parent_y: 0.0,
        parent_slot: None,
        offset_parent: None,
        clip: None,
    }];

    while let Some(frame) = stack.pop() {
        let placed = frame.placed;
        let Some(node) = tree.get(placed.box_id) else {
            continue;
        };
        let default_style = ComputedStyle::default();
        let node_style = node
            .dom_slot
            .and_then(|s| styles.get(&s))
            .unwrap_or(&default_style);
        let (tx, ty) = super::positioned_fc::resolve_transform_translation(
            node_style,
            placed.fragment.width,
            placed.fragment.height,
        );
        let abs_x = frame.parent_x + placed.x + tx;
        let abs_y = frame.parent_y + placed.y + ty;
        let parent_slot = frame.parent_slot;
        let offset_parent = frame.offset_parent;
        let next_offset_parent = if let Some(slot) = node.dom_slot
            && styles
                .get(&slot)
                .is_some_and(|s| s.position != Position::Static)
        {
            Some(slot)
        } else {
            offset_parent
        };
        let child_clip = compute_overflow_clip(
            node_style,
            abs_x,
            abs_y,
            placed.fragment.width,
            placed.fragment.height,
            frame.clip,
        );
        let mut my_slot = parent_slot;
        if let Some(slot_idx) = node.dom_slot
            && node.pseudo.is_none()
            && let Some(lb) = build_layout_box(
                node,
                slot_idx,
                styles.get(&slot_idx),
                &placed.fragment,
                abs_x,
                abs_y,
                parent_slot,
                offset_parent,
                frame.clip,
                paint_order,
            )
        {
            paint_order = paint_order.saturating_add(1);
            boxes.push(lb);
            my_slot = Some(slot_idx);
        }
        for child in placed.fragment.children.iter().rev() {
            stack.push(WalkFrame {
                placed: child,
                parent_x: abs_x,
                parent_y: abs_y,
                parent_slot: my_slot,
                offset_parent: next_offset_parent,
                clip: child_clip,
            });
        }
    }

    LayoutTree::new(viewport, boxes, dom.slot_capacity())
}

fn compute_overflow_clip(
    style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    width: f32,
    height: f32,
    parent_clip: Option<Rect>,
) -> Option<Rect> {
    let clips_x = style.overflow_x != Overflow::Visible;
    let clips_y = style.overflow_y != Overflow::Visible;
    if !clips_x && !clips_y {
        return parent_clip;
    }
    let unbound = 1.0e9_f32;
    let own = Rect {
        x: if clips_x { abs_x } else { -unbound },
        y: if clips_y { abs_y } else { -unbound },
        width: if clips_x {
            width.max(0.0)
        } else {
            2.0 * unbound
        },
        height: if clips_y {
            height.max(0.0)
        } else {
            2.0 * unbound
        },
    };
    match parent_clip {
        Some(prev) => prev.intersect(&own).or(Some(Rect {
            x: own.x,
            y: own.y,
            width: 0.0,
            height: 0.0,
        })),
        None => Some(own),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_layout_box(
    node: &super::tree::LayoutBoxNode,
    slot_idx: u32,
    style: Option<&ComputedStyle>,
    frag: &Fragment,
    abs_x: f32,
    abs_y: f32,
    parent_slot: Option<u32>,
    offset_parent_slot: Option<u32>,
    clip_rect: Option<Rect>,
    paint_order: u32,
) -> Option<LayoutBox> {
    let default_style = ComputedStyle::default();
    let s = style.unwrap_or(&default_style);
    let mut effects = BoxPaintEffects::from_style(s);
    if !frag.inline_runs.is_empty() {
        let eff = effects.get_or_insert_with(|| Box::new(BoxPaintEffects::default()));
        eff.inline_runs.clone_from(&frag.inline_runs);
    }
    Some(LayoutBox {
        slot_index: slot_idx,
        slot_generation: node.slot_generation,
        parent_slot,
        offset_parent_slot,
        bounds: Rect {
            x: abs_x,
            y: abs_y,
            width: frag.width,
            height: frag.height,
        },
        clip_rect,
        layer: HitLayer::Normal,
        z_index: s.z_index.unwrap_or(0),
        paint_order,
        visible: s.visibility == Visibility::Visible,
        pointer_events_none: s.pointer_events_none,
        is_text: node.kind == BoxKind::Text,
        inert_or_disabled: false,
        is_sensitive: s.webkit_text_security,
        is_sticky: s.position == Position::Sticky,
        is_fixed: s.position == Position::Fixed,
        background: s.background,
        color: s.color,
        border_color: s.border_color,
        border_width: s.border_width,
        border_radius: s.border_radius,
        font_size: s.font_size,
        opacity: s.opacity,
        effects,
    })
}
