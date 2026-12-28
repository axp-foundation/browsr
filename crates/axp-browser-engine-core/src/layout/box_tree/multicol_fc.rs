//! Multi-column formatting context (CSS Multi-column Layout Level 1 §3.4) on [`BoxTree`].

use std::sync::Arc;

use crate::css::{ColumnFill, ColumnSpan, ComputedStyle, StyleMap};
use crate::layout::multicol::{
    ColumnItem, MulticolConfig, layout_multicol, resolve_column_geometry,
};

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo, resolve_edges};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::inline_fc::layout_inline_box_with_memo;
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxTree};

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
    let content_x0 = edges.border[3] + edges.padding[3];
    let content_y0 = edges.border[0] + edges.padding[0];

    let config = build_multicol_config(style, explicit_h);
    let geometry = resolve_column_geometry(content_w, config);

    let child_ids = tree.children(box_id);
    if has_only_inline_children(tree, child_ids) {
        return layout_inline_multicol(
            tree,
            box_id,
            edges,
            content_w,
            explicit_h,
            &config,
            geometry.width,
            geometry.gap,
            geometry.count,
            styles,
            space,
            fonts,
            memo,
        );
    }
    let (items, laid_out) = layout_multicol_children(
        tree,
        child_ids,
        content_w,
        geometry.width,
        explicit_h,
        styles,
        space,
        fonts,
        memo,
    );

    let flow = layout_multicol(0.0, 0.0, content_w, config, &items);

    let mut placed_children = Vec::with_capacity(laid_out.len());
    let mut overflow_w = content_w + edges.h_bp();
    let mut overflow_h = explicit_h.unwrap_or(flow.total_height) + edges.v_bp();

    for (placement, (cid, frag, _span_all, margin_l, _margin_t)) in
        flow.placements.into_iter().zip(laid_out)
    {
        let px = content_x0 + placement.x + margin_l;
        let py = content_y0 + placement.y;
        overflow_w = overflow_w.max(px + frag.overflow_width.max(frag.width));
        overflow_h = overflow_h.max(py + frag.overflow_height.max(frag.height));
        placed_children.push(PlacedChild {
            box_id: cid,
            x: px,
            y: py,
            fragment: Arc::new(frag),
        });
    }

    let final_h = explicit_h.unwrap_or(flow.total_height) + edges.v_bp();
    let baseline = placed_children
        .first()
        .and_then(|c| c.fragment.baseline.map(|b| c.y + b));

    Fragment {
        width: content_w + edges.h_bp(),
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

type LaidOutMulticolChild = (BoxId, Fragment, bool, f32, f32);

#[allow(clippy::too_many_arguments)]
fn layout_multicol_children(
    tree: &BoxTree,
    child_ids: &[BoxId],
    content_w: f32,
    col_w: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (Vec<ColumnItem>, Vec<LaidOutMulticolChild>) {
    let default_style = ComputedStyle::default();
    let mut laid_out: Vec<(BoxId, Fragment, bool, f32, f32)> = Vec::with_capacity(child_ids.len());
    let mut items: Vec<ColumnItem> = Vec::with_capacity(child_ids.len());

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
        let target_w = if span_all { content_w } else { col_w };
        let child_space = ConstraintSpace {
            available_width: AvailableSize::Definite(target_w),
            available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
            pct_base_width: Some(target_w),
            pct_base_height: explicit_h,
            sizing_mode: SizingMode::Normal,
            viewport: space.viewport,
        };
        let cedges = resolve_edges(cstyle, child_space);
        let mut local_floats = FloatSpace::new();
        let mut ignored_oof = Vec::new();
        let frag = layout_block_box_with_memo(
            tree,
            cid,
            styles,
            child_space,
            &mut local_floats,
            fonts,
            &mut ignored_oof,
            memo,
        );
        items.push(ColumnItem {
            id: idx as u32,
            height: frag.height,
            margin_top: cedges.margin[0].max(0.0),
            margin_bottom: cedges.margin[2].max(0.0),
            column_span_all: span_all,
            break_before: false,
            break_after: false,
            break_inside_avoid: false,
        });
        laid_out.push((cid, frag, span_all, cedges.margin[3], cedges.margin[0]));
    }
    (items, laid_out)
}

fn has_only_inline_children(tree: &BoxTree, child_ids: &[BoxId]) -> bool {
    let mut saw_inline = false;
    for &cid in child_ids {
        let Some(node) = tree.get(cid) else {
            continue;
        };
        if node.out_of_flow.is_some() || node.float != crate::css::Float::None {
            continue;
        }
        if node.kind.is_block_level() {
            return false;
        }
        if node.kind.is_inline_level() {
            saw_inline = true;
        }
    }
    saw_inline
}

#[allow(clippy::too_many_arguments)]
fn layout_inline_multicol(
    tree: &BoxTree,
    box_id: BoxId,
    edges: BoxEdgesResolved,
    content_w: f32,
    explicit_h: Option<f32>,
    config: &MulticolConfig,
    col_w: f32,
    col_gap: f32,
    col_count: u32,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let content_x0 = edges.border[3] + edges.padding[3];
    let content_y0 = edges.border[0] + edges.padding[0];
    let col_space = ConstraintSpace {
        available_width: AvailableSize::Definite(col_w),
        available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(col_w),
        pct_base_height: explicit_h,
        sizing_mode: SizingMode::Normal,
        viewport: space.viewport,
    };
    let mut local_floats = FloatSpace::new();
    let mut ignored_oof = Vec::new();
    let mut frag = layout_inline_box_with_memo(
        tree,
        box_id,
        styles,
        col_space,
        &mut local_floats,
        fonts,
        &mut ignored_oof,
        memo,
    );
    let col_stride = col_w + col_gap;
    let col_h = if let Some(eh) = explicit_h {
        eh.max(1.0)
    } else if config.balance && col_count > 1 && frag.height > 0.0 {
        (frag.height / col_count as f32).ceil().max(1.0)
    } else {
        frag.height.max(1.0)
    };
    let mut max_col_y = 0.0f32;
    for run in &mut frag.inline_runs {
        let col = if col_count > 1 && frag.height > col_h + 0.01 {
            (run.y / col_h).floor().max(0.0)
        } else {
            0.0
        };
        run.x += content_x0 + col * col_stride;
        run.y = content_y0 + (run.y - col * col_h);
        max_col_y = max_col_y.max((run.y - content_y0) + run.height);
    }
    for el in &mut frag.inline_fragments {
        let col = if col_count > 1 && frag.height > col_h + 0.01 {
            (el.rect.y / col_h).floor().max(0.0)
        } else {
            0.0
        };
        el.rect.x += content_x0 + col * col_stride;
        el.rect.y = content_y0 + (el.rect.y - col * col_h);
    }
    for ch in &mut frag.children {
        let col = if col_count > 1 && frag.height > col_h + 0.01 {
            (ch.y / col_h).floor().max(0.0)
        } else {
            0.0
        };
        ch.x += content_x0 + col * col_stride;
        ch.y = content_y0 + (ch.y - col * col_h);
        max_col_y = max_col_y.max((ch.y - content_y0) + ch.fragment.height);
    }
    let used_h = if max_col_y > 0.0 {
        max_col_y
    } else {
        frag.height
    };
    let final_h = explicit_h.unwrap_or(used_h) + edges.v_bp();
    let final_w = content_w + edges.h_bp();
    frag.width = final_w;
    frag.height = final_h;
    frag.overflow_width = frag.overflow_width.max(final_w);
    frag.overflow_height = frag.overflow_height.max(final_h);
    frag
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
