//! Inline Formatting Context (IFC): line boxes, `text-align`, `vertical-align`, `inline-block`,
//! `white-space`, `text-indent`, `letter-spacing`, RTL ordering, and floats.

use std::sync::Arc;

use crate::css::{ComputedStyle, LineHeight, Position, StyleMap, TextAlign, WhiteSpace};
use crate::layout::text_measure::resolve_line_height_px;
use crate::layout::tree::InlineRun;
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::TextDirection;

use super::block_fc::{FontContext, layout_block_box_with_memo, resolve_edges};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::inline_boxes::{
    InlineCloseData, InlineItem, InlineSpanTracker, flush_inline_cb_oof,
    font_ascent_descent_for_ref, make_br_item, merge_text_decoration,
    resolve_inline_baseline_shift, resolve_inline_container_style,
};
use super::inline_metrics::{
    LineStrut, attach_inline_floats, compute_justify_extra, compute_line_metrics, emit_text_items,
    line_has_content, make_inline_open_close, resolve_atomic_baseline, resolve_vertical_align_y,
    should_skip_collapsible_space, transpose_fragment_for_vertical, trim_trailing_space,
};
use super::memo::LayoutMemo;
use super::positioned_fc::{
    OutOfFlowEntry, is_abs_containing_block, place_and_record_float, resolve_relative_offset,
};
use super::sizing::resolve_float_side;
use super::tree::{BoxId, BoxKind, BoxTree};

/// Lay out an inline formatting context box against `space` and active `floats`.
#[must_use]
pub fn layout_inline_box(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
) -> Fragment {
    let mut memo = LayoutMemo::new();
    let mut ignored_oof = Vec::new();
    layout_inline_box_with_memo(
        tree,
        box_id,
        styles,
        space,
        floats,
        fonts,
        &mut ignored_oof,
        &mut memo,
    )
}

/// Lay out an inline formatting context box sharing the active per-pass [`LayoutMemo`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_inline_box_with_memo(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let Some(node) = tree.get(box_id) else {
        return Fragment::default();
    };
    let default_style = ComputedStyle::default();
    let container_style = resolve_inline_container_style(tree, node, styles, &default_style);
    let (is_vertical, avail_w, align, has_definite_inline) =
        super::sizing::resolve_inline_axis_constraints(container_style, space);
    let is_rtl = container_style.direction == Some(TextDirection::Rtl);
    let text_indent = container_style
        .text_indent
        .resolve_with_viewport(avail_w, space.viewport.width, space.viewport.height)
        .unwrap_or(0.0);
    let axes =
        VariableAxisConfig::from_css(container_style.font_weight, container_style.font_stretch);
    let (norm_lh, strut_ascent, strut_descent) =
        fonts.with_font(container_style, " ", |font, _| {
            let lh = resolve_line_height_px(
                font,
                container_style.font_size,
                axes,
                container_style.line_height,
            );
            let (asc, desc) = font_ascent_descent_for_ref(font, container_style.font_size, axes);
            (lh, asc, desc)
        });
    let default_lh = if matches!(container_style.line_height, LineHeight::Normal) {
        norm_lh.max(container_style.font_size)
    } else {
        container_style
            .line_height
            .resolve_px(container_style.font_size, 0.0)
    };
    let strut = LineStrut {
        line_height: default_lh,
        ascent: strut_ascent,
        descent: strut_descent,
    };

    let (mut items, mut out_floats, mut inline_oof) = (Vec::new(), Vec::new(), Vec::new());
    collect_inline_items(
        tree,
        box_id,
        container_style,
        avail_w,
        default_lh,
        is_rtl,
        is_vertical,
        styles,
        space,
        floats,
        fonts,
        out_oof,
        &mut inline_oof,
        &mut out_floats,
        memo,
        &mut items,
    );

    let mut frag = if items.is_empty() {
        Fragment::default()
    } else {
        let lines = break_into_lines(
            items,
            avail_w,
            text_indent,
            container_style.white_space,
            floats,
            strut,
        );
        let vert_centers = is_vertical.then(|| vertical_line_centers(&lines));
        let mut f = place_lines(
            lines,
            avail_w,
            text_indent,
            align,
            is_rtl,
            strut,
            floats,
            out_oof,
        );
        if let Some((first_c, last_c)) = vert_centers {
            f.baseline = first_c;
            f.last_baseline = last_c;
        }
        f
    };
    attach_inline_floats(&mut frag, out_floats);
    if is_vertical {
        transpose_inline_fragment_vertical(&mut frag, has_definite_inline, container_style);
    }
    if !inline_oof.is_empty() {
        flush_inline_cb_oof(
            tree, &mut frag, inline_oof, styles, space, fonts, out_oof, memo,
        );
    }
    frag
}

