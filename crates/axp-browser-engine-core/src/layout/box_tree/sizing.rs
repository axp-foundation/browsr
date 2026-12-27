//! Box-edge resolution, content-size calculation, and intrinsic width measurement for [`BoxTree`].

use crate::css::{ComputedStyle, Float, Length, StyleMap, eval_calc};

use super::block_fc::{FontContext, box_style};
use super::fc::{AvailableSize, ConstraintSpace, FloatSide, FloatSpace, SizingMode};
use super::inline_fc::layout_inline_box_with_memo;
use super::memo::LayoutMemo;
use super::replaced_fc::layout_replaced_box;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext};

/// Resolved four-sided box metrics in CSS pixels.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BoxEdgesResolved {
    pub(super) border: [f32; 4],
    pub(super) padding: [f32; 4],
    pub(super) margin: [f32; 4],
}

impl BoxEdgesResolved {
    pub(super) fn h_bp(self) -> f32 {
        self.border[1] + self.border[3] + self.padding[1] + self.padding[3]
    }

    pub(super) fn v_bp(self) -> f32 {
        self.border[0] + self.border[2] + self.padding[0] + self.padding[2]
    }

    pub(super) fn h_margin(self) -> f32 {
        self.margin[1] + self.margin[3]
    }

    pub(super) fn v_margin(self) -> f32 {
        self.margin[0] + self.margin[2]
    }
}

