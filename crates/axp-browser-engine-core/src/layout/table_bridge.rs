//! Bridge connecting `compute_table_layout` to `taffy_bridge`'s `LayoutBox` extraction.

use std::cell::RefCell;
use std::collections::HashMap;

use taffy::NodeId;

use crate::css::{ComputedStyle, Display, StyleMap, Visibility};
use crate::dom::{NodeKind, SlabDom};

use super::layout_arena::{LayoutArena, LayoutNodeCtx};
use super::table_layout::{TableIntrinsicSize, compute_table_layout};
use super::taffy_bridge::{ExtractCtx, LayoutFontResolver, build_child_ctx, finite_or};
use super::taffy_style::{FontRefCache, cached_bundled_font};
use super::text_measure::{TextLayoutProps, measure_text_block_with_props};
use super::tree::{BoxPaintEffects, LayoutBox, Rect};

/// Deferred table cell/caption subtree extraction request returned to `Bridge`.
pub(super) struct TableSubtree {
    pub(super) node_id: NodeId,
    pub(super) ctx: ExtractCtx,
}

/// Prefer the computed table cell/caption content width over Taffy's stale flex width.
pub(super) fn table_part_width(
    slot: &crate::dom::NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    taffy_w: f32,
) -> f32 {
    if ctx.in_table_part
        && ctx.container_w > 0.0
        && (matches!(slot.kind, NodeKind::Text(_))
            || (style.width == crate::css::Length::Auto
                && matches!(style.display, Display::Block | Display::FlowRoot)))
    {
        ctx.container_w
    } else {
        taffy_w
    }
}

/// Prefer the computed table cell/caption content width for an inline group child.
pub(super) fn table_part_inline_width(ctx: ExtractCtx, taffy_w: f32) -> f32 {
    if ctx.in_table_part && ctx.container_w > 0.0 {
        ctx.container_w
    } else {
        taffy_w
    }
}

/// Measure intrinsic min/max width and wrapped height for a table cell or caption slot.
pub(super) fn measure_table_slot<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    _font_cache: &RefCell<FontRefCache<'f>>,
    slot_idx: u32,
    content_width: Option<f32>,
) -> TableIntrinsicSize {
    let default_style = ComputedStyle::default();
    let style = styles.get(&slot_idx).unwrap_or(&default_style);
    let (desc_w, desc_h) = measure_descendant_explicit_sizes(dom, styles, slot_idx, 0);
    let text = collect_slot_text(dom, slot_idx, 0);
    if text.is_empty() {
        let pad_x = finite_or(style.padding.left + style.padding.right, 0.0).max(0.0);
        let pad_y = finite_or(style.padding.top + style.padding.bottom, 0.0).max(0.0);
        return TableIntrinsicSize {
            min_width: desc_w.max(pad_x),
            max_width: desc_w.max(pad_x),
            height: desc_h.max(pad_y),
        };
    }
    let props = TextLayoutProps {
        line_height: style.line_height,
        text_transform: style.text_transform,
        letter_spacing: style.letter_spacing,
        word_spacing: style.word_spacing,
        text_indent: 0.0,
        features: &[],
    };
    let axes = crate::shaping_metrics::VariableAxisConfig::default();
    let font_ref = resolve_font
        .and_then(|res| res(style, &text))
        .and_then(|bytes| skrifa::FontRef::new(bytes).ok())
        .or_else(|| cached_bundled_font(style).cloned());
    let (max_w, single_h) = measure_text_block_with_props(
        font_ref.as_ref(),
        &text,
        style.font_size,
        None,
        axes,
        style.white_space,
        props,
    );
    let longest_word = text
        .split_ascii_whitespace()
        .map(|word| {
            measure_text_block_with_props(
                font_ref.as_ref(),
                word,
                style.font_size,
                None,
                axes,
                style.white_space,
                props,
            )
            .0
        })
        .fold(0.0_f32, f32::max);
    let height = if let Some(avail) = content_width {
        let w = finite_or(avail, max_w).max(1.0);
        measure_text_block_with_props(
            font_ref.as_ref(),
            &text,
            style.font_size,
            Some(w),
            axes,
            style.white_space,
            props,
        )
        .1
    } else {
        single_h
    };
    TableIntrinsicSize {
        min_width: finite_or(longest_word, 0.0).max(desc_w).max(0.0),
        max_width: finite_or(max_w, 0.0).max(desc_w).max(0.0),
        height: finite_or(height, 0.0).max(desc_h).max(0.0),
    }
}

