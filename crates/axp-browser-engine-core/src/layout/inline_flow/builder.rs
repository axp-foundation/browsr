//! Line-box builder, word wrapping, binary-search splitting, and float band integration.

use std::collections::HashMap;

use skrifa::FontRef;

use crate::css::{ComputedStyle, StyleMap, VerticalAlign, WhiteSpace};
use crate::dom::SlabDom;
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::super::float_layout::FloatContext;
use super::super::taffy_bridge::LayoutFontResolver;
use super::super::taffy_style::{FontRefCache, cached_bundled_font};
use super::super::text_measure::{TextLayoutProps, measure_line_width_with_props};
use super::super::tree::{InlineRun, Rect};
use super::flow::{
    FlatAtomic, FlatPiece, FlatText, InlineCtx, InlineGroupLayout, collapse_boundary_spaces,
    collect_feature_pairs, flatten_children, text_props_for,
};
use super::metrics::{
    LineItemAlign, LineMetrics, align_line_items, font_metrics, is_line_break_strict,
    is_no_break_before_strict, line_break_value,
};

const INLINE_WRAP_EPSILON: f32 = 1.0;

enum PendingItem<'f> {
    Text {
        run: InlineRun,
        ancestors: Vec<u32>,
        font: Option<FontRef<'f>>,
        letter_spacing: f32,
        word_spacing: f32,
        align: LineItemAlign,
    },
    Atomic {
        atom: FlatAtomic,
        x: f32,
        align: LineItemAlign,
    },
}

struct LineBuilder<'f, 'c> {
    runs: Vec<InlineRun>,
    items: Vec<PendingItem<'f>>,
    line_anchors: Vec<(f32, Vec<u32>)>,
    elem_bounds: Vec<(u32, Rect)>,
    elem_index: HashMap<u32, usize>,
    atomic_slots: Vec<u32>,
    cursor_x: f32,
    line_left: f32,
    line_avail: f32,
    line_y: f32,
    max_line_w: f32,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    parent_metrics: LineMetrics,
    float_ctx: Option<&'c FloatContext>,
    base_max_w: f32,
}

impl<'f, 'c> LineBuilder<'f, 'c> {
    fn new(
        parent_metrics: LineMetrics,
        base_max_w: f32,
        float_ctx: Option<&'c FloatContext>,
    ) -> Self {
        let mut lb = Self {
            runs: Vec::new(),
            items: Vec::new(),
            line_anchors: Vec::new(),
            elem_bounds: Vec::new(),
            elem_index: HashMap::new(),
            atomic_slots: Vec::new(),
            cursor_x: 0.0,
            line_left: 0.0,
            line_avail: base_max_w,
            line_y: 0.0,
            max_line_w: 0.0,
            first_baseline: None,
            last_baseline: None,
            parent_metrics,
            float_ctx,
            base_max_w,
        };
        lb.refresh_band(0.0, parent_metrics.line_height);
        lb
    }

    fn refresh_band(&mut self, y: f32, h: f32) {
        if let Some(fc) = self.float_ctx {
            let b = fc.available_band(y, h);
            self.line_left = b.left - fc.origin_x();
            self.line_avail = b.width.min(self.base_max_w);
        } else {
            self.line_left = 0.0;
            self.line_avail = self.base_max_w;
        }
    }

    fn trim_trailing_space(&mut self) {
        if let Some(PendingItem::Text {
            run,
            font,
            letter_spacing,
            word_spacing,
            ..
        }) = self.items.last_mut()
            && run.text.ends_with(' ')
        {
            let trimmed = run.text.trim_end_matches(' ');
            if trimmed.is_empty() {
                self.cursor_x = (run.x - self.line_left).max(0.0);
                let _ = self.items.pop();
            } else {
                let axes = VariableAxisConfig::from_css(run.font_weight, run.font_stretch)
                    .with_italic(run.font_italic)
                    .with_optical_size(run.font_size);
                let props = TextLayoutProps {
                    letter_spacing: *letter_spacing,
                    word_spacing: *word_spacing,
                    ..TextLayoutProps::default()
                };
                let new_w = measure_line_width_with_props(
                    font.as_ref(),
                    trimmed,
                    run.font_size,
                    axes,
                    props,
                );
                run.width = new_w;
                run.text = trimmed.to_owned();
                self.cursor_x = (run.x - self.line_left + new_w).max(0.0);
            }
        }
    }

