//! Zero-raster paint display-list generator and compositor layer planner.
//!
//! Produces ordered paint operations and promoted compositor layers directly from
//! [`LayoutTree`] and [`StyleMap`] without touching `vello_cpu` or allocating any
//! RGBA raster buffer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::css::{Overflow, Position, StyleMap, Transform2D};
use crate::geom::Rect;
use crate::layout::{LayoutBox, LayoutTree};

static RASTER_ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);

/// Return the cumulative number of raster framebuffer (`Pixmap`) allocations performed by paint.
#[must_use]
pub fn raster_alloc_count() -> u64 {
    RASTER_ALLOC_COUNT.load(Ordering::Relaxed)
}

/// Record one raster framebuffer (`Pixmap`) allocation in the real paint backend.
pub(crate) fn record_raster_alloc() {
    RASTER_ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Single ordered paint operation in a zero-raster display plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedPaintOp {
    /// Zero-based paint order index.
    pub op_index: u32,
    /// Operation kind (`"background"`, `"gradient"`, `"box-shadow"`, `"border"`,
    /// `"image"`, `"text"`, `"clip-push"`, `"clip-pop"`, `"transform"`,
    /// `"opacity-group"`, or `"redacted"`).
    pub kind: &'static str,
    /// Axis-aligned bounding rectangle in document CSS pixels.
    pub rect: Rect,
    /// Active clip stack depth.
    pub clip_depth: u16,
    /// Effective opacity (`0.0..=1.0`).
    pub opacity: f32,
    /// Whether this op represents redacted sensitive content.
    pub is_redacted: bool,
    /// Source DOM slot index.
    pub node_id: u32,
}

/// Single promoted compositor layer record derived from layout and styles.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedLayer {
    /// Unique layer identifier within the frame (`0` = root scrolling layer).
    pub layer_id: u64,
    /// Parent layer identifier (`None` for the root scrolling layer).
    pub parent_id: Option<u64>,
    /// Stacking / paint z-order.
    pub z_order: i32,
    /// Layer bounds in document CSS pixels.
    pub bounds: Rect,
    /// Current scroll offset `(x, y)` in CSS pixels.
    pub scroll_offset: (f32, f32),
    /// Backing surface dimensions `(width, height)` in CSS pixels.
    pub backing_size: (u32, u32),
    /// Whether this layer is a remote OOPIF hole.
    pub is_remote_hole: bool,
    /// Pending dirty rectangles awaiting rasterization.
    pub dirty_rects: Vec<Rect>,
}

/// Complete zero-raster paint and layer plan built from one layout tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayPlan {
    /// Ordered per-box paint operations.
    pub ops: Vec<PlannedPaintOp>,
    /// Root and promoted child compositor layers.
    pub layers: Vec<PlannedLayer>,
}

pub(crate) fn should_skip_paint_box(b: &LayoutBox) -> bool {
    !b.visible || (b.is_text && b.inline_runs().is_empty())
}

pub(crate) fn has_non_identity_transform(t: Transform2D) -> bool {
    t.translate_x != 0.0
        || t.translate_y != 0.0
        || t.translate_pct_x != 0.0
        || t.translate_pct_y != 0.0
        || (t.scale_x - 1.0).abs() > f32::EPSILON
        || (t.scale_y - 1.0).abs() > f32::EPSILON
}

pub(crate) fn has_visible_border(b: &LayoutBox) -> bool {
    if b.border_width > 0.0 && b.border_color.is_some_and(|c| c.a > 0) {
        return true;
    }
    b.effects
        .as_deref()
        .is_some_and(|fx| fx.border_sides.used_widths().iter().any(|&w| w > 0.0))
}

fn emit_op(
    ops: &mut Vec<PlannedPaintOp>,
    kind: &'static str,
    rect: Rect,
    clip_depth: u16,
    opacity: f32,
    is_redacted: bool,
    node_id: u32,
) {
    let op_index = ops.len() as u32;
    ops.push(PlannedPaintOp {
        op_index,
        kind,
        rect,
        clip_depth,
        opacity,
        is_redacted,
        node_id,
    });
}

fn emit_content_ops(
    b: &LayoutBox,
    has_image: bool,
    ops: &mut Vec<PlannedPaintOp>,
    clip_depth: u16,
) {
    let opacity = b.opacity;
    let node_id = b.slot_index;
    let fx = b.effects.as_deref();
    if fx.is_some_and(|f| !f.box_shadows.is_empty()) {
        emit_op(
            ops,
            "box-shadow",
            b.bounds,
            clip_depth,
            opacity,
            false,
            node_id,
        );
    }
    if b.background.is_some_and(|c| c.a > 0) {
        emit_op(
            ops,
            "background",
            b.bounds,
            clip_depth,
            opacity,
            false,
            node_id,
        );
    }
    if fx.is_some_and(|f| f.background_gradient.is_some()) {
        emit_op(
            ops, "gradient", b.bounds, clip_depth, opacity, false, node_id,
        );
    }
    if has_visible_border(b) {
        emit_op(ops, "border", b.bounds, clip_depth, opacity, false, node_id);
    }
    if has_image {
        emit_op(ops, "image", b.bounds, clip_depth, opacity, false, node_id);
    }
    if b.is_text || fx.is_some_and(|f| !f.inline_runs.is_empty()) {
        emit_op(ops, "text", b.bounds, clip_depth, opacity, false, node_id);
    }
}