fn vertical_line_centers(lines: &[LineBox]) -> (Option<f32>, Option<f32>) {
    let is_line = |l: &&LineBox| l.height > 0.0 || !l.items.is_empty();
    let first = lines.iter().find(is_line).map(|l| l.y + l.height * 0.5);
    let last = lines
        .iter()
        .rev()
        .find(is_line)
        .map(|l| l.y + l.height * 0.5);
    (first, last)
}

fn transpose_inline_fragment_vertical(
    frag: &mut Fragment,
    has_definite_inline: bool,
    container_style: &ComputedStyle,
) {
    if frag.inline_runs.is_empty() && frag.children.is_empty() {
        return;
    }
    let (first_c, last_c) = (frag.baseline, frag.last_baseline);
    if !has_definite_inline {
        frag.width = frag.overflow_width;
    }
    transpose_fragment_for_vertical(frag);
    let block_rtl = container_style.writing_mode.is_block_rtl();
    frag.baseline = first_c.map(|c| if block_rtl { frag.width - c } else { c });
    frag.last_baseline = last_c.map(|c| if block_rtl { frag.width - c } else { c });
}

enum InlineEntry<'a> {
    Visit(
        BoxId,
        &'a ComputedStyle,
        crate::css::TextDecoration,
        f32,
        Option<(BoxId, u32)>,
        (f32, f32),
    ),
    Close(InlineCloseData),
}

