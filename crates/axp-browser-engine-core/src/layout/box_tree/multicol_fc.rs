//! Multi-column formatting context (CSS Multi-column Layout Level 1 §3.4) on [`BoxTree`].

use std::sync::Arc;

use crate::css::{ColumnFill, ColumnSpan, ComputedStyle, Length, StyleMap};
use crate::layout::multicol::{
    ColumnFlowResult, ColumnItem, MulticolConfig, layout_multicol, resolve_column_geometry,
};
use crate::text_shaping::TextDirection;

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo, resolve_edges};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxKind, BoxTree};

struct LaidOutColumnChild {
    box_id: BoxId,
    fragment: Fragment,
    margin_l: f32,
}

struct MulticolAxes {
    is_vertical: bool,
    block_rtl: bool,
    inline_reversed: bool,
    content_inline: Option<f32>,
    inline_for_geo: f32,
    max_block: Option<f32>,
}

fn resolve_multicol_axes(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    explicit_h: Option<f32>,
    space: ConstraintSpace,
) -> MulticolAxes {
    let is_vertical = style.writing_mode.is_vertical();
    let content_inline = if is_vertical {
        explicit_h.or(match space.available_height {
            AvailableSize::Definite(h) if h.is_finite() => Some((h - edges.v_bp()).max(0.0)),
            _ => None,
        })
    } else {
        Some(content_w)
    };
    let max_block = if is_vertical {
        match style.width {
            Length::Px(w) if w.is_finite() => Some(if style.border_box_sizing {
                (w - edges.h_bp()).max(0.0)
            } else {
                w.max(0.0)
            }),
            _ => None,
        }
    } else {
        explicit_h
    };
    let is_rtl = style.direction == Some(TextDirection::Rtl);
    MulticolAxes {
        is_vertical,
        block_rtl: is_vertical && style.writing_mode.is_block_rtl(),
        inline_reversed: style.writing_mode.is_inline_reversed() ^ is_rtl,
        content_inline,
        inline_for_geo: content_inline.unwrap_or(0.0),
        max_block,
    }
}

