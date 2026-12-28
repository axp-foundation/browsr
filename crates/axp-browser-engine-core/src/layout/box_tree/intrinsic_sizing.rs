//! Per-formatting-context min-content and max-content intrinsic width measurement.

use crate::css::{
    ClearMode, ComputedStyle, Display, FlexDirection, FlexWrap, Float, GridLine, GridTrack,
    GridTrackBound, Length, StyleMap, WhiteSpace, apply_text_transform,
};
use crate::layout::text_measure::{
    measure_line_width_identified, normalize_whitespace, normalize_whitespace_cow,
    resolve_line_height_px,
};
use crate::layout::tree::InlineRun;
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{BoxEdgesResolved, FontContext, resolve_edges};
use super::fc::{ConstraintSpace, Fragment, SizingMode};
use super::inline_fc::measure_token;
use super::memo::LayoutMemo;
use super::replaced_fc::layout_replaced_box;
use super::sizing::{finite_nonneg, resolve_constraint_len};
use super::table_fc::{collect_table_parts, table_border_gaps};
use super::table_widths::distribute_colspan_widths;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, HtmlLayoutHint, ReplacedKind};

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
    if let Some(cached) = memo.get_intrinsic_width(box_id, mode) {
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

    let raw_w = if node.formatting_context == FormattingContext::Replaced
        || node.kind == BoxKind::Replaced
    {
        if tree
            .replaced_meta(box_id)
            .is_some_and(|m| m.kind == ReplacedKind::Button)
            && !tree.children(box_id).is_empty()
        {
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
    memo.store_intrinsic_width(box_id, mode, clamped);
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
        BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker => {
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
        let mut acc = 0.0f32;
        for &cid in &in_flow {
            let cw = child_outer_intrinsic_width(tree, cid, styles, space, fonts, memo);
            if style.grid_auto_flow.column {
                acc += cw;
            } else {
                acc = acc.max(cw);
            }
        }
        if style.grid_auto_flow.column && in_flow.len() > 1 {
            acc += gap * (in_flow.len() - 1) as f32;
        }
        return acc;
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
                tree, cap_id, styles, space, fonts, memo,
            ))
        });
    (col_sum + gap_h * (num_cols + 1) as f32).max(caption_max)
}

enum InlineWalkEvent<'a> {
    Enter(BoxId, &'a ComputedStyle),
    LeaveInline(f32),
    BreakLine,
}

struct InlineMeasureAcc {
    is_min: bool,
    cur_line_w: f32,
    pending_space_w: f32,
    cur_run_w: f32,
    float_row_w: f32,
    max_w: f32,
}

impl InlineMeasureAcc {
    fn new(is_min: bool) -> Self {
        Self {
            is_min,
            cur_line_w: 0.0,
            pending_space_w: 0.0,
            cur_run_w: 0.0,
            float_row_w: 0.0,
            max_w: 0.0,
        }
    }

    fn push_float(&mut self, outer_w: f32, clear: ClearMode) {
        if clear != ClearMode::None {
            self.float_row_w = 0.0;
        }
        if self.is_min {
            self.max_w = self.max_w.max(outer_w);
        } else {
            self.float_row_w += outer_w;
            self.max_w = self
                .max_w
                .max(self.cur_line_w + self.pending_space_w + self.float_row_w);
        }
    }

    fn push_edge(&mut self, edge_w: f32) {
        if edge_w <= 0.0 {
            return;
        }
        if self.is_min {
            self.cur_run_w += edge_w;
            self.max_w = self.max_w.max(self.cur_run_w);
        } else {
            self.cur_line_w += self.pending_space_w + edge_w;
            self.pending_space_w = 0.0;
            self.max_w = self.max_w.max(self.cur_line_w);
        }
    }

    fn push_atom(&mut self, atom_w: f32) {
        if self.is_min {
            self.max_w = self.max_w.max(self.cur_run_w);
            self.cur_run_w = 0.0;
            self.max_w = self.max_w.max(atom_w);
        } else {
            self.cur_line_w += self.pending_space_w + atom_w;
            self.pending_space_w = 0.0;
            self.max_w = self.max_w.max(self.cur_line_w);
        }
    }

    fn break_line(&mut self) {
        self.pending_space_w = 0.0;
        self.max_w = self
            .max_w
            .max(self.cur_line_w + self.float_row_w)
            .max(self.cur_run_w);
        self.cur_line_w = 0.0;
        self.cur_run_w = 0.0;
        self.float_row_w = 0.0;
    }

