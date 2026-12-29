//! Inline line-box metrics, vertical alignment, text run emission, and token measurement helpers.

use crate::css::{
    ComputedStyle, TextAlign, TextDecoration, VerticalAlign, WhiteSpace, apply_text_transform,
};
use crate::layout::text_measure::{
    measure_line_width_identified, normalize_whitespace_cow, resolve_line_height_px,
};
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{FontContext, resolve_edges};
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::inline_boxes::{
    InlineCloseData, InlineItem, InlineOpenData, TextRunPaint, font_ascent_descent_for_ref,
};
use super::tree::BoxId;

/// Strut metrics for an inline formatting context's root inline box (CSS2 §10.8.1).
#[derive(Clone, Copy, Debug)]
pub(super) struct LineStrut {
    pub(super) line_height: f32,
    pub(super) ascent: f32,
    pub(super) descent: f32,
    pub(super) x_height: f32,
}

impl LineStrut {
    pub(super) fn above_baseline(self) -> f32 {
        let font_h = (self.ascent + self.descent).max(0.0);
        (self.line_height - font_h) * 0.5 + self.ascent
    }

    pub(super) fn below_baseline(self) -> f32 {
        let font_h = (self.ascent + self.descent).max(0.0);
        (self.line_height - font_h) * 0.5 + self.descent
    }
}

/// Select the baseline offset (relative to the border box top edge) for an atomic inline item
/// per CSS Inline 3 §3.1 (`baseline-source`) and CSS 2.1 §10.8.1.
pub(super) fn resolve_atomic_baseline(
    kind: Option<super::tree::BoxKind>,
    style: &ComputedStyle,
    fragment: &Fragment,
) -> Option<f32> {
    use super::tree::BoxKind;
    use crate::css::{BaselineSource, Overflow};
    match style.baseline_source() {
        BaselineSource::First => fragment.baseline,
        BaselineSource::Last => fragment.last_baseline.or(fragment.baseline),
        BaselineSource::Auto => {
            if matches!(kind, Some(BoxKind::InlineBlock)) {
                let block_overflow = if style.writing_mode.is_vertical() {
                    style.overflow_x
                } else {
                    style.overflow_y
                };
                if matches!(
                    block_overflow,
                    Overflow::Hidden | Overflow::Scroll | Overflow::Auto
                ) {
                    None
                } else {
                    fragment.last_baseline.or(fragment.baseline)
                }
            } else {
                fragment.baseline.or(fragment.last_baseline)
            }
        }
    }
}

/// Compute the top Y coordinate for an atomic inline item aligned by `va`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_vertical_align_y(
    va: VerticalAlign,
    line_y: f32,
    line_h: f32,
    baseline_y: f32,
    item_h: f32,
    item_baseline: Option<f32>,
    strut: LineStrut,
) -> f32 {
    match va {
        VerticalAlign::Baseline => {
            let bl = item_baseline.unwrap_or(item_h);
            baseline_y - bl
        }
        VerticalAlign::Top => line_y,
        VerticalAlign::TextTop => baseline_y - strut.ascent,
        VerticalAlign::Bottom => line_y + (line_h - item_h).max(0.0),
        VerticalAlign::TextBottom => baseline_y + strut.descent - item_h,
        VerticalAlign::Middle => {
            let half_x = strut.x_height * 0.5;
            baseline_y - half_x - item_h * 0.5
        }
        VerticalAlign::Sub => baseline_y - item_h + strut.line_height * 0.2,
        VerticalAlign::Super => baseline_y - item_h - strut.line_height * 0.35,
        VerticalAlign::Px(px) => baseline_y - item_h - px,
        VerticalAlign::Percent(pct) => baseline_y - item_h - strut.line_height * (pct / 100.0),
    }
}