fn measure_descendant_explicit_sizes(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    depth: usize,
) -> (f32, f32) {
    if depth > 16 {
        return (0.0, 0.0);
    }
    let Some(slot) = dom.get(slot_idx) else {
        return (0.0, 0.0);
    };
    let (mut max_w, mut sum_h) = (0.0_f32, 0.0_f32);
    for &child_idx in &slot.children {
        let Some(child) = dom.get(child_idx) else {
            continue;
        };
        if !matches!(child.kind, NodeKind::Element { .. }) {
            continue;
        }
        let st = styles.get(&child_idx);
        let ew = st
            .and_then(|s| match s.width {
                crate::css::Length::Px(px) if px.is_finite() => Some(px.max(0.0)),
                _ => None,
            })
            .unwrap_or(0.0);
        let eh = st
            .and_then(|s| match s.height {
                crate::css::Length::Px(px) if px.is_finite() => Some(px.max(0.0)),
                _ => None,
            })
            .unwrap_or(0.0);
        let (sub_w, sub_h) = measure_descendant_explicit_sizes(dom, styles, child_idx, depth + 1);
        max_w = max_w.max(ew).max(sub_w);
        sum_h = sum_h.max(eh.max(sub_h));
    }
    (max_w, sum_h)
}

fn collect_slot_text(dom: &SlabDom, slot_idx: u32, depth: usize) -> String {
    if depth > 64 {
        return String::new();
    }
    let Some(slot) = dom.get(slot_idx) else {
        return String::new();
    };
    let mut out = String::new();
    for &child_idx in &slot.children {
        let Some(child) = dom.get(child_idx) else {
            continue;
        };
        match &child.kind {
            NodeKind::Text(t) | NodeKind::CDataSection(t) => out.push_str(t),
            NodeKind::Element { .. } => {
                let sub = collect_slot_text(dom, child_idx, depth.saturating_add(1));
                if !sub.is_empty() {
                    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(&sub);
                }
            }
            _ => {}
        }
    }
    out
}

fn collect_arena_slot_map(arena: &LayoutArena, node_id: NodeId, out: &mut HashMap<u32, NodeId>) {
    let mut stack: Vec<(NodeId, usize)> = vec![(node_id, 0)];
    while let Some((cur, depth)) = stack.pop() {
        if depth > 8 {
            continue;
        }
        if let LayoutNodeCtx::Slot(slot_idx) = arena.ctx(cur) {
            out.entry(slot_idx).or_insert(cur);
        }
        for &child in arena.children(cur) {
            stack.push((child, depth.saturating_add(1)));
        }
    }
}