    fn flush_line(&mut self, min_height: f32) {
        self.trim_trailing_space();
        let aligns: Vec<_> = self
            .items
            .iter()
            .map(|it| match it {
                PendingItem::Text { align, .. } | PendingItem::Atomic { align, .. } => *align,
            })
            .collect();
        let (offsets, raw_h) = align_line_items(&aligns, self.parent_metrics);
        let h = raw_h.max(min_height);
        if !self.items.is_empty() {
            let bl = self.line_y + self.parent_metrics.baseline_from_top();
            if self.first_baseline.is_none() {
                self.first_baseline = Some(bl);
            }
            self.last_baseline = Some(bl);
        }
        for (item, off_y) in self.items.drain(..).zip(offsets) {
            match item {
                PendingItem::Text {
                    mut run, ancestors, ..
                } => {
                    run.y = self.line_y + off_y;
                    let r = Rect {
                        x: run.x,
                        y: run.y,
                        width: run.width,
                        height: run.height,
                    };
                    for anc in ancestors {
                        record_elem_rect(&mut self.elem_bounds, &mut self.elem_index, anc, r);
                    }
                    self.runs.push(run);
                }
                PendingItem::Atomic { atom, x, .. } => {
                    let rect = Rect {
                        x: x + atom.margin[3],
                        y: self.line_y + off_y + atom.margin[0],
                        width: atom.border_w,
                        height: atom.border_h,
                    };
                    record_elem_rect(
                        &mut self.elem_bounds,
                        &mut self.elem_index,
                        atom.slot_index,
                        rect,
                    );
                    for anc in atom.ancestors {
                        record_elem_rect(&mut self.elem_bounds, &mut self.elem_index, anc, rect);
                    }
                    if !self.atomic_slots.contains(&atom.slot_index) {
                        self.atomic_slots.push(atom.slot_index);
                    }
                    for mut r in atom.inner_runs {
                        r.x += rect.x + atom.inner_off.0;
                        r.y += rect.y + atom.inner_off.1;
                        self.runs.push(r);
                    }
                }
            }
        }
        self.record_anchors();
        self.max_line_w = self
            .max_line_w
            .max((self.line_left + self.cursor_x).max(0.0));
        self.line_y += h;
        self.cursor_x = 0.0;
        self.refresh_band(self.line_y, self.parent_metrics.line_height);
    }

    /// Give each empty inline element on this line a zero-size box at its flow position.
    fn record_anchors(&mut self) {
        for (x, ancestors) in self.line_anchors.drain(..) {
            let at = Rect {
                x,
                y: self.line_y,
                width: 0.0,
                height: 0.0,
            };
            for anc in ancestors {
                if !self.elem_index.contains_key(&anc) {
                    self.elem_index.insert(anc, self.elem_bounds.len());
                    self.elem_bounds.push((anc, at));
                }
            }
        }
    }

    fn push_text(
        &mut self,
        piece: &FlatText,
        font: Option<&FontRef<'f>>,
        seg: &str,
        w: f32,
        m: LineMetrics,
    ) {
        if seg.is_empty() {
            return;
        }
        if let Some(PendingItem::Text { run, .. }) = self.items.last_mut()
            && run.slot_index == piece.slot_index
        {
            run.text.push_str(seg);
            run.width += w;
        } else {
            self.items.push(PendingItem::Text {
                run: InlineRun {
                    slot_index: piece.slot_index,
                    text: seg.to_owned(),
                    x: self.line_left + self.cursor_x,
                    y: self.line_y,
                    width: w,
                    height: m.line_height,
                    background: piece.background,
                    color: piece.color,
                    font_size: piece.font_size,
                    font_weight: piece.font_weight,
                    font_italic: piece.font_italic,
                    font_stretch: piece.font_stretch,
                    opacity: piece.opacity,
                },
                ancestors: piece.ancestors.clone(),
                font: font.cloned(),
                letter_spacing: piece.letter_spacing,
                word_spacing: piece.word_spacing,
                align: LineItemAlign {
                    outer_height: m.line_height,
                    baseline: m.baseline_from_top(),
                    vertical_align: piece.vertical_align,
                },
            });
        }
        self.cursor_x += w;
    }

    fn push_atomic(&mut self, piece: &FlatAtomic) {
        let (ow, oh) = (piece.outer_w(), piece.outer_h());
        if self.cursor_x > 0.0 && self.cursor_x + ow > self.line_avail {
            self.flush_line(0.0);
        }
        if let Some(fc) = self.float_ctx
            && self.cursor_x == 0.0
            && ow > self.line_avail
        {
            let (ny, band) = fc.find_line_band(self.line_y, ow, oh);
            self.line_y = ny;
            self.line_left = band.left - fc.origin_x();
            self.line_avail = band.width.min(self.base_max_w);
        }
        let atom = FlatAtomic {
            slot_index: piece.slot_index,
            ancestors: piece.ancestors.clone(),
            border_w: piece.border_w,
            border_h: piece.border_h,
            margin: piece.margin,
            inner_off: piece.inner_off,
            baseline: piece.baseline,
            vertical_align: piece.vertical_align,
            inner_runs: piece.inner_runs.clone(),
        };
        let x = self.line_left + self.cursor_x;
        self.items.push(PendingItem::Atomic {
            atom,
            x,
            align: LineItemAlign {
                outer_height: oh,
                baseline: piece.baseline,
                vertical_align: piece.vertical_align,
            },
        });
        self.cursor_x += ow;
    }
}

fn record_elem_rect(
    bounds: &mut Vec<(u32, Rect)>,
    index: &mut HashMap<u32, usize>,
    slot: u32,
    r: Rect,
) {
    if let Some(&i) = index.get(&slot)
        && let Some((_, ex)) = bounds.get_mut(i)
    {
        if ex.width == 0.0 && ex.height == 0.0 {
            *ex = r;
            return;
        }
        let (x0, y0) = (ex.x.min(r.x), ex.y.min(r.y));
        let (x1, y1) = (
            (ex.x + ex.width).max(r.x + r.width),
            (ex.y + ex.height).max(r.y + r.height),
        );
        *ex = Rect {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        };
    } else {
        index.insert(slot, bounds.len());
        bounds.push((slot, r));
    }
}

