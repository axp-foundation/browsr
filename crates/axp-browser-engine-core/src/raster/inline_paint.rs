//! Inline formatting context run painter for mixed styled text spans.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::Overflow;
use crate::layout::LayoutBox;

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity, fill_rect_or_rounded};
use super::border_paint::{paint_borders, scale_border_radii};
use super::control_paint::text_extras_from_style;
use super::mask_paint::{
    has_background_clip_text, paint_background_clip_text_run, resolve_bg_clip_text_owner,
};
use super::scaled::SceneResources;
use super::text_paint::{
    TextPaintStyle, paint_single_line_text_and_extras, truncate_prefix_with_ellipsis,
};

/// Paint backgrounds and borders for all inline elements (single-line and multi-line)
/// owned by container `b`, returning the set of inline element slots that painted a background.
#[allow(clippy::too_many_arguments)]
fn paint_inline_fragments(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> std::collections::HashSet<u32> {
    let mut painted_bg_slots = std::collections::HashSet::new();
    let frags = b.inline_fragments();
    if frags.is_empty() {
        return painted_bg_slots;
    }
    for f in frags {
        if f.dom_slot == b.slot_index {
            continue;
        }
        let Some(st) = resources.styles.and_then(|s| s.get(&f.dom_slot)) else {
            continue;
        };
        if st.visibility != crate::css::Visibility::Visible {
            continue;
        }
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
            let radii = scale_border_radii(st.border_radii, rect, scale_min);
            ctx.set_paint(paint);
            fill_rect_or_rounded(ctx, rect, radii);
            painted_bg_slots.insert(f.dom_slot);
        }
        if st.border_sides.used_widths().iter().any(|&w| w > 0.0) {
            paint_borders(
                ctx,
                rect,
                &st.border_sides,
                st.border_radii,
                st.color,
                st.opacity,
                scale_min,
            );
        }
    }
    painted_bg_slots
}