/// Lay out a `Display::Table` subtree via [`compute_table_layout`], emit boxes for captions,
/// rows, and cells, and return inner cell/caption children to extract afterward.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_table_boxes<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    arena: &LayoutArena,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    table_node_id: NodeId,
    table_slot: u32,
    table_box_idx: usize,
    table_x: f32,
    table_y: f32,
    table_style: &ComputedStyle,
    table_ctx: ExtractCtx,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
) -> Vec<TableSubtree> {
    let avail_w = if table_ctx.container_w > 0.0 {
        table_ctx.container_w
    } else {
        800.0
    };
    let result = compute_table_layout(
        dom,
        styles,
        table_slot,
        avail_w,
        table_style.table_props,
        &|slot, opt_w| measure_table_slot(dom, styles, resolve_font, font_cache, slot, opt_w),
    );
    if let Some(tbox) = boxes.get_mut(table_box_idx) {
        if result.total_width > 0.0 {
            tbox.bounds.width = result.total_width;
        }
        if result.total_height > 0.0 {
            tbox.bounds.height = result.total_height;
        }
    }

    let mut slot_nodes = HashMap::new();
    collect_arena_slot_map(arena, table_node_id, &mut slot_nodes);
    let mut subtrees = Vec::new();
    emit_table_captions(
        dom,
        styles,
        arena,
        &slot_nodes,
        &result.captions,
        table_slot,
        table_x,
        table_y,
        table_ctx,
        boxes,
        next_paint_order,
        &mut subtrees,
    );
    emit_table_rows(
        dom,
        styles,
        &result.rows,
        table_slot,
        table_x,
        table_y,
        table_ctx,
        boxes,
        next_paint_order,
    );
    emit_table_cells(
        dom,
        styles,
        arena,
        &slot_nodes,
        &result.cells,
        table_slot,
        table_x,
        table_y,
        table_ctx,
        boxes,
        next_paint_order,
        &mut subtrees,
    );
    subtrees
}