fn emit_box_ops(
    b: &LayoutBox,
    has_image: bool,
    ops: &mut Vec<PlannedPaintOp>,
    clip_depth: &mut u16,
) {
    let opacity = b.opacity;
    let node_id = b.slot_index;
    let pushed_clip = b.clip_rect.is_some();
    if let Some(clip) = b.clip_rect {
        *clip_depth = clip_depth.saturating_add(1);
        emit_op(ops, "clip-push", clip, *clip_depth, opacity, false, node_id);
    }
    if b.effects
        .as_deref()
        .is_some_and(|fx| has_non_identity_transform(fx.transform))
    {
        emit_op(
            ops,
            "transform",
            b.bounds,
            *clip_depth,
            opacity,
            false,
            node_id,
        );
    }
    if opacity < 1.0 {
        emit_op(
            ops,
            "opacity-group",
            b.bounds,
            *clip_depth,
            opacity,
            false,
            node_id,
        );
    }
    if b.is_sensitive {
        emit_op(
            ops,
            "redacted",
            b.bounds,
            *clip_depth,
            opacity,
            true,
            node_id,
        );
    } else {
        emit_content_ops(b, has_image, ops, *clip_depth);
    }
    if pushed_clip {
        let clip = b.clip_rect.unwrap_or(b.bounds);
        emit_op(ops, "clip-pop", clip, *clip_depth, opacity, false, node_id);
        *clip_depth = clip_depth.saturating_sub(1);
    }
}

fn should_promote_layer(
    b: &LayoutBox,
    layout: &LayoutTree,
    styles: &StyleMap,
    is_remote_hole: bool,
) -> bool {
    if is_remote_hole || b.is_fixed || b.is_sticky || b.opacity < 1.0 {
        return true;
    }
    if b.effects
        .as_deref()
        .is_some_and(|fx| has_non_identity_transform(fx.transform))
    {
        return true;
    }
    if layout.scroll_area(b.slot_index).is_some() {
        return true;
    }
    styles.get(&b.slot_index).is_some_and(|s| {
        matches!(s.overflow_x, Overflow::Scroll | Overflow::Auto)
            || matches!(s.overflow_y, Overflow::Scroll | Overflow::Auto)
            || matches!(s.position, Position::Fixed | Position::Sticky)
            || s.opacity < 1.0
    })
}

/// Build a zero-raster [`DisplayPlan`] from `layout` and `styles`.
///
/// `image_slots` contains DOM slots that render replaced image content (`<img>`).
/// `remote_holes` contains DOM slots hosting out-of-process iframe surfaces.
#[must_use]
pub fn build_display_plan(
    layout: &LayoutTree,
    styles: &StyleMap,
    image_slots: &[u32],
    remote_holes: &[u32],
) -> DisplayPlan {
    let mut ops = Vec::with_capacity(layout.boxes().len().saturating_mul(2));
    let mut clip_depth = 0u16;
    let vp = layout.viewport;
    let mut layers = vec![PlannedLayer {
        layer_id: 0,
        parent_id: None,
        z_order: 0,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            width: vp.width,
            height: vp.height,
        },
        scroll_offset: (vp.scroll_x, vp.scroll_y),
        backing_size: (
            vp.width.max(1.0).round() as u32,
            vp.height.max(1.0).round() as u32,
        ),
        is_remote_hole: false,
        dirty_rects: Vec::new(),
    }];
    let mut slot_to_layer: HashMap<u32, u64> = HashMap::new();

    for b in layout.boxes() {
        if should_skip_paint_box(b) {
            continue;
        }
        let has_image = image_slots.contains(&b.slot_index);
        let is_remote_hole = remote_holes.contains(&b.slot_index);
        emit_box_ops(b, has_image, &mut ops, &mut clip_depth);

        if should_promote_layer(b, layout, styles, is_remote_hole) {
            let parent_id = b
                .parent_slot
                .and_then(|p| slot_to_layer.get(&p).copied())
                .unwrap_or(0);
            let layer_id = layers.len() as u64;
            let scroll_offset = layout
                .scroll_area(b.slot_index)
                .map_or((0.0, 0.0), |a| a.offset);
            layers.push(PlannedLayer {
                layer_id,
                parent_id: Some(parent_id),
                z_order: b.z_index,
                bounds: b.bounds,
                scroll_offset,
                backing_size: (
                    b.bounds.width.max(1.0).round() as u32,
                    b.bounds.height.max(1.0).round() as u32,
                ),
                is_remote_hole,
                dirty_rects: Vec::new(),
            });
            slot_to_layer.insert(b.slot_index, layer_id);
        }
    }

    DisplayPlan { ops, layers }
}