    fn feed_text(&mut self, raw: &str, style: &ComputedStyle, fonts: FontContext<'_>) {
        let transformed = apply_text_transform(raw, style.text_transform);
        let preserve_ws = matches!(
            style.white_space,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
        );
        let no_wrap = matches!(style.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
        let normalized = normalize_whitespace_cow(&transformed, style.white_space, false);
        if normalized.is_empty() {
            return;
        }
        for (seg_idx, seg) in normalized.split('\n').enumerate() {
            if seg_idx > 0 {
                self.break_line();
            }
            if seg.is_empty() {
                continue;
            }
            if self.is_min && no_wrap {
                let w = measure_token(seg, style, fonts);
                self.cur_run_w += w;
                self.max_w = self.max_w.max(self.cur_run_w);
                continue;
            }
            self.feed_segment(seg, style, fonts, preserve_ws);
        }
    }

    fn feed_segment(
        &mut self,
        seg: &str,
        style: &ComputedStyle,
        fonts: FontContext<'_>,
        preserve_ws: bool,
    ) {
        let break_all = self.is_min
            && style
                .rare
                .as_deref()
                .and_then(|r| r.get("word-break"))
                .is_some_and(|v| v.eq_ignore_ascii_case("break-all"));
        let mut start = 0usize;
        while start < seg.len() {
            let rest = &seg[start..];
            let is_ws = rest.starts_with(' ');
            let len = if is_ws {
                rest.find(|c| c != ' ').unwrap_or(rest.len())
            } else {
                rest.find(' ').unwrap_or(rest.len())
            };
            let tok = &rest[..len];
            start += len;
            if is_ws && self.is_min {
                self.max_w = self.max_w.max(self.cur_run_w);
                self.cur_run_w = 0.0;
            } else if is_ws && !preserve_ws {
                if self.cur_line_w > 0.0 && self.pending_space_w == 0.0 {
                    self.pending_space_w = measure_token(tok, style, fonts);
                }
            } else if break_all {
                for (i, ch) in tok.char_indices() {
                    let ch_str = &tok[i..i + ch.len_utf8()];
                    let cw = measure_token(ch_str, style, fonts);
                    self.cur_run_w += cw;
                    self.max_w = self.max_w.max(self.cur_run_w);
                    self.cur_run_w = 0.0;
                }
            } else if self.is_min {
                let w = measure_token(tok, style, fonts);
                self.cur_run_w += w;
                self.max_w = self.max_w.max(self.cur_run_w);
            } else {
                let w = measure_token(tok, style, fonts);
                self.cur_line_w += self.pending_space_w + w;
                self.pending_space_w = 0.0;
                self.max_w = self.max_w.max(self.cur_line_w);
            }
        }
    }

    fn finish(self) -> f32 {
        self.max_w
            .max(self.cur_line_w + self.float_row_w)
            .max(self.cur_run_w)
            .max(0.0)
    }
}

fn measure_text_intrinsic_width(
    raw: &str,
    style: &ComputedStyle,
    fonts: FontContext<'_>,
    mode: SizingMode,
) -> f32 {
    let mut acc = InlineMeasureAcc::new(mode == SizingMode::MinContent);
    acc.feed_text(raw, style, fonts);
    acc.finish()
}

pub(super) fn measure_inline_intrinsic_width(
    tree: &BoxTree,
    root_id: BoxId,
    container_style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let mut acc = InlineMeasureAcc::new(space.sizing_mode == SizingMode::MinContent);
    let mut stack: Vec<InlineWalkEvent<'_>> = tree
        .children(root_id)
        .iter()
        .rev()
        .map(|&cid| InlineWalkEvent::Enter(cid, container_style))
        .collect();

    while let Some(ev) = stack.pop() {
        let (cid, inherited) = match ev {
            InlineWalkEvent::LeaveInline(right_edge) => {
                acc.push_edge(right_edge);
                continue;
            }
            InlineWalkEvent::BreakLine => {
                acc.break_line();
                continue;
            }
            InlineWalkEvent::Enter(cid, inherited) => (cid, inherited),
        };
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        let cstyle = if cnode.pseudo.is_some() {
            tree.node_style(cnode, styles, inherited)
        } else {
            cnode
                .dom_slot
                .and_then(|s| styles.get(&s))
                .unwrap_or(inherited)
        };
        if cnode.float != Float::None {
            let cedges = resolve_edges(cstyle, space);
            let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
            acc.push_float(
                (inner + cedges.h_bp() + cedges.h_margin()).max(0.0),
                cstyle.clear,
            );
            continue;
        }
        match cnode.kind {
            BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker => {
                if let Some(raw) = cnode.text.as_deref() {
                    acc.feed_text(raw, cstyle, fonts);
                }
            }
            BoxKind::Inline if tree.html_hint(cid) == Some(HtmlLayoutHint::Br) => {
                acc.break_line();
            }
            BoxKind::Inline => {
                let cedges = resolve_edges(cstyle, space);
                let left_edge = cedges.border[3] + cedges.padding[3] + cedges.margin[3];
                let right_edge = cedges.border[1] + cedges.padding[1] + cedges.margin[1];
                acc.push_edge(left_edge);
                stack.push(InlineWalkEvent::LeaveInline(right_edge));
                for &grand in tree.children(cid).iter().rev() {
                    stack.push(InlineWalkEvent::Enter(grand, cstyle));
                }
            }
            BoxKind::InlineBlock
            | BoxKind::InlineFlex
            | BoxKind::InlineGrid
            | BoxKind::Replaced
            | BoxKind::Flex
            | BoxKind::Grid
            | BoxKind::Table => {
                let cedges = resolve_edges(cstyle, space);
                let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
                acc.push_atom(inner + cedges.h_bp() + cedges.h_margin());
            }
            BoxKind::Block if cnode.formatting_context == FormattingContext::Replaced => {
                acc.break_line();
                let cedges = resolve_edges(cstyle, space);
                let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
                acc.push_atom(inner + cedges.h_bp() + cedges.h_margin());
                acc.break_line();
            }
            BoxKind::Block => {
                acc.break_line();
                stack.push(InlineWalkEvent::BreakLine);
                for &grand in tree.children(cid).iter().rev() {
                    stack.push(InlineWalkEvent::Enter(grand, cstyle));
                }
            }
            _ => {
                for &grand in tree.children(cid).iter().rev() {
                    stack.push(InlineWalkEvent::Enter(grand, cstyle));
                }
            }
        }
    }
    acc.finish()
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
        overflow_width: w.max(measured_w),
        overflow_height: h,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: vec![run],
        inline_fragments: Vec::new(),
        children: Vec::new(),
    }
}