pub(super) fn resolve_edges(style: &ComputedStyle, space: ConstraintSpace) -> BoxEdgesResolved {
    let base_w = space.pct_base_width.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;

    let raw_sides = style.border_sides.used_widths();
    let border = if raw_sides.iter().any(|&w| w > 0.0) {
        raw_sides.map(finite_nonneg)
    } else {
        let bw = finite_nonneg(style.border_width);
        [bw, bw, bw, bw]
    };

    let padding = [0, 1, 2, 3].map(|i| {
        let fallback = [
            style.padding.top,
            style.padding.right,
            style.padding.bottom,
            style.padding.left,
        ][i];
        resolve_len_or(style.padding_lengths[i], fallback, base_w, vp_w, vp_h).max(0.0)
    });
    let margin_auto = [
        style.margin_auto.top,
        style.margin_auto.right,
        style.margin_auto.bottom,
        style.margin_auto.left,
    ];
    let margin_fallback = [
        style.margin.top,
        style.margin.right,
        style.margin.bottom,
        style.margin.left,
    ];
    let margin = [0, 1, 2, 3].map(|i| {
        if margin_auto[i] {
            0.0
        } else {
            resolve_len_or(
                style.margin_lengths[i],
                margin_fallback[i],
                base_w,
                vp_w,
                vp_h,
            )
        }
    });

    BoxEdgesResolved {
        border,
        padding,
        margin,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (f32, bool) {
    let base_w = space.pct_base_width.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let avail = space.available_width.unwrap_or(base_w);

    let (mut w, is_auto) = match style.width {
        Length::Auto => match space.sizing_mode {
            SizingMode::FitContent | SizingMode::MaxContent | SizingMode::MinContent => {
                let intrinsic = measure_intrinsic_width(tree, box_id, styles, space, fonts, memo);
                let clamped = match space.sizing_mode {
                    SizingMode::FitContent => {
                        intrinsic.min((avail - edges.h_bp() - edges.h_margin()).max(0.0))
                    }
                    _ => intrinsic,
                };
                (clamped, true)
            }
            SizingMode::Normal => ((avail - edges.h_bp() - edges.h_margin()).max(0.0), true),
        },
        Length::MinContent => (
            measure_intrinsic_width(
                tree,
                box_id,
                styles,
                ConstraintSpace {
                    sizing_mode: SizingMode::MinContent,
                    ..space
                },
                fonts,
                memo,
            ),
            false,
        ),
        Length::MaxContent => (
            measure_intrinsic_width(
                tree,
                box_id,
                styles,
                ConstraintSpace {
                    sizing_mode: SizingMode::MaxContent,
                    ..space
                },
                fonts,
                memo,
            ),
            false,
        ),
        Length::FitContent(opt_cap) => {
            let intrinsic = measure_intrinsic_width(
                tree,
                box_id,
                styles,
                ConstraintSpace {
                    sizing_mode: SizingMode::MaxContent,
                    ..space
                },
                fonts,
                memo,
            );
            let cap = opt_cap
                .map(|id| eval_calc(id, base_w).max(0.0))
                .unwrap_or_else(|| (avail - edges.h_bp() - edges.h_margin()).max(0.0));
            (intrinsic.min(cap), false)
        }
        other => {
            let resolved = other
                .resolve_with_viewport(base_w, vp_w, vp_h)
                .unwrap_or(0.0);
            let content = if style.border_box_sizing {
                (resolved - edges.h_bp()).max(0.0)
            } else {
                resolved.max(0.0)
            };
            (content, false)
        }
    };

    if let Some(max_w) = resolve_constraint_len(
        style.max_width,
        base_w,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.h_bp(),
    ) {
        w = w.min(max_w);
    }
    if let Some(min_w) = resolve_constraint_len(
        style.min_width,
        base_w,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.h_bp(),
    ) {
        w = w.max(min_w);
    }
    (w.max(0.0), is_auto)
}

pub(super) fn resolve_explicit_height(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) -> Option<f32> {
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let resolved = match style.height {
        Length::Px(px) => {
            if px.is_finite() {
                px
            } else {
                return None;
            }
        }
        Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => {
            style.height.resolve_viewport_px(vp_w, vp_h)?
        }
        Length::Percent(_) | Length::Calc { .. } | Length::Math(_) => {
            let base_h = space.pct_base_height?;
            style.height.resolve_with_viewport(base_h, vp_w, vp_h)?
        }
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            return None;
        }
    };
    let content = if style.border_box_sizing {
        (resolved - edges.v_bp()).max(0.0)
    } else {
        resolved.max(0.0)
    };
    Some(content)
}

pub(super) fn clamp_height(
    mut h: f32,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) -> f32 {
    let base_h = space.pct_base_height.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    if let Some(max_h) = resolve_constraint_len(
        style.max_height,
        base_h,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.v_bp(),
    ) {
        h = h.min(max_h);
    }
    if let Some(min_h) = resolve_constraint_len(
        style.min_height,
        base_h,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.v_bp(),
    ) {
        h = h.max(min_h);
    }
    h.max(0.0)
}

fn resolve_constraint_len(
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

fn resolve_len_or(len: Length, fallback: f32, base: f32, vp_w: f32, vp_h: f32) -> f32 {
    len.resolve_with_viewport(base, vp_w, vp_h)
        .unwrap_or(if fallback.is_finite() { fallback } else { 0.0 })
}

pub(super) fn compute_auto_margin_x(
    avail_w: f32,
    child_border_box_w: f32,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
) -> f32 {
    let auto_l = style.margin_auto.left;
    let auto_r = style.margin_auto.right;
    if !auto_l && !auto_r {
        return edges.margin[3];
    }
    let remaining = (avail_w - child_border_box_w - edges.margin[3] - edges.margin[1]).max(0.0);
    if auto_l && auto_r {
        edges.margin[3] + remaining * 0.5
    } else if auto_l {
        edges.margin[3] + remaining
    } else {
        edges.margin[3]
    }
}

pub(super) fn resolve_float_side(float: Float, is_rtl: bool) -> Option<FloatSide> {
    match float {
        Float::None => None,
        Float::Left => Some(FloatSide::Left),
        Float::Right => Some(FloatSide::Right),
        Float::InlineStart => Some(if is_rtl {
            FloatSide::Right
        } else {
            FloatSide::Left
        }),
        Float::InlineEnd => Some(if is_rtl {
            FloatSide::Left
        } else {
            FloatSide::Right
        }),
    }
}

pub(super) fn measure_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    if let Some(cached) = memo.get_intrinsic_width(box_id, space.sizing_mode) {
        return cached;
    }
    let Some(node) = tree.get(box_id) else {
        return 0.0;
    };
    let default_style = ComputedStyle::default();
    let style = box_style(node.dom_slot, styles, &default_style);
    if node.formatting_context == FormattingContext::Replaced || node.kind == BoxKind::Replaced {
        let edges = resolve_edges(style, space);
        let frag = layout_replaced_box(tree, box_id, style, edges, styles, space, fonts, None);
        let w = (frag.width - edges.h_bp()).max(0.0);
        memo.store_intrinsic_width(box_id, space.sizing_mode, w);
        return w;
    }
    if let Length::Px(px) = style.width {
        let w = px.max(0.0);
        memo.store_intrinsic_width(box_id, space.sizing_mode, w);
        return w;
    }
    if node.formatting_context == FormattingContext::Inline && !tree.children(box_id).is_empty() {
        let mut floats = FloatSpace::new();
        let wide = ConstraintSpace {
            available_width: AvailableSize::Definite(1.0e6),
            available_height: AvailableSize::Indefinite,
            pct_base_width: space.pct_base_width,
            pct_base_height: None,
            sizing_mode: SizingMode::MaxContent,
            viewport: space.viewport,
        };
        let frag =
            layout_inline_box_with_memo(tree, box_id, styles, wide, &mut floats, fonts, memo);
        let w = frag.overflow_width.max(0.0);
        memo.store_intrinsic_width(box_id, space.sizing_mode, w);
        return w;
    }
    let mut max_w = 0.0f32;
    for &cid in tree.children(box_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        let cstyle = box_style(cnode.dom_slot, styles, &default_style);
        let cedges = resolve_edges(cstyle, space);
        let cw = match cnode.kind {
            BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker => {
                let text = cnode.text.as_deref().unwrap_or("");
                text.len() as f32 * cstyle.font_size * 0.55
            }
            _ => {
                measure_intrinsic_width(tree, cid, styles, space, fonts, memo)
                    + cedges.h_bp()
                    + cedges.h_margin()
            }
        };
        if cw > max_w {
            max_w = cw;
        }
    }
    memo.store_intrinsic_width(box_id, space.sizing_mode, max_w);
    max_w
}

fn finite_nonneg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}
