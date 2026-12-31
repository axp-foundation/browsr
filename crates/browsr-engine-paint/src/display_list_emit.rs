//! Zero-raster emission of backend-agnostic [`rastr::DisplayList`] commands from layout.

use rastr::{
    Affine2D, BlendMode, Color as RColor, CornerRadii, DisplayList, DisplayOp, ExtendMode,
    GradientStop as RGradientStop, Paint, RasterBackend, Rect as RRect, StrokeStyle,
    VelloCpuBackend,
};

use crate::css::{
    BackgroundImage, BorderRadii, Color, LinearGradient, RadialGradient, StyleMap, Transform2D,
};
use crate::display_plan::{has_non_identity_transform, has_visible_border, should_skip_paint_box};
use crate::error::PaintError;
use crate::geom::Rect;
use crate::layout::{LayoutBox, LayoutTree};

const REDACT_COLOR: RColor = RColor::rgba(0x18, 0x18, 0x18, 0xFF);

/// Build a zero-raster [`rastr::DisplayList`] from `layout` and `styles`.
///
/// Shares box-visibility, transform, and border predicates with [`crate::build_display_plan`]
/// and never allocates a framebuffer or increments [`crate::raster_alloc_count`].
#[must_use]
pub fn build_rastr_display_list(layout: &LayoutTree, styles: &StyleMap) -> DisplayList {
    let mut list = DisplayList::new();
    for b in layout.boxes() {
        if should_skip_paint_box(b) {
            continue;
        }
        emit_box_to_display_list(b, styles, &mut list);
    }
    list
}

/// Render `list` into a packed RGBA8 buffer of `(width, height)` pixels via `rastr`.
///
/// Records one allocation in [`crate::raster_alloc_count`].
pub fn render_display_list_rgba(
    list: &DisplayList,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, PaintError> {
    crate::display_plan::record_raster_alloc();
    let mut backend = VelloCpuBackend::new();
    backend
        .render(list, (width, height), 1.0)
        .map_err(|err| PaintError::Paint(err.to_string()))
}

fn emit_box_to_display_list(b: &LayoutBox, styles: &StyleMap, list: &mut DisplayList) {
    let fx = b.effects.as_deref();
    let rect = to_rastr_rect(b.bounds);
    let radii = fx.map_or(CornerRadii::default(), |f| {
        to_rastr_radii(f.border_radii, b.bounds)
    });

    let pushed_clip = if let Some(clip) = b.clip_rect {
        list.push(DisplayOp::PushClip {
            rect: to_rastr_rect(clip),
            radii,
        });
        true
    } else {
        false
    };

    let transform = fx.map_or(Transform2D::default(), |f| f.transform);
    let pushed_layer = has_non_identity_transform(transform) || b.opacity < 1.0;
    if pushed_layer {
        list.push(DisplayOp::PushLayer {
            transform: to_rastr_transform(transform, b.bounds),
            opacity: b.opacity.clamp(0.0, 1.0),
            blend: BlendMode::Normal,
        });
    }

    if b.is_sensitive {
        list.push(DisplayOp::FillRect {
            rect,
            paint: Paint::Solid(REDACT_COLOR),
        });
    } else {
        emit_box_contents(b, styles, rect, radii, list);
    }

    if pushed_layer {
        list.push(DisplayOp::PopLayer);
    }
    if pushed_clip {
        list.push(DisplayOp::PopClip);
    }
}

fn emit_box_contents(
    b: &LayoutBox,
    styles: &StyleMap,
    rect: RRect,
    radii: CornerRadii,
    list: &mut DisplayList,
) {
    let fx = b.effects.as_deref();
    if let Some(fx) = fx {
        for shadow in &fx.box_shadows {
            if shadow.inset || shadow.color.a == 0 {
                continue;
            }
            list.push(DisplayOp::DrawShadow {
                rect,
                radii,
                offset: (f64::from(shadow.offset_x), f64::from(shadow.offset_y)),
                blur: f64::from(shadow.blur.max(0.0)),
                color: to_rastr_color(shadow.color),
            });
        }
    }

    if let Some(bg) = b.background.filter(|c| c.a > 0) {
        push_fill(list, rect, radii, Paint::Solid(to_rastr_color(bg)));
    }

    if let Some(grad) = fx.and_then(|f| f.background_gradient.as_ref()) {
        push_fill(list, rect, radii, linear_gradient_paint(grad, rect));
    } else if let Some(style) = styles.get(&b.slot_index) {
        for layer in &style.background_layers {
            match &layer.image {
                BackgroundImage::LinearGradient(grad) => {
                    push_fill(list, rect, radii, linear_gradient_paint(grad, rect));
                }
                BackgroundImage::RadialGradient(grad) => {
                    push_fill(list, rect, radii, radial_gradient_paint(grad, rect));
                }
                _ => {}
            }
        }
    }

    if has_visible_border(b) {
        let (width, color) = resolve_border_stroke(b);
        if width > 0.0 && color.a > 0 {
            list.push(DisplayOp::StrokeRect {
                rect,
                stroke: StrokeStyle {
                    width: f64::from(width),
                },
                paint: Paint::Solid(to_rastr_color(color)),
            });
        }
    }
}

fn push_fill(list: &mut DisplayList, rect: RRect, radii: CornerRadii, paint: Paint) {
    let has_radius = radii.top_left > 0.0
        || radii.top_right > 0.0
        || radii.bottom_right > 0.0
        || radii.bottom_left > 0.0;
    if has_radius {
        list.push(DisplayOp::FillRoundedRect { rect, radii, paint });
    } else {
        list.push(DisplayOp::FillRect { rect, paint });
    }
}

fn resolve_border_stroke(b: &LayoutBox) -> (f32, Color) {
    if b.border_width > 0.0
        && let Some(color) = b.border_color
    {
        return (b.border_width, color);
    }
    if let Some(fx) = b.effects.as_deref() {
        let sides = &fx.border_sides;
        for side in [sides.top, sides.right, sides.bottom, sides.left] {
            if side.width > 0.0
                && let Some(color) = side.color
            {
                return (side.width, color);
            }
        }
    }
    (
        0.0,
        Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        },
    )
}

