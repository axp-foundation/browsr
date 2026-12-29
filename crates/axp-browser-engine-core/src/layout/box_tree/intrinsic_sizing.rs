//! Per-formatting-context min-content and max-content intrinsic width measurement.

use crate::css::{
    ClearMode, ComputedStyle, Display, FlexDirection, FlexWrap, Float, GridLine, GridTrack,
    GridTrackBound, Length, StyleMap,
};
use crate::layout::text_measure::{
    measure_line_width_identified, normalize_whitespace, resolve_line_height_px,
};
use crate::layout::tree::InlineRun;
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{BoxEdgesResolved, FontContext, resolve_edges};
use super::fc::{ConstraintSpace, Fragment, SizingMode};
pub(super) use super::intrinsic_sizing_inline::measure_inline_intrinsic_width;
use super::intrinsic_sizing_inline::measure_text_intrinsic_width;
use super::memo::LayoutMemo;
use super::replaced_fc::layout_replaced_box;
use super::sizing::{finite_nonneg, resolve_constraint_len};
use super::table_fc::{collect_table_parts, table_border_gaps};
use super::table_widths::distribute_colspan_widths;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, ReplacedKind};

/// Measure the intrinsic content width of `box_id` for `space.sizing_mode` (`MinContent` or `MaxContent`).
///
/// Results are memoized in `memo` by `(box_id, mode)` so every node is measured at most once per pass.
/// Inline content is summed directly from shaped tokens without placing lines or applying `text-align`.
pub(super) fn measure_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let mode = match space.sizing_mode {
        SizingMode::MinContent => SizingMode::MinContent,
        SizingMode::MaxContent | SizingMode::Normal | SizingMode::FitContent => {
            SizingMode::MaxContent
        }
    };
    if let Some(cached) = memo.get_intrinsic_width_with_pct_base(
        box_id,
        mode,
        space.pct_base_width,
        space.pct_base_height,
    ) {
        return cached;
    }
    let Some(node) = tree.get(box_id) else {
        return 0.0;
    };
    let default_style = ComputedStyle::default();
    let style = tree.node_style(node, styles, &default_style);
    let edges = resolve_edges(style, space);
    let probe_space = ConstraintSpace {
        sizing_mode: mode,
        ..space
    };

    let is_filled_button = tree
        .replaced_meta(box_id)
        .is_some_and(|m| m.kind == ReplacedKind::Button)
        && !tree.children(box_id).is_empty();
    let has_width = matches!(style.width, Length::Px(px) if px.is_finite());
    let raw_w = if (node.formatting_context == FormattingContext::Replaced
        || node.kind == BoxKind::Replaced)
        // The content of a button counts only without a width of its own.
        && !(is_filled_button && has_width)
    {
        if is_filled_button {
            if matches!(style.display, Display::Flex)
                || style.display_computed.as_deref() == Some("inline-flex")
            {
                measure_flex_intrinsic_width(tree, box_id, style, styles, probe_space, fonts, memo)
            } else {
                measure_inline_intrinsic_width(
                    tree,
                    box_id,
                    style,
                    styles,
                    probe_space,
                    fonts,
                    memo,
                )
            }
        } else {
            let mut ignored_oof = Vec::new();
            let frag = layout_replaced_box(
                tree,
                box_id,
                style,
                edges,
                styles,
                probe_space,
                fonts,
                None,
                &mut ignored_oof,
                memo,
            );
            (frag.width - edges.h_bp()).max(0.0)
        }
    } else if let Length::Px(px) = style.width {
        if px.is_finite() {
            if style.border_box_sizing {
                (px - edges.h_bp()).max(0.0)
            } else {
                px.max(0.0)
            }
        } else {
            measure_fc_intrinsic_width(tree, box_id, style, styles, probe_space, fonts, memo)
        }
    } else {
        measure_fc_intrinsic_width(tree, box_id, style, styles, probe_space, fonts, memo)
    };

    let clamped = clamp_intrinsic_width(raw_w, style, edges, probe_space);
    memo.store_intrinsic_width_with_pct_base(
        box_id,
        mode,
        space.pct_base_width,
        space.pct_base_height,
        clamped,
    );
    clamped
}

