//! Block Formatting Context (BFC) layout: margin collapsing, `margin: auto`, floats, and sizing.

use skrifa::FontRef;

use crate::css::{ComputedStyle, Float, Length, StyleMap, eval_calc};
use crate::fonts::FontId;
use crate::text_shaping::TextDirection;

use super::fc::{
    AvailableSize, ConstraintSpace, FloatRect, FloatSide, FloatSpace, Fragment, PlacedChild,
    SizingMode,
};
use super::flex_grid_fc::{FlexGridContainerSize, layout_flex_grid_box};
use super::inline_fc::layout_inline_box;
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

/// Optional font context forwarded to inline formatting and text measurement.
#[derive(Clone, Copy, Default)]
pub struct FontContext<'a> {
    /// Active font reference, if loaded.
    pub font: Option<&'a FontRef<'a>>,
    /// Stable font identifier for shaping caches.
    pub font_id: Option<FontId>,
}

/// Accumulator implementing CSS 2.1 §8.3.1 positive/negative margin collapsing.
#[derive(Debug, Clone, Copy, Default)]
struct MarginCollapse {
    pos: f32,
    neg: f32,
}

impl MarginCollapse {
    fn from_margin(m: f32) -> Self {
        if m >= 0.0 {
            Self { pos: m, neg: 0.0 }
        } else {
            Self { pos: 0.0, neg: m }
        }
    }

    fn push(&mut self, m: f32) {
        if m >= 0.0 {
            self.pos = self.pos.max(m);
        } else {
            self.neg = self.neg.min(m);
        }
    }

    fn resolve(self) -> f32 {
        self.pos + self.neg
    }
}

/// Lay out the entire [`BoxTree`] starting at its root box within `space`.
#[must_use]
pub fn layout_box_tree(
    tree: &BoxTree,
    styles: &StyleMap,
    space: ConstraintSpace,
) -> Option<PlacedChild> {
    let root_id = tree.root()?;
    let mut floats = FloatSpace::new();
    let fragment = layout_block_box(
        tree,
        root_id,
        styles,
        space,
        &mut floats,
        FontContext::default(),
    );
    Some(PlacedChild {
        box_id: root_id,
        x: 0.0,
        y: 0.0,
        fragment,
    })
}

/// Lay out a single box in a Block Formatting Context (or dispatch to inline/flex/grid).
#[must_use]
pub fn layout_block_box(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
) -> Fragment {
    layout_block_box_with_known_size(tree, box_id, styles, space, parent_floats, fonts, None)
}

