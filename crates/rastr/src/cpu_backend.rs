//! Pure-CPU `vello_cpu` backend rendering a [`DisplayList`] into straight RGBA8 bytes.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::DrawSettings;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Rect as KRect, RoundedRect, RoundedRectRadii, Stroke};
use vello_cpu::peniko::{
    BlendMode as PenikoBlendMode, ColorStop, Compose, Extend, Fill, Gradient, ImageAlphaType,
    ImageQuality, ImageSampler, Mix,
};
use vello_cpu::{
    Image, ImageSource, PixelMetadata, Pixmap, RasterizerSettings, RenderContext, Resources,
    TargetInit,
};

use crate::display_list::{
    Affine2D, BlendMode, Color, CornerRadii, DisplayList, DisplayOp, ExtendMode, FillRule,
    GradientStop, Paint, PositionedGlyph, RasterBackend, Rect,
};
use crate::error::RastrError;
use crate::outline::OffsetFlipPen;

/// Software rasterizer wrapping `vello_cpu::RenderContext` with reusable scratch buffers.
#[derive(Default)]
pub struct VelloCpuBackend {
    fonts: HashMap<u64, Arc<[u8]>>,
    cached_ctx: Option<(u16, u16, RenderContext)>,
    scratch_path: BezPath,
    transform_stack: Vec<(Affine, bool)>,
}

impl fmt::Debug for VelloCpuBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VelloCpuBackend")
            .field("font_count", &self.fonts.len())
            .field(
                "cached_size",
                &self.cached_ctx.as_ref().map(|(w, h, _)| (*w, *h)),
            )
            .finish()
    }
}

struct RenderScratch<'a> {
    ctx: &'a mut RenderContext,
    resources: &'a mut Resources,
    fonts: &'a HashMap<u64, Arc<[u8]>>,
    path: &'a mut BezPath,
    transform_stack: &'a mut Vec<(Affine, bool)>,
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

    /// Render `list` into RGBA8 pixels without requiring mutable access to `self`.
    pub(crate) fn render_list(
        &self,
        list: &DisplayList,
        size: (u32, u32),
        scale: f32,
    ) -> Result<Vec<u8>, RastrError> {
        let (w, h) = validate_dimensions(size)?;
        let mut ctx = RenderContext::new(w, h);
        let mut path = BezPath::new();
        let mut transform_stack = Vec::with_capacity(8);
        render_into(
            &mut ctx,
            &self.fonts,
            &mut path,
            &mut transform_stack,
            list,
            (w, h),
            scale,
        )
    }
}

fn validate_dimensions(size: (u32, u32)) -> Result<(u16, u16), RastrError> {
    let (width, height) = size;
    let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(RastrError::InvalidDimensions { width, height });
    };
    if w == 0 || h == 0 {
        return Err(RastrError::InvalidDimensions { width, height });
    }
    Ok((w, h))
}

