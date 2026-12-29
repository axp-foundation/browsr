//! Box-edge resolution, content-size calculation, and margin/float helpers for [`BoxTree`].

use super::fc::{ConstraintSpace, FloatSide, Fragment, SizingMode};
use super::intrinsic_sizing::measure_intrinsic_width;
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxTree};
use crate::css::{ComputedStyle, Float, Length, Position, StyleMap, eval_calc, eval_calc_size};
use crate::fonts::FontId;
use skrifa::FontRef;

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

/// Return the raw `calc-size(...)` expression stored for `width` or `height`, if any.
pub(super) fn style_calc_size_raw(style: &ComputedStyle, horizontal: bool) -> Option<&str> {
    let key = if horizontal { "width" } else { "height" };
    let v = style.computed_colors.as_deref()?.get(key)?.as_str();
    v.get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("calc-size("))
        .then_some(v)
}

fn stretch_box_extra(style: &ComputedStyle, edges: BoxEdgesResolved, horizontal: bool) -> f32 {
    let margin = if horizontal {
        edges.margin[3].max(0.0) + edges.margin[1].max(0.0)
    } else {
        edges.margin[0].max(0.0) + edges.margin[2].max(0.0)
    };
    if style.border_box_sizing {
        margin
    } else if horizontal {
        margin + edges.h_bp()
    } else {
        margin + edges.v_bp()
    }
}

fn stretch_abs_inset_deduction(
    style: &ComputedStyle,
    base: f32,
    space: ConstraintSpace,
    horizontal: bool,
) -> f32 {
    if !matches!(style.position, Position::Absolute | Position::Fixed) {
        return 0.0;
    }
    let (start, end) = if horizontal {
        (style.left, style.right)
    } else {
        (style.top, style.bottom)
    };
    let mut sum = 0.0_f32;
    for inset in [start, end] {
        if inset != Length::Auto
            && let Some(px) =
                inset.resolve_with_viewport(base, space.viewport.width, space.viewport.height)
            && px.is_finite()
        {
            sum += px;
        }
    }
    sum
}

pub(super) fn resolve_stretch_constraint(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
    base: Option<f32>,
    horizontal: bool,
) -> Option<f32> {
    if horizontal
        && matches!(
            space.sizing_mode,
            SizingMode::MinContent | SizingMode::MaxContent
        )
    {
        return None;
    }
    let base = base?;
    if !base.is_finite() {
        return None;
    }
    let extra = stretch_box_extra(style, edges, horizontal)
        + stretch_abs_inset_deduction(style, base, space, horizontal);
    let bp = if horizontal {
        edges.h_bp()
    } else {
        edges.v_bp()
    };
    let raw = (base - extra).max(0.0);
    Some(if style.border_box_sizing {
        (raw - bp).max(0.0)
    } else {
        raw
    })
}

pub(super) fn stretch_height_border_box(
    base_h: f32,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    collapse_top: bool,
    collapse_bottom: bool,
) -> f32 {
    let mt = if collapse_top {
        0.0
    } else {
        edges.margin[0].max(0.0)
    };
    let mb = if collapse_bottom {
        0.0
    } else {
        edges.margin[2].max(0.0)
    };
    let target = (base_h - mt - mb).max(0.0);
    target.max(if style.border_box_sizing {
        edges.v_bp()
    } else {
        0.0
    })
}

fn eval_calc_size_content(
    raw: &str,
    basis_content_px: f32,
    bp: f32,
    style: &ComputedStyle,
) -> Option<f32> {
    let font_px = f64::from(if style.font_size.is_finite() && style.font_size > 0.0 {
        style.font_size
    } else {
        16.0
    });
    let root_px = f64::from(
        if style.root_font_size.is_finite() && style.root_font_size > 0.0 {
            style.root_font_size
        } else {
            16.0
        },
    );
    let basis = if style.border_box_sizing {
        basis_content_px + bp
    } else {
        basis_content_px
    };
    let val = eval_calc_size(raw, f64::from(basis.max(0.0)), font_px, root_px)? as f32;
    if !val.is_finite() {
        return None;
    }
    Some(if style.border_box_sizing {
        (val - bp).max(0.0)
    } else {
        val.max(0.0)
    })
}

