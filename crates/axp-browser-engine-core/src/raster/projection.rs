//! Position of layout boxes in the painted image.

use vello_cpu::kurbo::Rect as KRect;

use crate::layout::{LayoutBox, Rect, Viewport};

/// Return whether the painter draws `b` in an image of `viewport`.
pub(crate) fn is_on_screen(b: &LayoutBox, viewport: Viewport) -> bool {
    let side = |length: f32| length.max(1.0).ceil() as u32;
    let (width, height) = (side(viewport.width), side(viewport.height));
    b.visible && b.opacity > 0.0 && project_box_rect(b, viewport, 1.0, 1.0, width, height).is_some()
}

/// Return the place of `r` in the image, also the parts that the image does not show.
pub(super) fn project_rect(r: Rect, viewport: Viewport, sx: f32, sy: f32) -> KRect {
    let place = |at: f32, scroll: f32, scale: f32| f64::from((at - scroll) * scale);
    KRect::new(
        place(r.x, viewport.scroll_x, sx),
        place(r.y, viewport.scroll_y, sy),
        place(r.x + r.width, viewport.scroll_x, sx),
        place(r.y + r.height, viewport.scroll_y, sy),
    )
}

/// Return the visible part of `b` in the image.
pub(super) fn project_box_rect(
    b: &LayoutBox,
    viewport: Viewport,
    sx: f32,
    sy: f32,
    img_w: u32,
    img_h: u32,
) -> Option<KRect> {
    let mut doc_rect = b.bounds;
    if let Some(clip) = b.clip_rect {
        doc_rect = doc_rect.intersect(&clip)?;
    }
    let rx0 = f64::from((doc_rect.x - viewport.scroll_x) * sx);
    let ry0 = f64::from((doc_rect.y - viewport.scroll_y) * sy);
    let rx1 = f64::from((doc_rect.x + doc_rect.width - viewport.scroll_x) * sx);
    let ry1 = f64::from((doc_rect.y + doc_rect.height - viewport.scroll_y) * sy);

    let x0 = rx0.max(0.0).min(f64::from(img_w));
    let y0 = ry0.max(0.0).min(f64::from(img_h));
    let x1 = rx1.max(0.0).min(f64::from(img_w));
    let y1 = ry1.max(0.0).min(f64::from(img_h));
    (x1 > x0 && y1 > y0).then_some(KRect::new(x0, y0, x1, y1))
}
