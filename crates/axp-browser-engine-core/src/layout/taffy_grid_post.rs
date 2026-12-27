//! Post-layout helpers for CSS Grid scroll overflow, inline-grid line flow,
//! first-baseline alignment, and RTL grid child mirroring.

use std::collections::HashMap;

use taffy::NodeId;

use crate::css::{
    AlignKeyword, ComputedStyle, Display, GridLine, Length, Overflow, Position, StyleMap,
};
use crate::dom::{NodeKind, SlabDom};
use crate::shaping_metrics::VariableAxisConfig;

use super::float_layout::FloatChildRecord;
use super::layout_arena::{LayoutArena, LayoutNodeCtx};
use super::taffy_bridge::finite_or;
use super::taffy_measure::{PostExtractFlags, apply_post_extract_reflow};
use super::taffy_style::cached_bundled_font;
use super::text_measure::{TextLayoutProps, measure_line_width_with_props};
use super::tree::{LayoutBox, Rect};

/// Return `true` when `style` establishes a scroll container (`auto`, `scroll`, or `hidden`).
fn is_scroll_container(style: &ComputedStyle) -> bool {
    matches!(
        style.overflow_x,
        Overflow::Auto | Overflow::Scroll | Overflow::Hidden
    ) || matches!(
        style.overflow_y,
        Overflow::Auto | Overflow::Scroll | Overflow::Hidden
    )
}

/// Collect scrollable overflow extents `(width, height)` for grid scroll containers,
/// including each grid item's end margin per CSS Overflow 3 §2.2.
pub(super) fn collect_grid_scroll_overflow(
    arena: &LayoutArena,
    styles: &StyleMap,
    root_id: NodeId,
) -> HashMap<u32, (f32, f32)> {
    let mut out = HashMap::new();
    let mut stack = vec![root_id];
    while let Some(node_id) = stack.pop() {
        let children = arena.children(node_id);
        stack.extend(children.iter().copied());
        let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(node_id) else {
            continue;
        };
        let Some(style) = styles.get(&slot_idx) else {
            continue;
        };
        if style.display != Display::Grid || !is_scroll_container(style) {
            continue;
        }
        let gl = arena.layout(node_id);
        let bl = finite_or(gl.border.left, 0.0).max(0.0);
        let bt = finite_or(gl.border.top, 0.0).max(0.0);
        let (mut max_w, mut max_h) = (0.0_f32, 0.0_f32);
        for &cid in children {
            let cl = arena.layout(cid);
            let mr = finite_or(cl.margin.right, 0.0).max(0.0);
            let mb = finite_or(cl.margin.bottom, 0.0).max(0.0);
            let right = cl.location.x + cl.size.width + mr - bl;
            let bottom = cl.location.y + cl.size.height + mb - bt;
            if right.is_finite() && right > max_w {
                max_w = right;
            }
            if bottom.is_finite() && bottom > max_h {
                max_h = bottom;
            }
        }
        if max_w > 0.0 || max_h > 0.0 {
            out.insert(slot_idx, (max_w, max_h));
        }
    }
    out
}

fn is_inline_grid_style(style: Option<&ComputedStyle>) -> bool {
    style.is_some_and(|s| s.display_computed.as_deref() == Some("inline-grid"))
}

fn can_host_inline_grid_run(style: &ComputedStyle) -> bool {
    !matches!(
        style.display,
        Display::Flex | Display::Grid | Display::Table | Display::TableRow | Display::None
    )
}

/// Add the layout node of `::before` or `::after` when `owner` generates one.
pub(super) fn push_pseudo_node(
    arena: &mut LayoutArena,
    styles: &StyleMap,
    is_before: bool,
    (owner, owner_display, is_vertical, viewport): (u32, Display, bool, super::tree::Viewport),
) -> Option<NodeId> {
    let pseudo = if is_before {
        styles.pseudo_before(owner)
    } else {
        styles.pseudo_after(owner)
    }?;
    let style = super::taffy_measure::translate_pseudo_style(
        pseudo,
        owner_display,
        is_vertical,
        viewport,
        &mut arena.calc,
    );
    let ctx = LayoutNodeCtx::Pseudo { owner, is_before };
    Some(arena.push(style, ctx, Vec::new()))
}