/// Lay out a single box with an optional parent-resolved border-box `(width, height)`.
#[must_use]
pub(super) fn layout_block_box_with_known_size(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    parent_floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
) -> Fragment {
    let Some(node) = tree.get(box_id) else {
        return Fragment::default();
    };
    let default_style = ComputedStyle::default();
    let style = box_style(node.dom_slot, styles, &default_style);
    let edges = resolve_edges(style, space);

    let (content_w, is_auto_w) = if let Some((Some(kw), _)) = known_size {
        ((kw - edges.h_bp()).max(0.0), false)
    } else {
        resolve_content_width(tree, box_id, style, edges, styles, space, fonts)
    };
    let border_box_w = content_w + edges.h_bp();
    let explicit_h = match known_size {
        Some((_, Some(kh))) => Some((kh - edges.v_bp()).max(0.0)),
        _ => resolve_explicit_height(style, edges, space),
    };

    if matches!(
        node.formatting_context,
        FormattingContext::Flex | FormattingContext::Grid
    ) {
        return layout_flex_grid_box(
            tree,
            box_id,
            styles,
            space,
            fonts,
            FlexGridContainerSize {
                border_box_w,
                is_auto_w,
                explicit_h,
                edges,
                known_size,
            },
        );
    }

    let mut local_floats = FloatSpace::new();
    let floats = if node.is_bfc {
        &mut local_floats
    } else {
        parent_floats
    };

    let (content_h, children, inline_runs, collapsed_top, collapsed_bottom, baseline) = if node
        .formatting_context
        == FormattingContext::Inline
        && !tree.children(box_id).is_empty()
    {
        let inline_space = space.for_child(content_w, explicit_h);
        let frag = layout_inline_box(tree, box_id, styles, inline_space, floats, fonts);
        let h = frag.height;
        (h, frag.children, frag.inline_runs, 0.0, 0.0, frag.baseline)
    } else {
        layout_block_children(
            tree,
            box_id,
            style,
            edges,
            node.is_bfc,
            content_w,
            explicit_h,
            styles,
            space,
            floats,
            fonts,
        )
    };

    let mut final_content_h = explicit_h.unwrap_or(content_h);
    if node.is_bfc && explicit_h.is_none() {
        let float_bottom = local_floats.max_any_bottom();
        if float_bottom > final_content_h {
            final_content_h = float_bottom;
        }
    }
    final_content_h = clamp_height(final_content_h, style, edges, space);
    let border_box_h = final_content_h + edges.v_bp();

    let (mut overflow_w, mut overflow_h) = (border_box_w, border_box_h);
    for child in &children {
        overflow_w =
            overflow_w.max(child.x + child.fragment.overflow_width.max(child.fragment.width));
        overflow_h =
            overflow_h.max(child.y + child.fragment.overflow_height.max(child.fragment.height));
    }

    let _ = is_auto_w;
    Fragment {
        width: border_box_w,
        height: border_box_h,
        baseline,
        overflow_width: overflow_w,
        overflow_height: overflow_h,
        margin_collapsed_top: collapsed_top,
        margin_collapsed_bottom: collapsed_bottom,
        inline_runs,
        children,
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_block_children(
    tree: &BoxTree,
    box_id: BoxId,
    parent_style: &ComputedStyle,
    parent_edges: BoxEdgesResolved,
    parent_is_bfc: bool,
    content_w: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
) -> (
    f32,
    Vec<PlacedChild>,
    Vec<crate::layout::tree::InlineRun>,
    f32,
    f32,
    Option<f32>,
) {
    let default_style = ComputedStyle::default();
    let is_rtl = parent_style.direction == Some(TextDirection::Rtl);
    let content_x0 = parent_edges.border[3] + parent_edges.padding[3];
    let content_y0 = parent_edges.border[0] + parent_edges.padding[0];
    let can_collapse_top =
        !parent_is_bfc && parent_edges.border[0] == 0.0 && parent_edges.padding[0] == 0.0;
    let can_collapse_bottom = !parent_is_bfc
        && parent_edges.border[2] == 0.0
        && parent_edges.padding[2] == 0.0
        && explicit_h.is_none();

    let mut placed = Vec::new();
    let mut flow_y = 0.0f32;
    let mut pending_margin = MarginCollapse::default();
    let mut seen_in_flow_child = false;
    let mut first_collapsed_top = 0.0f32;
    let mut baseline = None;

    let child_ids = tree.children(box_id);
    for &cid in child_ids {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        let cstyle = box_style(cnode.dom_slot, styles, &default_style);
        let cedges = resolve_edges(cstyle, space.for_child(content_w, explicit_h));
        let float_side = resolve_float_side(cnode.float, is_rtl);

        if let Some(side) = float_side {
            placed.push(place_float_child(
                tree, cid, cstyle, cedges, side, content_w, explicit_h, content_x0, content_y0,
                flow_y, is_rtl, styles, space, floats, fonts,
            ));
            continue;
        }

        let cleared_y = floats.clear_y(cstyle.clear, flow_y, is_rtl);
        let did_clear = cleared_y > flow_y;
        let frag = layout_block_box(
            tree,
            cid,
            styles,
            space.for_child(content_w, explicit_h),
            floats,
            fonts,
        );

        let is_empty_block = frag.height == 0.0
            && cedges.v_bp() == 0.0
            && frag.children.is_empty()
            && frag.inline_runs.is_empty();
        let eff_top = collapse_pair(cedges.margin[0], frag.margin_collapsed_top);
        let eff_bottom = collapse_pair(cedges.margin[2], frag.margin_collapsed_bottom);

        let y_pos = if !seen_in_flow_child && can_collapse_top && !did_clear {
            first_collapsed_top = eff_top;
            cleared_y
        } else if did_clear {
            pending_margin = MarginCollapse::default();
            cleared_y + eff_top
        } else {
            pending_margin.push(eff_top);
            flow_y + pending_margin.resolve()
        };

        let x_offset = compute_auto_margin_x(content_w, frag.width, cstyle, cedges);
        if baseline.is_none() {
            baseline = frag.baseline.map(|b| content_y0 + y_pos + b);
        }
        if is_empty_block {
            pending_margin.push(eff_top);
            pending_margin.push(eff_bottom);
            flow_y = if did_clear { cleared_y } else { flow_y };
        } else {
            flow_y = y_pos + frag.height;
            pending_margin = MarginCollapse::from_margin(eff_bottom);
        }
        seen_in_flow_child = true;
        placed.push(PlacedChild {
            box_id: cid,
            x: content_x0 + x_offset,
            y: content_y0 + y_pos,
            fragment: frag,
        });
    }

    let trailing_collapsed = if can_collapse_bottom && seen_in_flow_child {
        pending_margin.resolve()
    } else {
        flow_y += pending_margin.resolve();
        0.0
    };

    (
        flow_y.max(0.0),
        placed,
        Vec::new(),
        first_collapsed_top,
        trailing_collapsed,
        baseline,
    )
}

fn collapse_pair(a: f32, b: f32) -> f32 {
    let mut mc = MarginCollapse::from_margin(a);
    if b != 0.0 {
        mc.push(b);
    }
    mc.resolve()
}

#[allow(clippy::too_many_arguments)]
fn place_float_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    side: FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    content_x0: f32,
    content_y0: f32,
    flow_y: f32,
    is_rtl: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
) -> PlacedChild {
    let fspace = ConstraintSpace {
        available_width: AvailableSize::Definite(content_w),
        available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(content_w),
        pct_base_height: explicit_h,
        sizing_mode: SizingMode::FitContent,
        viewport: space.viewport,
    };
    let mut empty_floats = FloatSpace::new();
    let frag = layout_block_box(tree, cid, styles, fspace, &mut empty_floats, fonts);
    let fw = frag.width + cedges.h_margin();
    let fh = frag.height + cedges.v_margin();
    let start_y = floats.clear_y(cstyle.clear, flow_y, is_rtl);
    let (fx, fy) = floats.place_float(side, start_y, fw, fh, content_w);
    floats.push(FloatRect {
        x: fx,
        y: fy,
        width: fw,
        height: fh,
        side,
    });
    PlacedChild {
        box_id: cid,
        x: content_x0 + fx + cedges.margin[3],
        y: content_y0 + fy + cedges.margin[0],
        fragment: frag,
    }
}

pub(super) fn box_style<'a>(
    dom_slot: Option<u32>,
    styles: &'a StyleMap,
    default_style: &'a ComputedStyle,
) -> &'a ComputedStyle {
    dom_slot
        .and_then(|s| styles.get(&s))
        .unwrap_or(default_style)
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

