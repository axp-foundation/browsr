//! Painting of boxes with CSS filters.

use vello_cpu::color::AlphaColor;
use vello_cpu::kurbo::{Affine, Rect as KRect};
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};

use crate::css::{ComputedStyle, ObjectFit, ObjectPosition};
use crate::layout::LayoutBox;

use super::backend::{MAX_CAPTURE_DIM, paint_single_box_unfiltered};
use super::image_paint::{apply_filters_to_rgba, draw_raw_rgba_with_fit, filter_outset_px};
use super::scaled::SceneResources;

/// Paint a box with its CSS filters. Return `false` when there is nothing to paint.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_filtered_box(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    st: &ComputedStyle,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> bool {
    let pad = filter_outset_px(&st.filters, scale_min);
    // The filter needs the pixels around the picture, and none that are farther away.
    let picture = KRect::new(0.0, 0.0, f64::from(ctx.width()), f64::from(ctx.height()));
    let near = if *ctx.transform() == Affine::IDENTITY && st.transform_ops.is_empty() {
        rect.inset(pad).intersect(picture.inset(pad))
    } else {
        rect.inset(pad)
    };
    let (x0, y0) = (near.x0.floor(), near.y0.floor());
    let w = (near.x1 - x0).ceil().clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let h = (near.y1 - y0).ceil().clamp(0.0, f64::from(MAX_CAPTURE_DIM)) as u32;
    let (Ok(wu), Ok(hu)) = (u16::try_from(w), u16::try_from(h)) else {
        return false;
    };
    if w == 0 || h == 0 {
        return false;
    }
    let mut sub = RenderContext::new(wu, hu);
    let local_rect = KRect::new(rect.x0 - x0, rect.y0 - y0, rect.x1 - x0, rect.y1 - y0);
    let local_origin = (box_origin.0 - x0, box_origin.1 - y0);
    paint_single_box_unfiltered(
        &mut sub,
        b,
        Some(st),
        local_origin,
        local_rect,
        sx,
        sy,
        scale_min,
        resources,
    );
    sub.flush();
    crate::display_plan::record_raster_alloc();
    let mut pixmap = Pixmap::new(wu, hu);
    let mut res = Resources::new();
    sub.render_with(
        &mut pixmap,
        &mut res,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    let mut rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
    apply_filters_to_rgba(&mut rgba, w, h, &st.filters, scale_min);
    draw_raw_rgba_with_fit(
        ctx,
        w,
        h,
        &rgba,
        KRect::new(x0, y0, x0 + f64::from(w), y0 + f64::from(h)),
        ObjectFit::Fill,
        ObjectPosition::center(),
        1.0,
    )
}