pub(super) struct SubInlineResult {
    pub(super) layout: InlineGroupLayout,
    pub(super) first_baseline: Option<f32>,
    pub(super) last_baseline: Option<f32>,
}

/// Lay out a contiguous inline-phrasing group within optional `max_width`.
pub(in crate::layout) fn layout_inline_group<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    children: &[u32],
    max_width: Option<f32>,
) -> InlineGroupLayout {
    let ctx = InlineCtx {
        dom,
        styles,
        images: None,
        base_url: None,
        resolve_font,
        avail_w: max_width.unwrap_or(0.0),
    };
    layout_sub_group(ctx, font_cache, children, max_width, None).layout
}

/// Lay out an inline group with decoded images, base URL, and optional float exclusion context.
#[allow(clippy::too_many_arguments)]
pub(in crate::layout) fn layout_inline_group_with_floats<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    children: &[u32],
    max_width: Option<f32>,
    float_ctx: Option<&FloatContext>,
) -> InlineGroupLayout {
    let ctx = InlineCtx {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        avail_w: max_width.unwrap_or(0.0),
    };
    layout_sub_group(ctx, font_cache, children, max_width, float_ctx).layout
}

pub(super) fn layout_sub_group<'f>(
    ctx: InlineCtx<'_, 'f>,
    font_cache: &mut FontRefCache<'f>,
    children: &[u32],
    max_width: Option<f32>,
    float_ctx: Option<&FloatContext>,
) -> SubInlineResult {
    let mut pieces = Vec::new();
    flatten_children(
        ctx,
        font_cache,
        children,
        None,
        VerticalAlign::Baseline,
        0,
        &mut Vec::new(),
        &mut pieces,
    );
    collapse_boundary_spaces(&mut pieces);
    let parent_style = children
        .first()
        .and_then(|&c| ctx.dom.get(c))
        .and_then(|s| ctx.styles.get(&s.parent));
    layout_pieces(
        &pieces,
        ctx.styles,
        parent_style,
        ctx.resolve_font,
        font_cache,
        max_width,
        float_ctx,
    )
}

pub(super) fn layout_pieces<'f>(
    pieces: &[FlatPiece],
    styles: &StyleMap,
    parent_style: Option<&ComputedStyle>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    max_width: Option<f32>,
    float_ctx: Option<&FloatContext>,
) -> SubInlineResult {
    if pieces.is_empty() {
        return SubInlineResult {
            layout: InlineGroupLayout {
                runs: Vec::new(),
                elem_bounds: Vec::new(),
                atomic_slots: Vec::new(),
                width: 0.0,
                height: 0.0,
            },
            first_baseline: None,
            last_baseline: None,
        };
    }
    let eff_max = match max_width {
        Some(w) if w.is_finite() && w > 0.0 => w + INLINE_WRAP_EPSILON,
        _ => f32::INFINITY,
    };
    let default_style = ComputedStyle::default();
    let p_style = parent_style.unwrap_or(&default_style);
    let p_px = crate::layout::taffy_bridge::finite_or(p_style.font_size, 16.0).max(0.0);
    let p_axes = VariableAxisConfig::from_css(p_style.font_weight, p_style.font_stretch)
        .with_italic(p_style.font_italic)
        .with_optical_size(p_px);
    let p_custom = resolve_font
        .and_then(|r| r(p_style, " "))
        .and_then(|b| font_cache.get_or_parse(b));
    let p_font = p_custom.as_ref().or_else(|| cached_bundled_font(p_style));
    let mut parent_m = font_metrics(p_font, p_px, p_axes);
    parent_m.line_height = p_style.line_height.resolve_px(p_px, parent_m.line_height);
    let mut lb = LineBuilder::new(parent_m, eff_max, float_ctx);

    for piece in pieces {
        match piece {
            FlatPiece::Break { line_h } => lb.flush_line(*line_h),
            FlatPiece::Margin(dx) => lb.cursor_x += *dx,
            FlatPiece::Atomic(a) => lb.push_atomic(a),
            FlatPiece::Anchor { ancestors } => {
                let x = lb.line_left + lb.cursor_x;
                lb.line_anchors.push((x, ancestors.clone()));
            }
            FlatPiece::Text(t) => {
                let style = styles.get(&t.slot_index).unwrap_or(&default_style);
                let axes = VariableAxisConfig::from_css(t.font_weight, t.font_stretch)
                    .with_italic(t.font_italic)
                    .with_optical_size(t.font_size);
                let custom = resolve_font
                    .and_then(|r| r(style, &t.text))
                    .and_then(|b| font_cache.get_or_parse(b));
                let font_ref: Option<FontRef<'f>> =
                    custom.or_else(|| cached_bundled_font(style).cloned());
                let mut m = font_metrics(font_ref.as_ref(), t.font_size, axes);
                m.line_height = style.line_height.resolve_px(t.font_size, m.line_height);
                let feats = collect_feature_pairs(&style.font_feature_settings);
                let props = text_props_for(style, &feats);
                let strict_lb = resolve_strict_line_break(style, &t.ancestors, styles, p_style);
                place_text_piece(&mut lb, t, font_ref.as_ref(), axes, m, props, strict_lb);
            }
        }
    }
    if !lb.items.is_empty() {
        lb.flush_line(0.0);
    }
    lb.record_anchors();
    SubInlineResult {
        layout: InlineGroupLayout {
            runs: lb.runs,
            elem_bounds: lb.elem_bounds,
            atomic_slots: lb.atomic_slots,
            width: if lb.max_line_w > 0.0 {
                lb.max_line_w.ceil()
            } else {
                0.0
            },
            height: lb.line_y,
        },
        first_baseline: lb.first_baseline,
        last_baseline: lb.last_baseline,
    }
}