pub(super) fn resolve_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> (f32, bool) {
    let base_w = space.pct_base_width.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let avail = space.available_width.unwrap_or(base_w);

    let (mut w, is_auto) = match style.width {
        Length::Auto => match space.sizing_mode {
            SizingMode::FitContent | SizingMode::MaxContent | SizingMode::MinContent => {
                let intrinsic = measure_intrinsic_width(tree, box_id, styles, space, fonts);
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

fn resolve_explicit_height(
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

fn clamp_height(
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

fn compute_auto_margin_x(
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

fn resolve_float_side(float: Float, is_rtl: bool) -> Option<FloatSide> {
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

fn measure_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> f32 {
    let Some(node) = tree.get(box_id) else {
        return 0.0;
    };
    let default_style = ComputedStyle::default();
    let style = box_style(node.dom_slot, styles, &default_style);
    if let Length::Px(px) = style.width {
        return px.max(0.0);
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
        let frag = layout_inline_box(tree, box_id, styles, wide, &mut floats, fonts);
        return frag.overflow_width.max(0.0);
    }
    let mut max_w = 0.0f32;
    for &cid in tree.children(box_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        let cstyle = box_style(cnode.dom_slot, styles, &default_style);
        let cedges = resolve_edges(cstyle, space);
        let cw = match cnode.kind {
            BoxKind::InlineBlock | BoxKind::Block | BoxKind::AnonymousBlock | BoxKind::Replaced => {
                measure_intrinsic_width(tree, cid, styles, space, fonts)
                    + cedges.h_bp()
                    + cedges.h_margin()
            }
            BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker => {
                let text = cnode.text.as_deref().unwrap_or("");
                text.len() as f32 * cstyle.font_size * 0.55
            }
            _ => {
                measure_intrinsic_width(tree, cid, styles, space, fonts)
                    + cedges.h_bp()
                    + cedges.h_margin()
            }
        };
        if cw > max_w {
            max_w = cw;
        }
    }
    max_w
}

fn finite_nonneg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}
