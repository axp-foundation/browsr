//! Replaced element out-of-flow orchestration, `<textarea>` runs, `<button>` layout, and length
//! limit helpers.

use crate::css::{ComputedStyle, Display, Length, StyleMap, WhiteSpace, eval_calc};
use crate::layout::FieldFont;
use crate::text_shaping::TextDirection;

use super::block_fc::{BoxEdgesResolved, FontContext};
use super::block_fc_flow::flush_deferred_oof;
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, SizingMode};
use super::inline_boxes::font_ascent_descent_for_ref;
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, shift_oof_entries};
use super::replaced_fc::layout_replaced_box;
use super::tree::{BoxId, BoxTree};
use crate::layout::tree::InlineRun;

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_replaced_with_oof(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    compute_size_only: bool,
    parent_floats: &FloatSpace,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    oof_before: usize,
    cache: Option<&mut super::cache::FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let mut local_oof = Vec::new();
    let mut frag = layout_replaced_box(
        tree,
        box_id,
        style,
        edges,
        styles,
        space,
        fonts,
        known_size,
        &mut local_oof,
        memo,
    );
    if !compute_size_only {
        flush_deferred_oof(
            tree, &mut frag, local_oof, style, edges, styles, space, fonts, parent_oof, memo,
        );
    }
    if !compute_size_only
        && parent_oof.len() == oof_before
        && parent_floats.is_empty()
        && let Some(fc) = cache
    {
        let _ = fc.store(box_id, space, known_size, frag.clone());
    }
    frag
}

/// Lines of a `<textarea>`, and the baselines of the first and the last one.
#[derive(Default)]
pub(super) struct TextAreaLines {
    pub(super) runs: Vec<InlineRun>,
    pub(super) first_baseline: Option<f32>,
    pub(super) last_baseline: Option<f32>,
}

pub(super) fn build_textarea_inline_runs(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    fonts: FontContext<'_>,
) -> TextAreaLines {
    let content_w = content_w.max(0.0);
    let content = tree.textarea_text(box_id);
    let text = content.map_or("", |content| content.text.as_str());
    let dom_slot = tree.get(box_id).and_then(|n| n.dom_slot);
    let keeps_lines = content.is_some_and(|content| content.is_unwrapped)
        || matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::NoWrap);
    let is_rtl = style.direction == Some(TextDirection::Rtl);
    let view = f64::from(content_w);
    let left = edges.border[3] + edges.padding[3];
    let top = edges.border[0] + edges.padding[0];
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let mut out = TextAreaLines::default();
    let sample = if text.is_empty() { " " } else { text };
    fonts.with_font(style, sample, |font, _| {
        let (ascent, descent) = font_ascent_descent_for_ref(font, style.font_size, axes);
        let is_masked = style.webkit_text_security;
        let font = FieldFont::new(font, Some(style), style.font_size, 1.0, is_masked);
        let line_height = font.line_height as f32;
        let lines = font.lines(text, (!keeps_lines).then_some(view.max(1.0)));
        let last = lines.len().saturating_sub(1);
        let mut y = top;
        for (index, line) in lines.into_iter().enumerate() {
            let line = &text[line];
            // An empty line at the end scrolls into view too.
            if let Some(slot_index) = dom_slot
                && content.is_some()
                && (!line.is_empty() || index == last)
            {
                // Spaces at the end of a wrapped line hang over the edge.
                let width = if keeps_lines {
                    font.width(line)
                } else {
                    font.width(line.trim_end_matches(' ')).min(view)
                };
                let x = if is_rtl && width > view {
                    view - width
                } else {
                    style.text_align.resolve_offset_x(view, width, is_rtl)
                };
                out.runs.push(InlineRun {
                    slot_index,
                    text: font.shown(line),
                    x: left + x as f32,
                    y,
                    width: width as f32,
                    height: line_height,
                    background: None,
                    color: style.color,
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    font_italic: style.font_italic,
                    font_stretch: style.font_stretch,
                    opacity: style.opacity,
                    text_decoration: crate::css::TextDecoration::default(),
                });
            }
            y += line_height;
        }
        let (first, end) = if style.writing_mode.is_vertical() {
            let first = if style.writing_mode.is_block_rtl() {
                content_w - line_height * 0.5
            } else {
                line_height * 0.5
            };
            (left + first, left + content_w * 0.5)
        } else {
            let first = top + (line_height - (ascent + descent).max(0.0)) * 0.5 + ascent;
            (first, first + last as f32 * line_height)
        };
        (out.first_baseline, out.last_baseline) = (Some(first), Some(end));
    });
    out
}