/// Push a `FloatChildRecord` for `child_id` when post-extract records are enabled.
pub(super) fn push_child_record(
    arena: &LayoutArena,
    records: &mut Option<Vec<FloatChildRecord>>,
    child_id: NodeId,
    slot_opt: Option<u32>,
    start_idx: usize,
    end_idx: usize,
) {
    if let Some(recs) = records
        && let Some(slot_idx) = slot_opt
    {
        recs.push(FloatChildRecord {
            start_idx,
            end_idx,
            slot_idx,
            is_out_of_flow: arena.is_out_of_flow(child_id),
        });
    }
}

/// Extract child `Slot` indices from a Taffy child list in order.
pub(super) fn collect_child_slots(arena: &LayoutArena, child_ids: &[NodeId]) -> Vec<Option<u32>> {
    child_ids
        .iter()
        .map(|&cid| match arena.ctx(cid) {
            LayoutNodeCtx::Slot(s) => Some(s),
            LayoutNodeCtx::InlineGroup(_) | LayoutNodeCtx::Pseudo { .. } => None,
        })
        .collect()
}

/// Return whether `extract_children` must record child box ranges for post-extract passes.
pub(super) fn needs_post_extract_records(
    flags: PostExtractFlags,
    is_rtl_grid: bool,
    style: &ComputedStyle,
    styles: &StyleMap,
    child_slots: &[Option<u32>],
) -> bool {
    let has_ig = can_host_inline_grid_run(style)
        && child_slots
            .iter()
            .filter(|s| s.is_some_and(|sl| is_inline_grid_style(styles.get(&sl))))
            .count()
            >= 2;
    flags.needs_records() || is_rtl_grid || has_ig
}

/// Run post-extract reflow, inline-grid line alignment, and RTL grid mirroring.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_children_post_extract(
    flags: PostExtractFlags,
    is_rtl_grid: bool,
    style: &ComputedStyle,
    dom: &SlabDom,
    box_idx: usize,
    x: f32,
    y: f32,
    container_w: f32,
    container_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    apply_post_extract_reflow(
        flags,
        style,
        box_idx,
        x,
        y,
        container_w,
        container_h,
        styles,
        recs,
        boxes,
    );
    apply_inline_grid_line_flow(dom, style, styles, box_idx, container_w, recs, boxes);
    if is_rtl_grid {
        mirror_rtl_grid_children(style, box_idx, recs, boxes);
    }
}

