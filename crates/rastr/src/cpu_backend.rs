//! Pure-CPU `vello_cpu` backend rendering a [`DisplayList`] into straight RGBA8 bytes.

use std::collections::HashMap;
use std::sync::Arc;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::DrawSettings;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Rect as KRect, RoundedRect, RoundedRectRadii, Stroke};
use vello_cpu::peniko::{Fill, ImageAlphaType, ImageQuality, ImageSampler};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::display_list::{
    Affine2D, BlendMode, Color, CornerRadii, DisplayList, DisplayOp, FillRule, Paint,
    PositionedGlyph, RasterBackend, Rect,
};
use crate::error::RastrError;
use crate::outline::OffsetFlipPen;

/// Software rasterizer wrapping `vello_cpu::RenderContext`.
#[derive(Debug, Default)]
pub struct VelloCpuBackend {
    fonts: HashMap<u64, Arc<[u8]>>,
}

impl VelloCpuBackend {
    /// Construct a new CPU rasterizer backend.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register raw SFNT font bytes under `font_id` for [`DisplayOp::DrawGlyphRun`].
    pub fn register_font(&mut self, font_id: u64, bytes: Arc<[u8]>) {
        self.fonts.insert(font_id, bytes);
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

fn draw_shadow(
    ctx: &mut RenderContext,
    rect: Rect,
    radii: CornerRadii,
    offset: (f64, f64),
    blur: f64,
    color: Color,
) {
    use vello_cpu::kurbo::Shape;
    let base_rect = Rect::new(
        rect.x + offset.0,
        rect.y + offset.1,
        rect.width,
        rect.height,
    );
    let safe_blur = if blur.is_finite() && blur > 0.0 {
        blur
    } else {
        0.0
    };
    if safe_blur <= 0.0 {
        ctx.set_paint(to_alpha_color(color));
        let rr = RoundedRect::from_rect(to_krect(base_rect), to_radii(radii));
        let mut path = BezPath::new();
        path.extend(rr.path_elements(0.1));
        ctx.fill_path(&path);
        return;
    }
    let passes = 5usize;
    let base_alpha = f64::from(color.a) / 255.0;
    for i in (0..passes).rev() {
        let t = (i + 1) as f64 / passes as f64;
        let expand = safe_blur * t;
        let pass_alpha = (base_alpha * (1.0 - t * 0.72) / passes as f64 * 2.2).clamp(0.0, 1.0);
        let a = (pass_alpha * 255.0).round() as u8;
        if a == 0 {
            continue;
        }
        ctx.set_paint(to_alpha_color(Color::rgba(color.r, color.g, color.b, a)));
        let expanded_rect = Rect::new(
            base_rect.x - expand,
            base_rect.y - expand,
            base_rect.width + expand * 2.0,
            base_rect.height + expand * 2.0,
        );
        let expanded_radii = CornerRadii {
            top_left: radii.top_left + expand,
            top_right: radii.top_right + expand,
            bottom_right: radii.bottom_right + expand,
            bottom_left: radii.bottom_left + expand,
        };
        let rr = RoundedRect::from_rect(to_krect(expanded_rect), to_radii(expanded_radii));
        let mut path = BezPath::new();
        path.extend(rr.path_elements(0.1));
        ctx.fill_path(&path);
    }
}

fn draw_glyph_run(
    ctx: &mut RenderContext,
    fonts: &HashMap<u64, Arc<[u8]>>,
    font_id: u64,
    font_size: f32,
    transform: Affine2D,
    glyphs: &[PositionedGlyph],
    paint: &Paint,
) -> Result<(), RastrError> {
    let font_bytes = fonts.get(&font_id).ok_or(RastrError::MissingResource {
        resource: "font",
        id: font_id,
    })?;
    let font = FontRef::from_index(font_bytes, 0).map_err(|err| RastrError::InvalidFont {
        font_id,
        reason: err.to_string(),
    })?;
    let outlines = font.outline_glyphs();
    let size = Size::new(if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        1.0
    });
    let location = LocationRef::default();
    let mut path = BezPath::new();
    for g in glyphs {
        let gid = GlyphId::new(g.glyph_id);
        let outline = outlines.get(gid).ok_or(RastrError::MissingGlyphOutline {
            font_id,
            glyph_id: g.glyph_id,
        })?;
        let mut pen = OffsetFlipPen::new(&mut path, g.x, g.y);
        let _ = outline.draw(DrawSettings::unhinted(size, location), &mut pen);
    }
    if !path.is_empty() {
        ctx.set_transform(Affine::new(transform.coeffs));
        apply_paint(ctx, paint);
        ctx.fill_path(&path);
    }
    Ok(())
}

fn execute_op(
    ctx: &mut RenderContext,
    resources: &mut Resources,
    fonts: &HashMap<u64, Arc<[u8]>>,
    op: &DisplayOp,
) -> Result<(), RastrError> {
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
        DisplayOp::DrawGlyphRun {
            font_id,
            font_size,
            transform,
            glyphs,
            paint,
        } => {
            draw_glyph_run(ctx, fonts, *font_id, *font_size, *transform, glyphs, paint)?;
        }
        DisplayOp::DrawShadow {
            rect,
            radii,
            offset,
            blur,
            color,
        } => {
            draw_shadow(ctx, *rect, *radii, *offset, *blur, *color);
        }
    }
    Ok(())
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
            execute_op(&mut ctx, &mut resources, &self.fonts, op)?;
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