fn resolve_strict_line_break(
    style: &ComputedStyle,
    ancestors: &[u32],
    styles: &StyleMap,
    parent_style: &ComputedStyle,
) -> bool {
    if let Some(val) = line_break_value(style) {
        return val.eq_ignore_ascii_case("strict");
    }
    if let Some(val) = ancestors
        .iter()
        .rev()
        .find_map(|anc| styles.get(anc).and_then(line_break_value))
    {
        return val.eq_ignore_ascii_case("strict");
    }
    is_line_break_strict(parent_style)
}

fn place_text_piece<'f>(
    lb: &mut LineBuilder<'f, '_>,
    p: &FlatText,
    font: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    m: LineMetrics,
    props: TextLayoutProps<'_>,
    strict_lb: bool,
) {
    let no_wrap = matches!(p.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
    for (li, para) in p.text.split('\n').enumerate() {
        if li > 0 {
            lb.flush_line(m.line_height);
        }
        if para.is_empty() {
            continue;
        }
        if no_wrap || !lb.line_avail.is_finite() {
            let w = measure_line_width_with_props(font, para, p.font_size, axes, props);
            lb.push_text(p, font, para, w, m);
            continue;
        }
        place_wrapped_tokens(lb, p, para, font, axes, m, props, strict_lb);
    }
}

#[allow(clippy::too_many_arguments)]
fn place_wrapped_tokens<'f>(
    lb: &mut LineBuilder<'f, '_>,
    p: &FlatText,
    para: &str,
    font: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    m: LineMetrics,
    props: TextLayoutProps<'_>,
    strict_lb: bool,
) {
    let bytes = para.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let start = idx;
        let is_ws = bytes[idx].is_ascii_whitespace();
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() == is_ws {
            idx += 1;
        }
        let tok = &para[start..idx];
        if is_ws && lb.cursor_x == 0.0 {
            continue;
        }
        let tw = measure_line_width_with_props(font, tok, p.font_size, axes, props);
        if is_ws {
            lb.push_text(p, font, tok, tw, m);
            continue;
        }
        if lb.cursor_x > 0.0 && lb.cursor_x + tw > lb.line_avail {
            lb.flush_line(m.line_height);
        }
        if tw > lb.line_avail && lb.cursor_x == 0.0 {
            if tok.chars().any(is_non_breaking_glue) {
                lb.push_text(p, font, tok, tw, m);
            } else {
                place_split_word(lb, p, tok, font, axes, m, props, lb.line_avail, strict_lb);
            }
        } else {
            lb.push_text(p, font, tok, tw, m);
        }
    }
}

/// Return `true` for UAX #14 `GL` (non-breaking / glue) characters that prohibit line breaks
/// on either side (e.g. U+0F0C Tibetan mark delimiter tsheg bstar, NBSP, word joiner).
fn is_non_breaking_glue(ch: char) -> bool {
    matches!(
        ch,
        '\u{00A0}'
            | '\u{034F}'
            | '\u{0F08}'
            | '\u{0F0C}'
            | '\u{0F12}'
            | '\u{180E}'
            | '\u{2007}'
            | '\u{2011}'
            | '\u{202F}'
            | '\u{2060}'
            | '\u{FEFF}'
    )
}

