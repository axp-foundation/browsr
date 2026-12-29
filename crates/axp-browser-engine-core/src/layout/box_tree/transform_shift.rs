//! How far `transform` moves a box in the layout.

use super::positioned_fc::finite_or_zero;
use crate::css::{ComputedStyle, compose_affine};
#[cfg(test)]
use crate::layout::tree::Rect;

/// Return how far CSS `transform` moves the center of a box.
///
/// A box that turns or scales in place stays where it is.
#[must_use]
pub fn resolve_transform_translation(style: &ComputedStyle, box_w: f32, box_h: f32) -> (f32, f32) {
    if !style.transform_ops.is_empty() {
        let m = compose_affine(
            &style.transform_ops,
            f64::from(box_w.max(0.0)),
            f64::from(box_h.max(0.0)),
            style.transform_origin,
        );
        let (cx, cy) = (
            f64::from(box_w.max(0.0)) / 2.0,
            f64::from(box_h.max(0.0)) / 2.0,
        );
        let dx = m[0] * cx + m[2] * cy + m[4] - cx;
        let dy = m[1] * cx + m[3] * cy + m[5] - cy;
        return (finite_or_zero(dx as f32), finite_or_zero(dy as f32));
    }
    let (tx, ty) = style.transform.translation(box_w.max(0.0), box_h.max(0.0));
    (finite_or_zero(tx), finite_or_zero(ty))
}

/// Compute visual bounds for a box with CSS `transform` applied (used by `getBoundingClientRect`).
#[cfg(test)]
#[must_use]
pub fn transformed_visual_bounds(bounds: Rect, style: &ComputedStyle) -> Rect {
    if !style.transform_ops.is_empty() {
        let m = compose_affine(
            &style.transform_ops,
            f64::from(bounds.width.max(0.0)),
            f64::from(bounds.height.max(0.0)),
            style.transform_origin,
        );
        let w = f64::from(bounds.width.max(0.0));
        let h = f64::from(bounds.height.max(0.0));
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (cx, cy) in corners {
            let px = m[0] * cx + m[2] * cy + m[4];
            let py = m[1] * cx + m[3] * cy + m[5];
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        return Rect {
            x: finite_or_zero(bounds.x + min_x as f32),
            y: finite_or_zero(bounds.y + min_y as f32),
            width: finite_or_zero((max_x - min_x).max(0.0) as f32),
            height: finite_or_zero((max_y - min_y).max(0.0) as f32),
        };
    }
    let (tx, ty) = style
        .transform
        .translation(bounds.width.max(0.0), bounds.height.max(0.0));
    let sx = if style.transform.scale_x.is_finite() {
        style.transform.scale_x.abs()
    } else {
        1.0
    };
    let sy = if style.transform.scale_y.is_finite() {
        style.transform.scale_y.abs()
    } else {
        1.0
    };
    Rect {
        x: finite_or_zero(bounds.x + tx),
        y: finite_or_zero(bounds.y + ty),
        width: finite_or_zero(bounds.width * sx),
        height: finite_or_zero(bounds.height * sy),
    }
}