pub(super) fn attach_inline_floats(frag: &mut Fragment, out_floats: Vec<PlacedChild>) {
    for ch in out_floats {
        frag.overflow_width = frag
            .overflow_width
            .max(ch.x + ch.fragment.overflow_width.max(ch.fragment.width));
        frag.overflow_height = frag
            .overflow_height
            .max(ch.y + ch.fragment.overflow_height.max(ch.fragment.height));
        frag.children.push(ch);
    }
}

pub(super) fn should_skip_collapsible_space(cur_items: &[InlineItem]) -> bool {
    cur_items
        .iter()
        .rev()
        .find(|it| !it.is_boundary_token())
        .is_none_or(InlineItem::is_collapsible_space)
}

pub(super) fn trim_trailing_space(items: &mut Vec<InlineItem>, width: &mut f32) {
    while let Some(last) = items.last() {
        if last.is_collapsible_space() {
            *width = (*width - last.advance()).max(0.0);
            let _ = items.pop();
        } else {
            break;
        }
    }
}

pub(super) fn line_has_content(items: &[InlineItem]) -> bool {
    items.iter().any(|it| match it {
        InlineItem::Text { .. } | InlineItem::Atomic { .. } => true,
        InlineItem::Open(_) | InlineItem::Close(_) => it.advance() > 0.0,
        InlineItem::OofPlaceholder { .. } => false,
    })
}

pub(super) fn transpose_fragment_for_vertical(frag: &mut Fragment) {
    std::mem::swap(&mut frag.width, &mut frag.height);
    std::mem::swap(&mut frag.overflow_width, &mut frag.overflow_height);
    frag.baseline = None;
    frag.last_baseline = None;
    for run in &mut frag.inline_runs {
        std::mem::swap(&mut run.x, &mut run.y);
        std::mem::swap(&mut run.width, &mut run.height);
    }
    for inf in &mut frag.inline_fragments {
        std::mem::swap(&mut inf.rect.x, &mut inf.rect.y);
        std::mem::swap(&mut inf.rect.width, &mut inf.rect.height);
    }
    for child in &mut frag.children {
        std::mem::swap(&mut child.x, &mut child.y);
    }
}

fn atomic_vertical_span(
    va: VerticalAlign,
    item_h: f32,
    item_bl: f32,
    strut: LineStrut,
) -> Option<(f32, f32)> {
    let (top, bottom) = match va {
        VerticalAlign::Top | VerticalAlign::Bottom => return None,
        VerticalAlign::Baseline => (-item_bl, item_h - item_bl),
        VerticalAlign::TextTop => (-strut.ascent, -strut.ascent + item_h),
        VerticalAlign::TextBottom => (strut.descent - item_h, strut.descent),
        VerticalAlign::Middle => {
            let half_x = strut.x_height * 0.5;
            (-half_x - item_h * 0.5, item_h * 0.5 - half_x)
        }
        VerticalAlign::Sub => {
            let t = -item_bl + strut.line_height * 0.2;
            (t, t + item_h)
        }
        VerticalAlign::Super => {
            let t = -item_bl - strut.line_height * 0.35;
            (t, t + item_h)
        }
        VerticalAlign::Px(px) => {
            let t = -item_bl - px;
            (t, t + item_h)
        }
        VerticalAlign::Percent(pct) => {
            let t = -item_bl - strut.line_height * (pct / 100.0);
            (t, t + item_h)
        }
    };
    Some((-top, bottom))
}

