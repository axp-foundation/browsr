//! Inline formatting context run painter for mixed styled text spans.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::layout::LayoutBox;

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::control_paint::text_extras_from_style;
use super::scaled::SceneResources;
use super::text_paint::{TextPaintStyle, paint_single_line_text_and_extras};

/// Paint backgrounds and borders for multi-line inline elements owned by container `b`.
#[allow(clippy::too_many_arguments)]
fn paint_multi_line_inline_fragments(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let frags = b.inline_fragments();
    if frags.is_empty() {
        return;
    }
    let mut counts: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for f in frags {
        *counts.entry(f.dom_slot).or_insert(0) += 1;
    }
    for f in frags {
        if counts.get(&f.dom_slot).copied().unwrap_or(0) <= 1 {
            continue;
        }
        let Some(st) = resources.styles.and_then(|s| s.get(&f.dom_slot)) else {
            continue;
        };
        let x0 = box_origin.0 + f64::from(f.rect.x * sx);
        let y0 = box_origin.1 + f64::from(f.rect.y * sy);
        let w = f64::from(f.rect.width * sx).max(0.0);
        let h = f64::from(f.rect.height * sy).max(0.0);
        let rect = KRect::new(x0, y0, x0 + w, y0 + h);
        if rect.y1 < clip_rect.y0 || rect.y0 > clip_rect.y1 {
            continue;
        }
        if let Some(bg) = st.background
            && let Some(paint) = color_with_opacity(bg, st.opacity)
        {
            ctx.set_paint(paint);
            ctx.fill_rect(&rect);
        }
        if st.border_width > 0.0
            && let Some(bc) = st.border_color
            && let Some(paint) = color_with_opacity(bc, st.opacity)
        {
            let bw = f64::from(st.border_width * scale_min);
            ctx.set_paint(paint);
            ctx.fill_rect(&KRect::new(rect.x0, rect.y0, rect.x1, rect.y0 + bw));
            ctx.fill_rect(&KRect::new(rect.x0, rect.y1 - bw, rect.x1, rect.y1));
            ctx.fill_rect(&KRect::new(rect.x0, rect.y0, rect.x0 + bw, rect.y1));
            ctx.fill_rect(&KRect::new(rect.x1 - bw, rect.y0, rect.x1, rect.y1));
        }
    }
}

/// Paint all positioned [`crate::layout::InlineRun`] entries owned by container `b`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_inline_runs(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    paint_multi_line_inline_fragments(ctx, b, box_origin, clip_rect, sx, sy, scale_min, resources);
    let runs = b.inline_runs();
    if runs.is_empty() {
        return;
    }
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let x0 = box_origin.0 + f64::from(run.x * sx);
        let y0 = box_origin.1 + f64::from(run.y * sy);
        let w = f64::from(run.width * sx).max(1.0);
        let h = f64::from(run.height * sy).max(1.0);
        let run_rect = KRect::new(x0, y0, x0 + w, y0 + h);
        if run_rect.y1 < clip_rect.y0 || run_rect.y0 > clip_rect.y1 {
            continue;
        }
        if let Some(bg) = run.background
            && let Some(paint) = color_with_opacity(bg, run.opacity)
        {
            ctx.set_paint(paint);
            ctx.fill_rect(&run_rect);
        }
        let fg = run.color.unwrap_or(DEFAULT_TEXT_COLOR);
        let Some(paint) = color_with_opacity(fg, run.opacity) else {
            continue;
        };
        let text_style = resources.styles.and_then(|s| s.get(&run.slot_index));
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: run.font_weight,
            italic: run.font_italic,
            stretch: run.font_stretch,
            white_space: crate::css::WhiteSpace::NoWrap,
            text_overflow_ellipsis: false,
        };
        let extras = text_extras_from_style(text_style, b.bounds.width);
        let font_px = (run.font_size.max(6.0) * scale_min).min(256.0);
        let paint_max_x = clip_rect.x1.max(run_rect.x1) + 1.0;
        if let Some(ref elem_font) = resources.resolve_element_font(run.slot_index, Some(&run.text))
        {
            paint_single_line_text_and_extras(
                ctx,
                elem_font,
                &run.text,
                run_rect,
                paint_max_x,
                font_px,
                paint,
                fg,
                run.opacity,
                scale_min,
                paint_style,
                &extras,
            );
        } else if let Some(default_font) = resources.font {
            paint_single_line_text_and_extras(
                ctx,
                default_font,
                &run.text,
                run_rect,
                paint_max_x,
                font_px,
                paint,
                fg,
                run.opacity,
                scale_min,
                paint_style,
                &extras,
            );
        }
    }
}