fn render_into(
    ctx: &mut RenderContext,
    fonts: &HashMap<u64, Arc<[u8]>>,
    scratch_path: &mut BezPath,
    transform_stack: &mut Vec<(Affine, bool)>,
    list: &DisplayList,
    size: (u16, u16),
    scale: f32,
) -> Result<Vec<u8>, RastrError> {
    let (w, h) = size;
    let mut resources = Resources::new();
    let s = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let base_transform = if (s - 1.0).abs() > f64::EPSILON {
        Affine::scale(s)
    } else {
        Affine::IDENTITY
    };
    if base_transform != Affine::IDENTITY {
        ctx.set_transform(base_transform);
    }
    transform_stack.clear();
    transform_stack.push((base_transform, false));
    let mut scratch = RenderScratch {
        ctx,
        resources: &mut resources,
        fonts,
        path: scratch_path,
        transform_stack,
    };
    for op in &list.ops {
        execute_op(&mut scratch, op)?;
    }
    scratch.ctx.flush();
    let mut pixmap = Pixmap::new(w, h);
    scratch.ctx.render_with(
        &mut pixmap,
        scratch.resources,
        RasterizerSettings {
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            ..Default::default()
        },
    );
    Ok(pixmap.take_rgba8(ImageAlphaType::Alpha))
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

fn to_extend(extend: ExtendMode) -> Extend {
    match extend {
        ExtendMode::Pad => Extend::Pad,
        ExtendMode::Repeat => Extend::Repeat,
        ExtendMode::Reflect => Extend::Reflect,
    }
}

fn to_peniko_blend(blend: BlendMode) -> PenikoBlendMode {
    let mix = match blend {
        BlendMode::Normal => Mix::Normal,
        BlendMode::Multiply => Mix::Multiply,
        BlendMode::Screen => Mix::Screen,
    };
    PenikoBlendMode::new(mix, Compose::SrcOver)
}

fn apply_gradient(
    ctx: &mut RenderContext,
    mut gradient: Gradient,
    stops: &[GradientStop],
    extend: ExtendMode,
) {
    match stops {
        [] => ctx.set_paint(AlphaColor::<Srgb>::TRANSPARENT),
        [only] => ctx.set_paint(to_alpha_color(only.color)),
        many => {
            gradient.extend = to_extend(extend);
            gradient.stops.extend(
                many.iter()
                    .map(|s| ColorStop::from((s.offset, to_alpha_color(s.color)))),
            );
            ctx.set_paint(gradient);
        }
    }
}

fn apply_paint(ctx: &mut RenderContext, paint: &Paint) {
    match paint {
        Paint::Solid(c) => ctx.set_paint(to_alpha_color(*c)),
        Paint::LinearGradient {
            start,
            end,
            stops,
            extend,
        } => {
            let gradient = Gradient::new_linear(*start, *end);
            apply_gradient(ctx, gradient, stops, *extend);
        }
        Paint::RadialGradient {
            center,
            radius,
            stops,
            extend,
        } => {
            let r = if radius.is_finite() && *radius > 0.0 {
                *radius as f32
            } else {
                0.0
            };
            let gradient = Gradient::new_radial(*center, r);
            apply_gradient(ctx, gradient, stops, *extend);
        }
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
    if rgba.len() != expected || iw == 0 || ih == 0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let pm = Pixmap::from_parts(
        rgba.to_vec(),
        iw,
        ih,
        PixelMetadata::new(ImageAlphaType::Alpha, true),
    );
    let img = Image {
        image: ImageSource::Pixmap(Arc::new(pm)),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };
    let sx = rect.width / f64::from(iw);
    let sy = rect.height / f64::from(ih);
    ctx.set_paint_transform(
        Affine::scale_non_uniform(sx, sy).then_translate((rect.x, rect.y).into()),
    );
    ctx.set_paint(img);
    ctx.fill_rect(&to_krect(rect));
    ctx.reset_paint_transform();
}

fn write_rounded_rect_path(path: &mut BezPath, rect: Rect, radii: CornerRadii) {
    use vello_cpu::kurbo::Shape;
    path.truncate(0);
    let rr = RoundedRect::from_rect(to_krect(rect), to_radii(radii));
    path.extend(rr.path_elements(0.1));
}

fn draw_shadow(
    ctx: &mut RenderContext,
    path: &mut BezPath,
    rect: Rect,
    radii: CornerRadii,
    offset: (f64, f64),
    blur: f64,
    color: Color,
) {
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
        write_rounded_rect_path(path, base_rect, radii);
        ctx.fill_path(path);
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
        write_rounded_rect_path(path, expanded_rect, expanded_radii);
        ctx.fill_path(path);
    }
}

struct GlyphRun<'a> {
    font_id: u64,
    font_size: f32,
    transform: Affine2D,
    glyphs: &'a [PositionedGlyph],
    paint: &'a Paint,
}

fn draw_glyph_run(
    ctx: &mut RenderContext,
    fonts: &HashMap<u64, Arc<[u8]>>,
    path: &mut BezPath,
    current_transform: Affine,
    run: &GlyphRun<'_>,
) -> Result<(), RastrError> {
    let font_bytes = fonts.get(&run.font_id).ok_or(RastrError::MissingResource {
        resource: "font",
        id: run.font_id,
    })?;
    let font = FontRef::from_index(font_bytes, 0).map_err(|err| RastrError::InvalidFont {
        font_id: run.font_id,
        reason: err.to_string(),
    })?;
    let outlines = font.outline_glyphs();
    let size = Size::new(if run.font_size.is_finite() && run.font_size > 0.0 {
        run.font_size
    } else {
        1.0
    });
    let location = LocationRef::default();
    path.truncate(0);
    for g in run.glyphs {
        let gid = GlyphId::new(g.glyph_id);
        let outline = outlines.get(gid).ok_or(RastrError::MissingGlyphOutline {
            font_id: run.font_id,
            glyph_id: g.glyph_id,
        })?;
        let mut pen = OffsetFlipPen::new(path, g.x, g.y);
        let _ = outline.draw(DrawSettings::unhinted(size, location), &mut pen);
    }
    if !path.is_empty() {
        ctx.set_transform(current_transform * Affine::new(run.transform.coeffs));
        apply_paint(ctx, run.paint);
        ctx.fill_path(path);
        ctx.set_transform(current_transform);
    }
    Ok(())
}

