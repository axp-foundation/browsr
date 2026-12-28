//! Box-edge resolution, content-size calculation, and margin/float helpers for [`BoxTree`].

use skrifa::FontRef;

use crate::css::{ComputedStyle, Float, Length, StyleMap, eval_calc};
use crate::fonts::FontId;

use super::fc::{ConstraintSpace, FloatSide, Fragment, SizingMode};
use super::intrinsic_sizing::measure_intrinsic_width;
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxTree};

/// Optional font context forwarded to inline formatting and text measurement.
#[derive(Clone, Copy, Default)]
pub struct FontContext<'a> {
    /// Active font reference, if loaded.
    pub font: Option<&'a FontRef<'a>>,
    /// Stable font identifier for shaping caches.
    pub font_id: Option<FontId>,
    /// Optional per-node font resolver returning `(FontId, sfnt bytes)`.
    pub resolve_font: Option<super::super::entry::LayoutFontResolver<'a, 'a>>,
}

impl FontContext<'_> {
    /// Run `f` with the resolved font for `(style, text)`, falling back to bundled fonts.
    pub(super) fn with_font<R>(
        self,
        style: &ComputedStyle,
        text: &str,
        f: impl FnOnce(Option<&FontRef<'_>>, Option<FontId>) -> R,
    ) -> R {
        if let Some(resolver) = self.resolve_font
            && let Some((id, bytes)) = resolver(style, text)
            && let Ok(parsed) = FontRef::new(bytes)
        {
            return f(Some(&parsed), Some(id));
        }
        if self.font.is_some() {
            return f(self.font, self.font_id);
        }
        let bundled = crate::layout::taffy_style::cached_bundled_font_identified(style);
        f(bundled.map(|(_, rf)| rf), bundled.map(|(id, _)| id))
    }
}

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
        space.pct_base_width,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.h_bp(),
    ) {
        w = w.min(max_w);
    }
    if let Some(min_w) = resolve_constraint_len(
        style.min_width,
        space.pct_base_width,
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
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    if let Some(max_h) = resolve_constraint_len(
        style.max_height,
        space.pct_base_height,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.v_bp(),
    ) {
        h = h.min(max_h);
    }
    if let Some(min_h) = resolve_constraint_len(
        style.min_height,
        space.pct_base_height,
        vp_w,
        vp_h,
        style.border_box_sizing,
        edges.v_bp(),
    ) {
        h = h.max(min_h);
    }
    h.max(0.0)
}

pub(super) fn resolve_constraint_len(
    len: Length,
    base: Option<f32>,
    vp_w: f32,
    vp_h: f32,
    border_box: bool,
    bp: f32,
) -> Option<f32> {
    let raw = match len {
        Length::Percent(_) | Length::Calc { .. } | Length::Math(_) => {
            len.resolve_with_viewport(base?, vp_w, vp_h)?
        }
        _ => len.resolve_with_viewport(0.0, vp_w, vp_h)?,
    };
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

pub(super) fn finite_nonneg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// Accumulator implementing CSS 2.1 §8.3.1 positive/negative margin collapsing.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MarginCollapse {
    pos: f32,
    neg: f32,
}

impl MarginCollapse {
    pub(super) fn from_margin(m: f32) -> Self {
        if m >= 0.0 {
            Self { pos: m, neg: 0.0 }
        } else {
            Self { pos: 0.0, neg: m }
        }
    }

    pub(super) fn push(&mut self, m: f32) {
        if m >= 0.0 {
            self.pos = self.pos.max(m);
        } else {
            self.neg = self.neg.min(m);
        }
    }

    pub(super) fn resolve(self) -> f32 {
        self.pos + self.neg
    }
}

pub(super) fn collapse_pair(a: f32, b: f32) -> f32 {
    let mut mc = MarginCollapse::from_margin(a);
    if b != 0.0 {
        mc.push(b);
    }
    mc.resolve()
}

fn is_self_collapsing_frag(frag: &Fragment) -> bool {
    frag.height == 0.0
        && frag.inline_runs.is_empty()
        && frag
            .children
            .iter()
            .all(|c| is_self_collapsing_frag(&c.fragment))
}

pub(super) fn advance_block_y(
    pending_margin: &mut MarginCollapse,
    flow_y: f32,
    cleared_y: f32,
    frag_h: f32,
    cedges: BoxEdgesResolved,
    frag: &Fragment,
    collapse_first_top: bool,
) -> (f32, f32, MarginCollapse, Option<f32>, bool) {
    let did_clear = cleared_y > flow_y;
    let is_empty = frag_h == 0.0 && cedges.v_bp() == 0.0 && is_self_collapsing_frag(frag);
    let eff_top = collapse_pair(cedges.margin[0], frag.margin_collapsed_top);
    let eff_bottom = collapse_pair(cedges.margin[2], frag.margin_collapsed_bottom);
    let (y_pos, top_collapse) = if collapse_first_top && !did_clear {
        pending_margin.push(eff_top);
        if is_empty {
            pending_margin.push(eff_bottom);
        }
        (cleared_y, Some(pending_margin.resolve()))
    } else if did_clear {
        *pending_margin = MarginCollapse::default();
        (cleared_y + eff_top, None)
    } else {
        pending_margin.push(eff_top);
        (flow_y + pending_margin.resolve(), None)
    };
    let closes_top = did_clear || !is_empty;
    if is_empty {
        pending_margin.push(eff_top);
        pending_margin.push(eff_bottom);
        let next_flow = if did_clear { cleared_y } else { flow_y };
        (y_pos, next_flow, *pending_margin, top_collapse, closes_top)
    } else {
        (
            y_pos,
            y_pos + frag_h,
            MarginCollapse::from_margin(eff_bottom),
            top_collapse,
            closes_top,
        )
    }
}