#[allow(clippy::too_many_arguments)]
fn collect_inline_items(
    tree: &BoxTree,
    parent_id: BoxId,
    inherited: &ComputedStyle,
    avail_w: f32,
    default_lh: f32,
    is_rtl: bool,
    is_vertical: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    inline_oof: &mut Vec<(BoxId, u32, OutOfFlowEntry)>,
    out_floats: &mut Vec<PlacedChild>,
    memo: &mut LayoutMemo,
    out: &mut Vec<InlineItem>,
) {
    let root_dec = inherited.text_decoration;
    let mut stack: Vec<InlineEntry<'_>> = tree
        .children(parent_id)
        .iter()
        .rev()
        .map(|&cid| InlineEntry::Visit(cid, inherited, root_dec, 0.0, None, (0.0, 0.0)))
        .collect();

    while let Some(entry) = stack.pop() {
        let (cid, cur_style, parent_dec, parent_shift, cb_inline, rel_offset) = match entry {
            InlineEntry::Close(data) => {
                out.push(InlineItem::Close(data));
                continue;
            }
            InlineEntry::Visit(cid, cur_style, dec, shift, cb, rel) => {
                (cid, cur_style, dec, shift, cb, rel)
            }
        };
        let Some(cnode) = tree.get(cid) else { continue };
        if let Some(pos) = cnode.out_of_flow {
            if let Some(oof_idx) = route_inline_oof(cid, pos, cb_inline, inline_oof, out_oof) {
                out.push(InlineItem::OofPlaceholder { oof_idx });
            }
            continue;
        }
        let cstyle = if cnode.pseudo.is_some() {
            tree.node_style(cnode, styles, cur_style)
        } else {
            cnode
                .dom_slot
                .and_then(|s| styles.get(&s))
                .unwrap_or(cur_style)
        };
        if let Some(side) = resolve_float_side(cnode.float, is_rtl) {
            let cedges = resolve_edges(cstyle, space);
            place_and_record_float(
                tree,
                cid,
                cstyle,
                cedges,
                side,
                avail_w,
                space.pct_base_height,
                0.0,
                0.0,
                0.0,
                is_rtl,
                styles,
                space,
                space,
                floats,
                fonts,
                out_oof,
                memo,
                out_floats,
            );
            continue;
        }
        let dec = merge_text_decoration(parent_dec, cstyle.text_decoration);
        emit_inline_box_item(
            tree,
            cid,
            cnode,
            cstyle,
            inherited.overflow_x,
            styles,
            space,
            default_lh,
            is_vertical,
            dec,
            parent_shift,
            cb_inline,
            rel_offset,
            fonts,
            out_oof,
            memo,
            out,
            &mut stack,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_inline_box_item<'a>(
    tree: &BoxTree,
    cid: BoxId,
    cnode: &super::tree::LayoutBoxNode,
    cstyle: &'a ComputedStyle,
    parent_overflow_x: crate::css::Overflow,
    styles: &StyleMap,
    space: ConstraintSpace,
    default_lh: f32,
    is_vertical: bool,
    dec: crate::css::TextDecoration,
    parent_shift: f32,
    cb_inline: Option<(BoxId, u32)>,
    rel_offset: (f32, f32),
    fonts: FontContext<'_>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
    out: &mut Vec<InlineItem>,
    stack: &mut Vec<InlineEntry<'a>>,
) {
    match cnode.kind {
        BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker => {
            if let Some(raw) = cnode.text.as_deref() {
                let slot = cnode.dom_slot.unwrap_or(0);
                let start = out.len();
                emit_text_items(slot, raw, cstyle, dec, parent_shift, fonts, out);
                if rel_offset != (0.0, 0.0) {
                    for item in &mut out[start..] {
                        if let InlineItem::Text { rel_offset: ro, .. } = item {
                            *ro = rel_offset;
                        }
                    }
                }
            }
        }
        BoxKind::Inline if tree.html_hint(cid) == Some(super::tree::HtmlLayoutHint::Br) => {
            out.push(make_br_item(cnode.dom_slot.unwrap_or(0), cstyle, fonts));
        }
        BoxKind::Inline if cstyle.writing_mode.is_vertical() != is_vertical => {
            let own_rel = resolve_relative_offset(cstyle, space);
            let next_rel = (rel_offset.0 + own_rel.0, rel_offset.1 + own_rel.1);
            push_atomic_inline_item(
                tree,
                cid,
                cstyle,
                styles,
                space,
                SizingMode::FitContent,
                false,
                is_vertical,
                next_rel,
                fonts,
                out_oof,
                memo,
                out,
            );
        }
        BoxKind::Inline => {
            let shift =
                resolve_inline_baseline_shift(cstyle.vertical_align, default_lh, parent_shift);
            let own_rel = resolve_relative_offset(cstyle, space);
            let next_rel = (rel_offset.0 + own_rel.0, rel_offset.1 + own_rel.1);
            let mut next_cb = cb_inline;
            if let Some(dom_slot) = cnode.dom_slot
                && cnode.pseudo.is_none()
            {
                if is_abs_containing_block(cstyle) {
                    next_cb = Some((cid, dom_slot));
                }
                let (mut open, close) =
                    make_inline_open_close(cid, dom_slot, cstyle, space, shift, is_vertical, fonts);
                open.rel_offset = next_rel;
                out.push(InlineItem::Open(open));
                stack.push(InlineEntry::Close(close));
            }
            for &grand in tree.children(cid).iter().rev() {
                stack.push(InlineEntry::Visit(
                    grand, cstyle, dec, shift, next_cb, next_rel,
                ));
            }
        }
        kind @ (BoxKind::InlineBlock
        | BoxKind::InlineFlex
        | BoxKind::InlineGrid
        | BoxKind::Replaced
        | BoxKind::Flex
        | BoxKind::Grid
        | BoxKind::Table
        | BoxKind::Block) => {
            let sizing = if kind == BoxKind::Block {
                SizingMode::Normal
            } else {
                SizingMode::FitContent
            };
            let clamp_over =
                kind == BoxKind::Block && parent_overflow_x == crate::css::Overflow::Visible;
            push_atomic_inline_item(
                tree, cid, cstyle, styles, space, sizing, clamp_over, is_vertical, rel_offset,
                fonts, out_oof, memo, out,
            );
        }
        _ => {
            for &grand in tree.children(cid).iter().rev() {
                stack.push(InlineEntry::Visit(
                    grand,
                    cstyle,
                    dec,
                    parent_shift,
                    cb_inline,
                    rel_offset,
                ));
            }
        }
    }
}

fn route_inline_oof(
    cid: BoxId,
    pos: Position,
    cb_inline: Option<(BoxId, u32)>,
    inline_oof: &mut Vec<(BoxId, u32, OutOfFlowEntry)>,
    out_oof: &mut Vec<OutOfFlowEntry>,
) -> Option<usize> {
    let entry = OutOfFlowEntry {
        box_id: cid,
        position: pos,
        static_x: 0.0,
        static_y: 0.0,
    };
    if pos == Position::Absolute
        && let Some((cb_id, cb_slot)) = cb_inline
    {
        inline_oof.push((cb_id, cb_slot, entry));
        None
    } else {
        let oof_idx = out_oof.len();
        out_oof.push(entry);
        Some(oof_idx)
    }
}

#[allow(clippy::too_many_arguments)]
fn push_atomic_inline_item(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    sizing_mode: SizingMode,
    clamp_overconstrained_end: bool,
    is_vertical: bool,
    rel_offset: (f32, f32),
    fonts: FontContext<'_>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
    out: &mut Vec<InlineItem>,
) {
    let edges = resolve_edges(cstyle, space);
    let atomic_space = ConstraintSpace {
        available_width: space.available_width,
        available_height: AvailableSize::Indefinite,
        pct_base_width: space.pct_base_width,
        pct_base_height: space.pct_base_height,
        sizing_mode,
        viewport: space.viewport,
    };
    let mut local_floats = FloatSpace::new();
    let frag = layout_block_box_with_memo(
        tree,
        cid,
        styles,
        atomic_space,
        &mut local_floats,
        fonts,
        out_oof,
        memo,
    );
    // An over-constrained block-level box in an inline flow whose containing block has
    // visible overflow resolves its end margin negatively per CSS 2.2 §10.3.3, so the
    // negative used end margin contributes nothing to the line's scrollable overflow.
    let margin_right = if clamp_overconstrained_end
        && let AvailableSize::Definite(avail_w) = space.available_width
        && avail_w.is_finite()
        && edges.margin[3] + frag.width + edges.margin[1] > avail_w
    {
        (avail_w - edges.margin[3] - frag.width)
            .min(edges.margin[1])
            .max(0.0)
    } else {
        edges.margin[1]
    };
    let resolved_baseline = resolve_atomic_baseline(tree.get(cid).map(|n| n.kind), cstyle, &frag)
        .or_else(|| is_vertical.then_some(frag.width * 0.5));
    out.push(InlineItem::Atomic {
        box_id: cid,
        fragment: frag,
        margin_top: edges.margin[0],
        margin_right,
        margin_bottom: edges.margin[2],
        margin_left: edges.margin[3],
        vertical_align: cstyle.vertical_align,
        resolved_baseline,
        rel_offset,
    });
}

pub(super) struct LineBox {
    pub(super) items: Vec<InlineItem>,
    pub(super) y: f32,
    left_edge: f32,
    right_edge: f32,
    width: f32,
    pub(super) height: f32,
    baseline_offset: f32,
    has_indent: bool,
}

fn break_into_lines(
    items: Vec<InlineItem>,
    avail_w: f32,
    text_indent: f32,
    white_space: WhiteSpace,
    floats: &FloatSpace,
    strut: LineStrut,
) -> Vec<LineBox> {
    let default_lh = strut.line_height;
    let allow_wrap = !matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
    let mut lines = Vec::new();
    let mut cur_items: Vec<InlineItem> = Vec::new();
    let mut cur_w = 0.0f32;
    let mut y = 0.0f32;
    let mut is_first = true;

    let (mut left_edge, mut right_edge) = floats.band_edges(y, default_lh, avail_w);
    let mut line_avail =
        (right_edge - left_edge - if is_first { text_indent } else { 0.0 }).max(0.0);

    for item in items {
        if item.is_forced_break() {
            let (calc_lh, bl_off) = compute_line_metrics(&cur_items, strut, true);
            let lh = item.height().max(calc_lh);
            let bl = if calc_lh > 0.0 {
                bl_off
            } else {
                strut.above_baseline().min(lh)
            };
            lines.push(LineBox {
                items: std::mem::take(&mut cur_items),
                y,
                left_edge,
                right_edge,
                width: cur_w,
                height: lh,
                baseline_offset: bl,
                has_indent: is_first,
            });
            y += lh;
            cur_w = 0.0;
            is_first = false;
            (left_edge, right_edge) = floats.band_edges(y, default_lh, avail_w);
            line_avail = (right_edge - left_edge).max(0.0);
            continue;
        }
        let adv = item.advance();
        if item.is_collapsible_space() && should_skip_collapsible_space(&cur_items) {
            continue;
        }
        if allow_wrap
            && !item.is_boundary_token()
            && !cur_items.is_empty()
            && cur_items.iter().any(|it| !it.is_boundary_token())
            && cur_w + adv > line_avail + 0.01
        {
            trim_trailing_space(&mut cur_items, &mut cur_w);
            let (lh, baseline_offset) = compute_line_metrics(&cur_items, strut, true);
            lines.push(LineBox {
                items: std::mem::take(&mut cur_items),
                y,
                left_edge,
                right_edge,
                width: cur_w,
                height: lh,
                baseline_offset,
                has_indent: is_first,
            });
            y += lh;
            cur_w = 0.0;
            is_first = false;
            (left_edge, right_edge) = floats.band_edges(y, default_lh, avail_w);
            line_avail = (right_edge - left_edge).max(0.0);
            if item.is_collapsible_space() {
                continue;
            }
        }
        cur_w += adv;
        cur_items.push(item);
    }

    if !cur_items.is_empty() || lines.is_empty() {
        trim_trailing_space(&mut cur_items, &mut cur_w);
        let (lh, baseline_offset) =
            compute_line_metrics(&cur_items, strut, line_has_content(&cur_items));
        lines.push(LineBox {
            items: cur_items,
            y,
            left_edge,
            right_edge,
            width: cur_w,
            height: lh,
            baseline_offset,
            has_indent: is_first,
        });
    }

    lines
}

#[allow(clippy::too_many_arguments)]
fn place_lines(
    lines: Vec<LineBox>,
    avail_w: f32,
    text_indent: f32,
    text_align: TextAlign,
    is_rtl: bool,
    strut: LineStrut,
    _floats: &FloatSpace,
    out_oof: &mut [OutOfFlowEntry],
) -> Fragment {
    let mut placed_children = Vec::new();
    let mut inline_runs = Vec::new();
    let mut tracker = InlineSpanTracker::new();
    let mut total_h = 0.0f32;
    let mut overflow_w = 0.0f32;
    let mut first_baseline = None;
    let mut last_baseline = None;

    let line_count = lines.len();
    for (line_idx, line) in lines.into_iter().enumerate() {
        let is_last = line_idx + 1 >= line_count;
        let (line_end_x, line_bottom_y, baseline) = place_single_line(
            line,
            is_last,
            text_indent,
            text_align,
            is_rtl,
            strut,
            &mut inline_runs,
            &mut placed_children,
            &mut tracker,
            out_oof,
        );
        if first_baseline.is_none() {
            first_baseline = baseline;
        }
        if baseline.is_some() {
            last_baseline = baseline;
        }
        overflow_w = overflow_w.max(line_end_x);
        total_h = total_h.max(line_bottom_y);
    }

    Fragment {
        width: avail_w,
        height: total_h,
        baseline: first_baseline,
        last_baseline,
        overflow_width: overflow_w,
        overflow_height: total_h,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs,
        inline_fragments: tracker.finish(),
        children: placed_children,
    }
}

#[allow(clippy::too_many_arguments)]
fn place_single_line(
    mut line: LineBox,
    is_last: bool,
    text_indent: f32,
    text_align: TextAlign,
    is_rtl: bool,
    strut: LineStrut,
    inline_runs: &mut Vec<InlineRun>,
    placed_children: &mut Vec<PlacedChild>,
    tracker: &mut InlineSpanTracker,
    out_oof: &mut [OutOfFlowEntry],
) -> (f32, f32, Option<f32>) {
    let indent = if line.has_indent { text_indent } else { 0.0 };
    let band_w = (line.right_edge - line.left_edge - indent).max(0.0);
    let align_offset =
        text_align.resolve_offset_x(f64::from(band_w), f64::from(line.width), is_rtl) as f32;
    let justify_extra = compute_justify_extra(&line.items, line.width, text_align, is_last, band_w);
    let mut x = line.left_edge + indent + align_offset;
    let baseline_y = line.y + line.baseline_offset;
    let baseline = (line.height > 0.0).then_some(baseline_y);
    if is_rtl && !line.items.iter().any(InlineItem::is_boundary_token) {
        line.items.reverse();
    }
    let mut max_x = x;
    tracker.begin_line(x);

    for item in line.items {
        match item {
            InlineItem::Open(data) => {
                x = tracker.open(data, x);
                max_x = max_x.max(x);
            }
            InlineItem::Close(data) => {
                x = tracker.close(data, x, baseline_y);
                max_x = max_x.max(x);
            }
            InlineItem::Text {
                dom_slot,
                text,
                width,
                line_height,
                font_ascent,
                baseline_shift,
                rel_offset,
                paint,
                is_space,
                ..
            } => {
                let advance = width + if is_space { justify_extra } else { 0.0 };
                if !text.is_empty() {
                    tracker.mark_content();
                    let run_y = baseline_y + baseline_shift - font_ascent;
                    inline_runs.push(InlineRun {
                        slot_index: dom_slot,
                        text,
                        x: x + rel_offset.0,
                        y: run_y + rel_offset.1,
                        width: advance,
                        height: line_height.max(strut.line_height),
                        background: paint.background,
                        color: paint.color,
                        font_size: paint.font_size,
                        font_weight: paint.font_weight,
                        font_italic: paint.font_italic,
                        font_stretch: paint.font_stretch,
                        opacity: paint.opacity,
                        text_decoration: paint.text_decoration,
                    });
                }
                x += advance;
                max_x = max_x.max(x);
            }
            InlineItem::Atomic {
                box_id,
                fragment,
                margin_top,
                margin_right,
                margin_bottom,
                margin_left,
                vertical_align,
                resolved_baseline,
                rel_offset,
            } => {
                tracker.mark_content();
                let y = resolve_vertical_align_y(
                    vertical_align,
                    line.y,
                    line.height,
                    baseline_y,
                    fragment.height + margin_top + margin_bottom,
                    resolved_baseline.map(|b| b + margin_top),
                    strut,
                ) + margin_top;
                max_x = max_x.max(x + margin_left + fragment.width + margin_right);
                x += margin_left + fragment.width + margin_right;
                placed_children.push(PlacedChild {
                    box_id,
                    x: x - margin_right - fragment.width + rel_offset.0,
                    y: y + rel_offset.1,
                    fragment: Arc::new(fragment),
                });
            }
            InlineItem::OofPlaceholder { oof_idx } => {
                if let Some(entry) = out_oof.get_mut(oof_idx) {
                    entry.static_x = x;
                    entry.static_y = line.y;
                }
            }
        }
    }
    tracker.end_line(x, baseline_y);
    (max_x, line.y + line.height, baseline)
}