fn run_bg_covered_by_fragment(
    run_slot: u32,
    painted_bg_slots: &std::collections::HashSet<u32>,
    resources: &SceneResources<'_, '_, '_>,
) -> bool {
    if painted_bg_slots.is_empty() {
        return false;
    }
    if painted_bg_slots.contains(&run_slot) {
        return true;
    }
    let Some(dom) = resources.dom else {
        return false;
    };
    let Some(slot) = dom.get(run_slot) else {
        return false;
    };
    slot.parent != crate::dom::NO_NODE && painted_bg_slots.contains(&slot.parent)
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

fn run_rect_scaled(
    run: &crate::layout::InlineRun,
    box_origin: (f64, f64),
    sx: f32,
    sy: f32,
) -> KRect {
    let x0 = box_origin.0 + f64::from(run.x * sx);
    let y0 = box_origin.1 + f64::from(run.y * sy);
    let w = f64::from(run.width * sx).max(1.0);
    let h = f64::from(run.height * sy).max(1.0);
    KRect::new(x0, y0, x0 + w, y0 + h)
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_run_backgrounds(
    ctx: &mut RenderContext,
    runs: &[crate::layout::InlineRun],
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    painted_bg_slots: &std::collections::HashSet<u32>,
    resources: &SceneResources<'_, '_, '_>,
) {
    for run in runs {
        if run.text.is_empty()
            || resolve_bg_clip_text_owner(run.slot_index, resources).is_some()
            || run_bg_covered_by_fragment(run.slot_index, painted_bg_slots, resources)
        {
            continue;
        }
        let Some(bg) = run.background else {
            continue;
        };
        let Some(paint) = color_with_opacity(bg, run.opacity) else {
            continue;
        };
        let run_rect = run_rect_scaled(run, box_origin, sx, sy);
        if run_rect.y1 < clip_rect.y0 || run_rect.y0 > clip_rect.y1 {
            continue;
        }
        ctx.set_paint(paint);
        ctx.fill_rect(&run_rect);
    }
}

/// Return the padding box of `b` when its `overflow` clips its own text.
fn text_clip(
    b: &LayoutBox,
    rect: KRect,
    sx: f32,
    sy: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> Option<KRect> {
    let style = resources.styles?.get(&b.slot_index)?;
    let clips = |overflow| overflow != Overflow::Visible;
    if b.is_pseudo || !(clips(style.overflow_x) || clips(style.overflow_y)) {
        return None;
    }
    let is_page = resources
        .dom
        .and_then(|dom| dom.get(b.slot_index)?.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case("html") || t.eq_ignore_ascii_case("body"));
    if is_page {
        return None;
    }
    let [top, right, bottom, left] = style.border_sides.used_widths().map(f64::from);
    let (sx, sy) = (f64::from(sx), f64::from(sy));
    let mut clip = KRect::new(
        rect.x0 + left * sx,
        rect.y0 + top * sy,
        rect.x1 - right * sx,
        rect.y1 - bottom * sy,
    );
    const FAR: f64 = 1.0e6;
    if !clips(style.overflow_x) {
        (clip.x0, clip.x1) = (-FAR, FAR);
    }
    if !clips(style.overflow_y) {
        (clip.y0, clip.y1) = (-FAR, FAR);
    }
    clip.x1 = clip.x1.max(clip.x0);
    clip.y1 = clip.y1.max(clip.y0);
    Some(clip)
}

/// Paint all positioned [`crate::layout::InlineRun`] entries owned by container `b`, cut to the box
/// when its `overflow` clips.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_inline_runs(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let clip = text_clip(b, rect, sx, sy, resources);
    if let Some(clip) = &clip {
        ctx.push_clip_rect(clip);
    }
    paint_unclipped_runs(ctx, b, box_origin, rect, sx, sy, scale_min, resources);
    super::selection_paint::paint_caret(ctx, b, box_origin, (sx, sy), resources);
    if clip.is_some() {
        ctx.pop_clip();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_unclipped_runs(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) {
    let container_style = resources.styles.and_then(|s| s.get(&b.slot_index));
    let clip_overflow = container_style.is_some_and(|st| {
        st.overflow_x != crate::css::Overflow::Visible
            || st.overflow_y != crate::css::Overflow::Visible
    });
    let use_ellipsis = container_style.is_some_and(|st| {
        st.text_overflow_ellipsis && st.overflow_x != crate::css::Overflow::Visible
    });
    let is_vertical = container_style.is_some_and(|st| st.writing_mode.is_vertical());
    if clip_overflow {
        ctx.push_clip_rect(&clip_rect);
    }
    let painted_bg_slots =
        paint_inline_fragments(ctx, b, box_origin, clip_rect, sx, sy, scale_min, resources);
    let runs = b.inline_runs();
    if runs.is_empty() {
        if clip_overflow {
            ctx.pop_clip();
        }
        return;
    }
    let clip_owner_rects = collect_bg_clip_text_rects(runs, box_origin, sx, sy, resources);
    paint_inline_run_backgrounds(
        ctx,
        runs,
        box_origin,
        clip_rect,
        sx,
        sy,
        &painted_bg_slots,
        resources,
    );
    super::selection_paint::paint_highlights(ctx, b, box_origin, (sx, sy), resources);
    // Paint text glyphs, background-clip:text runs, and decorations above backgrounds.
    let overflow_info = if use_ellipsis {
        compute_ellipsis_line_limits(runs, box_origin, clip_rect, sx, sy, scale_min, resources)
    } else {
        std::collections::HashMap::new()
    };
    paint_inline_run_text_pass(
        ctx,
        runs,
        b,
        box_origin,
        clip_rect,
        sx,
        sy,
        scale_min,
        clip_overflow,
        is_vertical,
        &clip_owner_rects,
        &overflow_info,
        resources,
    );
    if clip_overflow {
        ctx.pop_clip();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_inline_run_text_pass(
    ctx: &mut RenderContext,
    runs: &[crate::layout::InlineRun],
    b: &LayoutBox,
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    clip_overflow: bool,
    is_vertical: bool,
    clip_owner_rects: &std::collections::HashMap<u32, KRect>,
    overflow_info: &std::collections::HashMap<i32, f64>,
    resources: &SceneResources<'_, '_, '_>,
) {
    let mut line_state: std::collections::HashMap<i32, (f64, bool)> =
        std::collections::HashMap::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let run_rect = run_rect_scaled(run, box_origin, sx, sy);
        if is_vertical {
            let horiz_rect = KRect::new(
                run_rect.x1,
                run_rect.y0,
                run_rect.x1 + run_rect.height(),
                run_rect.y0 + run_rect.width(),
            );
            let pivot = (run_rect.x1, run_rect.y0);
            let affine = vello_cpu::kurbo::Affine::translate(pivot)
                * vello_cpu::kurbo::Affine::rotate(std::f64::consts::FRAC_PI_2)
                * vello_cpu::kurbo::Affine::translate((-pivot.0, -pivot.1));
            let saved = super::transform_paint::push_box_transform(ctx, affine);
            paint_single_inline_run_text(
                ctx,
                run,
                &run.text,
                horiz_rect,
                horiz_rect,
                scale_min,
                b.bounds.height,
                false,
                false,
                clip_owner_rects,
                resources,
            );
            super::transform_paint::pop_box_transform(ctx, saved);
            continue;
        }
        if run_rect.y1 < clip_rect.y0 || run_rect.y0 > clip_rect.y1 {
            continue;
        }
        if let Some(&content_max_x) = overflow_info.get(&(run.y.round() as i32)) {
            let state = line_state
                .entry(run.y.round() as i32)
                .or_insert((run_rect.x0, false));
            paint_ellipsis_inline_run(
                ctx,
                run,
                run_rect,
                content_max_x,
                state,
                clip_rect,
                scale_min,
                b.bounds.width,
                clip_overflow,
                clip_owner_rects,
                resources,
            );
            continue;
        }
        paint_single_inline_run_text(
            ctx,
            run,
            &run.text,
            run_rect,
            clip_rect,
            scale_min,
            b.bounds.width,
            clip_overflow,
            false,
            clip_owner_rects,
            resources,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_ellipsis_inline_run(
    ctx: &mut RenderContext,
    run: &crate::layout::InlineRun,
    run_rect: KRect,
    content_max_x: f64,
    state: &mut (f64, bool),
    clip_rect: KRect,
    scale_min: f32,
    container_w: f32,
    clip_overflow: bool,
    clip_owner_rects: &std::collections::HashMap<u32, KRect>,
    resources: &SceneResources<'_, '_, '_>,
) {
    if state.1 {
        return;
    }
    if run_rect.x0 >= content_max_x || (run_rect.x1 > content_max_x && run.text.trim().is_empty()) {
        let ell_x = state.0.min(content_max_x);
        let ell_rect = KRect::new(ell_x, run_rect.y0, clip_rect.x1, run_rect.y1);
        paint_single_inline_run_text(
            ctx,
            run,
            "\u{2026}",
            ell_rect,
            clip_rect,
            scale_min,
            container_w,
            true,
            true,
            clip_owner_rects,
            resources,
        );
        state.1 = true;
        return;
    }
    if run_rect.x1 > content_max_x {
        let font_px = (run.font_size.max(6.0) * scale_min).min(256.0);
        let text_style = resources.styles.and_then(|s| s.get(&run.slot_index));
        let paint_style = TextPaintStyle {
            explicit_dir: text_style.and_then(|st| st.direction),
            weight: run.font_weight,
            italic: run.font_italic,
            stretch: run.font_stretch,
            white_space: crate::css::WhiteSpace::NoWrap,
            text_overflow_ellipsis: true,
        };
        let max_run_w = (clip_rect.x1 - run_rect.x0).max(0.0);
        let truncated = truncate_run_to_width(run, max_run_w, font_px, paint_style, resources);
        let (draw_text, draw_rect) = match truncated.as_deref() {
            Some(t) if !t.is_empty() && t != "\u{2026}" => (t, run_rect),
            _ => (
                "\u{2026}",
                KRect::new(
                    state.0.min(content_max_x),
                    run_rect.y0,
                    clip_rect.x1,
                    run_rect.y1,
                ),
            ),
        };
        paint_single_inline_run_text(
            ctx,
            run,
            draw_text,
            draw_rect,
            clip_rect,
            scale_min,
            container_w,
            true,
            true,
            clip_owner_rects,
            resources,
        );
        state.1 = true;
        return;
    }
    paint_single_inline_run_text(
        ctx,
        run,
        &run.text,
        run_rect,
        clip_rect,
        scale_min,
        container_w,
        clip_overflow,
        false,
        clip_owner_rects,
        resources,
    );
    if !run.text.trim().is_empty() {
        state.0 = run_rect.x1;
    }
}

fn compute_ellipsis_line_limits(
    runs: &[crate::layout::InlineRun],
    box_origin: (f64, f64),
    clip_rect: KRect,
    sx: f32,
    sy: f32,
    scale_min: f32,
    resources: &SceneResources<'_, '_, '_>,
) -> std::collections::HashMap<i32, f64> {
    let mut overflowing: std::collections::HashMap<i32, &crate::layout::InlineRun> =
        std::collections::HashMap::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let r = run_rect_scaled(run, box_origin, sx, sy);
        if r.y1 < clip_rect.y0 || r.y0 > clip_rect.y1 {
            continue;
        }
        if r.x1 > clip_rect.x1 + 0.5 {
            overflowing.entry(run.y.round() as i32).or_insert(run);
        }
    }
    let mut limits = std::collections::HashMap::new();
    for (line_key, sample) in overflowing {
        let font_px = (sample.font_size.max(6.0) * scale_min).min(256.0);
        let axes = crate::shaping_metrics::VariableAxisConfig::from_css(
            sample.font_weight,
            sample.font_stretch,
        )
        .with_italic(sample.font_italic)
        .with_optical_size(font_px);
        let font_opt = resources
            .resolve_element_font(sample.slot_index, Some("\u{2026}"))
            .or_else(|| resources.font.cloned());
        let ell_w = font_opt.as_ref().map_or(f64::from(font_px) * 0.8, |ef| {
            f64::from(crate::layout::measure_line_width(
                Some(ef),
                "\u{2026}",
                font_px,
                axes,
            ))
        });
        limits.insert(line_key, (clip_rect.x1 - ell_w).max(clip_rect.x0));
    }
    limits
}

fn truncate_run_to_width(
    run: &crate::layout::InlineRun,
    max_run_w: f64,
    font_px: f32,
    paint_style: TextPaintStyle,
    resources: &SceneResources<'_, '_, '_>,
) -> Option<String> {
    let font_opt = resources
        .resolve_element_font(run.slot_index, Some(&run.text))
        .or_else(|| resources.font.cloned());
    font_opt.as_ref().map(|ef| {
        let axes = crate::shaping_metrics::VariableAxisConfig::from_css(
            paint_style.weight,
            paint_style.stretch,
        )
        .with_italic(paint_style.italic)
        .with_optical_size(font_px);
        truncate_prefix_with_ellipsis(ef, &run.text, font_px, max_run_w, axes)
    })
}

#[allow(clippy::too_many_arguments)]
fn paint_single_inline_run_text(
    ctx: &mut RenderContext,
    run: &crate::layout::InlineRun,
    run_text: &str,
    run_rect: KRect,
    clip_rect: KRect,
    scale_min: f32,
    container_w: f32,
    clip_overflow: bool,
    use_ellipsis: bool,
    clip_owner_rects: &std::collections::HashMap<u32, KRect>,
    resources: &SceneResources<'_, '_, '_>,
) {
    if clip_overflow && run_rect.x0 >= clip_rect.x1 {
        return;
    }
    let text_style = resources.styles.and_then(|s| s.get(&run.slot_index));
    let paint_style = TextPaintStyle {
        explicit_dir: text_style.and_then(|st| st.direction),
        weight: run.font_weight,
        italic: run.font_italic,
        stretch: run.font_stretch,
        white_space: crate::css::WhiteSpace::NoWrap,
        text_overflow_ellipsis: use_ellipsis,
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
            run_text,
            run.slot_index,
            run_rect,
            grad_rect,
            container_w,
            font_px,
            paint_style,
            scale_min,
            run.text_decoration,
            run.opacity,
            resources,
        );
    }
    let fg = run.color.unwrap_or(DEFAULT_TEXT_COLOR);
    let Some(paint) = color_with_opacity(fg, run.opacity) else {
        return;
    };
    let mut extras = text_extras_from_style(text_style, container_w);
    extras.text_transform = crate::css::TextTransform::None;
    extras.text_decoration = run.text_decoration;
    let paint_max_x = if use_ellipsis {
        clip_rect.x1 + f64::from(font_px)
    } else if clip_overflow {
        clip_rect.x1
    } else {
        clip_rect.x1.max(run_rect.x1) + 1.0
    };
    let elem_font = resources.resolve_element_font(run.slot_index, Some(run_text));
    let Some(font) = elem_font.as_ref().or(resources.font) else {
        return;
    };
    paint_single_line_text_and_extras(
        ctx,
        font,
        run_text,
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

    #[test]
    fn case9_inline_code_and_strong_paint_text_above_solid_background() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;background:#ffffff;color:#000000;font-size:16px;">
            <p style="margin:0;padding:4px;">Hello <code style="background:#003399;color:#ffffff;padding:2px 4px;">Object</code> and <strong style="background:#112266;color:#ffffff;">JavaScript</strong> world</p>
        </body></html>"#;
        let (layout, frame) = render_html(html, 420, 48);
        let code_box = layout
            .boxes()
            .iter()
            .find(|b| {
                !b.is_text
                    && b.background
                        .is_some_and(|c| c.r == 0x00 && c.g == 0x33 && c.b == 0x99)
            })
            .expect("expected <code> inline layout box");
        let strong_box = layout
            .boxes()
            .iter()
            .find(|b| {
                !b.is_text
                    && b.background
                        .is_some_and(|c| c.r == 0x11 && c.g == 0x22 && c.b == 0x66)
            })
            .expect("expected <strong> inline layout box");
        for (label, b) in [("code", code_box), ("strong", strong_box)] {
            let x0 = b.bounds.x.floor().max(0.0) as u32;
            let y0 = b.bounds.y.floor().max(0.0) as u32;
            let x1 = (b.bounds.x + b.bounds.width).ceil() as u32;
            let y1 = (b.bounds.y + b.bounds.height).ceil() as u32;
            let mut bg_px = 0usize;
            let mut text_px = 0usize;
            for y in y0..y1.min(frame.height) {
                for x in x0..x1.min(frame.width) {
                    let i = ((y * frame.width + x) * 4) as usize;
                    let (r, g, bl) = (frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]);
                    if r > 200 && g > 200 && bl > 200 {
                        text_px += 1;
                    } else if bl > 80 && r < 40 {
                        bg_px += 1;
                    }
                }
            }
            assert!(
                bg_px > 40,
                "expected dark blue background inside <{label}> rect {:?}, got {bg_px}",
                b.bounds
            );
            assert!(
                text_px > 20,
                "expected visible white text painted above <{label}> background inside {:?}, got {text_px}",
                b.bounds
            );
        }
    }
}