    fn build_minimal_sfnt_with_square_glyph() -> Arc<[u8]> {
        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[16..20].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[36..38].copy_from_slice(&0i16.to_be_bytes());
        head[38..40].copy_from_slice(&0i16.to_be_bytes());
        head[40..42].copy_from_slice(&800i16.to_be_bytes());
        head[42..44].copy_from_slice(&800i16.to_be_bytes());
        head[50..52].copy_from_slice(&0i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[10..12].copy_from_slice(&800u16.to_be_bytes());
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());

        let mut hmtx = Vec::new();
        hmtx.extend_from_slice(&500u16.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
        hmtx.extend_from_slice(&800u16.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());

        // Simple 4-point square glyph (0,0)-(600,0)-(600,600)-(0,600)
        let mut glyf = Vec::new();
        glyf.extend_from_slice(&1i16.to_be_bytes()); // numberOfContours
        glyf.extend_from_slice(&0i16.to_be_bytes()); // xMin
        glyf.extend_from_slice(&0i16.to_be_bytes()); // yMin
        glyf.extend_from_slice(&600i16.to_be_bytes()); // xMax
        glyf.extend_from_slice(&600i16.to_be_bytes()); // yMax
        glyf.extend_from_slice(&3u16.to_be_bytes()); // endPtsOfContours[0] = 3
        glyf.extend_from_slice(&0u16.to_be_bytes()); // instructionLength = 0
        glyf.extend_from_slice(&[0x31, 0x21, 0x11, 0x21]); // flags
        glyf.extend_from_slice(&[0x00, 0x00]); // x0 = 0
        glyf.extend_from_slice(&600i16.to_be_bytes()); // dx1 = 600
        glyf.extend_from_slice(&(-600i16).to_be_bytes()); // dx3 = -600
        glyf.extend_from_slice(&[0x00, 0x00]); // y0 = 0
        glyf.extend_from_slice(&600i16.to_be_bytes()); // dy2 = 600
        if glyf.len() % 2 != 0 {
            glyf.push(0);
        }

        let mut loca = Vec::new();
        loca.extend_from_slice(&0u16.to_be_bytes());
        loca.extend_from_slice(&0u16.to_be_bytes());
        loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());

        let tables: [([u8; 4], Vec<u8>); 6] = [
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
        ];

        let mut out = Vec::new();
        let num_tables = tables.len() as u16;
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&64u16.to_be_bytes());
        out.extend_from_slice(&2u16.to_be_bytes());
        out.extend_from_slice(&32u16.to_be_bytes());

        let mut offset = 12 + tables.len() * 16;
        let mut records = Vec::new();
        let mut body = Vec::new();
        for (tag, mut data) in tables {
            let len = data.len() as u32;
            records.push((tag, offset as u32, len));
            while data.len() % 4 != 0 {
                data.push(0);
            }
            offset += data.len();
            body.extend_from_slice(&data);
        }
        for (tag, off, len) in records {
            out.extend_from_slice(&tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&off.to_be_bytes());
            out.extend_from_slice(&len.to_be_bytes());
        }
        out.extend_from_slice(&body);
        Arc::from(out)
    }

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

    #[test]
    fn draw_shadow_renders_offset_pixels() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::DrawShadow {
            rect: Rect::new(4.0, 4.0, 10.0, 10.0),
            radii: CornerRadii::default(),
            offset: (6.0, 6.0),
            blur: 0.0,
            color: Color::rgba(0, 0, 0, 200),
        });
        let mut backend = VelloCpuBackend::new();
        let rgba = backend.render(&list, (24, 24), 1.0).expect("render shadow");
        let inside = ((14 * 24) + 14) * 4;
        assert_eq!(rgba[inside + 3], 200);
        let far = ((2 * 24) + 2) * 4;
        assert_eq!(rgba[far + 3], 0);
    }

    #[test]
    fn draw_glyph_run_renders_valid_font_and_errors_when_missing() {
        let mut list = DisplayList::new();
        list.push(DisplayOp::DrawGlyphRun {
            font_id: 99,
            font_size: 20.0,
            transform: Affine2D::IDENTITY,
            glyphs: vec![PositionedGlyph {
                glyph_id: 1,
                x: 4.0,
                y: 20.0,
            }],
            paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
        });

        let mut backend = VelloCpuBackend::new();
        assert_eq!(
            backend.render(&list, (32, 32), 1.0),
            Err(RastrError::MissingResource {
                resource: "font",
                id: 99
            })
        );

        backend.register_font(99, Arc::from(b"not-a-font".as_slice()));
        assert!(matches!(
            backend.render(&list, (32, 32), 1.0),
            Err(RastrError::InvalidFont { font_id: 99, .. })
        ));

        backend.register_font(99, build_minimal_sfnt_with_square_glyph());
        let rgba = backend.render(&list, (32, 32), 1.0).expect("render glyph");
        let lit = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0)
            .count();
        assert!(lit > 0, "expected glyph pixels to be painted");
    }
}
