//! Replaced element out-of-flow orchestration, `<textarea>` runs, `<button>` layout, and length
//! limit helpers.

use crate::css::{ComputedStyle, Display, Length, StyleMap, eval_calc};

use super::block_fc::{BoxEdgesResolved, FontContext, flush_deferred_oof};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, SizingMode};
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, shift_oof_entries};
use super::replaced_fc::layout_replaced_box;
use super::tree::{BoxId, BoxTree};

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

pub(super) fn build_textarea_inline_runs(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    fonts: FontContext<'_>,
) -> (
    Vec<crate::layout::tree::InlineRun>,
    Option<f32>,
    Option<f32>,
) {
    let raw_opt = tree.textarea_text(box_id);
    let dom_slot = tree.get(box_id).and_then(|n| n.dom_slot);
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let pad_x = edges.border[3] + edges.padding[3];
    let pad_y = edges.border[0] + edges.padding[0];
    let mut runs = Vec::new();
    let mut first_baseline = None;
    let mut last_baseline = None;
    let sample = raw_opt.unwrap_or(" ");
    fonts.with_font(style, sample, |font, font_id| {
        let lh = crate::layout::text_measure::resolve_line_height_px(
            font,
            style.font_size,
            axes,
            style.line_height,
        )
        .max(style.font_size);
        let (ascent, descent) =
            super::inline_boxes::font_ascent_descent_for_ref(font, style.font_size, axes);
        let above_baseline = (lh - (ascent + descent).max(0.0)) * 0.5 + ascent;
        let mut line_count = 0usize;
        if let (Some(raw), Some(dom_slot)) = (raw_opt, dom_slot) {
            let mut y = pad_y;
            for line in raw.split('\n') {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if !line.is_empty() {
                    let expanded = crate::layout::text_measure::normalize_whitespace_cow(
                        line,
                        crate::css::WhiteSpace::Pre,
                        false,
                    );
                    let w = crate::layout::text_measure::measure_line_width_identified(
                        font,
                        font_id,
                        &expanded,
                        style.font_size,
                        axes,
                    )
                    .min(content_w.max(0.0));
                    runs.push(crate::layout::tree::InlineRun {
                        slot_index: dom_slot,
                        text: expanded.into_owned(),
                        x: pad_x,
                        y,
                        width: w.max(0.0),
                        height: lh,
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
                y += lh;
                line_count += 1;
            }
        }
        if style.writing_mode.is_vertical() {
            let block_rtl = style.writing_mode.is_block_rtl();
            first_baseline = Some(if block_rtl {
                pad_x + content_w - lh * 0.5
            } else {
                pad_x + lh * 0.5
            });
            last_baseline = Some(pad_x + content_w * 0.5);
        } else {
            let lines = line_count.max(1);
            first_baseline = Some(pad_y + above_baseline);
            last_baseline = Some(pad_y + (lines - 1) as f32 * lh + above_baseline);
        }
    });
    (runs, first_baseline, last_baseline)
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
    let bp = if horizontal {
        edges.h_bp()
    } else {
        edges.v_bp()
    };
    resolve_limit(
        len,
        base_opt.unwrap_or(0.0),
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