#[allow(clippy::too_many_arguments)]
fn resolve_button_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> f32 {
    let mut memo = LayoutMemo::new();
    let measure_mode = if space.sizing_mode == SizingMode::MinContent {
        SizingMode::MinContent
    } else {
        SizingMode::MaxContent
    };
    let probe_space = ConstraintSpace {
        sizing_mode: measure_mode,
        ..space
    };
    let intrinsic = if matches!(style.display, Display::Flex)
        || style.display_computed.as_deref() == Some("inline-flex")
    {
        super::intrinsic_sizing::measure_flex_intrinsic_width(
            tree,
            box_id,
            style,
            styles,
            probe_space,
            fonts,
            &mut memo,
        )
    } else {
        super::intrinsic_sizing::measure_inline_intrinsic_width(
            tree,
            box_id,
            style,
            styles,
            probe_space,
            fonts,
            &mut memo,
        )
    };
    let mut w = match (space.sizing_mode, space.available_width) {
        (SizingMode::Normal | SizingMode::FitContent, AvailableSize::Definite(avail)) => {
            intrinsic.min((avail - edges.h_bp()).max(0.0))
        }
        _ => intrinsic,
    };
    let max_w = resolve_stretch_or_limit(style, 1, style.max_width, edges, space, true);
    if let Some(max_w) = max_w {
        w = w.min(max_w);
    }
    let min_w = resolve_stretch_or_limit(style, 0, style.min_width, edges, space, true);
    if let Some(min_w) = min_w {
        w = w.max(min_w);
    }
    w.max(0.0)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_button_with_children(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let css_w = match known_size {
        Some((Some(kw), _)) => Some((kw - edges.h_bp()).max(0.0)),
        _ => resolve_css_dim(
            style.width,
            space,
            style.border_box_sizing,
            edges.h_bp(),
            true,
        ),
    };
    let css_h = match known_size {
        Some((_, Some(kh))) => Some((kh - edges.v_bp()).max(0.0)),
        _ => resolve_css_dim(
            style.height,
            space,
            style.border_box_sizing,
            edges.v_bp(),
            false,
        ),
    };
    let mut floats = FloatSpace::new();
    let content_w = css_w.unwrap_or_else(|| {
        resolve_button_content_width(tree, box_id, style, edges, styles, space, fonts)
    });
    let inner_space = ConstraintSpace {
        available_width: AvailableSize::Definite(content_w),
        available_height: css_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(content_w),
        pct_base_height: css_h,
        sizing_mode: SizingMode::Normal,
        viewport: space.viewport,
    };
    let mut local_oof = Vec::new();
    let mut inner = super::inline_fc::layout_inline_box_with_memo(
        tree,
        box_id,
        styles,
        inner_space,
        &mut floats,
        fonts,
        &mut local_oof,
        memo,
    );
    let mut content_h = css_h.unwrap_or(inner.height.max(0.0));
    if let Some(min_h) = resolve_stretch_or_limit(style, 2, style.min_height, edges, space, false) {
        content_h = content_h.max(min_h);
    }
    if let Some(max_h) = resolve_stretch_or_limit(style, 3, style.max_height, edges, space, false) {
        content_h = content_h.min(max_h);
    }
    let pad_x = edges.border[3] + edges.padding[3];
    let pad_y = edges.border[0] + edges.padding[0];
    let dy = ((content_h - inner.height) * 0.5).max(0.0);
    let ox = pad_x;
    let oy = pad_y + dy;
    if ox != 0.0 || oy != 0.0 {
        for ch in &mut inner.children {
            ch.x += ox;
            ch.y += oy;
        }
        for run in &mut inner.inline_runs {
            run.x += ox;
            run.y += oy;
        }
        for ifrag in &mut inner.inline_fragments {
            ifrag.rect.x += ox;
            ifrag.rect.y += oy;
        }
        shift_oof_entries(&mut local_oof, ox, oy);
    }
    out_oof.extend(local_oof);
    let width = content_w + edges.h_bp();
    let height = content_h + edges.v_bp();
    Fragment {
        width,
        height,
        baseline: inner.baseline.map(|b| b + oy).or(Some(height)),
        last_baseline: inner.last_baseline.map(|b| b + oy).or(Some(height)),
        overflow_width: width.max(inner.overflow_width + ox),
        overflow_height: height.max(inner.overflow_height + oy),
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: inner.inline_runs,
        inline_fragments: inner.inline_fragments,
        children: inner.children,
    }
}

pub(super) fn resolve_css_dim(
    len: Length,
    space: ConstraintSpace,
    border_box: bool,
    bp: f32,
    is_width: bool,
) -> Option<f32> {
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let resolved = match len {
        Length::Px(px) if px.is_finite() => px,
        Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => {
            len.resolve_viewport_px(vp_w, vp_h)?
        }
        Length::Percent(_) | Length::Calc { .. } | Length::Math(_) => {
            let base = if is_width {
                space.pct_base_width?
            } else {
                space.pct_base_height?
            };
            len.resolve_with_viewport(base, vp_w, vp_h)?
        }
        Length::FitContent(Some(id)) => {
            let base = if is_width {
                space.pct_base_width.unwrap_or(0.0)
            } else {
                space.pct_base_height.unwrap_or(0.0)
            };
            eval_calc(id, base)
        }
        _ => return None,
    };
    Some(if border_box {
        (resolved - bp).max(0.0)
    } else {
        resolved.max(0.0)
    })
}

pub(super) fn resolve_stretch_or_limit(
    style: &ComputedStyle,
    bit: u8,
    len: Length,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
    horizontal: bool,
) -> Option<f32> {
    let base_opt = if horizontal {
        space.pct_base_width
    } else {
        space.pct_base_height
    };
    if style.stretch_size_flags & (1 << bit) != 0 {
        return super::sizing::resolve_stretch_constraint(
            style, edges, space, base_opt, horizontal,
        );
    }
    let base = match len {
        Length::Percent(_) | Length::Calc { .. } | Length::Math(_) => match base_opt {
            Some(b) => b,
            None if horizontal && bit == 1 && space.sizing_mode == SizingMode::MinContent => 0.0,
            None => return None,
        },
        _ => 0.0,
    };
    let bp = if horizontal {
        edges.h_bp()
    } else {
        edges.v_bp()
    };
    resolve_limit(
        len,
        base,
        space.viewport.width,
        space.viewport.height,
        style.border_box_sizing,
        bp,
    )
}

fn resolve_limit(
    len: Length,
    base: f32,
    vp_w: f32,
    vp_h: f32,
    border_box: bool,
    bp: f32,
) -> Option<f32> {
    let raw = len.resolve_with_viewport(base, vp_w, vp_h)?;
    Some(if border_box {
        (raw - bp).max(0.0)
    } else {
        raw.max(0.0)
    })
}