fn linear_gradient_paint(grad: &LinearGradient, rect: RRect) -> Paint {
    let rad = f64::from(grad.angle_deg).to_radians();
    let dx = rad.sin();
    let dy = -rad.cos();
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let half_len = (rect.width * dx.abs() + rect.height * dy.abs()) * 0.5;
    let stops = grad
        .stops
        .iter()
        .map(|s| RGradientStop {
            offset: s.position.clamp(0.0, 1.0),
            color: to_rastr_color(s.color),
        })
        .collect();
    Paint::LinearGradient {
        start: (cx - dx * half_len, cy - dy * half_len),
        end: (cx + dx * half_len, cy + dy * half_len),
        stops,
        extend: ExtendMode::Pad,
    }
}

fn radial_gradient_paint(grad: &RadialGradient, rect: RRect) -> Paint {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let radius = rect.width.max(rect.height) * 0.5;
    let stops = grad
        .stops
        .iter()
        .map(|s| RGradientStop {
            offset: s.position.clamp(0.0, 1.0),
            color: to_rastr_color(s.color),
        })
        .collect();
    Paint::RadialGradient {
        center: (cx, cy),
        radius: radius.max(1.0),
        stops,
        extend: ExtendMode::Pad,
    }
}

fn to_rastr_rect(r: Rect) -> RRect {
    RRect::new(
        f64::from(r.x),
        f64::from(r.y),
        f64::from(r.width),
        f64::from(r.height),
    )
}

fn to_rastr_color(c: Color) -> RColor {
    RColor::rgba(c.r, c.g, c.b, c.a)
}