fn clamp_intrinsic_width(
    mut w: f32,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) -> f32 {
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let max_w = if style.stretch_size_flags & (1 << 1) != 0 {
        None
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
        None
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
    w.max(0.0)
}

fn measure_fc_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let Some(node) = tree.get(box_id) else {
        return 0.0;
    };
    if node.formatting_context == FormattingContext::Inline && !tree.children(box_id).is_empty() {
        if style.writing_mode.is_vertical() {
            let mut floats = super::fc::FloatSpace::new();
            let mut ignored_oof = Vec::new();
            let frag = super::inline_fc::layout_inline_box_with_memo(
                tree,
                box_id,
                styles,
                space,
                &mut floats,
                fonts,
                &mut ignored_oof,
                memo,
            );
            return frag.width;
        }
        return measure_inline_intrinsic_width(tree, box_id, style, styles, space, fonts, memo);
    }
    match node.formatting_context {
        FormattingContext::Flex => {
            measure_flex_intrinsic_width(tree, box_id, style, styles, space, fonts, memo)
        }
        FormattingContext::Grid => {
            measure_grid_intrinsic_width(tree, box_id, style, styles, space, fonts, memo)
        }
        FormattingContext::Table => {
            measure_table_intrinsic_width(tree, box_id, style, styles, space, fonts, memo)
        }
        _ => measure_block_intrinsic_width(tree, box_id, styles, space, fonts, memo),
    }
}

fn child_outer_intrinsic_width(
    tree: &BoxTree,
    cid: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let Some(cnode) = tree.get(cid) else {
        return 0.0;
    };
    let default_style = ComputedStyle::default();
    let cstyle = tree.node_style(cnode, styles, &default_style);
    let cedges = resolve_edges(cstyle, space);
    let inner = match cnode.kind {
        BoxKind::Marker => {
            let pos = cnode
                .dom_slot
                .and_then(|s| styles.get(&s))
                .map_or(cstyle.list_style_position, |es| es.list_style_position);
            if pos == crate::css::ListStylePosition::Outside {
                return 0.0;
            }
            let raw = cnode.text.as_deref().unwrap_or("");
            measure_text_intrinsic_width(raw, cstyle, fonts, space.sizing_mode)
        }
        BoxKind::Text | BoxKind::Pseudo => {
            let raw = cnode.text.as_deref().unwrap_or("");
            measure_text_intrinsic_width(raw, cstyle, fonts, space.sizing_mode)
        }
        _ => measure_intrinsic_width(tree, cid, styles, space, fonts, memo),
    };
    (inner + cedges.h_bp() + cedges.h_margin()).max(0.0)
}

fn measure_block_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let default_style = ComputedStyle::default();
    let is_min = space.sizing_mode == SizingMode::MinContent;
    let mut max_w = 0.0f32;
    let mut float_row_w = 0.0f32;

    for &cid in tree.children(box_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        if matches!(cnode.kind, BoxKind::Text)
            && cnode.text.as_deref().is_none_or(|t| t.trim().is_empty())
        {
            continue;
        }
        let cstyle = tree.node_style(cnode, styles, &default_style);
        let cw = child_outer_intrinsic_width(tree, cid, styles, space, fonts, memo);
        if cnode.float != Float::None {
            if cstyle.clear != ClearMode::None {
                float_row_w = 0.0;
            }
            if is_min {
                max_w = max_w.max(cw);
            } else {
                float_row_w += cw;
                max_w = max_w.max(float_row_w);
            }
        } else {
            if cw > 0.0 {
                float_row_w = 0.0;
            }
            max_w = max_w.max(cw);
        }
    }
    max_w
}

pub(super) fn measure_flex_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let is_row = matches!(
        style.flex_direction,
        FlexDirection::Row | FlexDirection::RowReverse
    );
    let is_wrap = matches!(style.flex_wrap, FlexWrap::Wrap | FlexWrap::WrapReverse);
    let is_min = space.sizing_mode == SizingMode::MinContent;
    let sum_items = is_row && !(is_min && is_wrap);
    let gap = finite_nonneg(style.column_gap);

    let mut acc = 0.0f32;
    let mut count = 0usize;
    for &cid in tree.children(box_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        let cw = child_outer_intrinsic_width(tree, cid, styles, space, fonts, memo);
        if sum_items {
            acc += cw;
            count += 1;
        } else {
            acc = acc.max(cw);
        }
    }
    if sum_items && count > 1 {
        acc += gap * (count - 1) as f32;
    }
    acc
}

