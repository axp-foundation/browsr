//! Shaped paragraph, decoration, shadow, and RTL text painting for `vello_cpu`.

use skrifa::FontRef;
use skrifa::raw::TableProvider;
use vello_cpu::RenderContext;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{BezPath, Rect as KRect, Stroke};

use crate::css::{
    Color, LineHeight, TextAlign, TextDecoration, TextDecorationStyle, TextShadow, TextTransform,
    WhiteSpace, apply_text_transform,
};
use crate::layout::{
    LayoutBox, TextLayoutProps, line_height_normal_rounded_px, measure_line_width,
    measure_line_width_with_props, resolve_line_height_px, wrap_normalized_lines_with_props,
};
use crate::opentype_shaper::shape_run_opentype_with_features;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, is_combining_mark,
    shape_paragraph, unshape_arabic_to_base,
};

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::glyphs::{
    append_positioned_glyphs_to_path, append_text_run_advancing_with_fallback, scaled_ascent,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct TextPaintStyle {
    pub(super) explicit_dir: Option<TextDirection>,
    pub(super) weight: u16,
    pub(super) italic: bool,
    pub(super) stretch: f32,
    pub(super) white_space: WhiteSpace,
    pub(super) text_overflow_ellipsis: bool,
}

/// Extended CSS text painting parameters for spacing, alignment, decoration, shadows, and features.
#[derive(Debug, Clone, Default)]
pub(super) struct TextPaintExtras {
    pub(super) line_height: LineHeight,
    pub(super) text_align: TextAlign,
    pub(super) text_transform: TextTransform,
    pub(super) letter_spacing: f32,
    pub(super) word_spacing: f32,
    pub(super) text_indent: f32,
    pub(super) text_decoration: TextDecoration,
    pub(super) text_shadows: Vec<TextShadow>,
    pub(super) font_features: Vec<([u8; 4], u32)>,
}

#[derive(Clone, Copy)]
struct LineMetrics<'a> {
    font_px: f32,
    baseline_y: f64,
    pen_x: f64,
    paint_max_x: f64,
    letter_spacing: f32,
    word_spacing: f32,
    features: &'a [([u8; 4], u32)],
}

#[derive(Clone, Copy)]
struct LayerTarget {
    fg: Color,
    opacity: f32,
    paint: AlphaColor<Srgb>,
    font_px: f32,
    scale_min: f32,
    ascent: f64,
}