fn to_rastr_radii(r: BorderRadii, bounds: Rect) -> CornerRadii {
    let w = f64::from(bounds.width.max(0.0));
    let h = f64::from(bounds.height.max(0.0));
    let resolve = |rx: f32, ry: f32, rx_pct: f32, ry_pct: f32| {
        let x = f64::from(rx) + w * f64::from(rx_pct) / 100.0;
        let y = f64::from(ry) + h * f64::from(ry_pct) / 100.0;
        x.max(y).max(0.0)
    };
    CornerRadii {
        top_left: resolve(
            r.top_left.rx,
            r.top_left.ry,
            r.top_left.rx_pct,
            r.top_left.ry_pct,
        ),
        top_right: resolve(
            r.top_right.rx,
            r.top_right.ry,
            r.top_right.rx_pct,
            r.top_right.ry_pct,
        ),
        bottom_right: resolve(
            r.bottom_right.rx,
            r.bottom_right.ry,
            r.bottom_right.rx_pct,
            r.bottom_right.ry_pct,
        ),
        bottom_left: resolve(
            r.bottom_left.rx,
            r.bottom_left.ry,
            r.bottom_left.rx_pct,
            r.bottom_left.ry_pct,
        ),
    }
}

fn to_rastr_transform(t: Transform2D, bounds: Rect) -> Affine2D {
    let (tx, ty) = t.translation(bounds.width, bounds.height);
    let tr = Affine2D::translate(f64::from(tx), f64::from(ty));
    let sc = Affine2D::scale(f64::from(t.scale_x), f64::from(t.scale_y));
    tr.multiply(sc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{BorderSides, BoxShadow, ComputedStyle, GradientStop, compute_styles};
    use crate::dom::parse_html_chunked;
    use crate::layout::{BoxPaintEffects, Viewport, compute_layout};

    fn sample_card_effects() -> BoxPaintEffects {
        BoxPaintEffects {
            background_gradient: Some(LinearGradient {
                angle_deg: 90.0,
                direction_keyword: None,
                color_interpolation: None,
                stops: vec![
                    GradientStop {
                        color: Color {
                            r: 255,
                            g: 0,
                            b: 0,
                            a: 255,
                        },
                        position: 0.0,
                    },
                    GradientStop {
                        color: Color {
                            r: 0,
                            g: 0,
                            b: 255,
                            a: 255,
                        },
                        position: 1.0,
                    },
                ],
            }),
            box_shadows: vec![BoxShadow {
                inset: false,
                offset_x: 2.0,
                offset_y: 2.0,
                blur: 4.0,
                spread: 0.0,
                color: Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 180,
                },
            }],
            border_radii: BorderRadii::uniform(6.0),
            border_sides: BorderSides::default(),
            ..BoxPaintEffects::default()
        }
    }

    #[test]
    fn build_rastr_display_list_is_zero_raster_and_renders_non_blank() {
        let dom = parse_html_chunked(
            r#"<!doctype html><body style="margin:0"><div id="card">ok</div></body>"#,
        );
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 120.0,
            height: 80.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let fx = sample_card_effects();
        let base_layout = compute_layout(&dom, &styles, vp);
        let mut b = base_layout.boxes()[0].clone();
        b.slot_index = 1;
        b.bounds = Rect {
            x: 10.0,
            y: 10.0,
            width: 80.0,
            height: 40.0,
        };
        b.visible = true;
        b.background = Some(Color {
            r: 240,
            g: 240,
            b: 240,
            a: 255,
        });
        b.opacity = 0.8;
        b.clip_rect = Some(Rect {
            x: 0.0,
            y: 0.0,
            width: 120.0,
            height: 80.0,
        });
        b.effects = Some(Box::new(fx));
        let layout = LayoutTree::new(vp, vec![b], 4);
        let mut map = styles;
        map.insert(1, ComputedStyle::default());

        let before = crate::raster_alloc_count();
        let list = build_rastr_display_list(&layout, &map);
        assert_eq!(crate::raster_alloc_count(), before);
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, DisplayOp::PushClip { .. }))
        );
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, DisplayOp::PushLayer { .. }))
        );
        assert!(
            list.ops
                .iter()
                .any(|op| matches!(op, DisplayOp::DrawShadow { .. }))
        );
        assert!(list.ops.iter().any(|op| matches!(
            op,
            DisplayOp::FillRoundedRect {
                paint: Paint::LinearGradient { .. },
                ..
            }
        )));

        let rgba = render_display_list_rgba(&list, 120, 80).expect("render display list");
        assert_eq!(crate::raster_alloc_count(), before + 1);
        assert_eq!(rgba.len(), 120 * 80 * 4);
        assert!(rgba.iter().any(|&v| v > 0));
    }
}
