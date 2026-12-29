//! Post-layout CSS Grid baseline alignment for orthogonal items, row-axis baselines,
//! and vertical writing-mode grids (not computed natively by `taffy` 0.17).

use std::sync::Arc;

use taffy::style::{AlignItems, AlignItemsKeyword, AlignSelf};
use taffy::{DetailedGridInfo, Size, Style};

use crate::css::{ComputedStyle, GridTrackKind, StyleMap, WritingMode, kind_at};
use crate::layout::taffy_tracks::expand_grid_axis;
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{BoxEdgesResolved, FontContext, resolve_edges};
use super::fc::{ConstraintSpace, PlacedChild, SizingMode};
use super::inline_boxes::font_ascent_descent_for_ref;
use super::intrinsic_sizing::measure_intrinsic_width;
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxTree};

/// Temporarily suppress `align-self: baseline` on horizontal-grid rows containing an
/// orthogonal (`vertical-*`) baseline-aligned item so `taffy` 0.17's `resolve_item_baselines`
/// probe does not poison row track sizing with an unwrapped `MIN_CONTENT` height.
///
/// Returns `(child_index, original_align_self)` entries to restore after `compute_grid_layout`.
pub(super) fn suppress_orthogonal_row_baselines(
    is_grid: bool,
    is_vertical_grid: bool,
    root_style: &Style,
    child_cstyles: &[&ComputedStyle],
    child_styles: &mut [Style],
) -> Vec<(usize, Option<AlignSelf>)> {
    if !is_grid || is_vertical_grid {
        return Vec::new();
    }
    let has_ortho_baseline = child_cstyles
        .iter()
        .zip(child_styles.iter())
        .any(|(cs, ts)| {
            cs.writing_mode.is_vertical()
                && ts.align_self.unwrap_or(root_style.align_items).keyword
                    == AlignItemsKeyword::Baseline
        });
    if !has_ortho_baseline {
        return Vec::new();
    }
    let mut saved = Vec::new();
    for (idx, ts) in child_styles.iter_mut().enumerate() {
        let eff = ts.align_self.unwrap_or(root_style.align_items);
        if eff.keyword == AlignItemsKeyword::Baseline {
            saved.push((idx, ts.align_self));
            ts.align_self = Some(AlignItems::START);
        }
    }
    saved
}

/// Restore `align_self` values saved by [`suppress_orthogonal_row_baselines`].
pub(super) fn restore_align_self(child_styles: &mut [Style], saved: &[(usize, Option<AlignSelf>)]) {
    for &(idx, orig) in saved {
        if let Some(ts) = child_styles.get_mut(idx) {
            ts.align_self = orig;
        }
    }
}

/// Inputs bundling container state for [`apply_grid_baseline_alignment`].
pub(super) struct GridBaselineContext<'a> {
    pub(super) tree: &'a BoxTree,
    pub(super) styles: &'a StyleMap,
    pub(super) container_style: &'a ComputedStyle,
    pub(super) root_style: &'a Style,
    pub(super) root_writing_mode: WritingMode,
    pub(super) container_edges: BoxEdgesResolved,
    pub(super) space: ConstraintSpace,
    pub(super) is_auto_w: bool,
    pub(super) is_vertical_grid: bool,
}