fn measure_grid_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let gap = finite_nonneg(style.column_gap);
    let explicit_cols = style
        .grid_tracks
        .as_deref()
        .map(|gt| gt.columns.as_slice())
        .unwrap_or(&[]);
    let in_flow: Vec<BoxId> = tree
        .children(box_id)
        .iter()
        .copied()
        .filter(|&cid| tree.get(cid).is_some_and(|n| n.out_of_flow.is_none()))
        .collect();
    if in_flow.is_empty() && explicit_cols.is_empty() {
        return 0.0;
    }
    if explicit_cols.is_empty() {
        return measure_implicit_grid_intrinsic_width(
            tree, &in_flow, style, styles, space, fonts, memo,
        );
    }

    let num_cols = explicit_cols.len();
    let is_min = space.sizing_mode == SizingMode::MinContent;
    let mut col_w: Vec<f32> = explicit_cols
        .iter()
        .map(|track| track_intrinsic_px(*track, is_min))
        .collect();
    let default_style = ComputedStyle::default();
    let mut auto_cursor = 0usize;
    for &cid in &in_flow {
        let cw = child_outer_intrinsic_width(tree, cid, styles, space, fonts, memo);
        let cstyle = tree.box_style_of(cid, styles, &default_style);
        let col_idx = match cstyle.grid_column.start {
            GridLine::Line(n) if n > 0 => (n as usize - 1).min(num_cols - 1),
            _ => {
                let idx = auto_cursor % num_cols;
                auto_cursor += 1;
                idx
            }
        };
        let span = match cstyle.grid_column.end {
            GridLine::Span(s) if s > 1 => (s as usize).min(num_cols - col_idx),
            GridLine::Line(n) if n > 0 && (n as usize - 1) > col_idx => {
                (n as usize - 1 - col_idx).min(num_cols - col_idx)
            }
            _ => 1,
        };
        let end = (col_idx + span).min(num_cols);
        let flexible: Vec<usize> = (col_idx..end)
            .filter(|&i| !is_fixed_track_bound(explicit_cols[i], is_min))
            .collect();
        if !flexible.is_empty() {
            let fixed_sum: f32 = (col_idx..end)
                .filter(|&i| is_fixed_track_bound(explicit_cols[i], is_min))
                .map(|i| col_w[i])
                .sum();
            let gap_span = gap * span.saturating_sub(1) as f32;
            let flex_cur: f32 = flexible.iter().map(|&i| col_w[i]).sum();
            let extra = (cw - fixed_sum - gap_span - flex_cur).max(0.0);
            if extra > 0.0 {
                let share = extra / flexible.len() as f32;
                for i in flexible {
                    col_w[i] += share;
                }
            }
        }
    }
    let total_tracks: f32 = col_w.iter().sum();
    total_tracks + gap * num_cols.saturating_sub(1) as f32
}

fn measure_implicit_grid_intrinsic_width(
    tree: &BoxTree,
    in_flow: &[BoxId],
    style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let gap = finite_nonneg(style.column_gap);
    let auto_cols = style.grid_auto_columns.as_slice();
    let is_min = space.sizing_mode == SizingMode::MinContent;
    let mut acc = 0.0f32;
    for (i, &cid) in in_flow.iter().enumerate() {
        let cw = child_outer_intrinsic_width(tree, cid, styles, space, fonts, memo);
        let track = if auto_cols.is_empty() {
            GridTrack::Auto
        } else if style.grid_auto_flow.column {
            auto_cols[i % auto_cols.len()]
        } else {
            auto_cols[0]
        };
        let track_w = if is_fixed_track_bound(track, is_min) {
            track_intrinsic_px(track, is_min)
        } else {
            cw.max(track_intrinsic_px(track, is_min))
        };
        if style.grid_auto_flow.column {
            acc += track_w;
        } else {
            acc = acc.max(track_w);
        }
    }
    if style.grid_auto_flow.column && in_flow.len() > 1 {
        acc += gap * (in_flow.len() - 1) as f32;
    }
    acc
}

fn is_fixed_track_bound(track: GridTrack, is_min: bool) -> bool {
    match track {
        GridTrack::Px(_) => true,
        GridTrack::MinMax { min, max } => {
            let bound = if is_min { min } else { max };
            matches!(bound, GridTrackBound::Px(_))
        }
        GridTrack::Fr(_) | GridTrack::Auto => false,
    }
}

fn track_intrinsic_px(track: GridTrack, is_min: bool) -> f32 {
    match track {
        GridTrack::Px(px) => finite_nonneg(px),
        GridTrack::MinMax { min, max } => {
            let bound = if is_min { min } else { max };
            match bound {
                GridTrackBound::Px(px) => finite_nonneg(px),
                _ => 0.0,
            }
        }
        GridTrack::Fr(_) | GridTrack::Auto => 0.0,
    }
}