/// Lay out a multi-column container box (`FormattingContext::Columns`).
///
/// Reuses [`resolve_column_geometry`] and [`layout_multicol`] for column count/width computation,
/// `column-gap` (`1em` default when `normal`), balancing, and `column-span: all`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_multicol_box(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let axes = resolve_multicol_axes(style, edges, content_w, explicit_h, space);
    let config = build_multicol_config(style, axes.max_block);
    let geometry = resolve_column_geometry(axes.inline_for_geo, config);
    let (items, laid_out) = layout_multicol_children(
        tree,
        box_id,
        &axes,
        geometry.width,
        geometry.count,
        explicit_h,
        styles,
        space,
        fonts,
        memo,
    );

    let flow = layout_multicol(0.0, 0.0, axes.inline_for_geo, config, &items);
    let final_w = if axes.is_vertical {
        axes.max_block.unwrap_or(flow.total_height) + edges.h_bp()
    } else {
        content_w + edges.h_bp()
    };
    let final_h = if axes.is_vertical {
        axes.inline_for_geo + edges.v_bp()
    } else {
        explicit_h.unwrap_or(flow.total_height) + edges.v_bp()
    };
    let (placed_children, overflow_w, overflow_h) = place_multicol_children(
        edges,
        &flow,
        laid_out,
        final_w,
        final_h,
        axes.is_vertical,
        axes.block_rtl,
        axes.inline_reversed,
    );
    let baseline = placed_children.first().and_then(|c| {
        c.fragment
            .baseline
            .map(|b| if axes.is_vertical { c.x + b } else { c.y + b })
    });

    Fragment {
        width: final_w,
        height: final_h,
        baseline,
        overflow_width: overflow_w,
        overflow_height: overflow_h,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: Vec::new(),
        inline_fragments: Vec::new(),
        children: placed_children,
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_multicol_children(
    tree: &BoxTree,
    box_id: BoxId,
    axes: &MulticolAxes,
    col_width: f32,
    col_count: u32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (Vec<ColumnItem>, Vec<LaidOutColumnChild>) {
    let default_style = ComputedStyle::default();
    let child_ids = tree.children(box_id);
    let mut laid_out = Vec::with_capacity(child_ids.len());
    let mut items = Vec::with_capacity(child_ids.len());

    for (idx, &cid) in child_ids.iter().enumerate() {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        let cstyle = tree.node_style(cnode, styles, &default_style);
        let span_all = cstyle
            .multicol
            .as_deref()
            .is_some_and(|m| m.column_span == ColumnSpan::All);
        let target_inline = if span_all {
            axes.inline_for_geo
        } else {
            col_width
        };
        let child_space = build_child_space(axes, target_inline, explicit_h, space.viewport);
        let cedges = resolve_edges(cstyle, child_space);
        let mut local_floats = FloatSpace::new();
        let mut ignored_oof = Vec::new();
        let mut frag = layout_block_box_with_memo(
            tree,
            cid,
            styles,
            child_space,
            &mut local_floats,
            fonts,
            &mut ignored_oof,
            memo,
        );
        if col_count >= 2 && (cnode.kind == BoxKind::AnonymousBlock || !cnode.kind.is_block_level())
        {
            clear_inline_fragments(&mut frag);
        }
        let (item_h, margin_top, margin_bottom) = column_item_metrics(axes, &frag, cedges);
        items.push(ColumnItem {
            id: idx as u32,
            height: item_h,
            margin_top,
            margin_bottom,
            column_span_all: span_all,
            break_before: has_forced_break(cstyle, "break-before", "page-break-before"),
            break_after: has_forced_break(cstyle, "break-after", "page-break-after"),
            break_inside_avoid: has_break_inside_avoid(cstyle),
        });
        laid_out.push(LaidOutColumnChild {
            box_id: cid,
            fragment: frag,
            margin_l: cedges.margin[3],
        });
    }
    (items, laid_out)
}

fn build_child_space(
    axes: &MulticolAxes,
    target_inline: f32,
    explicit_h: Option<f32>,
    viewport: crate::layout::tree::Viewport,
) -> ConstraintSpace {
    if axes.is_vertical {
        ConstraintSpace {
            available_width: axes
                .max_block
                .map_or(AvailableSize::Indefinite, AvailableSize::Definite),
            // Avoid Indefinite vertical inline size so inline_fc does not fall back to 1e6.
            available_height: AvailableSize::Definite(target_inline),
            pct_base_width: axes.max_block,
            pct_base_height: axes.content_inline.map(|_| target_inline),
            sizing_mode: SizingMode::Normal,
            viewport,
        }
    } else {
        ConstraintSpace {
            available_width: AvailableSize::Definite(target_inline),
            available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
            pct_base_width: Some(target_inline),
            pct_base_height: explicit_h,
            sizing_mode: SizingMode::Normal,
            viewport,
        }
    }
}

fn column_item_metrics(
    axes: &MulticolAxes,
    frag: &Fragment,
    cedges: BoxEdgesResolved,
) -> (f32, f32, f32) {
    if axes.is_vertical {
        let (ms, me) = if axes.block_rtl {
            (cedges.margin[1], cedges.margin[3])
        } else {
            (cedges.margin[3], cedges.margin[1])
        };
        (frag.width, ms.max(0.0), me.max(0.0))
    } else {
        (
            frag.height,
            cedges.margin[0].max(0.0),
            cedges.margin[2].max(0.0),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn place_multicol_children(
    edges: BoxEdgesResolved,
    flow: &ColumnFlowResult,
    laid_out: Vec<LaidOutColumnChild>,
    final_w: f32,
    final_h: f32,
    is_vertical: bool,
    block_rtl: bool,
    inline_reversed: bool,
) -> (Vec<PlacedChild>, f32, f32) {
    let content_x0 = edges.border[3] + edges.padding[3];
    let content_y0 = edges.border[0] + edges.padding[0];
    let total_inline = flow.geometry.count as f32 * flow.geometry.width
        + flow.geometry.count.saturating_sub(1) as f32 * flow.geometry.gap;
    let mut placed_children = Vec::with_capacity(laid_out.len());
    let mut overflow_w = final_w;
    let mut overflow_h = final_h;

    for (placement, child) in flow.placements.iter().zip(laid_out) {
        let frag = child.fragment;
        let (px, py) = if is_vertical {
            let block_pos = if block_rtl {
                (flow.total_height - placement.y - frag.width).max(0.0)
            } else {
                placement.y
            };
            let inline_pos = if inline_reversed {
                (total_inline - placement.x - frag.height).max(0.0)
            } else {
                placement.x
            };
            (content_x0 + block_pos, content_y0 + inline_pos)
        } else {
            (
                content_x0 + placement.x + child.margin_l,
                content_y0 + placement.y,
            )
        };
        overflow_w = overflow_w.max(px + frag.overflow_width.max(frag.width));
        overflow_h = overflow_h.max(py + frag.overflow_height.max(frag.height));
        placed_children.push(PlacedChild {
            box_id: child.box_id,
            x: px,
            y: py,
            fragment: Arc::new(frag),
        });
    }
    (placed_children, overflow_w, overflow_h)
}

fn clear_inline_fragments(frag: &mut Fragment) {
    frag.inline_fragments.clear();
    for child in &mut frag.children {
        if !child.fragment.inline_fragments.is_empty() || !child.fragment.children.is_empty() {
            clear_inline_fragments(Arc::make_mut(&mut child.fragment));
        }
    }
}

fn has_forced_break(style: &ComputedStyle, prop: &str, legacy_prop: &str) -> bool {
    let Some(rare) = style.rare.as_deref() else {
        return false;
    };
    if let Some(val) = rare.get(prop) {
        let kw = val.trim().to_ascii_lowercase();
        if matches!(
            kw.as_str(),
            "column" | "page" | "left" | "right" | "recto" | "verso"
        ) {
            return true;
        }
    }
    if let Some(val) = rare.get(legacy_prop) {
        let kw = val.trim().to_ascii_lowercase();
        return matches!(kw.as_str(), "always" | "left" | "right");
    }
    false
}

fn has_break_inside_avoid(style: &ComputedStyle) -> bool {
    let Some(rare) = style.rare.as_deref() else {
        return false;
    };
    if let Some(val) = rare.get("break-inside") {
        let kw = val.trim().to_ascii_lowercase();
        if matches!(kw.as_str(), "avoid" | "avoid-column" | "avoid-page") {
            return true;
        }
    }
    if let Some(val) = rare.get("page-break-inside") {
        return val.trim().eq_ignore_ascii_case("avoid");
    }
    false
}

fn build_multicol_config(style: &ComputedStyle, explicit_h: Option<f32>) -> MulticolConfig {
    let default_gap = if style.font_size.is_finite() && style.font_size > 0.0 {
        style.font_size
    } else {
        16.0
    };
    let column_gap = if !style.column_gap_is_normal {
        style.column_gap
    } else {
        style
            .multicol
            .as_deref()
            .and_then(|s| s.column_gap)
            .unwrap_or(default_gap)
    };
    match style.multicol.as_deref() {
        Some(s) => MulticolConfig {
            column_count: s.column_count,
            column_width: s.column_width,
            column_gap,
            rule_width: s.column_rule.used_width(),
            rule_visible: s.column_rule.style.is_visible(),
            balance: s.column_fill == ColumnFill::Balance,
            max_height: explicit_h,
        },
        None => MulticolConfig {
            column_gap,
            max_height: explicit_h,
            ..MulticolConfig::default()
        },
    }
}