/// Compute CSS2 §10.8.1 `(line_height, baseline_offset)` for a single line box.
pub(super) fn compute_line_metrics(
    items: &[InlineItem],
    strut: LineStrut,
    has_content: bool,
) -> (f32, f32) {
    if !has_content {
        return (0.0, 0.0);
    }
    let mut max_above = strut.above_baseline();
    let mut max_below = strut.below_baseline();
    let mut has_top = false;
    let mut has_bottom = false;
    let mut max_top_h = 0.0f32;
    let mut max_bottom_h = 0.0f32;

    for item in items {
        match item {
            InlineItem::Text {
                line_height,
                font_ascent,
                font_descent,
                ..
            } => {
                let hl = (line_height - (font_ascent + font_descent).max(0.0)) * 0.5;
                max_above = max_above.max(hl + font_ascent);
                max_below = max_below.max(hl + font_descent);
            }
            InlineItem::Open(d) => {
                let hl = (d.line_height - d.font_height()) * 0.5;
                max_above = max_above.max(hl + d.font_ascent);
                max_below = max_below.max(hl + d.font_descent);
            }
            InlineItem::Atomic {
                fragment,
                margin_top,
                margin_bottom,
                vertical_align,
                resolved_baseline,
                ..
            } => {
                let item_h = (margin_top + fragment.height + margin_bottom).max(0.0);
                let item_bl = resolved_baseline.map_or(item_h, |b| margin_top + b);
                if let Some((above, below)) =
                    atomic_vertical_span(*vertical_align, item_h, item_bl, strut)
                {
                    max_above = max_above.max(above);
                    max_below = max_below.max(below);
                } else if *vertical_align == VerticalAlign::Top {
                    has_top = true;
                    max_top_h = max_top_h.max(item_h);
                } else {
                    has_bottom = true;
                    max_bottom_h = max_bottom_h.max(item_h);
                }
            }
            InlineItem::Close(_) | InlineItem::OofPlaceholder { .. } => {}
        }
    }

    let base_h = (max_above + max_below).max(0.0);
    let line_h = base_h.max(max_top_h).max(max_bottom_h);
    let baseline_offset = if has_bottom && !has_top && max_bottom_h > base_h {
        (line_h - max_below).max(0.0)
    } else {
        max_above.max(0.0)
    };
    (line_h, baseline_offset.min(line_h))
}

pub(super) fn compute_justify_extra(
    items: &[InlineItem],
    line_width: f32,
    text_align: TextAlign,
    is_last: bool,
    band_w: f32,
) -> f32 {
    if text_align != TextAlign::Justify || is_last || band_w <= line_width {
        return 0.0;
    }
    let spaces = items
        .iter()
        .filter(|it| matches!(it, InlineItem::Text { is_space: true, .. }))
        .count();
    if spaces > 0 {
        (band_w - line_width) / spaces as f32
    } else {
        0.0
    }
}