fn collapsed_space_width(style: &ComputedStyle) -> f32 {
    let px = finite_or(style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
        .with_italic(style.font_italic)
        .with_optical_size(px);
    let font = cached_bundled_font(style);
    measure_line_width_with_props(font, " ", px, axes, TextLayoutProps::default()).max(0.0)
}

fn has_inter_slot_whitespace(dom: &SlabDom, prev_slot: u32, curr_slot: u32) -> bool {
    let Some(parent) = dom.get(prev_slot).and_then(|s| dom.get(s.parent)) else {
        return false;
    };
    let (Some(a), Some(b)) = (
        parent.children.iter().position(|&c| c == prev_slot),
        parent.children.iter().position(|&c| c == curr_slot),
    ) else {
        return false;
    };
    a < b
        && parent.children[a + 1..b].iter().any(|&c| {
            dom.get(c)
                .is_some_and(|n| matches!(&n.kind, NodeKind::Text(t) if !t.is_empty()))
        })
}

/// Compute a grid container's first baseline offset from the top of its margin box per CSS Grid §10.6.
fn grid_first_baseline_from_margin_top(
    grid_slot: u32,
    grid_style: &ComputedStyle,
    grid_box: Rect,
    rec: &FloatChildRecord,
    styles: &StyleMap,
    boxes: &[LayoutBox],
) -> f32 {
    let mt = finite_or(grid_style.margin.top, 0.0);
    let mb = finite_or(grid_style.margin.bottom, 0.0);
    let mut items: Vec<(usize, i16, i16, bool, Rect)> = Vec::new();
    for b in boxes
        .get(rec.start_idx + 1..rec.end_idx)
        .into_iter()
        .flatten()
    {
        if b.parent_slot != Some(grid_slot) {
            continue;
        }
        let Some(cs) = styles.get(&b.slot_index) else {
            continue;
        };
        if matches!(cs.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        let row_start = match cs.grid_row.start {
            GridLine::Line(n) if n >= 1 => n,
            _ => 1,
        };
        let col_start = match cs.grid_column.start {
            GridLine::Line(n) if n >= 1 => n,
            _ => i16::MAX,
        };
        let is_bl = matches!(cs.align_self.keyword, AlignKeyword::Baseline)
            || (cs.align_self.keyword == AlignKeyword::Auto
                && grid_style.align_items.keyword == AlignKeyword::Baseline);
        items.push((items.len(), row_start, col_start, is_bl, b.bounds));
    }
    let Some(first_row) = items.iter().map(|it| it.1).min() else {
        return mt + grid_box.height + mb;
    };
    let row_items: Vec<_> = items.into_iter().filter(|it| it.1 == first_row).collect();
    let has_bl = row_items.iter().any(|it| it.3);
    row_items
        .into_iter()
        .filter(|it| !has_bl || it.3)
        .min_by_key(|it| (it.2, it.0))
        .map_or(mt + grid_box.height + mb, |it| {
            mt + (it.4.y - grid_box.y) + it.4.height
        })
}

fn is_ignorable_whitespace_rec(dom: &SlabDom, rec: &FloatChildRecord) -> bool {
    dom.get(rec.slot_idx)
        .is_some_and(|n| matches!(&n.kind, NodeKind::Text(t) if t.trim().is_empty()))
}

/// Lay out contiguous runs of in-flow `inline-grid` children side-by-side with baseline alignment.
fn apply_inline_grid_line_flow(
    dom: &SlabDom,
    parent_style: &ComputedStyle,
    styles: &StyleMap,
    box_idx: usize,
    container_w: f32,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    if !can_host_inline_grid_run(parent_style) {
        return;
    }
    let Some(pbox) = boxes.get(box_idx).map(|b| b.bounds) else {
        return;
    };
    let borders = parent_style.border_sides.used_widths();
    let pad = parent_style.padding;
    let content_x = pbox.x + borders[3] + finite_or(pad.left, 0.0).max(0.0);
    let content_y = pbox.y + borders[0] + finite_or(pad.top, 0.0).max(0.0);
    let space_w = collapsed_space_width(parent_style);
    let (mut i, mut any_run, mut max_bottom) = (0usize, false, content_y);
    while i < recs.len() {
        if recs[i].is_out_of_flow || !is_inline_grid_style(styles.get(&recs[i].slot_idx)) {
            i += 1;
            continue;
        }
        let mut run = vec![&recs[i]];
        let mut j = i + 1;
        while j < recs.len() {
            let r = &recs[j];
            if r.is_out_of_flow || is_ignorable_whitespace_rec(dom, r) {
                j += 1;
                continue;
            }
            if is_inline_grid_style(styles.get(&r.slot_idx)) {
                run.push(r);
                j += 1;
            } else {
                break;
            }
        }
        if run.len() >= 2 {
            any_run = true;
            max_bottom = max_bottom.max(flow_inline_grid_run(
                dom,
                styles,
                &run,
                content_x,
                content_y,
                container_w,
                space_w,
                boxes,
            ));
        }
        i = j;
    }
    if any_run
        && parent_style.height == Length::Auto
        && let Some(pb) = boxes.get_mut(box_idx)
    {
        pb.bounds.height =
            ((max_bottom - pbox.y) + finite_or(pad.bottom, 0.0).max(0.0) + borders[2]).max(0.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn flow_inline_grid_run(
    dom: &SlabDom,
    styles: &StyleMap,
    run: &[&FloatChildRecord],
    content_x: f32,
    start_y: f32,
    container_w: f32,
    space_w: f32,
    boxes: &mut [LayoutBox],
) -> f32 {
    struct Placed {
        start: usize,
        end: usize,
        ox: f32,
        oy: f32,
        tx: f32,
        ml: f32,
        mt: f32,
        oh: f32,
        bl: f32,
    }
    let flush = |line: &mut Vec<Placed>, ly: f32, boxes: &mut [LayoutBox]| {
        if line.is_empty() {
            return 0.0_f32;
        }
        let asc = line.iter().map(|it| it.bl).fold(0.0_f32, f32::max);
        let desc = line
            .iter()
            .map(|it| (it.oh - it.bl).max(0.0))
            .fold(0.0_f32, f32::max);
        for it in line.drain(..) {
            let dx = (it.tx + it.ml) - it.ox;
            let dy = (ly + (asc - it.bl) + it.mt) - it.oy;
            for b in boxes.get_mut(it.start..it.end).into_iter().flatten() {
                b.bounds.x += dx;
                b.bounds.y += dy;
            }
        }
        asc + desc
    };
    let (mut line, mut cx, mut ly, mut prev) = (
        Vec::with_capacity(run.len()),
        content_x,
        start_y,
        None::<u32>,
    );
    for rec in run {
        let (Some(gs), Some(gb)) = (
            styles.get(&rec.slot_idx),
            boxes.get(rec.start_idx).map(|b| b.bounds),
        ) else {
            continue;
        };
        let ml = finite_or(gs.margin.left, 0.0);
        let mr = finite_or(gs.margin.right, 0.0);
        let mt = finite_or(gs.margin.top, 0.0);
        let mb = finite_or(gs.margin.bottom, 0.0);
        let ow = (ml + gb.width + mr).max(0.0);
        let oh = (mt + gb.height + mb).max(0.0);
        let gap = if prev.is_some_and(|p| has_inter_slot_whitespace(dom, p, rec.slot_idx)) {
            space_w
        } else {
            0.0
        };
        if !line.is_empty() && container_w > 0.0 && (cx + gap + ow) > content_x + container_w + 0.5
        {
            ly += flush(&mut line, ly, boxes);
            cx = content_x;
        } else {
            cx += gap;
        }
        let bl = grid_first_baseline_from_margin_top(rec.slot_idx, gs, gb, rec, styles, boxes);
        line.push(Placed {
            start: rec.start_idx,
            end: rec.end_idx,
            ox: gb.x,
            oy: gb.y,
            tx: cx,
            ml,
            mt,
            oh,
            bl,
        });
        cx += ow;
        prev = Some(rec.slot_idx);
    }
    ly + flush(&mut line, ly, boxes)
}

/// Mirror in-flow grid children along the inline axis for `direction: rtl` grids.
pub(super) fn mirror_rtl_grid_children(
    grid_style: &ComputedStyle,
    grid_box_idx: usize,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let Some(gbox) = boxes.get(grid_box_idx).map(|b| b.bounds) else {
        return;
    };
    let vertical = grid_style.writing_mode.is_vertical();
    let borders = grid_style.border_sides.used_widths();
    let pad = grid_style.padding;
    let content_x = gbox.x + borders[3] + pad.left;
    let content_w = (gbox.width - borders[3] - borders[1] - pad.left - pad.right).max(0.0);
    let content_y = gbox.y + borders[0] + pad.top;
    let content_h = (gbox.height - borders[0] - borders[2] - pad.top - pad.bottom).max(0.0);
    for rec in recs {
        if rec.is_out_of_flow {
            continue;
        }
        let Some(cbox) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        if vertical {
            let dy = (content_y + content_h - (cbox.y - content_y) - cbox.height) - cbox.y;
            if dy.abs() > f32::EPSILON {
                for b in boxes
                    .get_mut(rec.start_idx..rec.end_idx)
                    .into_iter()
                    .flatten()
                {
                    b.bounds.y += dy;
                }
            }
        } else {
            let dx = (content_x + content_w - (cbox.x - content_x) - cbox.width) - cbox.x;
            if dx.abs() > f32::EPSILON {
                for b in boxes
                    .get_mut(rec.start_idx..rec.end_idx)
                    .into_iter()
                    .flatten()
                {
                    b.bounds.x += dx;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    #[test]
    fn grid_scroll_overflow_includes_margin_inline_end_only_for_scroll_containers() {
        let make = |overflow_css: &str| {
            let html = format!(
                r#"<!doctype html><html><head><style>
                    #c {{ width: 100px; height: 100px; display: grid; {overflow_css} }}
                    .i {{ width: 50px; height: 50px; margin-inline-end: 950px; }}
                </style></head><body><div id="c"><div class="i"></div></div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let tree = compute_layout(&dom, &styles, Viewport::default());
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("c"))
                .expect("grid slot");
            tree.scroll_metrics(slot)
                .expect("scroll metrics")
                .scroll_width
        };
        assert_eq!(make("overflow: auto;"), 1000.0);
        assert_eq!(make("overflow: scroll;"), 1000.0);
        assert_eq!(make("overflow: hidden;"), 1000.0);
        assert_eq!(make("overflow: clip;"), 100.0);
        assert_eq!(make("overflow: visible;"), 100.0);
        assert_eq!(make("overflow-x: visible; overflow-y: clip;"), 100.0);
        assert_eq!(make("overflow-x: visible; overflow-y: hidden;"), 1000.0);
        assert_eq!(make("overflow-x: visible; overflow-y: auto;"), 1000.0);
    }

    #[test]
    fn inline_grid_with_block_children_flows_side_by_side_and_baseline_aligns() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .container { border: 5px solid; width: 470px; font: 10px/1 sans-serif; }
            .grid { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; }
            .item { height: 25px; border-style: solid; }
            .c1 { grid-column: 1; grid-row: 1; }
            .c2 { grid-column: 2; grid-row: 1; }
            .c3 { grid-column: 3; grid-row: 1; }
            .s1 { border-width: 5px 0 10px; padding: 10px 0 20px; }
            .s2 { border-width: 10px 0 5px; padding: 20px 0 10px; margin-top: 10px; }
            .s3 { border-width: 10px 0 20px; padding: 5px 0 10px; margin-top: 20px; }
        </style></head><body>
            <div id="ct" class="container">
                <div id="g1" class="grid">
                    <div class="item s1 c1"></div>
                    <div class="item s2 c2"></div>
                    <div class="item s3 c3"></div>
                </div>
                <div id="g2" class="grid">
                    <div class="item s1 c3"></div>
                    <div class="item s2 c1"></div>
                    <div class="item s3 c2"></div>
                </div>
                <div id="g3" class="grid">
                    <div class="item s1 c2"></div>
                    <div class="item s2 c3"></div>
                    <div class="item s3 c1"></div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let find = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        let ct = find("ct");
        let g1 = find("g1");
        let g2 = find("g2");
        let g3 = find("g3");
        assert_eq!(ct.height, 120.0);
        assert!(g2.x >= g1.x + g1.width - 0.5);
        assert!(g3.x >= g2.x + g2.width - 0.5);
        assert!((g1.y - 25.0).abs() < 0.5);
        assert!((g2.y - 15.0).abs() < 0.5);
        assert!((g3.y - 5.0).abs() < 0.5);
    }
}