#[allow(clippy::too_many_arguments)]
fn emit_table_captions(
    dom: &SlabDom,
    styles: &StyleMap,
    arena: &LayoutArena,
    slot_nodes: &HashMap<u32, NodeId>,
    captions: &[super::table_layout::TableCaptionPlacement],
    table_slot: u32,
    table_x: f32,
    table_y: f32,
    table_ctx: ExtractCtx,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
    subtrees: &mut Vec<TableSubtree>,
) {
    let default_style = ComputedStyle::default();
    for cap in captions {
        let Some(slot) = dom.get(cap.slot_index) else {
            continue;
        };
        let style = styles.get(&cap.slot_index).unwrap_or(&default_style);
        let cx = table_x + cap.rect.x;
        let cy = table_y + cap.rect.y;
        let cap_box_idx = push_table_part_box(
            boxes,
            next_paint_order,
            slot,
            style,
            table_slot,
            table_ctx,
            Rect {
                x: cx,
                y: cy,
                width: cap.rect.width,
                height: cap.rect.height,
            },
            true,
            None,
        );
        queue_part_children(
            arena,
            slot_nodes,
            cap.slot_index,
            cap_box_idx,
            style,
            table_ctx,
            cx,
            cy,
            cap.rect,
            None,
            slot.disabled,
            subtrees,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_table_rows(
    dom: &SlabDom,
    styles: &StyleMap,
    rows: &[super::table_layout::TableRowPlacement],
    table_slot: u32,
    table_x: f32,
    table_y: f32,
    table_ctx: ExtractCtx,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
) {
    let default_style = ComputedStyle::default();
    for row in rows {
        let Some(row_slot) = row.slot_index else {
            continue;
        };
        let Some(slot) = dom.get(row_slot) else {
            continue;
        };
        let style = styles.get(&row_slot).unwrap_or(&default_style);
        let _ = push_table_part_box(
            boxes,
            next_paint_order,
            slot,
            style,
            table_slot,
            table_ctx,
            Rect {
                x: table_x + row.rect.x,
                y: table_y + row.rect.y,
                width: row.rect.width,
                height: row.rect.height,
            },
            true,
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_table_cells(
    dom: &SlabDom,
    styles: &StyleMap,
    arena: &LayoutArena,
    slot_nodes: &HashMap<u32, NodeId>,
    cells: &[super::table_layout::TableCellPlacement],
    table_slot: u32,
    table_x: f32,
    table_y: f32,
    table_ctx: ExtractCtx,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
    subtrees: &mut Vec<TableSubtree>,
) {
    let default_style = ComputedStyle::default();
    for cell in cells {
        let Some(cell_slot) = cell.slot_index else {
            continue;
        };
        let Some(slot) = dom.get(cell_slot) else {
            continue;
        };
        let style = styles.get(&cell_slot).unwrap_or(&default_style);
        let cx = table_x + cell.rect.x;
        let cy = table_y + cell.rect.y;
        let max_bw = cell.border_widths.into_iter().fold(0.0_f32, f32::max);
        let cell_box_idx = push_table_part_box(
            boxes,
            next_paint_order,
            slot,
            style,
            table_slot,
            table_ctx,
            Rect {
                x: cx,
                y: cy,
                width: cell.rect.width,
                height: cell.rect.height,
            },
            cell.paint_box,
            Some(max_bw),
        );
        let inner_pad = if style.display == Display::TableCell {
            style
        } else {
            &default_style
        };
        queue_part_children(
            arena,
            slot_nodes,
            cell_slot,
            cell_box_idx,
            inner_pad,
            table_ctx,
            cx,
            cy,
            cell.rect,
            Some(cell.border_widths),
            slot.disabled,
            subtrees,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn queue_part_children(
    arena: &LayoutArena,
    slot_nodes: &HashMap<u32, NodeId>,
    part_slot: u32,
    part_box_idx: usize,
    inner_style: &ComputedStyle,
    table_ctx: ExtractCtx,
    x: f32,
    y: f32,
    rect: Rect,
    border_widths: Option<[f32; 4]>,
    disabled: bool,
    subtrees: &mut Vec<TableSubtree>,
) {
    let Some(&part_node) = slot_nodes.get(&part_slot) else {
        return;
    };
    let mut cctx = build_child_ctx(
        inner_style,
        table_ctx,
        part_slot,
        x,
        y,
        rect.width,
        rect.height,
        table_ctx.layer,
        table_ctx.z_index,
        table_ctx.inert || disabled,
        table_ctx.sensitive,
    );
    if let Some([_top, right, _bottom, left]) = border_widths {
        let pad_x = finite_or(inner_style.padding.left + inner_style.padding.right, 0.0).max(0.0);
        cctx.container_w = (rect.width - pad_x - left.max(0.0) - right.max(0.0)).max(0.0);
    }
    cctx.in_table_part = true;
    cctx.parent_box_idx = Some(part_box_idx);
    for &cid in arena.children(part_node) {
        subtrees.push(TableSubtree {
            node_id: cid,
            ctx: cctx,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn push_table_part_box(
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
    slot: &crate::dom::NodeSlot,
    style: &ComputedStyle,
    parent_slot: u32,
    parent_ctx: ExtractCtx,
    bounds: Rect,
    paint_box: bool,
    border_width_override: Option<f32>,
) -> usize {
    let idx = boxes.len();
    let paint_order = *next_paint_order;
    *next_paint_order = next_paint_order.saturating_add(1);
    let mut effects = BoxPaintEffects::from_style(style);
    if !paint_box && let Some(ref mut eff) = effects {
        eff.background_gradient = None;
        eff.box_shadows.clear();
        eff.border_sides = Default::default();
    }
    boxes.push(LayoutBox {
        slot_index: slot.slot_index,
        slot_generation: slot.generation,
        parent_slot: Some(parent_slot),
        offset_parent_slot: parent_ctx.offset_parent_slot,
        bounds,
        clip_rect: parent_ctx.clip,
        layer: parent_ctx.layer,
        z_index: parent_ctx.z_index,
        paint_order,
        visible: paint_box && style.visibility == Visibility::Visible,
        pointer_events_none: style.pointer_events_none,
        is_text: false,
        inert_or_disabled: parent_ctx.inert || slot.attr("inert").is_some() || slot.disabled,
        is_sensitive: parent_ctx.sensitive || style.webkit_text_security,
        is_sticky: false,
        is_fixed: false,
        background: paint_box.then_some(style.background).flatten(),
        color: style.color,
        border_color: paint_box.then_some(style.border_color).flatten(),
        border_width: if paint_box {
            border_width_override.unwrap_or(style.border_width)
        } else {
            0.0
        },
        border_radius: style.border_radius,
        font_size: style.font_size,
        opacity: style.opacity,
        effects,
    });
    idx
}
