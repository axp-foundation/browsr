//! Inline formatting context run painter for mixed styled text spans.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::layout::LayoutBox;

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::control_paint::text_extras_from_style;
use super::mask_paint::{
    has_background_clip_text, paint_background_clip_text_run, resolve_bg_clip_text_owner,
};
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
        if !has_background_clip_text(Some(st))
            && let Some(bg) = st.background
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

fn collect_bg_clip_text_rects(
    runs: &[crate::layout::InlineRun],
    box_origin: (f64, f64),
    sx: f32,
    sy: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> std::collections::HashMap<u32, KRect> {
    let mut rects: std::collections::HashMap<u32, KRect> = std::collections::HashMap::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some((owner_slot, _)) = resolve_bg_clip_text_owner(run.slot_index, resources) {
            let x0 = box_origin.0 + f64::from(run.x * sx);
            let y0 = box_origin.1 + f64::from(run.y * sy);
            let r = KRect::new(
                x0,
                y0,
                x0 + f64::from(run.width * sx).max(1.0),
                y0 + f64::from(run.height * sy).max(1.0),
            );
            rects
                .entry(owner_slot)
                .and_modify(|u| *u = u.union(r))
                .or_insert(r);
        }
    }
    rects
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
    let clip_owner_rects = collect_bg_clip_text_rects(runs, box_origin, sx, sy, resources);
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
        let text_style = resources.styles.and_then(|s| s.get(&run.slot_index));
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: run.font_weight,
            italic: run.font_italic,
            stretch: run.font_stretch,
            white_space: crate::css::WhiteSpace::NoWrap,
            text_overflow_ellipsis: false,
        };
        let font_px = (run.font_size.max(6.0) * scale_min).min(256.0);
        if let Some((owner_slot, st)) = resolve_bg_clip_text_owner(run.slot_index, resources) {
            let grad_rect = clip_owner_rects
                .get(&owner_slot)
                .copied()
                .unwrap_or(run_rect);
            paint_background_clip_text_run(
                ctx,
                st,
                &run.text,
                run.slot_index,
                run_rect,
                grad_rect,
                b.bounds.width,
                font_px,
                paint_style,
                scale_min,
                run.text_decoration,
                run.opacity,
                resources,
            );
        } else if let Some(bg) = run.background
            && let Some(paint) = color_with_opacity(bg, run.opacity)
        {
            ctx.set_paint(paint);
            ctx.fill_rect(&run_rect);
        }
        let fg = run.color.unwrap_or(DEFAULT_TEXT_COLOR);
        let Some(paint) = color_with_opacity(fg, run.opacity) else {
            continue;
        };
        let mut extras = text_extras_from_style(text_style, b.bounds.width);
        extras.text_transform = crate::css::TextTransform::None;
        extras.text_decoration = run.text_decoration;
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

    fn count_non_white(
        frame: &crate::raster::RasterFrame,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) -> usize {
        let mut count = 0;
        for y in y0..y1.min(frame.height) {
            for x in x0..x1.min(frame.width) {
                let i = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[i] < 245 || frame.rgba[i + 1] < 245 || frame.rgba[i + 2] < 245 {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn case5_radio_and_checkbox_paint_distinct_checked_and_unchecked_controls() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;">
            <input id="r1" type="radio" checked style="position:absolute;left:10px;top:10px;width:16px;height:16px;">
            <input id="r2" type="radio" style="position:absolute;left:40px;top:10px;width:16px;height:16px;">
            <input id="c1" type="checkbox" checked style="position:absolute;left:70px;top:10px;width:16px;height:16px;">
            <input id="c2" type="checkbox" style="position:absolute;left:100px;top:10px;width:16px;height:16px;">
        </body></html>"#;
        let (_layout, frame) = render_html(html, 140, 40);
        let r_checked = count_non_white(&frame, 8, 8, 28, 28);
        let r_unchecked = count_non_white(&frame, 38, 8, 58, 28);
        let c_checked = count_non_white(&frame, 68, 8, 88, 28);
        let c_unchecked = count_non_white(&frame, 98, 8, 118, 28);
        assert!(
            r_unchecked > 15,
            "unchecked radio must paint border, got {r_unchecked}"
        );
        assert!(
            r_checked > r_unchecked + 10,
            "checked radio must paint inner dot ({r_checked} vs {r_unchecked})"
        );
        assert!(
            c_unchecked > 15,
            "unchecked checkbox must paint border, got {c_unchecked}"
        );
        assert!(
            c_checked > c_unchecked + 40,
            "checked checkbox must paint filled box + checkmark ({c_checked} vs {c_unchecked})"
        );
    }

    #[test]
    fn case6_background_clip_text_paints_gradient_glyphs_not_solid_rect() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;">
            <span style="background:linear-gradient(90deg,#f00,#00f);-webkit-background-clip:text;background-clip:text;color:transparent;font-size:24px;">8 Gradient text</span>
        </body></html>"#;
        let (_layout, frame) = render_html(html, 260, 48);
        let mut red_pixels = 0usize;
        let mut blue_pixels = 0usize;
        let mut white_pixels = 0usize;
        for y in 0..32u32 {
            for x in 0..200u32 {
                let i = ((y * frame.width + x) * 4) as usize;
                let (r, g, b) = (frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]);
                if r > 180 && b < 100 && g < 100 {
                    red_pixels += 1;
                } else if b > 180 && r < 100 && g < 100 {
                    blue_pixels += 1;
                } else if r > 245 && g > 245 && b > 245 {
                    white_pixels += 1;
                }
            }
        }
        assert!(
            red_pixels > 10,
            "expected red gradient glyph pixels, got {red_pixels}"
        );
        assert!(
            blue_pixels > 10,
            "expected blue gradient glyph pixels, got {blue_pixels}"
        );
        assert!(
            white_pixels > 1000,
            "background outside glyphs must remain white, got only {white_pixels} white pixels"
        );
    }

    #[test]
    fn case7_mask_svg_data_url_cuts_circle_out_of_solid_box() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;">
            <span style="position:absolute;left:0;top:0;display:inline-block;width:24px;height:24px;background:#c00;-webkit-mask:url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 24 24%22><circle cx=%2212%22 cy=%2212%22 r=%2210%22/></svg>') center/contain no-repeat;mask:url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 viewBox=%220 0 24 24%22><circle cx=%2212%22 cy=%2212%22 r=%2210%22/></svg>') center/contain no-repeat;"></span>
        </body></html>"#;
        let (_layout, frame) = render_html(html, 40, 40);
        let center = ((12 * frame.width + 12) * 4) as usize;
        assert!(
            frame.rgba[center] > 180 && frame.rgba[center + 1] < 40 && frame.rgba[center + 2] < 40,
            "center (12,12) must be red, got {:?}",
            &frame.rgba[center..center + 4]
        );
        let corner = ((frame.width + 1) * 4) as usize;
        assert!(
            frame.rgba[corner] > 240
                && frame.rgba[corner + 1] > 240
                && frame.rgba[corner + 2] > 240,
            "corner (1,1) must remain white outside masked circle, got {:?}",
            &frame.rgba[corner..corner + 4]
        );
    }

    #[test]
    fn case8_inline_svg_stroke_current_color_with_fill_none() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#fff;color:#000;">
            <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" style="position:absolute;left:0;top:0;"><path d="M4 12h16M12 4v16"/></svg>
        </body></html>"#;
        let (_layout, frame) = render_html(html, 40, 40);
        for (x, y) in [(12u32, 12u32), (6, 12), (12, 6)] {
            let i = ((y * frame.width + x) * 4) as usize;
            assert!(
                frame.rgba[i] < 60 && frame.rgba[i + 1] < 60 && frame.rgba[i + 2] < 60,
                "expected dark stroke at ({x},{y}), got {:?}",
                &frame.rgba[i..i + 4]
            );
        }
        let corner = ((2 * frame.width + 2) * 4) as usize;
        assert!(
            frame.rgba[corner] > 240
                && frame.rgba[corner + 1] > 240
                && frame.rgba[corner + 2] > 240,
            "expected white at corner (2,2), got {:?}",
            &frame.rgba[corner..corner + 4]
        );
    }
}
