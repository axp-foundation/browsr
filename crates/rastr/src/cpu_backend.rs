//! Pure-CPU `vello_cpu` backend rendering a [`DisplayList`] into straight RGBA8 bytes.

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Rect as KRect, RoundedRect, RoundedRectRadii, Stroke};
use vello_cpu::peniko::{Fill, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::display_list::{
    BlendMode, Color, CornerRadii, DisplayList, DisplayOp, FillRule, Paint, RasterBackend, Rect,
};
use crate::error::RastrError;

/// Software rasterizer wrapping `vello_cpu::RenderContext`.
#[derive(Debug, Default)]
pub struct VelloCpuBackend;

impl VelloCpuBackend {
    /// Construct a new CPU rasterizer backend.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

fn to_alpha_color(c: Color) -> AlphaColor<Srgb> {
    AlphaColor::from_rgba8(c.r, c.g, c.b, c.a)
}

fn to_krect(r: Rect) -> KRect {
    KRect::new(r.x, r.y, r.x + r.width, r.y + r.height)
}

fn to_radii(r: CornerRadii) -> RoundedRectRadii {
    RoundedRectRadii::new(r.top_left, r.top_right, r.bottom_right, r.bottom_left)
}

fn apply_paint(ctx: &mut RenderContext, paint: &Paint) {
    match paint {
        Paint::Solid(c) => ctx.set_paint(to_alpha_color(*c)),
    }
}

fn draw_image(ctx: &mut RenderContext, src_width: u32, src_height: u32, rgba: &[u8], rect: Rect) {
    let (Ok(iw), Ok(ih)) = (u16::try_from(src_width), u16::try_from(src_height)) else {
        return;
    };
    let Some(expected) = (src_width as usize)
        .checked_mul(src_height as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if rgba.len() != expected || iw == 0 || ih == 0 {
        return;
    }
    let pm = Pixmap::from_parts(
        rgba.to_vec(),
        iw,
        ih,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    );
    let img = Image {
        image: ImageSource::Pixmap(std::sync::Arc::new(pm)),
        sampler: ImageSampler {
            x_extend: vello_cpu::peniko::Extend::Pad,
            y_extend: vello_cpu::peniko::Extend::Pad,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };
    ctx.set_paint(img);
    ctx.fill_rect(&to_krect(rect));
}

fn execute_op(ctx: &mut RenderContext, resources: &mut Resources, op: &DisplayOp) {
    match op {
        DisplayOp::PushClip { rect, radii } => {
            let rr = RoundedRect::from_rect(to_krect(*rect), to_radii(*radii));
            let mut path = BezPath::new();
            use vello_cpu::kurbo::Shape;
            path.extend(rr.path_elements(0.1));
            ctx.push_clip_path(&path);
        }
        DisplayOp::PopClip => ctx.pop_clip(),
        DisplayOp::PushLayer {
            transform,
            opacity,
            blend,
        } => {
            let _ = blend;
            ctx.set_transform(Affine::new(transform.coeffs));
            ctx.push_opacity_layer(opacity.clamp(0.0, 1.0));
        }
        DisplayOp::PopLayer => ctx.pop_layer(),
        DisplayOp::FillRect { rect, paint } => {
            apply_paint(ctx, paint);
            ctx.fill_rect(&to_krect(*rect));
        }
        DisplayOp::StrokeRect {
            rect,
            stroke,
            paint,
        } => {
            apply_paint(ctx, paint);
            ctx.set_stroke(Stroke::new(stroke.width));
            ctx.stroke_rect(&to_krect(*rect));
        }
        DisplayOp::FillRoundedRect { rect, radii, paint } => {
            apply_paint(ctx, paint);
            let rr = RoundedRect::from_rect(to_krect(*rect), to_radii(*radii));
            let mut path = BezPath::new();
            use vello_cpu::kurbo::Shape;
            path.extend(rr.path_elements(0.1));
            ctx.fill_path(&path);
        }
        DisplayOp::FillPath {
            svg_path,
            rule,
            paint,
        } => {
            if let Ok(path) = BezPath::from_svg(svg_path) {
                apply_paint(ctx, paint);
                ctx.set_fill_rule(match rule {
                    FillRule::NonZero => Fill::NonZero,
                    FillRule::EvenOdd => Fill::EvenOdd,
                });
                ctx.fill_path(&path);
            }
        }
        DisplayOp::StrokePath {
            svg_path,
            stroke,
            paint,
        } => {
            if let Ok(path) = BezPath::from_svg(svg_path) {
                apply_paint(ctx, paint);
                ctx.set_stroke(Stroke::new(stroke.width));
                ctx.stroke_path(&path);
            }
        }
        DisplayOp::DrawImage {
            src_width,
            src_height,
            rgba,
            rect,
        } => {
            let _ = resources;
            let _ = BlendMode::Normal;
            draw_image(ctx, *src_width, *src_height, rgba, *rect);
        }
        DisplayOp::DrawGlyphRun { .. } | DisplayOp::DrawShadow { .. } => {}
    }
}

impl RasterBackend for VelloCpuBackend {
    type Output = Vec<u8>;

    fn render(
        &mut self,
        list: &DisplayList,
        size: (u32, u32),
        scale: f32,
    ) -> Result<Self::Output, RastrError> {
        let (width, height) = size;
        let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
            return Err(RastrError::InvalidDimensions { width, height });
        };
        if w == 0 || h == 0 {
            return Err(RastrError::InvalidDimensions { width, height });
        }
        let mut ctx = RenderContext::new(w, h);
        let mut resources = Resources::new();
        let s = if scale.is_finite() && scale > 0.0 {
            f64::from(scale)
        } else {
            1.0
        };
        if (s - 1.0).abs() > f64::EPSILON {
            ctx.set_transform(Affine::scale(s));
        }
        for op in &list.ops {
            execute_op(&mut ctx, &mut resources, op);
        }
        ctx.flush();
        let mut pixmap = Pixmap::new(w, h);
        ctx.render_with(
            &mut pixmap,
            &mut resources,
            RasterizerSettings {
                target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
                ..Default::default()
            },
        );
        Ok(pixmap.take_rgba8(ImageAlphaType::Alpha))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::Affine2D;

    #[test]
    fn renders_solid_fill_rect() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::FillRect {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
        });
        let mut backend = VelloCpuBackend::new();
        let rgba = backend.render(&list, (4, 4), 1.0).expect("render");
        assert_eq!(rgba.len(), 4 * 4 * 4);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn renders_rounded_rect_with_transparent_corners() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::FillRoundedRect {
            rect: Rect::new(0.0, 0.0, 16.0, 16.0),
            radii: CornerRadii {
                top_left: 6.0,
                top_right: 6.0,
                bottom_right: 6.0,
                bottom_left: 6.0,
            },
            paint: Paint::Solid(Color::rgba(0, 128, 255, 255)),
        });
        let mut backend = VelloCpuBackend::new();
        let rgba = backend.render(&list, (16, 16), 1.0).expect("render");
        assert_eq!(rgba[3], 0, "top-left corner should stay transparent");
        let mid = ((8 * 16) + 8) * 4;
        assert_eq!(&rgba[mid..mid + 4], &[0, 128, 255, 255]);
    }

    #[test]
    fn clip_rect_masks_outside_pixels() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::PushClip {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            radii: CornerRadii::default(),
        });
        list.push(DisplayOp::FillRect {
            rect: Rect::new(0.0, 0.0, 8.0, 8.0),
            paint: Paint::Solid(Color::rgba(0, 255, 0, 255)),
        });
        list.push(DisplayOp::PopClip);
        let mut backend = VelloCpuBackend::new();
        let rgba = backend.render(&list, (8, 8), 1.0).expect("render");
        assert_eq!(&rgba[0..4], &[0, 255, 0, 255]);
        let outside = ((6 * 8) + 6) * 4;
        assert_eq!(rgba[outside + 3], 0);
    }

    #[test]
    fn opacity_layer_attenuates_alpha() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::PushLayer {
            transform: Affine2D::IDENTITY,
            opacity: 0.5,
            blend: BlendMode::Normal,
        });
        list.push(DisplayOp::FillRect {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            paint: Paint::Solid(Color::rgba(255, 255, 255, 255)),
        });
        list.push(DisplayOp::PopLayer);
        let mut backend = VelloCpuBackend::new();
        let rgba = backend.render(&list, (4, 4), 1.0).expect("render");
        assert!(
            (120..=135).contains(&rgba[3]),
            "expected ~128 alpha, got {}",
            rgba[3]
        );
    }
}