fn execute_layer_push(
    ctx: &mut RenderContext,
    transform_stack: &mut Vec<(Affine, bool)>,
    transform: Affine2D,
    opacity: f32,
    blend: BlendMode,
) {
    let parent = transform_stack
        .last()
        .map_or(Affine::IDENTITY, |&(aff, _)| aff);
    let next = parent * Affine::new(transform.coeffs);
    ctx.set_transform(next);
    let clamped = opacity.clamp(0.0, 1.0);
    let is_opaque = (clamped - 1.0).abs() <= f32::EPSILON;
    let pushed_layer = if blend == BlendMode::Normal && is_opaque {
        false
    } else if blend == BlendMode::Normal {
        ctx.push_opacity_layer(clamped);
        true
    } else if is_opaque {
        ctx.push_blend_layer(to_peniko_blend(blend));
        true
    } else {
        ctx.push_layer(
            None,
            Some(to_peniko_blend(blend)),
            Some(clamped),
            None,
            None,
        );
        true
    };
    transform_stack.push((next, pushed_layer));
}

fn execute_layer_pop(ctx: &mut RenderContext, transform_stack: &mut Vec<(Affine, bool)>) {
    if transform_stack.len() > 1
        && let Some((_, pushed)) = transform_stack.pop()
        && pushed
    {
        ctx.pop_layer();
    }
    let parent = transform_stack
        .last()
        .map_or(Affine::IDENTITY, |&(aff, _)| aff);
    ctx.set_transform(parent);
}

fn execute_op(s: &mut RenderScratch<'_>, op: &DisplayOp) -> Result<(), RastrError> {
    let _ = &s.resources;
    match op {
        DisplayOp::PushClip { rect, radii } => {
            write_rounded_rect_path(s.path, *rect, *radii);
            s.ctx.push_clip_path(s.path);
        }
        DisplayOp::PopClip => s.ctx.pop_clip(),
        DisplayOp::PushLayer {
            transform,
            opacity,
            blend,
        } => {
            execute_layer_push(s.ctx, s.transform_stack, *transform, *opacity, *blend);
        }
        DisplayOp::PopLayer => execute_layer_pop(s.ctx, s.transform_stack),
        DisplayOp::FillRect { rect, paint } => {
            apply_paint(s.ctx, paint);
            s.ctx.fill_rect(&to_krect(*rect));
        }
        DisplayOp::StrokeRect {
            rect,
            stroke,
            paint,
        } => {
            apply_paint(s.ctx, paint);
            s.ctx.set_stroke(Stroke::new(stroke.width));
            s.ctx.stroke_rect(&to_krect(*rect));
        }
        DisplayOp::FillRoundedRect { rect, radii, paint } => {
            apply_paint(s.ctx, paint);
            write_rounded_rect_path(s.path, *rect, *radii);
            s.ctx.fill_path(s.path);
        }
        DisplayOp::FillPath {
            svg_path,
            rule,
            paint,
        } => {
            if let Ok(path) = BezPath::from_svg(svg_path) {
                apply_paint(s.ctx, paint);
                s.ctx.set_fill_rule(match rule {
                    FillRule::NonZero => Fill::NonZero,
                    FillRule::EvenOdd => Fill::EvenOdd,
                });
                s.ctx.fill_path(&path);
            }
        }
        DisplayOp::StrokePath {
            svg_path,
            stroke,
            paint,
        } => {
            if let Ok(path) = BezPath::from_svg(svg_path) {
                apply_paint(s.ctx, paint);
                s.ctx.set_stroke(Stroke::new(stroke.width));
                s.ctx.stroke_path(&path);
            }
        }
        DisplayOp::DrawImage {
            src_width,
            src_height,
            rgba,
            rect,
        } => {
            draw_image(s.ctx, *src_width, *src_height, rgba, *rect);
        }
        DisplayOp::DrawGlyphRun {
            font_id,
            font_size,
            transform,
            glyphs,
            paint,
        } => {
            let current = s
                .transform_stack
                .last()
                .map_or(Affine::IDENTITY, |&(aff, _)| aff);
            let run = GlyphRun {
                font_id: *font_id,
                font_size: *font_size,
                transform: *transform,
                glyphs,
                paint,
            };
            draw_glyph_run(s.ctx, s.fonts, s.path, current, &run)?;
        }
        DisplayOp::DrawShadow {
            rect,
            radii,
            offset,
            blur,
            color,
        } => {
            draw_shadow(s.ctx, s.path, *rect, *radii, *offset, *blur, *color);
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
        let (w, h) = validate_dimensions(size)?;
        let ctx = match self.cached_ctx.as_mut() {
            Some((cw, ch, existing)) if *cw == w && *ch == h => {
                existing.reset();
                existing
            }
            _ => {
                self.cached_ctx = Some((w, h, RenderContext::new(w, h)));
                match self.cached_ctx.as_mut() {
                    Some((_, _, created)) => created,
                    None => {
                        return Err(RastrError::InvalidDimensions {
                            width: u32::from(w),
                            height: u32::from(h),
                        });
                    }
                }
            }
        };
        render_into(
            ctx,
            &self.fonts,
            &mut self.scratch_path,
            &mut self.transform_stack,
            list,
            (w, h),
            scale,
        )
    }
}