fn measure_table_intrinsic_width(
    tree: &BoxTree,
    table_id: BoxId,
    table_style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let default_style = ComputedStyle::default();
    let (gap_h, _) = table_border_gaps(table_style);
    let mut parts = collect_table_parts(tree, table_id, table_style, styles, &default_style);
    let cols_spec = tree.table_cols(table_id);
    let spec_cols: usize = cols_spec.iter().map(|c| c.span.max(1) as usize).sum();
    let num_cols = parts.num_cols.max(spec_cols);
    if num_cols == 0 {
        return 0.0;
    }
    let mut min_w = vec![0.0f32; num_cols];
    let mut max_w = vec![0.0f32; num_cols];
    let mut c_idx = 0usize;
    for spec in cols_spec {
        let span = spec.span.max(1) as usize;
        if let Length::Px(px) = spec.width {
            let w = finite_nonneg(px);
            for k in 0..span {
                if c_idx + k < num_cols {
                    min_w[c_idx + k] = min_w[c_idx + k].max(w);
                    max_w[c_idx + k] = max_w[c_idx + k].max(w);
                }
            }
        }
        c_idx += span;
    }

    let min_space = ConstraintSpace {
        sizing_mode: SizingMode::MinContent,
        ..space
    };
    let max_space = ConstraintSpace {
        sizing_mode: SizingMode::MaxContent,
        ..space
    };
    for cell in &mut parts.cells {
        let cstyle = tree.box_style_of(cell.box_id, styles, &default_style);
        let cedges = resolve_edges(cstyle, space);
        let cmin = measure_intrinsic_width(tree, cell.box_id, styles, min_space, fonts, memo)
            + cedges.h_bp();
        let cmax = measure_intrinsic_width(tree, cell.box_id, styles, max_space, fonts, memo)
            + cedges.h_bp();
        cell.min_w = cmin;
        cell.max_w = cmax.max(cmin);
        if cell.colspan == 1 && cell.col < num_cols {
            min_w[cell.col] = min_w[cell.col].max(cell.min_w);
            max_w[cell.col] = max_w[cell.col].max(cell.max_w);
        }
    }
    distribute_colspan_widths(&parts.cells, num_cols, gap_h, &mut min_w, &mut max_w);
    let col_sum: f32 = if space.sizing_mode == SizingMode::MinContent {
        min_w.iter().sum()
    } else {
        max_w.iter().sum()
    };
    let caption_max = parts
        .top_captions
        .iter()
        .chain(parts.bottom_captions.iter())
        .fold(0.0f32, |acc, &cap_id| {
            acc.max(child_outer_intrinsic_width(
                tree, cap_id, styles, min_space, fonts, memo,
            ))
        });
    (col_sum + gap_h * (num_cols + 1) as f32).max(caption_max)
}

pub(super) fn layout_text_item(
    tree: &BoxTree,
    node: &super::tree::LayoutBoxNode,
    styles: &StyleMap,
    parent_dec: crate::css::TextDecoration,
    fonts: FontContext<'_>,
    known_w: Option<f32>,
    known_h: Option<f32>,
) -> Fragment {
    let default_style = ComputedStyle::default();
    let style = tree.node_style(node, styles, &default_style);
    let text_decoration = if style.text_decoration.is_none() {
        parent_dec
    } else {
        style.text_decoration
    };
    let raw = node.text.as_deref().unwrap_or("");
    let text = normalize_whitespace(raw, style.white_space, node.kind == BoxKind::Text);
    if text.is_empty() {
        return Fragment::default();
    }
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (measured_w, lh) = fonts.with_font(style, &text, |font, font_id| {
        let w = measure_line_width_identified(font, font_id, &text, style.font_size, axes).max(0.0);
        let h = resolve_line_height_px(font, style.font_size, axes, style.line_height)
            .max(style.font_size);
        (w, h)
    });
    let w = known_w.unwrap_or(measured_w);
    let h = known_h.unwrap_or(lh);
    let baseline = (h > 0.0).then_some(h * 0.8);
    let run = InlineRun {
        slot_index: node.dom_slot.unwrap_or(0),
        text,
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
        background: style.background,
        color: style.color,
        font_size: style.font_size,
        font_weight: style.font_weight,
        font_italic: style.font_italic,
        font_stretch: style.font_stretch,
        opacity: style.opacity,
        text_decoration,
    };
    Fragment {
        width: w,
        height: h,
        baseline,
        last_baseline: baseline,
        overflow_width: w.max(measured_w),
        overflow_height: h,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: vec![run],
        inline_fragments: Vec::new(),
        children: Vec::new(),
    }
}