#[allow(dead_code, clippy::too_many_arguments)]
pub(super) fn paint_text_with_font(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    style: TextPaintStyle,
) {
    paint_text_with_font_and_extras(
        ctx,
        font,
        text,
        b,
        rect,
        scale_min,
        style,
        &TextPaintExtras::default(),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_text_with_font_and_extras(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    text: &str,
    b: &LayoutBox,
    rect: KRect,
    scale_min: f32,
    style: TextPaintStyle,
    extras: &TextPaintExtras,
) {
    let fg = b.color.unwrap_or(DEFAULT_TEXT_COLOR);
    let Some(paint) = color_with_opacity(fg, b.opacity) else {
        return;
    };
    let font_px = (b.font_size.max(6.0) * scale_min).min(256.0);
    let axes = VariableAxisConfig::from_css(style.weight, style.stretch)
        .with_italic(style.italic)
        .with_optical_size(font_px);
    let ascent = scaled_ascent(font, font_px).min(rect.height());
    let natural_h = f64::from(line_height_normal_rounded_px(Some(font), font_px, axes)).max(1.0);
    let line_h = f64::from(resolve_line_height_px(
        Some(font),
        font_px,
        axes,
        extras.line_height,
    ))
    .max(1.0);
    let base_dir = style
        .explicit_dir
        .unwrap_or_else(|| detect_base_direction(text));
    let layout_props = TextLayoutProps {
        line_height: extras.line_height,
        text_transform: extras.text_transform,
        letter_spacing: finite_or_zero(extras.letter_spacing) * scale_min,
        word_spacing: finite_or_zero(extras.word_spacing) * scale_min,
        text_indent: finite_or_zero(extras.text_indent) * scale_min,
        features: &extras.font_features,
    };
    let mut lines = wrap_normalized_lines_with_props(
        Some(font),
        text,
        font_px,
        rect.width(),
        axes,
        style.white_space,
        layout_props,
    );
    if style.white_space == WhiteSpace::NoWrap
        && style.text_overflow_ellipsis
        && let Some(first) = lines.first_mut()
    {
        *first = truncate_line_with_ellipsis(font, first, font_px, rect.width(), axes);
    }
    let (mut path, mut dec_spans) = (BezPath::new(), Vec::new());
    let target = LayerTarget {
        fg,
        opacity: b.opacity,
        paint,
        font_px,
        scale_min,
        ascent,
    };
    let emitted = emit_paragraph_lines(
        font,
        &lines,
        rect,
        target,
        line_h,
        (line_h - natural_h) * 0.5,
        base_dir,
        style,
        axes,
        extras,
        layout_props,
        &mut path,
        &mut dec_spans,
    );
    flush_text_layers(ctx, &path, emitted, target, extras, &dec_spans);
}

#[allow(clippy::too_many_arguments)]
fn emit_paragraph_lines(
    font: &FontRef<'_>,
    lines: &[String],
    rect: KRect,
    t: LayerTarget,
    line_h: f64,
    half_leading: f64,
    base_dir: TextDirection,
    style: TextPaintStyle,
    axes: VariableAxisConfig,
    extras: &TextPaintExtras,
    props: TextLayoutProps<'_>,
    path: &mut BezPath,
    dec_spans: &mut Vec<(f64, f64, f64)>,
) -> bool {
    let (paint_max_x, is_rtl, last_idx) = (
        rect.x1 + 1.0,
        base_dir == TextDirection::Rtl,
        lines.len().saturating_sub(1),
    );
    let mut emitted = false;
    for (idx, line_text) in lines.iter().enumerate() {
        let baseline_y = rect.y0 + half_leading + t.ascent + (idx as f64) * line_h;
        if baseline_y - t.ascent > rect.y1 + line_h {
            break;
        }
        let line_indent = if idx == 0 {
            f64::from(props.text_indent)
        } else {
            0.0
        };
        let avail_w = (rect.width() - line_indent).max(0.0);
        let raw_w = f64::from(measure_line_width_with_props(
            Some(font),
            line_text,
            t.font_px,
            axes,
            props,
        ));
        let justify =
            justify_word_spacing(extras.text_align, idx, last_idx, line_text, avail_w, raw_w);
        let align_x = extras.text_align.resolve_offset_x(avail_w, raw_w, is_rtl);
        let pen_x = if is_rtl {
            (rect.x0 + align_x).max(rect.x0)
        } else {
            rect.x0 + line_indent + align_x
        };
        let lm = LineMetrics {
            font_px: t.font_px,
            baseline_y,
            pen_x,
            paint_max_x,
            letter_spacing: props.letter_spacing,
            word_spacing: props.word_spacing + justify,
            features: props.features,
        };
        let (line_emitted, end_x) = emit_line_runs(
            font,
            line_text,
            base_dir,
            style.weight,
            style.italic,
            axes,
            lm,
            path,
        );
        emitted |= line_emitted;
        if !extras.text_decoration.is_none() && end_x > pen_x {
            dec_spans.push((pen_x, end_x, baseline_y));
        }
    }
    emitted
}

/// Paint a single pre-laid-out line with [`TextPaintExtras`].
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_single_line_text_and_extras(
    ctx: &mut RenderContext,
    font: &FontRef<'_>,
    line_text: &str,
    rect: KRect,
    paint_max_x: f64,
    font_px: f32,
    paint: AlphaColor<Srgb>,
    fg: Color,
    opacity: f32,
    scale_min: f32,
    style: TextPaintStyle,
    extras: &TextPaintExtras,
) {
    let transformed = apply_text_transform(line_text, extras.text_transform);
    let axes = VariableAxisConfig::from_css(style.weight, style.stretch)
        .with_italic(style.italic)
        .with_optical_size(font_px);
    let ascent = scaled_ascent(font, font_px).min(rect.height());
    let baseline_y = rect.y0 + ascent;
    let base_dir = style
        .explicit_dir
        .unwrap_or_else(|| detect_base_direction(&transformed));
    let lm = LineMetrics {
        font_px,
        baseline_y,
        pen_x: rect.x0,
        paint_max_x,
        letter_spacing: finite_or_zero(extras.letter_spacing) * scale_min,
        word_spacing: finite_or_zero(extras.word_spacing) * scale_min,
        features: &extras.font_features,
    };
    let mut path = BezPath::new();
    let (emitted, end_x) = emit_line_runs(
        font,
        &transformed,
        base_dir,
        style.weight,
        style.italic,
        axes,
        lm,
        &mut path,
    );
    let dec_spans = if !extras.text_decoration.is_none() && end_x > rect.x0 {
        vec![(rect.x0, end_x, baseline_y)]
    } else {
        Vec::new()
    };
    flush_text_layers(
        ctx,
        &path,
        emitted,
        LayerTarget {
            fg,
            opacity,
            paint,
            font_px,
            scale_min,
            ascent,
        },
        extras,
        &dec_spans,
    );
}

fn flush_text_layers(
    ctx: &mut RenderContext,
    path: &BezPath,
    emitted: bool,
    t: LayerTarget,
    extras: &TextPaintExtras,
    dec_spans: &[(f64, f64, f64)],
) {
    if emitted && !extras.text_shadows.is_empty() {
        paint_text_shadows(
            ctx,
            path,
            &extras.text_shadows,
            t.fg,
            t.opacity,
            t.scale_min,
        );
    }
    if emitted {
        ctx.set_paint(t.paint);
        ctx.fill_path(path);
    }
    if !extras.text_decoration.is_none() && !dec_spans.is_empty() {
        paint_text_decorations(ctx, dec_spans, extras.text_decoration, t);
    }
}

fn paint_text_shadows(
    ctx: &mut RenderContext,
    path: &BezPath,
    shadows: &[TextShadow],
    fg: Color,
    opacity: f32,
    scale_min: f32,
) {
    let scale = f64::from(scale_min);
    let draw = |ctx: &mut RenderContext, dx: f64, dy: f64| {
        let mut shifted = path.clone();
        shifted.apply_affine(vello_cpu::kurbo::Affine::translate((dx, dy)));
        ctx.fill_path(&shifted);
    };
    for s in shadows.iter().rev() {
        let (ox, oy, blur) = (
            f64::from(s.offset_x) * scale,
            f64::from(s.offset_y) * scale,
            f64::from(s.blur.max(0.0)) * scale,
        );
        if !ox.is_finite() || !oy.is_finite() || !blur.is_finite() {
            continue;
        }
        let color = s.color.unwrap_or(fg);
        if blur <= 0.5 {
            if let Some(sp) = color_with_opacity(color, opacity) {
                ctx.set_paint(sp);
                draw(ctx, ox, oy);
            }
            continue;
        }
        if let Some(sp) = color_with_opacity(color, opacity / 5.0) {
            ctx.set_paint(sp);
            for (dx, dy) in [(-0.5, 0.0), (0.5, 0.0), (0.0, -0.5), (0.0, 0.5), (0.0, 0.0)] {
                draw(ctx, ox + dx * blur, oy + dy * blur);
            }
        }
    }
}

fn paint_text_decorations(
    ctx: &mut RenderContext,
    spans: &[(f64, f64, f64)],
    dec: TextDecoration,
    t: LayerTarget,
) {
    let Some(paint) = color_with_opacity(dec.color.unwrap_or(t.fg), t.opacity) else {
        return;
    };
    let thickness = dec.thickness.map_or_else(
        || (f64::from(t.font_px) / 16.0).max(1.0),
        |v| f64::from(v * t.scale_min).max(0.5),
    );
    let ul_offset = dec.underline_offset.map_or_else(
        || (f64::from(t.font_px) * 0.12).max(1.5),
        |o| f64::from(o * t.scale_min),
    );
    ctx.set_paint(paint);
    let mut stroke = Stroke::new(thickness);
    if dec.style == TextDecorationStyle::Dotted {
        stroke = stroke.with_dashes(0.0, [thickness, thickness * 1.5]);
    } else if dec.style == TextDecorationStyle::Dashed {
        stroke = stroke.with_dashes(0.0, [thickness * 4.0, thickness * 2.5]);
    }
    ctx.set_stroke(stroke);
    let mut path = BezPath::new();
    for &(x0, x1, by) in spans {
        if dec.line.underline {
            append_decoration_line(&mut path, x0, x1, by + ul_offset, thickness, dec.style);
        }
        if dec.line.overline {
            append_decoration_line(&mut path, x0, x1, by - t.ascent, thickness, dec.style);
        }
        if dec.line.line_through {
            append_decoration_line(
                &mut path,
                x0,
                x1,
                by - t.ascent * 0.35,
                thickness,
                dec.style,
            );
        }
    }
    ctx.stroke_path(&path);
}

fn append_decoration_line(
    path: &mut BezPath,
    x0: f64,
    x1: f64,
    y: f64,
    thickness: f64,
    style: TextDecorationStyle,
) {
    match style {
        TextDecorationStyle::Double => {
            let gap = (thickness * 1.6).max(1.5);
            path.move_to((x0, y));
            path.line_to((x1, y));
            path.move_to((x0, y + gap));
            path.line_to((x1, y + gap));
        }
        TextDecorationStyle::Wavy => {
            let amp = (thickness * 1.2).max(1.2);
            let step = (amp * 2.5).max(3.0);
            let mut x = x0;
            let mut up = true;
            path.move_to((x, y));
            while x < x1 {
                let next_x = (x + step).min(x1);
                let ctrl_y = if up { y - amp } else { y + amp };
                path.quad_to(((x + next_x) * 0.5, ctrl_y), (next_x, y));
                x = next_x;
                up = !up;
            }
        }
        TextDecorationStyle::Solid | TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
            let snapped_y = if style == TextDecorationStyle::Solid && thickness <= 1.5 {
                (y - 0.5).round() + 0.5
            } else {
                y
            };
            path.move_to((x0, snapped_y));
            path.line_to((x1, snapped_y));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_line_runs(
    font: &FontRef<'_>,
    line_text: &str,
    base_dir: TextDirection,
    weight: u16,
    italic: bool,
    axes: VariableAxisConfig,
    lm: LineMetrics<'_>,
    path: &mut BezPath,
) -> (bool, f64) {
    let runs = shape_paragraph(line_text, base_dir, lm.font_px);
    let mut pen_x = lm.pen_x;
    let mut emitted = false;
    let run_count = runs.len();
    for (run_idx, run) in runs.iter().enumerate() {
        if pen_x > lm.paint_max_x {
            break;
        }
        let is_last_run = run_idx + 1 == run_count;
        let (run_emitted, next_x) = paint_shaped_run(
            font,
            run,
            lm,
            pen_x,
            is_last_run,
            weight,
            italic,
            axes,
            path,
        );
        emitted |= run_emitted;
        pen_x = if run_emitted {
            next_x
        } else {
            pen_x.max(next_x).max(pen_x + f64::from(run.advance_px))
        };
    }
    (emitted, pen_x)
}

fn justify_word_spacing(
    align: TextAlign,
    line_idx: usize,
    last_idx: usize,
    line_text: &str,
    avail_w: f64,
    raw_w: f64,
) -> f32 {
    if align != TextAlign::Justify || line_idx >= last_idx || avail_w <= raw_w {
        return 0.0;
    }
    let spaces = line_text
        .chars()
        .filter(|&c| c == ' ' || c == '\u{00A0}')
        .count();
    if spaces == 0 {
        0.0
    } else {
        ((avail_w - raw_w) / spaces as f64) as f32
    }
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub(super) fn truncate_line_with_ellipsis(
    font: &FontRef<'_>,
    line: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
) -> String {
    if !max_width.is_finite() || max_width <= 0.0 {
        return line.to_owned();
    }
    let full_w = f64::from(measure_line_width(Some(font), line, font_px, axes));
    if full_w <= max_width + 1.0 {
        return line.to_owned();
    }
    truncate_prefix_with_ellipsis(font, line, font_px, max_width, axes)
}

/// Truncate `line` to fit within `max_width` and always append `U+2026` ellipsis.
pub(super) fn truncate_prefix_with_ellipsis(
    font: &FontRef<'_>,
    line: &str,
    font_px: f32,
    max_width: f64,
    axes: VariableAxisConfig,
) -> String {
    let ell_w = f64::from(measure_line_width(Some(font), "\u{2026}", font_px, axes));
    let budget = (max_width - ell_w).max(0.0);
    let mut best_end = 0usize;
    for (idx, ch) in line.char_indices() {
        let end = idx + ch.len_utf8();
        if f64::from(measure_line_width(Some(font), &line[..end], font_px, axes)) > budget {
            break;
        }
        best_end = end;
    }
    format!("{}\u{2026}", line[..best_end].trim_end())
}

fn reverse_rtl_graphemes(text: &str) -> String {
    let mut clusters: Vec<(usize, usize)> = Vec::new();
    for (idx, ch) in text.char_indices() {
        let end = idx + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(last) = clusters.last_mut()
        {
            last.1 = end;
        } else {
            clusters.push((idx, end));
        }
    }
    let mut out = String::with_capacity(text.len());
    for (start, end) in clusters.into_iter().rev() {
        out.push_str(&text[start..end]);
    }
    out
}

fn visual_run_text(run: &ShapedRun) -> std::borrow::Cow<'_, str> {
    if run.direction == TextDirection::Rtl {
        std::borrow::Cow::Owned(reverse_rtl_graphemes(&run.text))
    } else {
        std::borrow::Cow::Borrowed(&run.text)
    }
}

fn apply_glyph_spacing(
    glyphs: &mut [crate::opentype_shaper::PositionedGlyph],
    text: &str,
    letter_spacing: f32,
    word_spacing: f32,
    is_last_run: bool,
) {
    if letter_spacing == 0.0 && word_spacing == 0.0 {
        return;
    }
    let len = glyphs.len();
    for i in 0..len {
        let next_cluster = glyphs.get(i + 1).map(|g| g.cluster);
        let cluster_end = next_cluster != Some(glyphs[i].cluster);
        if !cluster_end {
            continue;
        }
        let is_last_glyph = is_last_run && i + 1 == len;
        if letter_spacing != 0.0 && !is_last_glyph {
            glyphs[i].x_advance = (glyphs[i].x_advance + letter_spacing).max(0.0);
        }
        if word_spacing != 0.0
            && text
                .get(glyphs[i].cluster as usize..)
                .and_then(|s| s.chars().next())
                .is_some_and(|ch| ch == ' ' || ch == '\u{00A0}')
        {
            glyphs[i].x_advance = (glyphs[i].x_advance + word_spacing).max(0.0);
        }
    }
}

fn try_paint_opentype_run(
    font: &FontRef<'_>,
    run: &ShapedRun,
    lm: LineMetrics<'_>,
    pen_x: f64,
    is_last_run: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
) -> Option<(bool, f64)> {
    if (font.gsub().is_err() && font.gpos().is_err()) || run.text.is_empty() {
        return None;
    }
    let meta = crate::opentype_cache::prepared_font_meta_for_ref(font);
    let all_mapped = run
        .text
        .chars()
        .filter(|ch| !ch.is_control())
        .all(|ch| meta.map_char(font, ch).to_u32() != 0);
    if !all_mapped {
        return None;
    }
    let mut positioned = shape_run_opentype_with_features(
        font,
        &run.text,
        run.script,
        run.direction,
        lm.font_px,
        axes,
        lm.features,
    );
    if positioned.is_empty() {
        return None;
    }
    apply_glyph_spacing(
        &mut positioned,
        &run.text,
        lm.letter_spacing,
        lm.word_spacing,
        is_last_run,
    );
    Some(append_positioned_glyphs_to_path(
        font,
        &positioned,
        lm.font_px,
        pen_x,
        lm.baseline_y,
        lm.paint_max_x,
        axes,
        path,
    ))
}

#[allow(clippy::too_many_arguments)]
fn paint_shaped_run(
    font: &FontRef<'_>,
    run: &ShapedRun,
    lm: LineMetrics<'_>,
    pen_x: f64,
    is_last_run: bool,
    weight: u16,
    italic: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
) -> (bool, f64) {
    if let Some(res) = try_paint_opentype_run(font, run, lm, pen_x, is_last_run, axes, path) {
        return res;
    }
    let mut resolve_fb =
        |ch: char| crate::engine::resolve_system_fallback_for_char(ch, weight, italic);
    let visual = visual_run_text(run);
    let (emitted, next_x) = if lm.letter_spacing == 0.0 && lm.word_spacing == 0.0 {
        append_text_run_advancing_with_fallback(
            font,
            &visual,
            lm.font_px,
            pen_x,
            lm.baseline_y,
            lm.paint_max_x,
            axes,
            path,
            &mut resolve_fb,
        )
    } else {
        paint_fallback_spaced(
            font,
            &visual,
            lm,
            pen_x,
            is_last_run,
            axes,
            path,
            &mut resolve_fb,
        )
    };
    if emitted || run.script != ScriptKind::Arabic {
        return (emitted, next_x);
    }
    let base = unshape_arabic_to_base(&run.text);
    if base == run.text {
        return (false, next_x);
    }
    let fallback: std::borrow::Cow<'_, str> = if run.direction == TextDirection::Rtl {
        std::borrow::Cow::Owned(reverse_rtl_graphemes(&base))
    } else {
        std::borrow::Cow::Owned(base)
    };
    append_text_run_advancing_with_fallback(
        font,
        &fallback,
        lm.font_px,
        pen_x,
        lm.baseline_y,
        lm.paint_max_x,
        axes,
        path,
        &mut resolve_fb,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_fallback_spaced(
    font: &FontRef<'_>,
    text: &str,
    lm: LineMetrics<'_>,
    start_x: f64,
    is_last_run: bool,
    axes: VariableAxisConfig,
    path: &mut BezPath,
    resolve_fb: &mut dyn FnMut(char) -> Option<std::sync::Arc<[u8]>>,
) -> (bool, f64) {
    let mut pen_x = start_x;
    let mut emitted = false;
    let mut buf = [0u8; 4];
    let mut iter = text.chars().peekable();
    while let Some(ch) = iter.next() {
        let s = ch.encode_utf8(&mut buf);
        let (drew, next_x) = append_text_run_advancing_with_fallback(
            font,
            s,
            lm.font_px,
            pen_x,
            lm.baseline_y,
            lm.paint_max_x,
            axes,
            path,
            resolve_fb,
        );
        emitted |= drew;
        pen_x = next_x;
        let is_last = is_last_run && iter.peek().is_none();
        if !is_last {
            pen_x += f64::from(lm.letter_spacing);
        }
        if ch == ' ' || ch == '\u{00A0}' {
            pen_x += f64::from(lm.word_spacing);
        }
    }
    (emitted, pen_x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::TextDecorationLine;
    use crate::opentype_shaper::shape_run_opentype;

    #[test]
    fn visual_run_text_preserves_ltr_digits_and_latin_inside_rtl() {
        let runs = shape_paragraph("مرحبا ABC 123 عالم", TextDirection::Rtl, 16.0);
        let rendered: Vec<String> = runs
            .iter()
            .map(|r| visual_run_text(r).into_owned())
            .collect();
        assert!(
            rendered.iter().any(|s| s.contains("ABC")),
            "expected ABC unreversed in {rendered:?}"
        );
        assert!(
            rendered.iter().any(|s| s.contains("123")),
            "expected 123 unreversed in {rendered:?}"
        );
    }

    #[test]
    fn append_positioned_glyphs_emits_outlines_and_advances() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let axes = VariableAxisConfig::default();
        let shaped = shape_run_opentype(
            &font,
            "AV",
            ScriptKind::Latin,
            TextDirection::Ltr,
            16.0,
            axes,
        );
        assert!(!shaped.is_empty());
        let mut path = BezPath::new();
        let (emitted, end_x) = append_positioned_glyphs_to_path(
            &font, &shaped, 16.0, 10.0, 30.0, 200.0, axes, &mut path,
        );
        assert!(emitted && end_x > 10.0 && !path.elements().is_empty());
    }

    #[test]
    fn shape_run_opentype_never_emits_notdef_for_whitespace_or_controls() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let dirty = "\n\r\twww.speedtest.net\r\n\u{200B}\u{FEFF}\x07\x7F";
        let shaped = shape_run_opentype(
            &font,
            dirty,
            ScriptKind::Latin,
            TextDirection::Ltr,
            14.0,
            VariableAxisConfig::default(),
        );
        assert!(!shaped.is_empty() && shaped.iter().all(|g| g.glyph_id.to_u32() != 0));
    }

    #[test]
    fn truncate_line_with_ellipsis_preserves_clean_boundary() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 700, false);
        let font = FontRef::new(bytes).expect("bundled bold font");
        let axes = VariableAxisConfig::from_css(700, 100.0);
        let title = "Speedtest by Ookla - The Global Broadband Speed Test";
        let truncated = truncate_line_with_ellipsis(&font, title, 18.0, 260.0, axes);
        assert!(truncated.ends_with('\u{2026}') && truncated.len() < title.len());
        assert!(f64::from(measure_line_width(Some(&font), &truncated, 18.0, axes)) <= 261.0);
    }

    #[test]
    fn decoration_lines_and_shadows_paint_without_error() {
        let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
        let font = FontRef::new(bytes).expect("bundled font");
        let mut ctx = RenderContext::new(240, 80);
        let extras = TextPaintExtras {
            text_transform: TextTransform::Uppercase,
            letter_spacing: 1.5,
            word_spacing: 3.0,
            text_decoration: TextDecoration {
                line: TextDecorationLine {
                    underline: true,
                    overline: true,
                    line_through: true,
                    blink: false,
                },
                style: TextDecorationStyle::Wavy,
                color: Some(Color {
                    r: 220,
                    g: 20,
                    b: 60,
                    a: 255,
                }),
                thickness: Some(1.5),
                thickness_from_font: false,
                underline_offset: Some(3.0),
            },
            text_shadows: vec![TextShadow {
                offset_x: 1.0,
                offset_y: 2.0,
                blur: 2.0,
                color: Some(Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 128,
                }),
            }],
            ..TextPaintExtras::default()
        };
        let style = TextPaintStyle {
            explicit_dir: Some(TextDirection::Ltr),
            weight: 400,
            italic: false,
            stretch: 100.0,
            white_space: WhiteSpace::NoWrap,
            text_overflow_ellipsis: false,
        };
        let paint = AlphaColor::from_rgba8(0, 0, 0, 255);
        paint_single_line_text_and_extras(
            &mut ctx,
            &font,
            "hello world",
            KRect::new(10.0, 10.0, 230.0, 60.0),
            230.0,
            16.0,
            paint,
            DEFAULT_TEXT_COLOR,
            1.0,
            1.0,
            style,
            &extras,
        );
        ctx.flush();
    }
}