/// Apply post-layout baseline alignment on a laid-out grid container's direct children.
///
/// Handles:
/// - Horizontal grid column-axis baseline rows containing orthogonal items.
/// - Horizontal grid row-axis (`justify-items` / `justify-self: baseline`) columns.
/// - Vertical grid column-axis (`align-items` / `align-self: baseline`) rows, plus
///   right-to-left row mirroring for `vertical-rl` / `sideways-rl` grids.
///
/// Returns the updated `(overflow_width, overflow_height)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_grid_baseline_alignment(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [PlacedChild],
    grid_info: Option<&DetailedGridInfo>,
    child_styles: &[Style],
    root_size: &mut Size<f32>,
    overflow_w: f32,
    overflow_h: f32,
) -> (f32, f32) {
    let Some(info) = grid_info.filter(|i| i.items.len() == children.len()) else {
        return (overflow_w, overflow_h);
    };
    let default_style = ComputedStyle::default();
    let (mut ow, mut oh) = (overflow_w, overflow_h);

    if ctx.is_vertical_grid {
        align_vertical_grid_rows(
            ctx,
            fonts,
            memo,
            children,
            info,
            child_styles,
            root_size,
            &default_style,
        );
    } else {
        align_horizontal_grid_ortho_rows(ctx, children, info, child_styles, &default_style);
        align_horizontal_grid_inline_cols(
            ctx,
            fonts,
            memo,
            children,
            info,
            child_styles,
            root_size,
            &default_style,
        );
    }

    for child in children.iter() {
        ow = ow.max(child.x + child.fragment.overflow_width.max(child.fragment.width));
        oh = oh.max(child.y + child.fragment.overflow_height.max(child.fragment.height));
    }
    (ow, oh)
}

/// Return whether the 1-indexed CSS track along `is_css_col` is explicitly `min-content`.
fn is_min_content_track(
    container_style: &ComputedStyle,
    is_css_col: bool,
    track_start: u16,
) -> bool {
    let idx = track_start.saturating_sub(1) as usize;
    let expanded = expand_grid_axis(container_style, is_css_col);
    kind_at(&expanded.kinds, idx) == GridTrackKind::MinContent
}

/// Measure a box's intrinsic border-box width (`MinContent` or `MaxContent`).
fn measure_box_intrinsic_border_w(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    box_id: BoxId,
    cstyle: &ComputedStyle,
    mode: SizingMode,
) -> f32 {
    let probe = ConstraintSpace {
        sizing_mode: mode,
        ..ctx.space
    };
    let edges = resolve_edges(cstyle, probe);
    measure_intrinsic_width(ctx.tree, box_id, ctx.styles, probe, fonts, memo) + edges.h_bp()
}

/// Grow a `min-content` baseline-aligned track to include baseline shims and update
/// participating auto-sized items up to their `max-content` width.
///
/// Returns the extra width added to the track.
#[allow(clippy::too_many_arguments)]
fn expand_min_content_baseline_track(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [PlacedChild],
    group: &[(usize, f32, f32, f32)],
    max_bl: f32,
    old_track_w: f32,
    default_style: &ComputedStyle,
) -> f32 {
    let mut new_track_w = old_track_w;
    let mut max_contents = Vec::with_capacity(group.len());
    for &(idx, margin_left, margin_right, mbl) in group {
        let box_id = children[idx].box_id;
        let cs = ctx.tree.box_style_of(box_id, ctx.styles, default_style);
        let min_w =
            measure_box_intrinsic_border_w(ctx, fonts, memo, box_id, cs, SizingMode::MinContent);
        let max_w =
            measure_box_intrinsic_border_w(ctx, fonts, memo, box_id, cs, SizingMode::MaxContent);
        let shimmed_w = margin_left + (max_bl - mbl) + min_w + margin_right;
        new_track_w = new_track_w.max(shimmed_w);
        max_contents.push((idx, max_w));
    }
    for (idx, max_w) in max_contents {
        let target_w = new_track_w.min(max_w);
        if target_w > children[idx].fragment.width {
            Arc::make_mut(&mut children[idx].fragment).width = target_w;
        }
    }
    (new_track_w - old_track_w).max(0.0)
}