pub(super) fn make_inline_open_close(
    box_id: BoxId,
    dom_slot: u32,
    style: &ComputedStyle,
    space: ConstraintSpace,
    baseline_shift: f32,
    is_vertical: bool,
    fonts: FontContext<'_>,
) -> (InlineOpenData, InlineCloseData) {
    let edges = resolve_edges(style, space);
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (font_ascent, font_descent, line_height) = fonts.with_font(style, " ", |font, _| {
        let (asc, desc) = font_ascent_descent_for_ref(font, style.font_size, axes);
        let lh = resolve_line_height_px(font, style.font_size, axes, style.line_height).max(0.0);
        (asc, desc, lh)
    });
    let (lead, trail, blk_s, blk_e) = if is_vertical {
        (0, 2, 3, 1)
    } else {
        (3, 1, 0, 2)
    };
    (
        InlineOpenData {
            box_id,
            dom_slot,
            margin_left: edges.margin[lead],
            border_left: edges.border[lead],
            padding_left: edges.padding[lead],
            pad_top: edges.padding[blk_s],
            pad_bottom: edges.padding[blk_e],
            border_top: edges.border[blk_s],
            border_bottom: edges.border[blk_e],
            font_ascent,
            font_descent,
            line_height,
            baseline_shift,
            rel_offset: (0.0, 0.0),
        },
        InlineCloseData {
            box_id,
            dom_slot,
            margin_right: edges.margin[trail],
            border_right: edges.border[trail],
            padding_right: edges.padding[trail],
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_text_segment(
    dom_slot: u32,
    seg: &str,
    style: &ComputedStyle,
    preserve_ws: bool,
    lh: f32,
    font_ascent: f32,
    font_descent: f32,
    baseline_shift: f32,
    paint: TextRunPaint,
    font: Option<&skrifa::FontRef<'_>>,
    font_id: Option<crate::fonts::FontId>,
    axes: VariableAxisConfig,
    out: &mut Vec<InlineItem>,
) {
    if preserve_ws && style.white_space == WhiteSpace::Pre {
        let w = measure_token_with_font(seg, style, font, font_id, axes);
        out.push(InlineItem::Text {
            dom_slot,
            text: seg.to_owned(),
            width: w,
            line_height: lh,
            font_ascent,
            font_descent,
            baseline_shift,
            rel_offset: (0.0, 0.0),
            paint,
            is_space: false,
            forced_break: false,
        });
        return;
    }
    let mut push_tok = |s: &str, is_space: bool| {
        let w = measure_token_with_font(s, style, font, font_id, axes);
        out.push(InlineItem::Text {
            dom_slot,
            text: s.to_owned(),
            width: w,
            line_height: lh,
            font_ascent,
            font_descent,
            baseline_shift,
            rel_offset: (0.0, 0.0),
            paint,
            is_space,
            forced_break: false,
        });
    };
    let mut start = 0usize;
    while start < seg.len() {
        let rest = &seg[start..];
        let is_ws = rest.starts_with(' ');
        let len = if is_ws {
            rest.find(|c| c != ' ').unwrap_or(rest.len())
        } else {
            rest.find(' ').unwrap_or(rest.len())
        };
        let tok = &rest[..len];
        start += len;
        if !is_ws && style.white_space != WhiteSpace::NoWrap && !tok.is_ascii() {
            let mut p = 0usize;
            for (pos, opp) in crate::line_break::find_line_breaks(tok) {
                if opp == crate::line_break::BreakOpportunity::Allowed && pos > p && pos < tok.len()
                {
                    push_tok(&tok[p..pos], false);
                    p = pos;
                }
            }
            push_tok(&tok[p..], false);
        } else {
            push_tok(tok, is_ws && !preserve_ws);
        }
    }
}

pub(super) fn emit_text_items(
    dom_slot: u32,
    raw: &str,
    style: &ComputedStyle,
    text_decoration: TextDecoration,
    baseline_shift: f32,
    fonts: FontContext<'_>,
    out: &mut Vec<InlineItem>,
) {
    let transformed = apply_text_transform(raw, style.text_transform);
    let preserve_ws = matches!(
        style.white_space,
        WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
    );
    let normalized = normalize_whitespace_cow(&transformed, style.white_space, false);
    if normalized.is_empty() {
        return;
    }
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let paint = TextRunPaint::from_style(style, text_decoration);

    fonts.with_font(style, &normalized, |font, font_id| {
        let lh = resolve_line_height_px(font, style.font_size, axes, style.line_height).max(0.0);
        let (font_ascent, font_descent) = font_ascent_descent_for_ref(font, style.font_size, axes);
        for (seg_idx, seg) in normalized.split('\n').enumerate() {
            if seg_idx > 0 {
                out.push(InlineItem::Text {
                    dom_slot,
                    text: String::new(),
                    width: 0.0,
                    line_height: lh,
                    font_ascent,
                    font_descent,
                    baseline_shift,
                    rel_offset: (0.0, 0.0),
                    paint,
                    is_space: false,
                    forced_break: true,
                });
            }
            if seg.is_empty() {
                continue;
            }
            emit_text_segment(
                dom_slot,
                seg,
                style,
                preserve_ws,
                lh,
                font_ascent,
                font_descent,
                baseline_shift,
                paint,
                font,
                font_id,
                axes,
                out,
            );
        }
    });
}

pub(super) fn measure_token(tok: &str, style: &ComputedStyle, fonts: FontContext<'_>) -> f32 {
    if tok.is_empty() {
        return 0.0;
    }
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    fonts.with_font(style, tok, |font, font_id| {
        measure_token_with_font(tok, style, font, font_id, axes)
    })
}

fn measure_token_with_font(
    tok: &str,
    style: &ComputedStyle,
    font: Option<&skrifa::FontRef<'_>>,
    font_id: Option<crate::fonts::FontId>,
    axes: VariableAxisConfig,
) -> f32 {
    if tok.is_empty() {
        return 0.0;
    }
    let base = measure_line_width_identified(font, font_id, tok, style.font_size, axes);
    let ls_extra = if style.letter_spacing.is_finite() && style.letter_spacing != 0.0 {
        style.letter_spacing * tok.chars().count() as f32
    } else {
        0.0
    };
    let ws_extra = if style.word_spacing.is_finite() && style.word_spacing != 0.0 {
        let spaces = tok.chars().filter(|&c| c == ' ').count();
        style.word_spacing * spaces as f32
    } else {
        0.0
    };
    (base + ls_extra + ws_extra).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::Overflow;
    use crate::layout::box_tree::tree::BoxKind;

    fn style_with_source(source: Option<&str>, overflow_y: Overflow) -> ComputedStyle {
        let mut s = ComputedStyle {
            overflow_y,
            ..ComputedStyle::default()
        };
        if let Some(val) = source {
            s.computed_colors
                .get_or_insert_with(Box::default)
                .insert("baseline-source".to_owned(), val.to_owned());
        }
        s
    }

    #[test]
    fn resolve_atomic_baseline_honors_baseline_source_and_overflow() {
        let frag = Fragment {
            width: 40.0,
            height: 80.0,
            baseline: Some(16.0),
            last_baseline: Some(56.0),
            ..Fragment::default()
        };
        let auto_vis = style_with_source(None, Overflow::Visible);
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineBlock), &auto_vis, &frag),
            Some(56.0)
        );
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineFlex), &auto_vis, &frag),
            Some(16.0)
        );
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineGrid), &auto_vis, &frag),
            Some(16.0)
        );
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::Table), &auto_vis, &frag),
            Some(16.0)
        );

        let auto_hidden = style_with_source(None, Overflow::Hidden);
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineBlock), &auto_hidden, &frag),
            None
        );
        let auto_clip = style_with_source(None, Overflow::Clip);
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineBlock), &auto_clip, &frag),
            Some(56.0)
        );

        let first_hidden = style_with_source(Some("first"), Overflow::Hidden);
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineBlock), &first_hidden, &frag),
            Some(16.0)
        );
        let last_flex = style_with_source(Some("last"), Overflow::Visible);
        assert_eq!(
            resolve_atomic_baseline(Some(BoxKind::InlineFlex), &last_flex, &frag),
            Some(56.0)
        );
    }

    #[test]
    fn compute_line_metrics_uses_resolved_baseline_and_margin_bottom() {
        let strut = LineStrut {
            line_height: 20.0,
            ascent: 16.0,
            descent: 4.0,
            x_height: 8.0,
        };
        let frag = Fragment {
            width: 40.0,
            height: 60.0,
            baseline: Some(16.0),
            last_baseline: Some(50.0),
            ..Fragment::default()
        };
        let make = |resolved_baseline: Option<f32>, margin_bottom: f32| {
            vec![InlineItem::Atomic {
                box_id: BoxId(0),
                fragment: frag.clone(),
                margin_top: 0.0,
                margin_right: 0.0,
                margin_bottom,
                margin_left: 0.0,
                vertical_align: VerticalAlign::Baseline,
                resolved_baseline,
                rel_offset: (0.0, 0.0),
                is_block: false,
            }]
        };
        let (lh_first, bl_first) = compute_line_metrics(&make(Some(16.0), 10.0), strut, true);
        let (lh_last, bl_last) = compute_line_metrics(&make(Some(50.0), 10.0), strut, true);
        let (lh_synth, bl_synth) = compute_line_metrics(&make(None, 10.0), strut, true);
        assert_eq!((lh_first, bl_first), (70.0, 16.0));
        assert_eq!((lh_last, bl_last), (70.0, 50.0));
        assert_eq!((lh_synth, bl_synth), (74.0, 70.0));
    }
}
