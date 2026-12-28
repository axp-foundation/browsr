//! Multi-column formatting context (CSS Multi-column Layout Level 1 §3.4) on [`BoxTree`].

use std::sync::Arc;

use crate::css::{ColumnFill, ColumnSpan, ComputedStyle, Length, StyleMap};
use crate::layout::multicol::{
    ColumnFlowResult, ColumnItem, MulticolConfig, layout_multicol, resolve_column_geometry,
};
use crate::layout::tree::{InlineElementFragment, InlineRun};
use crate::text_shaping::TextDirection;

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo, resolve_edges};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxTree};

#[derive(Clone)]
struct LaidOutColumnChild {
    box_id: BoxId,
    fragment: Fragment,
    margin_l: f32,
    is_atomic_empty: bool,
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
    let has_definite_h = is_definite_container_height(style, space);
    let config = build_multicol_config(style, axes.max_block);
    let geometry = resolve_column_geometry(axes.inline_for_geo, config);
    let (mut items, mut laid_out) = layout_multicol_children(
        tree,
        box_id,
        &axes,
        geometry.width,
        geometry.count,
        explicit_h,
        has_definite_h,
        styles,
        space,
        fonts,
        memo,
    );
    if geometry.count >= 2 && !axes.is_vertical {
        split_tall_empty_blocks(
            &mut items,
            &mut laid_out,
            geometry.count,
            config.balance,
            axes.max_block,
        );
    }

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
    has_definite_h: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (Vec<ColumnItem>, Vec<LaidOutColumnChild>) {
    let default_style = ComputedStyle::default();
    let child_ids = tree.children(box_id);
    let mut laid_out = Vec::with_capacity(child_ids.len());
    let mut items = Vec::with_capacity(child_ids.len());

    for &cid in child_ids {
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
        let child_space = build_child_space(
            axes,
            target_inline,
            explicit_h,
            has_definite_h,
            space.viewport,
        );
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
        let (_, margin_top, margin_bottom) = column_item_metrics(axes, &frag, cedges);
        let spec = ItemMeta {
            margin_top,
            margin_bottom,
            margin_l: cedges.margin[3],
            span_all,
            break_before: has_forced_break(cstyle, "break-before", "page-break-before"),
            break_after: has_forced_break(cstyle, "break-after", "page-break-after"),
            break_inside_avoid: has_break_inside_avoid(cstyle),
        };
        collect_column_items(
            tree,
            styles,
            &default_style,
            cid,
            frag,
            spec,
            axes,
            col_count,
            &mut items,
            &mut laid_out,
        );
    }
    (items, laid_out)
}

#[derive(Clone, Copy)]
struct ItemMeta {
    margin_top: f32,
    margin_bottom: f32,
    margin_l: f32,
    span_all: bool,
    break_before: bool,
    break_after: bool,
    break_inside_avoid: bool,
}

#[allow(clippy::too_many_arguments)]
fn collect_column_items(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    box_id: BoxId,
    frag: Fragment,
    meta: ItemMeta,
    axes: &MulticolAxes,
    col_count: u32,
    items: &mut Vec<ColumnItem>,
    laid_out: &mut Vec<LaidOutColumnChild>,
) {
    if col_count >= 2 && !meta.span_all && !meta.break_inside_avoid {
        let has_inline = !frag.inline_runs.is_empty() || !frag.inline_fragments.is_empty();
        if frag.children.is_empty() && has_inline {
            let slices = split_inline_fragment_into_bands(&frag, axes.is_vertical);
            if slices.len() >= 2 {
                push_inline_slices(box_id, slices, meta, axes.is_vertical, items, laid_out);
                return;
            }
        } else if !frag.children.is_empty()
            && !axes.is_vertical
            && can_flatten_block_children(&frag)
        {
            flatten_block_children(
                tree,
                styles,
                default_style,
                frag,
                meta,
                axes,
                col_count,
                items,
                laid_out,
            );
            return;
        }
    }
    let item_h = if axes.is_vertical {
        frag.width
    } else {
        frag.height
    };
    let is_atomic_empty = !axes.is_vertical
        && frag.children.is_empty()
        && frag.inline_runs.is_empty()
        && frag.inline_fragments.is_empty()
        && frag.height > 0.0;
    let id = items.len() as u32;
    items.push(ColumnItem {
        id,
        height: item_h,
        margin_top: meta.margin_top,
        margin_bottom: meta.margin_bottom,
        column_span_all: meta.span_all,
        break_before: meta.break_before,
        break_after: meta.break_after,
        break_inside_avoid: meta.break_inside_avoid,
    });
    laid_out.push(LaidOutColumnChild {
        box_id,
        fragment: frag,
        margin_l: meta.margin_l,
        is_atomic_empty,
    });
}

fn can_flatten_block_children(frag: &Fragment) -> bool {
    if !frag.inline_runs.is_empty() || !frag.inline_fragments.is_empty() {
        return false;
    }
    // Only flatten vertical block stacks (no side-by-side siblings).
    let mut prev_bottom = f32::NEG_INFINITY;
    for child in &frag.children {
        if child.y + 0.5 < prev_bottom {
            return false;
        }
        prev_bottom = child.y + child.fragment.height;
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn flatten_block_children(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    frag: Fragment,
    parent_meta: ItemMeta,
    axes: &MulticolAxes,
    col_count: u32,
    items: &mut Vec<ColumnItem>,
    laid_out: &mut Vec<LaidOutColumnChild>,
) {
    let count = frag.children.len();
    let mut prev_end = 0.0_f32;
    for (i, placed) in frag.children.into_iter().enumerate() {
        let child_frag = Arc::try_unwrap(placed.fragment).unwrap_or_else(|a| (*a).clone());
        let child_h = child_frag.height;
        let cstyle = tree
            .get(placed.box_id)
            .map_or(default_style, |n| tree.node_style(n, styles, default_style));
        let gap_before = (placed.y - prev_end).max(0.0);
        let mt = if i == 0 {
            parent_meta.margin_top + gap_before
        } else {
            gap_before
        };
        let trailing = if i + 1 == count {
            (frag.height - (placed.y + child_h)).max(0.0)
        } else {
            0.0
        };
        let mb = if i + 1 == count {
            parent_meta.margin_bottom + trailing
        } else {
            0.0
        };
        let cmeta = ItemMeta {
            margin_top: mt,
            margin_bottom: mb,
            margin_l: parent_meta.margin_l + placed.x,
            span_all: cstyle
                .multicol
                .as_deref()
                .is_some_and(|m| m.column_span == ColumnSpan::All),
            break_before: (i == 0 && parent_meta.break_before)
                || has_forced_break(cstyle, "break-before", "page-break-before"),
            break_after: (i + 1 == count && parent_meta.break_after)
                || has_forced_break(cstyle, "break-after", "page-break-after"),
            break_inside_avoid: has_break_inside_avoid(cstyle),
        };
        collect_column_items(
            tree,
            styles,
            default_style,
            placed.box_id,
            child_frag,
            cmeta,
            axes,
            col_count,
            items,
            laid_out,
        );
        prev_end = placed.y + child_h;
    }
}

fn push_inline_slices(
    box_id: BoxId,
    slices: Vec<Fragment>,
    meta: ItemMeta,
    is_vertical: bool,
    items: &mut Vec<ColumnItem>,
    laid_out: &mut Vec<LaidOutColumnChild>,
) {
    let last = slices.len().saturating_sub(1);
    for (i, slice) in slices.into_iter().enumerate() {
        let h = if is_vertical {
            slice.width
        } else {
            slice.height
        };
        let id = items.len() as u32;
        items.push(ColumnItem {
            id,
            height: h,
            margin_top: if i == 0 { meta.margin_top } else { 0.0 },
            margin_bottom: if i == last { meta.margin_bottom } else { 0.0 },
            column_span_all: false,
            break_before: i == 0 && meta.break_before,
            break_after: i == last && meta.break_after,
            break_inside_avoid: false,
        });
        laid_out.push(LaidOutColumnChild {
            box_id,
            fragment: slice,
            margin_l: meta.margin_l,
            is_atomic_empty: false,
        });
    }
}

fn band_span(x: f32, y: f32, w: f32, h: f32, is_vertical: bool) -> (f32, f32) {
    if is_vertical { (x, x + w) } else { (y, y + h) }
}

fn shift_band_axis(x: &mut f32, y: &mut f32, b0: f32, is_vertical: bool) {
    if is_vertical {
        *x -= b0;
    } else {
        *y -= b0;
    }
}

fn split_inline_fragment_into_bands(frag: &Fragment, is_vertical: bool) -> Vec<Fragment> {
    let mut intervals: Vec<(f32, f32)> = frag
        .inline_runs
        .iter()
        .map(|r| band_span(r.x, r.y, r.width, r.height, is_vertical))
        .chain(
            frag.inline_fragments
                .iter()
                .map(|i| band_span(i.rect.x, i.rect.y, i.rect.width, i.rect.height, is_vertical)),
        )
        .filter(|&(s, e)| e > s)
        .collect();
    if intervals.is_empty() {
        return Vec::new();
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut bands: Vec<(f32, f32)> = Vec::new();
    for (s, e) in intervals {
        if let Some(last) = bands.last_mut()
            && s < last.1 - 0.5
        {
            last.1 = last.1.max(e);
        } else {
            bands.push((s, e));
        }
    }
    if let Some(&(first_s, _)) = bands.first()
        && first_s > 0.5
    {
        bands.insert(0, (0.0, first_s));
    }
    if bands.len() < 2 {
        return Vec::new();
    }
    build_band_fragments(frag, &bands, is_vertical)
}

fn build_band_fragments(frag: &Fragment, bands: &[(f32, f32)], is_vertical: bool) -> Vec<Fragment> {
    let in_band = |s: f32, e: f32, b0: f32, b1: f32| {
        let mid = (s + e) * 0.5;
        mid >= b0 - 0.5 && mid < b1 + 0.5
    };
    bands
        .iter()
        .map(|&(b0, b1)| {
            let span = (b1 - b0).max(0.0);
            let inline_runs: Vec<InlineRun> = frag
                .inline_runs
                .iter()
                .filter_map(|r| {
                    let (s, e) = band_span(r.x, r.y, r.width, r.height, is_vertical);
                    if !in_band(s, e, b0, b1) {
                        return None;
                    }
                    let mut sh = r.clone();
                    shift_band_axis(&mut sh.x, &mut sh.y, b0, is_vertical);
                    Some(sh)
                })
                .collect();
            let inline_fragments: Vec<InlineElementFragment> = frag
                .inline_fragments
                .iter()
                .filter_map(|inf| {
                    let r = inf.rect;
                    let (s, e) = band_span(r.x, r.y, r.width, r.height, is_vertical);
                    if !in_band(s, e, b0, b1) {
                        return None;
                    }
                    let mut sh = *inf;
                    shift_band_axis(&mut sh.rect.x, &mut sh.rect.y, b0, is_vertical);
                    Some(sh)
                })
                .collect();
            let (width, height) = if is_vertical {
                (span, frag.height)
            } else {
                (frag.width, span)
            };
            let baseline = frag
                .baseline
                .filter(|&b| b >= b0 - 0.5 && b <= b1 + 0.5)
                .map(|b| b - b0);
            Fragment {
                width,
                height,
                baseline,
                overflow_width: width,
                overflow_height: height,
                margin_collapsed_top: 0.0,
                margin_collapsed_bottom: 0.0,
                inline_runs,
                inline_fragments,
                children: Vec::new(),
            }
        })
        .collect()
}

fn split_tall_empty_blocks(
    items: &mut Vec<ColumnItem>,
    laid_out: &mut Vec<LaidOutColumnChild>,
    col_count: u32,
    balance: bool,
    max_block: Option<f32>,
) {
    let pairs: Vec<(ColumnItem, LaidOutColumnChild)> =
        items.drain(..).zip(laid_out.drain(..)).collect();
    let max_slices = (col_count as usize).clamp(1, 64);
    let mut new_items = Vec::with_capacity(pairs.len());
    let mut new_laid = Vec::with_capacity(pairs.len());
    let mut idx = 0usize;

    while idx < pairs.len() {
        if pairs[idx].0.column_span_all {
            let mut it = pairs[idx].0;
            it.id = new_items.len() as u32;
            new_items.push(it);
            new_laid.push(pairs[idx].1.clone());
            idx += 1;
            continue;
        }
        let seg_start = idx;
        while idx < pairs.len() && !pairs[idx].0.column_span_all {
            idx += 1;
        }
        let seg = &pairs[seg_start..idx];
        let seg_total: f32 = seg
            .iter()
            .map(|(it, _)| it.margin_top + it.height + it.margin_bottom)
            .sum();
        let target_h = if balance {
            (seg_total / col_count as f32).max(1.0)
        } else {
            max_block.unwrap_or(f32::INFINITY).max(1.0)
        };
        push_split_segment(seg, target_h, max_slices, &mut new_items, &mut new_laid);
    }
    *items = new_items;
    *laid_out = new_laid;
}

fn push_split_segment(
    seg: &[(ColumnItem, LaidOutColumnChild)],
    target_h: f32,
    max_slices: usize,
    new_items: &mut Vec<ColumnItem>,
    new_laid: &mut Vec<LaidOutColumnChild>,
) {
    let is_solo = seg.len() == 1;
    for (it, child) in seg {
        let can_split = child.is_atomic_empty
            && !it.break_inside_avoid
            && target_h.is_finite()
            && it.height > target_h + 0.5
            && (is_solo || it.margin_top == 0.0);
        if !can_split {
            let mut kept = *it;
            kept.id = new_items.len() as u32;
            new_items.push(kept);
            new_laid.push(child.clone());
            continue;
        }
        let n = ((it.height / target_h).ceil() as usize).clamp(2, max_slices);
        let slice_h = it.height / n as f32;
        for s in 0..n {
            new_items.push(ColumnItem {
                id: new_items.len() as u32,
                height: slice_h,
                margin_top: if s == 0 { it.margin_top } else { 0.0 },
                margin_bottom: if s + 1 == n { it.margin_bottom } else { 0.0 },
                column_span_all: false,
                break_before: s == 0 && it.break_before,
                break_after: s + 1 == n && it.break_after,
                break_inside_avoid: false,
            });
            let mut frag = child.fragment.clone();
            frag.height = slice_h;
            frag.overflow_height = slice_h;
            new_laid.push(LaidOutColumnChild {
                box_id: child.box_id,
                fragment: frag,
                margin_l: child.margin_l,
                is_atomic_empty: true,
            });
        }
    }
}

fn is_definite_container_height(style: &ComputedStyle, space: ConstraintSpace) -> bool {
    match style.height {
        Length::Px(h) => h.is_finite(),
        Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => true,
        Length::Calc { pct: 0.0, .. } => true,
        _ => space.pct_base_height.is_some(),
    }
}

fn build_child_space(
    axes: &MulticolAxes,
    target_inline: f32,
    explicit_h: Option<f32>,
    has_definite_h: bool,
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
            pct_base_height: if has_definite_h { explicit_h } else { None },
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

fn rare_kw_matches(style: &ComputedStyle, prop: &str, kws: &[&str]) -> bool {
    let Some(val) = style.rare.as_deref().and_then(|r| r.get(prop)) else {
        return false;
    };
    let kw = val.trim();
    kws.iter().any(|k| kw.eq_ignore_ascii_case(k))
}

fn has_forced_break(style: &ComputedStyle, prop: &str, legacy_prop: &str) -> bool {
    let main = ["column", "page", "left", "right", "recto", "verso"];
    rare_kw_matches(style, prop, &main)
        || rare_kw_matches(style, legacy_prop, &["always", "left", "right"])
}

fn has_break_inside_avoid(style: &ComputedStyle) -> bool {
    rare_kw_matches(
        style,
        "break-inside",
        &["avoid", "avoid-column", "avoid-page"],
    ) || rare_kw_matches(style, "page-break-inside", &["avoid"])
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
        let mc_gap = style.multicol.as_deref().and_then(|s| s.column_gap);
        mc_gap.unwrap_or(default_gap)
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