#[allow(clippy::too_many_arguments)]
fn place_split_word<'f>(
    lb: &mut LineBuilder<'f, '_>,
    p: &FlatText,
    word: &str,
    font: Option<&FontRef<'f>>,
    axes: VariableAxisConfig,
    m: LineMetrics,
    props: TextLayoutProps<'_>,
    eff_max: f32,
    strict_lb: bool,
) {
    let char_ends: Vec<usize> = word.char_indices().map(|(i, c)| i + c.len_utf8()).collect();
    let (mut start, mut ci) = (0usize, 0usize);
    while ci < char_ends.len() {
        let (mut best_ci, mut best_w) = (
            ci,
            measure_line_width_with_props(
                font,
                &word[start..char_ends[ci]],
                p.font_size,
                axes,
                props,
            ),
        );
        if best_w <= eff_max && ci + 1 < char_ends.len() {
            let (mut lo, mut hi) = (ci + 1, char_ends.len() - 1);
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                let cw = measure_line_width_with_props(
                    font,
                    &word[start..char_ends[mid]],
                    p.font_size,
                    axes,
                    props,
                );
                if cw <= eff_max {
                    best_ci = mid;
                    best_w = cw;
                    lo = mid + 1;
                } else if let Some(next_hi) = mid.checked_sub(1) {
                    hi = next_hi;
                } else {
                    break;
                }
            }
        }
        let mut end = char_ends[best_ci];
        if strict_lb && best_ci + 1 < char_ends.len() {
            while best_ci > ci {
                let next_ch = word[end..].chars().next();
                if next_ch.is_some_and(is_no_break_before_strict) {
                    best_ci -= 1;
                    end = char_ends[best_ci];
                    best_w = measure_line_width_with_props(
                        font,
                        &word[start..end],
                        p.font_size,
                        axes,
                        props,
                    );
                } else {
                    break;
                }
            }
        }
        lb.push_text(p, font, &word[start..end], best_w, m);
        start = end;
        ci = best_ci + 1;
        if ci < char_ends.len() {
            lb.flush_line(m.line_height);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::taffy_style::{FontRefCache, cached_bundled_font};
    use super::super::super::text_measure::measure_line_width;
    use super::super::metrics::{LineItemAlign, LineMetrics, align_line_items};
    use super::{INLINE_WRAP_EPSILON, layout_inline_group, layout_inline_group_with_floats};
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn find_slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn inline_phrasing_elements_flow_on_same_line_fast_and_taffy() {
        let vp = Viewport {
            width: 800.0,
            height: 400.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        for wrapper_style in ["", "max-width: 800px;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{wrapper_style}">
                    <a id="snip" style="display: block;"><b>Test</b> your internet speed and simple Internet speed <b>test</b> will estimate it.</a>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, vp);

            let snip = layout.get(find_slot_by_id(&dom, "snip")).expect("snip box");
            let runs = snip.inline_runs();
            assert!(
                runs.len() >= 4,
                "expected >= 4 styled inline runs ({wrapper_style}), got {}",
                runs.len()
            );
            let first_y = runs[0].y;
            assert!(
                runs.iter().all(|r| (r.y - first_y).abs() < 0.01),
                "all runs should stay on one line at 800px ({wrapper_style}): {runs:?}"
            );
            assert_eq!(runs[0].text, "Test");
            assert_eq!(runs[0].font_weight, 700);
            assert!(runs[1].x >= runs[0].x + runs[0].width - 0.5);
            assert_eq!(runs[1].font_weight, 400);
            assert!(
                runs.iter()
                    .any(|r| r.text == "test" && r.font_weight == 700),
                "second <b>test</b> run must keep bold weight ({wrapper_style})"
            );
        }
    }

    #[test]
    fn collapsed_select_sizes_single_line_while_multiple_keeps_options() {
        let vp = Viewport::default();
        for wrapper_style in ["", "max-width: 600px;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{wrapper_style}">
                    <select id="single"><option>All Regions</option><option>Argentina</option><option>Australia</option></select>
                    <select id="multi" multiple><option id="mopt">One</option><option>Two</option></select>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, vp);

            let single = layout
                .get(find_slot_by_id(&dom, "single"))
                .expect("single select");
            assert!(
                (single.bounds.height - 20.4).abs() < 0.5,
                "collapsed select must be single-line ({wrapper_style}): {}",
                single.bounds.height
            );
            assert!(
                layout.get(find_slot_by_id(&dom, "mopt")).is_some(),
                "<select multiple> must still lay out <option> children ({wrapper_style})"
            );
        }
    }

    #[test]
    fn ddg_result_title_relative_em_font_size_fits_without_clipping() {
        let html = r#"<!doctype html><html><head><style>
            body { font-size: 81.25%; margin: 0; }
            .results { max-width: 590px; }
            .result__title { font-size: 1.35em; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; margin: 0; }
            .result__a { display: inline-block; max-width: 100%; }
        </style></head><body><div class="results">
            <h2 id="title" class="result__title"><a id="link" class="result__a">Speedtest by Ookla - The Global Broadband Speed Test</a></h2>
        </div></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let title_slot = find_slot_by_id(&dom, "title");
        let title_style = styles.get(&title_slot).expect("title style");
        assert!(
            (title_style.font_size - 17.55).abs() < 0.1,
            "expected 1.35em of 81.25% (13px) = 17.55px, got {}",
            title_style.font_size
        );
        assert!(title_style.text_overflow_ellipsis);

        let vp = Viewport {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let title_box = layout.get(title_slot).expect("title box");
        let link_box = layout.get(find_slot_by_id(&dom, "link")).expect("link box");
        assert!(
            link_box.bounds.width <= title_box.bounds.width + 1.0,
            "title link ({}) must fit inside title box ({}) without right-clipping",
            link_box.bounds.width,
            title_box.bounds.width
        );
    }

    #[test]
    fn empty_and_leading_space_inlines_match_following_span_offsets() {
        let vp = Viewport::default();
        let cases = [
            (
                "empty-offset",
                r#"<div class="container">offset<br>offset<span id="target"></span><span id="ref">ref</span></div>"#,
                true,
            ),
            (
                "empty",
                r#"<div class="container"><br><span id="target"></span><span id="ref">ref</span></div>"#,
                false,
            ),
            (
                "leading-space",
                r#"<div class="container"><br><span id="target"> </span><span id="ref">ref</span></div>"#,
                false,
            ),
        ];
        for (name, body, expect_past_padding) in cases {
            let html = format!(
                r#"<!doctype html><html><head><style>
                    .container {{ position: relative; width: 8em; height: 7em; padding: 1em; }}
                </style></head><body>{body}</body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, vp);
            let target = layout
                .offset_metrics(find_slot_by_id(&dom, "target"))
                .unwrap_or_else(|| panic!("{name}: target offset metrics missing"));
            let ref_m = layout
                .offset_metrics(find_slot_by_id(&dom, "ref"))
                .unwrap_or_else(|| panic!("{name}: ref offset metrics missing"));
            assert!(
                (target.offset_left - ref_m.offset_left).abs() < 0.01,
                "{name}: offsetLeft mismatch target={} ref={}",
                target.offset_left,
                ref_m.offset_left
            );
            assert!(
                (target.offset_top - ref_m.offset_top).abs() < 0.01,
                "{name}: offsetTop mismatch target={} ref={}",
                target.offset_top,
                ref_m.offset_top
            );
            if expect_past_padding {
                assert!(
                    target.offset_left > 16.0,
                    "{name}: expected offsetLeft > 16.0, got {}",
                    target.offset_left
                );
            } else {
                assert!(
                    (target.offset_left - 16.0).abs() < 0.01,
                    "{name}: expected offsetLeft == 16.0, got {}",
                    target.offset_left
                );
            }
        }
    }

    #[test]
    fn element_from_point_hits_container_span_above_smaller_child_span() {
        let html = r#"<!doctype html><html><body>
            <div style="font-size: 40px">
                <span id="target">XXX <span id="small" style="font-size:10px">small</span> YYY</span>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let target_slot = find_slot_by_id(&dom, "target");
        let small_slot = find_slot_by_id(&dom, "small");
        let rect = layout
            .bounding_client_rect(small_slot, 0.0, 0.0)
            .expect("small rect");
        let x = rect.x + rect.width / 2.0;
        let y = rect.y - 5.0;
        assert_eq!(
            layout.element_from_point(x, y),
            Some(target_slot),
            "expected container span above small span (small={rect:?}, target={:?})",
            layout.bounding_client_rect(target_slot, 0.0, 0.0)
        );
    }

    #[test]
    fn place_split_word_binary_search_splits_long_word_accurately() {
        let word = "supercalifragilisticexpialidocious_über_straße_1234567890";
        let html =
            format!(r#"<!doctype html><html><body><p id="p"><b>{word}</b></p></body></html>"#);
        let dom = parse_html_chunked(&html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let max_w = 80.0_f32;
        let group = layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(max_w));

        assert!(
            group.runs.len() >= 3,
            "expected overflowing word to split across >= 3 lines, got {}",
            group.runs.len()
        );
        let reconstructed: String = group.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(reconstructed, word);
        for run in &group.runs {
            assert!(
                run.width <= max_w + INLINE_WRAP_EPSILON + 0.01 || run.text.chars().count() == 1,
                "split run {:?} width {} exceeded max {}",
                run.text,
                run.width,
                max_w + INLINE_WRAP_EPSILON
            );
        }
    }

    #[test]
    fn trailing_space_trim_measures_multibyte_utf8_accurately() {
        use crate::shaping_metrics::VariableAxisConfig;

        let html = r#"<!doctype html><html><body><p id="p"><span>éé </span><b>superlongunbreakableword</b></p></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let group = layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(100.0));

        assert!(
            group.runs.len() >= 2,
            "expected wrap onto second line, got {:?}",
            group.runs
        );
        let first = &group.runs[0];
        assert_eq!(first.text, "éé");
        let style = styles.get(&first.slot_index).cloned().unwrap_or_default();
        let axes = VariableAxisConfig::from_css(first.font_weight, first.font_stretch)
            .with_italic(first.font_italic)
            .with_optical_size(first.font_size);
        let expected_w =
            measure_line_width(cached_bundled_font(&style), "éé", first.font_size, axes);
        assert!(
            (first.width - expected_w).abs() < 0.01,
            "trimmed width {} must match measured width {expected_w}",
            first.width
        );
    }

    #[test]
    fn vertical_align_modes_position_items_on_line_box() {
        use crate::css::VerticalAlign;

        let parent = LineMetrics {
            ascent: 14.0,
            descent: 4.0,
            x_height: 8.0,
            line_height: 20.0,
            font_size: 16.0,
        };
        let items = [
            LineItemAlign {
                outer_height: 20.0,
                baseline: 15.0,
                vertical_align: VerticalAlign::Baseline,
            },
            LineItemAlign {
                outer_height: 40.0,
                baseline: 40.0,
                vertical_align: VerticalAlign::Baseline,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Top,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Bottom,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Middle,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::TextTop,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::TextBottom,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Sub,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Super,
            },
            LineItemAlign {
                outer_height: 10.0,
                baseline: 10.0,
                vertical_align: VerticalAlign::Px(5.0),
            },
        ];
        let (ys, line_h) = align_line_items(&items, parent);
        assert_eq!(line_h, 45.0);
        assert_eq!(ys[1], 0.0);
        assert_eq!(ys[0], 25.0);
        assert_eq!(ys[2], 0.0);
        assert_eq!(ys[3], 35.0);
        assert_eq!(ys[4], 31.0);
        assert_eq!(ys[5], 26.0);
        assert_eq!(ys[6], 34.0);
        assert!((ys[7] - 33.2).abs() < 0.01);
        assert!((ys[8] - 23.6).abs() < 0.01);
        assert_eq!(ys[9], 25.0);
    }

    #[test]
    fn replaced_elements_and_inline_blocks_sit_on_text_lines() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .ib { display: inline-block; width: 40px; height: 30px; padding: 5px; border: 2px solid #000; margin: 0 4px; }
        </style></head><body><p id="p">Hi <img id="pic" width="24" height="24"> <span id="ib" class="ib"></span> <button id="btn">Go</button> end</p></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let pic_slot = find_slot_by_id(&dom, "pic");
        let ib_slot = find_slot_by_id(&dom, "ib");
        let btn_slot = find_slot_by_id(&dom, "btn");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let group = layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(600.0));

        let pic_rect = group
            .elem_bounds
            .iter()
            .find(|(s, _)| *s == pic_slot)
            .expect("img rect")
            .1;
        let ib_rect = group
            .elem_bounds
            .iter()
            .find(|(s, _)| *s == ib_slot)
            .expect("inline-block rect")
            .1;
        let btn_rect = group
            .elem_bounds
            .iter()
            .find(|(s, _)| *s == btn_slot)
            .expect("button rect")
            .1;
        assert_eq!((pic_rect.width, pic_rect.height), (24.0, 24.0));
        assert_eq!((ib_rect.width, ib_rect.height), (54.0, 44.0));
        assert!(pic_rect.x < ib_rect.x && ib_rect.x < btn_rect.x);
        assert!(group.atomic_slots.contains(&pic_slot));
        assert!(group.atomic_slots.contains(&ib_slot));
        assert!(group.atomic_slots.contains(&btn_slot));
    }

    #[test]
    fn inline_flow_shortens_lines_around_float_context() {
        use crate::layout::float_layout::{ClearSide, FloatContext, FloatSide};

        let mut floats = FloatContext::new(220.0);
        let _ = floats.place_float(1, FloatSide::Left, 80.0, 40.0, 0.0, ClearSide::None);

        let html = r#"<!doctype html><html><body><p id="p">alpha beta gamma delta epsilon zeta</p></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let p_slot = find_slot_by_id(&dom, "p");
        let children = dom.get(p_slot).expect("p slot").children.clone();
        let mut cache = FontRefCache::new();
        let group = layout_inline_group_with_floats(
            &dom,
            &styles,
            None,
            None,
            None,
            &mut cache,
            &children,
            Some(220.0),
            Some(&floats),
        );
        assert!(!group.runs.is_empty());
        assert!(group.runs[0].x >= 80.0);
    }

    #[test]
    fn inline_block_with_block_or_replaced_children_emits_child_layout_boxes() {
        let html = r#"<!doctype html><html><head><style>
            .cb {
                block-size: 50px;
                inline-size: 40px;
                margin: 5px;
                border: 2px solid black;
                padding-block: 5px;
                padding-inline: 3px;
                display: inline-block;
                vertical-align: top;
            }
            .test {
                margin-block-start: 2px;
                margin-block-end: 3px;
                border: 3px solid blue;
                padding: 2px;
                min-block-size: -webkit-fill-available;
                block-size: 0;
                inline-size: 20px;
            }
            .cbw {
                inline-size: 50px;
                block-size: 40px;
                margin: 5px;
                border: 2px solid black;
                padding-inline: 5px;
                padding-block: 3px;
                display: inline-block;
                vertical-align: top;
            }
            .testw {
                margin-inline-start: 2px;
                margin-inline-end: 3px;
                border: 3px solid blue;
                padding: 2px;
                max-inline-size: stretch;
                inline-size: 55px;
                block-size: 20px;
            }
        </style></head><body>
            <div class="cb"><div id="t1" class="test"></div></div>
            <div class="cb"><canvas id="t2" class="test"></canvas></div>
            <div class="cb" style="position: relative"><div id="t3" class="test" style="position: absolute; inset-block: 0;"></div></div>
            <div class="cbw"><div id="tw1" class="testw"></div></div>
            <div class="cb" style="display: inline-flex"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let t1 = layout.get(find_slot_by_id(&dom, "t1")).expect("t1 box");
        let t2 = layout.get(find_slot_by_id(&dom, "t2")).expect("t2 box");
        let t3 = layout.get(find_slot_by_id(&dom, "t3")).expect("t3 box");
        let tw1 = layout.get(find_slot_by_id(&dom, "tw1")).expect("tw1 box");
        assert!(
            (t1.bounds.height - 45.0).abs() < 0.01,
            "t1={}",
            t1.bounds.height
        );
        assert!(
            (t2.bounds.height - 45.0).abs() < 0.01,
            "t2={}",
            t2.bounds.height
        );
        assert!(
            (t3.bounds.height - 55.0).abs() < 0.01,
            "t3={}",
            t3.bounds.height
        );
        assert!(
            (tw1.bounds.width - 45.0).abs() < 0.01,
            "tw1={}",
            tw1.bounds.width
        );
    }

    #[test]
    fn inline_grid_and_inline_flex_sit_side_by_side_on_same_line() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .container { width: 470px; border: 5px solid; }
            .grid { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; height: 25px; }
            .flex { display: inline-flex; width: 120px; height: 40px; }
        </style></head><body>
            <div class="container">
                <div id="g1" class="grid">a</div>
                <div id="g2" class="grid">b</div>
                <div id="g3" class="grid">c</div>
            </div>
            <div class="container">
                <div id="f1" class="flex">x</div>
                <div id="f2" class="flex">y</div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let g1 = layout.get(find_slot_by_id(&dom, "g1")).expect("g1 box");
        let g2 = layout.get(find_slot_by_id(&dom, "g2")).expect("g2 box");
        let g3 = layout.get(find_slot_by_id(&dom, "g3")).expect("g3 box");
        assert!(g2.bounds.x >= g1.bounds.x + g1.bounds.width - 0.5);
        assert!(g3.bounds.x >= g2.bounds.x + g2.bounds.width - 0.5);
        assert!((g1.bounds.y - g2.bounds.y).abs() < 0.5);
        assert!((g2.bounds.y - g3.bounds.y).abs() < 0.5);

        let f1 = layout.get(find_slot_by_id(&dom, "f1")).expect("f1 box");
        let f2 = layout.get(find_slot_by_id(&dom, "f2")).expect("f2 box");
        assert!(f2.bounds.x >= f1.bounds.x + f1.bounds.width - 0.5);
        assert!((f1.bounds.y - f2.bounds.y).abs() < 0.5);
    }

    #[test]
    fn line_break_strict_prohibits_breaks_before_cpm_iteration_and_inseparable_chars() {
        let prohibited = [
            // Centered punctuation marks (de-cpm-strict)
            '\u{30FB}', '\u{FF1A}', '\u{FF1B}', '\u{FF65}', '\u{203C}', '\u{2047}', '\u{2048}',
            '\u{2049}', '\u{FF01}', '\u{FF1F}', // Iteration marks (iteration-strict)
            '\u{3005}', '\u{303B}', '\u{309D}', '\u{309E}', '\u{30FD}', '\u{30FE}',
            // Inseparable characters (ja-in-strict)
            '\u{2024}', '\u{2025}', '\u{2026}', '\u{22EF}', '\u{FE19}',
        ];
        let mut cache = FontRefCache::new();
        for ch in prohibited {
            let html = format!(
                r#"<!doctype html><html><head><style>
                    .test {{ font-size: 30px; line-break: strict; }}
                    .override {{ font-size: 30px; line-break: strict; }}
                    .override > span {{ line-break: auto; }}
                </style></head><body>
                    <div id="t" class="test">文文文文文文{ch}字</div>
                    <div id="o" class="override"><span id="os">文文文文文文{ch}字</span></div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let t_slot = find_slot_by_id(&dom, "t");
            let t_children = dom.get(t_slot).expect("t slot").children.clone();
            let t_style = styles.get(&t_slot).expect("t style");
            let base_w = measure_line_width(
                cached_bundled_font(t_style),
                "文文文文文文",
                30.0,
                crate::shaping_metrics::VariableAxisConfig::default(),
            );
            // Width fits exactly 6 `文` glyphs, forcing a break before `ch` unless prohibited.
            let strict_group =
                layout_inline_group(&dom, &styles, None, &mut cache, &t_children, Some(base_w));
            assert_eq!(
                strict_group.runs.len(),
                2,
                "expected 2 wrapped lines for U+{:04X}",
                ch as u32
            );
            assert_eq!(
                strict_group.runs[0].text, "文文文文文",
                "line-break: strict must pull 6th char down with U+{:04X}",
                ch as u32
            );
            assert_eq!(
                strict_group.runs[1].text,
                format!("文{ch}字"),
                "second line must start with previous char + U+{:04X}",
                ch as u32
            );

            let o_slot = find_slot_by_id(&dom, "o");
            let o_children = dom.get(o_slot).expect("o slot").children.clone();
            let auto_group =
                layout_inline_group(&dom, &styles, None, &mut cache, &o_children, Some(base_w));
            assert_eq!(
                auto_group.runs[0].text, "文文文文文文",
                "line-break: auto override must allow break before U+{:04X}",
                ch as u32
            );
        }
    }

    #[test]
    fn non_breaking_glue_prevents_line_split_across_white_space_modes() {
        for ws in ["normal", "pre-line", "pre-wrap", "break-spaces"] {
            let html = format!(
                r#"<!doctype html><html><body><div id="t" style="font-family: monospace; font-size: 25px; width: 50ch; line-height: 30px; white-space: {ws};">aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&#x0F0C;bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb</div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let t_slot = find_slot_by_id(&dom, "t");
            let children = dom.get(t_slot).expect("t slot").children.clone();
            let mut cache = FontRefCache::new();
            let group =
                layout_inline_group(&dom, &styles, None, &mut cache, &children, Some(250.0));
            assert!(
                group.height < 35.0,
                "white-space: {ws} with U+0F0C must stay on one line, got height {}",
                group.height
            );
        }
    }
}
