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
        let mut extras = text_extras_from_style(text_style, b.bounds.width);
        extras.text_transform = crate::css::TextTransform::None;
        extras.text_decoration = run.text_decoration;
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

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;
    use crate::layout::{Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    fn render_html(
        html: &str,
        width: u32,
        height: u32,
    ) -> (crate::layout::LayoutTree, crate::raster::RasterFrame) {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: width as f32,
            height: height as f32,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let font = resolve_bundled_orlo_font(None, 400, false);
        let ctx = PaintContext {
            font_bytes: Some(font),
            ..PaintContext::default()
        };
        let frame = render_rgba_with_resources(&dom, &layout, &styles, &ctx, width, height)
            .expect("render html");
        (layout, frame)
    }

    #[test]
    fn case1_br_splits_into_two_distinct_non_overlapping_lines() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;color:#000;font-size:16px;">
            <div id="t">1 one<br>two three</div>
        </body></html>"#;
        let (layout, frame) = render_html(html, 200, 80);
        let runs: Vec<_> = layout
            .boxes()
            .iter()
            .flat_map(|b| b.inline_runs().iter())
            .collect();
        let mut ys: Vec<i32> = runs.iter().map(|r| r.y.round() as i32).collect();
        ys.sort_unstable();
        ys.dedup();
        assert_eq!(
            ys.len(),
            2,
            "expected exactly 2 line y positions for <br>, got {ys:?} from runs {runs:?}"
        );
        assert!(
            ys[1] > ys[0] + 10,
            "second line must sit below first line, got {ys:?}"
        );
        let line1_ink = (0..100u32)
            .flat_map(|x| ((ys[0] as u32)..(ys[1] as u32)).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * frame.width + x) * 4) as usize;
                frame.rgba[i] < 128 && frame.rgba[i + 1] < 128 && frame.rgba[i + 2] < 128
            })
            .count();
        let line2_ink = (0..100u32)
            .flat_map(|x| ((ys[1] as u32)..frame.height).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * frame.width + x) * 4) as usize;
                frame.rgba[i] < 128 && frame.rgba[i + 1] < 128 && frame.rgba[i + 2] < 128
            })
            .count();
        assert!(line1_ink > 20, "expected ink on line 1, got {line1_ink}");
        assert!(line2_ink > 20, "expected ink on line 2, got {line2_ink}");
    }

    #[test]
    fn case2_direct_text_respects_left_border_and_padding() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;">
            <div style="border-left:3px solid #cccccc;padding-left:20px;color:#000;font-size:16px;">hello</div>
        </body></html>"#;
        let (layout, frame) = render_html(html, 200, 40);
        let runs: Vec<_> = layout
            .boxes()
            .iter()
            .flat_map(|b| b.inline_runs().iter())
            .collect();
        assert!(!runs.is_empty(), "expected placed inline run");
        for run in &runs {
            assert!(
                run.x >= 23.0 - 0.1,
                "expected run.x >= 23.0 after 3px border + 20px padding, got {}",
                run.x
            );
        }
        // Padding region [4..22) must contain zero dark text ink pixels.
        let padding_ink = (4..22u32)
            .flat_map(|x| (0..frame.height).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * frame.width + x) * 4) as usize;
                frame.rgba[i] < 128 && frame.rgba[i + 1] < 128 && frame.rgba[i + 2] < 128
            })
            .count();
        assert_eq!(
            padding_ink, 0,
            "expected zero ink pixels in left padding region, got {padding_ink}"
        );
        let content_ink = (23..100u32)
            .flat_map(|x| (0..frame.height).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * frame.width + x) * 4) as usize;
                frame.rgba[i] < 128 && frame.rgba[i + 1] < 128 && frame.rgba[i + 2] < 128
            })
            .count();
        assert!(
            content_ink > 20,
            "expected dark text ink inside content box, got {content_ink}"
        );
    }

    #[test]
    fn case3_inline_flex_direct_text_emits_runs_and_paints_white_on_blue() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;">
            <a style="display:inline-flex;background:#0066cc;color:#ffffff;padding:6px 12px;font-size:16px;">3 Get Started</a>
        </body></html>"#;
        let (layout, frame) = render_html(html, 200, 60);
        let runs: Vec<_> = layout
            .boxes()
            .iter()
            .flat_map(|b| b.inline_runs().iter())
            .collect();
        assert!(
            !runs.is_empty(),
            "inline-flex direct text must emit placed InlineRun"
        );
        let white_on_blue = (12..140u32)
            .flat_map(|x| (6..28u32).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * frame.width + x) * 4) as usize;
                frame.rgba[i] > 200 && frame.rgba[i + 1] > 200 && frame.rgba[i + 2] > 200
            })
            .count();
        assert!(
            white_on_blue > 20,
            "expected white text pixels on blue inline-flex background, got {white_on_blue}"
        );
    }

    #[test]
    fn case4_anchor_href_paints_underline_below_baseline() {
        let html = r##"<!doctype html><html><body style="margin:0;padding:0;background:#fff;font-size:16px;">
            <a href="#">one link</a>
        </body></html>"##;
        let (layout, frame) = render_html(html, 160, 40);
        let runs: Vec<_> = layout
            .boxes()
            .iter()
            .flat_map(|b| b.inline_runs().iter())
            .collect();
        assert!(!runs.is_empty(), "expected placed inline run for link");
        assert!(
            runs.iter().all(|r| r.text_decoration.line.underline),
            "every run inside <a href> must carry underline decoration"
        );
        // Check continuous horizontal blue underline below text baseline (~y=10..26).
        let row_counts: Vec<(u32, usize)> = (10..26u32)
            .map(|y| {
                let c = (0..80u32)
                    .filter(|&x| {
                        let i = ((y * frame.width + x) * 4) as usize;
                        frame.rgba[i] < 80 && frame.rgba[i + 2] > 180
                    })
                    .count();
                (y, c)
            })
            .collect();
        let max_row_blue = row_counts.iter().map(|&(_, c)| c).max().unwrap_or(0);
        assert!(
            max_row_blue > 30,
            "expected continuous horizontal blue underline row (>30px wide), got {max_row_blue}; rows={row_counts:?}; runs={runs:?}"
        );
    }
}