/// Distance from a vertical item's left border edge to its first alphabetic baseline.
fn vertical_first_baseline_from_left(
    cstyle: &ComputedStyle,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> f32 {
    let edges = resolve_edges(cstyle, space);
    let axes = VariableAxisConfig::from_css(cstyle.font_weight, cstyle.font_stretch);
    let (_, descent) = fonts.with_font(cstyle, " ", |font, _| {
        font_ascent_descent_for_ref(font, cstyle.font_size, axes)
    });
    edges.border[3] + edges.padding[3] + descent
}

/// Realign horizontal-grid rows that have at least one orthogonal baseline-aligned item.
fn align_horizontal_grid_ortho_rows(
    ctx: &GridBaselineContext<'_>,
    children: &mut [PlacedChild],
    info: &DetailedGridInfo,
    child_styles: &[Style],
    default_style: &ComputedStyle,
) {
    let mut rows: Vec<u16> = info.items.iter().map(|it| it.row_start).collect();
    rows.sort_unstable();
    rows.dedup();

    let fallback_y = ctx.container_edges.border[0] + ctx.container_edges.padding[0];
    for row_start in rows {
        let mut group: Vec<(usize, f32, f32)> = Vec::new();
        let mut has_ortho = false;
        for (idx, item) in info.items.iter().enumerate() {
            if item.row_start != row_start {
                continue;
            }
            let ts = &child_styles[idx];
            let eff = ts.align_self.unwrap_or(ctx.root_style.align_items);
            if eff.keyword != AlignItemsKeyword::Baseline
                || ts.margin.top.is_auto()
                || ts.margin.bottom.is_auto()
            {
                continue;
            }
            let cs = ctx
                .tree
                .box_style_of(children[idx].box_id, ctx.styles, default_style);
            let ortho = cs.writing_mode.is_vertical();
            has_ortho |= ortho;
            let margin_top = resolve_edges(cs, ctx.space).margin[0];
            let bl = if ortho {
                children[idx].fragment.height
            } else {
                children[idx]
                    .fragment
                    .baseline
                    .unwrap_or(children[idx].fragment.height)
            };
            group.push((idx, margin_top, margin_top + bl));
        }
        if !has_ortho || group.len() < 2 {
            continue;
        }
        let max_bl = group
            .iter()
            .map(|&(_, _, mbl)| mbl)
            .fold(f32::NEG_INFINITY, f32::max);
        let row_idx = row_start.saturating_sub(1) as usize;
        let row_base_y = info
            .rows
            .positions
            .get(row_idx)
            .map_or(fallback_y, |l| l.start);
        for (idx, margin_top, mbl) in group {
            children[idx].y = row_base_y + margin_top + (max_bl - mbl);
        }
    }
}

/// Compute the extra track width needed for a baseline-aligned horizontal track.
///
/// For `min-content` tracks, grows the track to `max(old_track_w, max_shim + min_content)`
/// and widens participating auto-sized items up to their `max-content` width.
/// For other tracks, returns any right-edge overhang past `col_end_x`.
#[allow(clippy::too_many_arguments)]
fn compute_baseline_track_extra(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [PlacedChild],
    group: &[(usize, f32, f32, f32)],
    max_bl: f32,
    is_min_content: bool,
    track_start_x: f32,
    track_end_x: f32,
    default_style: &ComputedStyle,
) -> f32 {
    if is_min_content {
        return expand_min_content_baseline_track(
            ctx,
            fonts,
            memo,
            children,
            group,
            max_bl,
            (track_end_x - track_start_x).max(0.0),
            default_style,
        );
    }
    let mut max_right = track_end_x;
    for &(idx, _, margin_right, _) in group {
        max_right = max_right.max(children[idx].x + children[idx].fragment.width + margin_right);
    }
    (max_right - track_end_x).max(0.0)
}

/// Apply row-axis (`justify-items` / `justify-self: baseline`) alignment on horizontal grids.
#[allow(clippy::too_many_arguments)]
fn align_horizontal_grid_inline_cols(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [PlacedChild],
    info: &DetailedGridInfo,
    child_styles: &[Style],
    root_size: &mut Size<f32>,
    default_style: &ComputedStyle,
) {
    let mut cols: Vec<u16> = info.items.iter().map(|it| it.column_start).collect();
    cols.sort_unstable();
    cols.dedup();

    let fallback_x = ctx.container_edges.border[3] + ctx.container_edges.padding[3];
    let mut cum_shift_x = 0.0_f32;
    for col_start in cols {
        if cum_shift_x != 0.0 {
            for (idx, item) in info.items.iter().enumerate() {
                if item.column_start == col_start {
                    children[idx].x += cum_shift_x;
                }
            }
        }
        let mut group: Vec<(usize, f32, f32, f32)> = Vec::new();
        let mut has_vertical = false;
        for (idx, item) in info.items.iter().enumerate() {
            if item.column_start != col_start {
                continue;
            }
            let ts = &child_styles[idx];
            let eff = ts.justify_self.unwrap_or(ctx.root_style.justify_items);
            if eff.keyword != AlignItemsKeyword::Baseline
                || ts.margin.left.is_auto()
                || ts.margin.right.is_auto()
            {
                continue;
            }
            let cs = ctx
                .tree
                .box_style_of(children[idx].box_id, ctx.styles, default_style);
            let edges = resolve_edges(cs, ctx.space);
            let is_vert = cs.writing_mode.is_vertical();
            has_vertical |= is_vert;
            let bl = if is_vert {
                vertical_first_baseline_from_left(cs, ctx.space, fonts)
            } else {
                0.0
            };
            group.push((idx, edges.margin[3], edges.margin[1], edges.margin[3] + bl));
        }
        if !has_vertical || group.len() < 2 {
            continue;
        }
        let max_bl = group
            .iter()
            .map(|&(_, _, _, mbl)| mbl)
            .fold(f32::NEG_INFINITY, f32::max);
        let col_idx = col_start.saturating_sub(1) as usize;
        let col_base_x = info
            .columns
            .positions
            .get(col_idx)
            .map_or(fallback_x, |l| l.start)
            + cum_shift_x;
        let col_end_x = info
            .columns
            .positions
            .get(col_idx)
            .map_or(col_base_x, |l| l.end + cum_shift_x);
        for &(idx, margin_left, _, mbl) in &group {
            children[idx].x = col_base_x + margin_left + (max_bl - mbl);
        }
        let extra = compute_baseline_track_extra(
            ctx,
            fonts,
            memo,
            children,
            &group,
            max_bl,
            is_min_content_track(ctx.container_style, true, col_start),
            col_base_x,
            col_end_x,
            default_style,
        );
        if ctx.is_auto_w && extra > 0.0 {
            cum_shift_x += extra;
            root_size.width += extra;
        }
    }
}

/// Collect baseline-participating items in a vertical-grid row (`info.columns` track).
fn collect_vertical_row_baseline_group(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    children: &[PlacedChild],
    info: &DetailedGridInfo,
    child_styles: &[Style],
    row_start: u16,
    default_style: &ComputedStyle,
) -> Vec<(usize, f32, f32, f32)> {
    let mut group = Vec::new();
    for (idx, item) in info.items.iter().enumerate() {
        if item.column_start != row_start {
            continue;
        }
        let ts = &child_styles[idx];
        let eff = ts.justify_self.unwrap_or(ctx.root_style.justify_items);
        if eff.keyword != AlignItemsKeyword::Baseline
            || ts.margin.left.is_auto()
            || ts.margin.right.is_auto()
        {
            continue;
        }
        let cs = ctx
            .tree
            .box_style_of(children[idx].box_id, ctx.styles, default_style);
        let edges = resolve_edges(cs, ctx.space);
        let bl = if cs.writing_mode.is_vertical() {
            vertical_first_baseline_from_left(cs, ctx.space, fonts)
        } else {
            0.0
        };
        group.push((idx, edges.margin[3], edges.margin[1], edges.margin[3] + bl));
    }
    group
}

/// Apply column-axis baseline alignment on vertical grids (`vertical-lr` / `vertical-rl`).
///
/// In `taffy`'s transposed vertical-grid representation, CSS rows live on `info.columns`,
/// CSS `align-items`/`align-self` live on `justify_items`/`justify_self`, and CSS
/// `vertical-rl` rows progress right-to-left.
#[allow(clippy::too_many_arguments)]
fn align_vertical_grid_rows(
    ctx: &GridBaselineContext<'_>,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [PlacedChild],
    info: &DetailedGridInfo,
    child_styles: &[Style],
    root_size: &mut Size<f32>,
    default_style: &ComputedStyle,
) {
    let is_rl = matches!(
        ctx.root_writing_mode,
        WritingMode::VerticalRl | WritingMode::SidewaysRl
    );
    let content_left = ctx.container_edges.border[3] + ctx.container_edges.padding[3];
    let content_w = (root_size.width
        - ctx.container_edges.border[3]
        - ctx.container_edges.border[1]
        - ctx.container_edges.padding[3]
        - ctx.container_edges.padding[1])
        .max(0.0);

    if is_rl {
        for child in children.iter_mut() {
            child.x = content_left + content_w - (child.x - content_left) - child.fragment.width;
        }
    }

    let mut rows: Vec<u16> = info.items.iter().map(|it| it.column_start).collect();
    rows.sort_unstable();
    rows.dedup();

    let mut cum_shift_x = 0.0_f32;
    for row_start in rows {
        if !is_rl && cum_shift_x != 0.0 {
            for (idx, item) in info.items.iter().enumerate() {
                if item.column_start == row_start {
                    children[idx].x += cum_shift_x;
                }
            }
        }
        let group = collect_vertical_row_baseline_group(
            ctx,
            fonts,
            children,
            info,
            child_styles,
            row_start,
            default_style,
        );
        if group.len() < 2 {
            continue;
        }
        let max_bl = group
            .iter()
            .map(|&(_, _, _, mbl)| mbl)
            .fold(f32::NEG_INFINITY, f32::max);
        let col_idx = row_start.saturating_sub(1) as usize;
        let Some(track) = info.columns.positions.get(col_idx) else {
            continue;
        };
        let min_content = is_min_content_track(ctx.container_style, false, row_start);
        if is_rl {
            let row_left = content_left + content_w - (track.end - content_left);
            for &(idx, _, _, mbl) in &group {
                children[idx].x = row_left - mbl;
            }
            if min_content {
                let extra = expand_min_content_baseline_track(
                    ctx,
                    fonts,
                    memo,
                    children,
                    &group,
                    max_bl,
                    (track.end - track.start).max(0.0),
                    default_style,
                );
                if ctx.is_auto_w && extra > 0.0 {
                    root_size.width += extra;
                }
            }
        } else {
            let row_base_x = track.start + cum_shift_x;
            let row_end_x = track.end + cum_shift_x;
            for &(idx, margin_left, _, mbl) in &group {
                children[idx].x = row_base_x + margin_left + (max_bl - mbl);
            }
            let extra = compute_baseline_track_extra(
                ctx,
                fonts,
                memo,
                children,
                &group,
                max_bl,
                min_content,
                row_base_x,
                row_end_x,
                default_style,
            );
            if ctx.is_auto_w && extra > 0.0 {
                cum_shift_x += extra;
                root_size.width += extra;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    #[test]
    fn suppress_and_restore_orthogonal_row_baselines() {
        let root_style = Style {
            align_items: AlignItems::BASELINE,
            ..Style::default()
        };
        let cs_h = ComputedStyle::default();
        let cs_v = ComputedStyle {
            writing_mode: WritingMode::VerticalLr,
            ..ComputedStyle::default()
        };
        let cstyles = [&cs_h, &cs_v];
        let mut tstyles = vec![Style::default(), Style::default()];
        tstyles[1].align_self = Some(AlignItems::BASELINE);

        let saved =
            suppress_orthogonal_row_baselines(true, false, &root_style, &cstyles, &mut tstyles);
        assert_eq!(saved.len(), 2);
        assert_eq!(tstyles[0].align_self, Some(AlignItems::START));
        assert_eq!(tstyles[1].align_self, Some(AlignItems::START));

        restore_align_self(&mut tstyles, &saved);
        assert_eq!(tstyles[0].align_self, None);
        assert_eq!(tstyles[1].align_self, Some(AlignItems::BASELINE));
    }

    #[test]
    fn horizontal_grid_ortho_baseline_does_not_poison_row_offset() {
        let html = r#"<!doctype html><style>
            body { margin: 0; font: 15px/1 sans-serif; }
            .grid {
                display: grid;
                grid-template-columns: 100px 100px;
                grid-template-rows: auto;
                align-items: baseline;
            }
            .big { grid-column: 1; grid-row: 1; font-size: 50px; padding-bottom: 25px; }
            .vert { grid-column: 2; grid-row: 1; writing-mode: vertical-lr; }
            .row2 { grid-column: 1 / span 2; height: 25px; }
        </style><div class="grid">
            <div id="a" class="big">E</div>
            <div id="b" class="vert">EE E EE EEEE E EE EEE EE E</div>
            <div id="c" class="row2"></div>
        </div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get_y = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            let b = tree.get(slot).expect("box").bounds;
            (b.y, b.height)
        };
        let (ay, _ah) = get_y("a");
        let (by, bh) = get_y("b");
        let (cy, _ch) = get_y("c");
        assert_eq!(by, 0.0);
        assert!(ay < 300.0, "ortho baseline shim poisoned row: a.y={ay}");
        assert!(
            (cy - bh).abs() < 1.0,
            "row2 should sit below vert: c.y={cy} b.h={bh}"
        );
    }

    #[test]
    fn min_content_inline_baseline_expands_track_for_shim() {
        let html = r#"<!doctype html><style>
            body { margin: 0; font: 15px/1 monospace; }
            .grid {
                display: inline-grid;
                grid-template-rows: 100px 100px;
                grid-template-columns: min-content;
                justify-items: baseline;
            }
            .a { grid-row: 1; grid-column: 1; font-size: 50px; writing-mode: vertical-lr; padding-left: 25px; }
            .b { grid-row: 2; grid-column: 1; }
            .c { grid-row: 1 / span 2; grid-column: 2; width: 25px; }
        </style><div class="grid">
            <div id="a" class="a">E</div>
            <div id="b" class="b">EE E EE EEEE E EE EEE EE E</div>
            <div id="c" class="c"></div>
        </div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index;
            tree.get(slot).expect("box").bounds
        };
        let (a, b, c) = (get("a"), get("b"), get("c"));
        assert_eq!(a.x, 0.0);
        assert!(b.x > 0.0, "b should shift right for baseline: b.x={}", b.x);
        assert!(
            b.width > a.width,
            "min-content track should expand past a.width ({}) for shim: b.width={}",
            a.width,
            b.width
        );
        assert!(
            (c.x - b.width).abs() < 0.5,
            "spanning track should sit at expanded track width: c.x={} b.width={}",
            c.x,
            b.width
        );
    }

    #[test]
    fn vertical_lr_and_rl_min_content_baseline_expand_track() {
        for wm in ["vertical-lr", "vertical-rl"] {
            let html = format!(
                r#"<!doctype html><style>
                body {{ margin: 0; font: 15px/1 monospace; }}
                .grid {{
                    display: inline-grid;
                    writing-mode: {wm};
                    grid-template-columns: 100px 100px;
                    grid-template-rows: min-content;
                    align-items: baseline;
                }}
                .a {{ grid-row: 1; grid-column: 1; font-size: 50px; padding-left: 25px; }}
                .b {{ grid-row: 1; grid-column: 2; writing-mode: horizontal-tb; }}
                .c {{ grid-row: 2; grid-column: 1 / span 2; width: 25px; }}
            </style><div class="grid">
                <div id="a" class="a">E</div>
                <div id="b" class="b">EE E EE EEEE E EE EEE EE E</div>
                <div id="c" class="c"></div>
            </div>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let tree = compute_layout(&dom, &styles, Viewport::default());
            let get = |id: &str| {
                let slot = dom
                    .iter_slots()
                    .find(|s| s.attr("id") == Some(id))
                    .expect("slot")
                    .slot_index;
                tree.get(slot).expect("box").bounds
            };
            let (a, b, c) = (get("a"), get("b"), get("c"));
            assert!(
                b.width > a.width,
                "{wm}: b.width ({}) should exceed a.width ({})",
                b.width,
                a.width
            );
            if wm == "vertical-lr" {
                assert!(
                    (c.x - b.width).abs() < 0.5,
                    "{wm}: c.x ({}) should match b.width ({})",
                    c.x,
                    b.width
                );
            } else {
                assert_eq!(c.x, 0.0, "{wm}: c.x should stay at 0");
                assert!(
                    a.x < 0.0,
                    "{wm}: a.x ({}) should shift left past row start",
                    a.x
                );
            }
        }
    }
}