pub(super) fn resolve_calc_size_height(
    raw: &str,
    content_h: f32,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) -> Option<f32> {
    let basis = crate::css::calc_size_basis(raw)
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    let basis_content_px = match basis.as_str() {
        "stretch" | "-webkit-fill-available" | "-moz-available" => {
            resolve_stretch_constraint(style, edges, space, space.pct_base_height, false)
                .unwrap_or(content_h)
        }
        "any" => 0.0,
        _ => content_h,
    };
    eval_calc_size_content(raw, basis_content_px, edges.v_bp(), style)
}

#[allow(clippy::too_many_arguments)]
fn resolve_calc_size_width(
    raw: &str,
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let base_w = space.pct_base_width.unwrap_or(0.0);
    let avail = space.available_width.unwrap_or(base_w);
    let basis = crate::css::calc_size_basis(raw)
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase();
    let basis_content = match basis.as_str() {
        "min-content" => measure_intrinsic_width(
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
        "max-content" => measure_intrinsic_width(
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
        "fit-content" => {
            let cap = (avail - edges.h_bp() - edges.h_margin()).max(0.0);
            measure_fit_content_width(tree, box_id, styles, space, fonts, memo, cap)
        }
        "any" => 0.0,
        _ => (avail - edges.h_bp() - edges.h_margin()).max(0.0),
    };
    eval_calc_size_content(raw, basis_content, edges.h_bp(), style).unwrap_or(basis_content)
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

    let (mut w, is_auto) = if let Some(raw) = style_calc_size_raw(style, true) {
        (
            resolve_calc_size_width(raw, tree, box_id, style, edges, styles, space, fonts, memo),
            false,
        )
    } else if style.width == Length::Auto
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_STRETCH
    {
        let content = resolve_stretch_constraint(style, edges, space, Some(avail), true)
            .unwrap_or((avail - edges.h_bp() - edges.h_margin()).max(0.0));
        (content, false)
    } else {
        resolve_standard_content_width(
            tree, box_id, style, edges, styles, space, fonts, memo, avail, base_w, vp_w, vp_h,
        )
    };

    let max_w = if style.stretch_size_flags & (1 << 1) != 0 {
        resolve_stretch_constraint(style, edges, space, space.pct_base_width, true)
    } else {
        resolve_constraint_len(
            style.max_width,
            space.pct_base_width,
            vp_w,
            vp_h,
            style.border_box_sizing,
            edges.h_bp(),
        )
    };
    if let Some(max_w) = max_w {
        w = w.min(max_w);
    }
    let min_w = if style.stretch_size_flags & (1 << 0) != 0 {
        resolve_stretch_constraint(style, edges, space, space.pct_base_width, true)
    } else {
        resolve_constraint_len(
            style.min_width,
            space.pct_base_width,
            vp_w,
            vp_h,
            style.border_box_sizing,
            edges.h_bp(),
        )
    };
    if let Some(min_w) = min_w {
        w = w.max(min_w);
    }
    (w.max(0.0), is_auto)
}

#[allow(clippy::too_many_arguments)]
fn measure_fit_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    cap: f32,
) -> f32 {
    let min_c = measure_intrinsic_width(
        tree,
        box_id,
        styles,
        ConstraintSpace {
            sizing_mode: SizingMode::MinContent,
            ..space
        },
        fonts,
        memo,
    );
    let max_c = measure_intrinsic_width(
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
    max_c.min(cap).max(min_c)
}

#[allow(clippy::too_many_arguments)]
fn resolve_standard_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    avail: f32,
    base_w: f32,
    vp_w: f32,
    vp_h: f32,
) -> (f32, bool) {
    match style.width {
        Length::Auto => match space.sizing_mode {
            SizingMode::FitContent | SizingMode::MaxContent | SizingMode::MinContent => {
                let clamped = match space.sizing_mode {
                    SizingMode::FitContent => {
                        let cap = (avail - edges.h_bp() - edges.h_margin()).max(0.0);
                        measure_fit_content_width(tree, box_id, styles, space, fonts, memo, cap)
                    }
                    _ => measure_intrinsic_width(tree, box_id, styles, space, fonts, memo),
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
            let cap = opt_cap
                .map(|id| eval_calc(id, base_w).max(0.0))
                .unwrap_or_else(|| (avail - edges.h_bp() - edges.h_margin()).max(0.0));
            (
                measure_fit_content_width(tree, box_id, styles, space, fonts, memo, cap),
                false,
            )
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
    }
}

pub(super) fn resolve_explicit_height(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) -> Option<f32> {
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    if style.height == Length::Auto
        && style.intrinsic_size_for(3) == ComputedStyle::INTRINSIC_STRETCH
    {
        return resolve_stretch_constraint(style, edges, space, space.pct_base_height, false);
    }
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
    let max_h = if style.stretch_size_flags & (1 << 3) != 0 {
        resolve_stretch_constraint(style, edges, space, space.pct_base_height, false)
    } else {
        resolve_constraint_len(
            style.max_height,
            space.pct_base_height,
            vp_w,
            vp_h,
            style.border_box_sizing,
            edges.v_bp(),
        )
    };
    if let Some(max_h) = max_h {
        h = h.min(max_h);
    }
    let min_h = if style.stretch_size_flags & (1 << 2) != 0 {
        resolve_stretch_constraint(style, edges, space, space.pct_base_height, false)
    } else {
        resolve_constraint_len(
            style.min_height,
            space.pct_base_height,
            vp_w,
            vp_h,
            style.border_box_sizing,
            edges.v_bp(),
        )
    };
    if let Some(min_h) = min_h {
        h = h.max(min_h);
    }
    h.max(0.0)
}

pub(super) fn resolve_inline_axis_constraints(
    container_style: &ComputedStyle,
    space: ConstraintSpace,
) -> (bool, f32, crate::css::TextAlign, bool) {
    use super::fc::AvailableSize;
    let is_vertical = container_style.writing_mode.is_vertical();
    let avail_h_opt = match space.available_height {
        AvailableSize::Definite(v) => Some(v),
        AvailableSize::Indefinite | AvailableSize::MinContent | AvailableSize::MaxContent => None,
    };
    let has_definite_inline = if is_vertical {
        avail_h_opt.is_some()
    } else {
        matches!(space.available_width, AvailableSize::Definite(_))
    };
    let avail_w = if is_vertical && space.available_height == AvailableSize::MinContent {
        0.0
    } else if is_vertical {
        avail_h_opt
            .or(space.pct_base_height)
            .unwrap_or(1_000_000.0)
            .max(0.0)
    } else {
        space
            .available_width
            .unwrap_or(space.pct_base_width.unwrap_or(0.0))
            .max(0.0)
    };
    let align = if is_vertical && avail_h_opt.is_none() && space.pct_base_height.is_none() {
        crate::css::TextAlign::Left
    } else {
        container_style.text_align
    };
    (is_vertical, avail_w, align, has_definite_inline)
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
            pending_margin.push(cedges.margin[0]);
            pending_margin.push(frag.margin_collapsed_top);
            pending_margin.push(cedges.margin[2]);
            pending_margin.push(frag.margin_collapsed_bottom);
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
        for m in [cedges.margin[0], frag.margin_collapsed_top, cedges.margin[2], frag.margin_collapsed_bottom] {
            pending_margin.push(m);
        }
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

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::layout::{Viewport, compute_layout};

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    fn bounds_of(html: &str, id: &str) -> (f32, f32, f32, f32) {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let b = tree.get(slot_by_id(&dom, id)).expect("layout box").bounds;
        (b.x, b.y, b.width, b.height)
    }

    #[test]
    fn stretch_min_max_constraints_subtract_margin_and_content_box_insets() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="width:50px;height:50px;">
                <div id="mw" style="margin:0 3px 0 2px;border:3px solid;padding:2px;width:55px;height:20px;max-inline-size:stretch;"></div>
            </div>
            <div style="width:50px;height:50px;">
                <div id="mh" style="margin:2px 0 3px 0;border:3px solid;padding:2px;width:20px;height:10px;min-block-size:stretch;"></div>
            </div>
            <div style="width:50px;height:50px;">
                <div id="bb" style="box-sizing:border-box;margin:0 3px 0 2px;border:3px solid;padding:2px;width:55px;height:20px;max-inline-size:stretch;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let mw = tree.get(slot_by_id(&dom, "mw")).expect("mw").bounds;
        let mh = tree.get(slot_by_id(&dom, "mh")).expect("mh").bounds;
        let bb = tree.get(slot_by_id(&dom, "bb")).expect("bb").bounds;
        assert_eq!(mw.width, 45.0);
        assert_eq!(mh.height, 45.0);
        assert_eq!(bb.width, 45.0);
    }

    #[test]
    fn height_stretch_respects_parent_top_border_margin_collapse() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="width:40px;height:50px;border-top:5px solid;">
                <div id="t" style="margin-top:1px;width:20px;height:stretch;"></div>
            </div>
            <div style="width:40px;height:50px;border-right:5px solid;">
                <div id="r" style="margin-top:1px;width:20px;height:stretch;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let t = tree.get(slot_by_id(&dom, "t")).expect("t").bounds;
        let r = tree.get(slot_by_id(&dom, "r")).expect("r").bounds;
        assert_eq!(t.height, 49.0);
        assert_eq!(r.height, 50.0);
    }

    #[test]
    fn calc_size_width_and_height_resolve_against_max_content() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="w" style="inline-size:calc-size(max-content, 7.5px + size * 0.7);">
                <div style="width:100px;height:10px;"></div>
            </div>
            <div id="h" style="block-size:calc-size(max-content, 10px + size * 0.5);">
                <div style="width:10px;height:80px;"></div>
            </div>
        </body></html>"#;
        let (_, _, w, _) = bounds_of(html, "w");
        let (_, _, _, h) = bounds_of(html, "h");
        assert!((w - 77.5).abs() < 0.01, "expected width 77.5, got {w}");
        assert!((h - 50.0).abs() < 0.01, "expected height 50.0, got {h}");
    }

    #[test]
    fn stretch_max_inline_size_ignored_during_intrinsic_sizing() {
        use super::*;
        let style = ComputedStyle {
            stretch_size_flags: 1 << 1,
            ..Default::default()
        };
        let edges = BoxEdgesResolved {
            margin: [0.0, 3.0, 0.0, 2.0],
            padding: [0.0, 2.0, 0.0, 2.0],
            border: [0.0, 3.0, 0.0, 3.0],
        };
        let base_space = ConstraintSpace {
            available_width: super::super::fc::AvailableSize::Definite(50.0),
            available_height: super::super::fc::AvailableSize::Definite(40.0),
            pct_base_width: Some(50.0),
            pct_base_height: Some(40.0),
            sizing_mode: SizingMode::MaxContent,
            viewport: Viewport::default(),
        };
        assert_eq!(
            resolve_stretch_constraint(&style, edges, base_space, Some(50.0), true),
            None
        );
        let min_space = ConstraintSpace {
            sizing_mode: SizingMode::MinContent,
            ..base_space
        };
        assert_eq!(
            resolve_stretch_constraint(&style, edges, min_space, Some(50.0), true),
            None
        );
        let normal_space = ConstraintSpace {
            sizing_mode: SizingMode::Normal,
            ..base_space
        };
        assert_eq!(
            resolve_stretch_constraint(&style, edges, normal_space, Some(50.0), true),
            Some(35.0)
        );
    }
}
