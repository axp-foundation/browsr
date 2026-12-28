//! CSS Grid §9.1 absolute-positioning containing block area resolution.

use crate::css::{ComputedStyle, Position, StyleMap};
use crate::text_shaping::TextDirection;

use super::block_fc::{BoxEdgesResolved, FontContext};
use super::fc::{ConstraintSpace, Fragment};
use super::memo::LayoutMemo;
use super::positioned_fc::{
    OutOfFlowEntry, is_abs_containing_block, is_fixed_containing_block, layout_out_of_flow_box,
    padding_box_rect,
};
use super::tree::BoxTree;

/// Lay out deferred out-of-flow boxes when `style` establishes an absolute containing block,
/// resolving CSS Grid §9.1 grid-area containing blocks when `grid_info` is present.
#[allow(clippy::too_many_arguments)]
pub(super) fn flush_deferred_oof(
    tree: &BoxTree,
    frag: &mut Fragment,
    local_oof: Vec<OutOfFlowEntry>,
    grid_info: Option<&taffy::DetailedGridInfo>,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) {
    let is_abs_cb = is_abs_containing_block(style);
    let is_fixed_cb = is_fixed_containing_block(style);
    if (!is_abs_cb && !is_fixed_cb) || local_oof.is_empty() {
        parent_oof.extend(local_oof);
        return;
    }
    let (cb_x, cb_y, cb_w, cb_h) = padding_box_rect(frag.width, frag.height, edges);
    for entry in local_oof {
        let captured = if tree.is_on_top(entry.box_id) {
            false
        } else if entry.position == Position::Fixed {
            is_fixed_cb
        } else {
            is_abs_cb
        };
        if !captured {
            parent_oof.push(entry);
        } else {
            let (area_x, area_y, area_w, area_h, shifted_entry) = resolve_oof_grid_area(
                tree, entry, grid_info, style, styles, cb_x, cb_y, cb_w, cb_h,
            );
            let mut nested_oof = Vec::new();
            let placed = layout_out_of_flow_box(
                tree,
                shifted_entry,
                area_x,
                area_y,
                area_w,
                area_h,
                styles,
                space,
                fonts,
                &mut nested_oof,
                memo,
            );
            parent_oof.extend(nested_oof);
            frag.overflow_width = frag
                .overflow_width
                .max(placed.x + placed.fragment.overflow_width.max(placed.fragment.width));
            frag.overflow_height = frag
                .overflow_height
                .max(placed.y + placed.fragment.overflow_height.max(placed.fragment.height));
            frag.children.push(placed);
        }
    }
}

/// Resolve the containing block `(x, y, width, height)` for an absolutely positioned child
/// and adjust its `static_x`/`static_y` when its containing block is a grid area.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_oof_grid_area(
    tree: &BoxTree,
    entry: OutOfFlowEntry,
    grid_info: Option<&taffy::DetailedGridInfo>,
    container_style: &ComputedStyle,
    styles: &StyleMap,
    cb_x: f32,
    cb_y: f32,
    cb_w: f32,
    cb_h: f32,
) -> (f32, f32, f32, f32, OutOfFlowEntry) {
    let Some(info) = grid_info else {
        return (cb_x, cb_y, cb_w, cb_h, entry);
    };
    let Some(enode) = tree.get(entry.box_id) else {
        return (cb_x, cb_y, cb_w, cb_h, entry);
    };
    let default_style = ComputedStyle::default();
    let estyle = tree.node_style(enode, styles, &default_style);
    let dir = if container_style.direction == Some(TextDirection::Rtl) {
        taffy::Direction::Rtl
    } else {
        taffy::Direction::Ltr
    };
    let pad_box = taffy::Rect {
        left: cb_x,
        right: cb_x + cb_w,
        top: cb_y,
        bottom: cb_y + cb_h,
    };
    let area = info.resolve_absolute_grid_area(
        crate::layout::taffy_style::map_grid_placement(estyle.grid_row),
        crate::layout::taffy_style::map_grid_placement(estyle.grid_column),
        dir,
        pad_box,
    );
    let mut shifted = entry;
    shifted.static_x -= area.left - cb_x;
    shifted.static_y -= area.top - cb_y;
    (
        area.left,
        area.top,
        (area.right - area.left).max(0.0),
        (area.bottom - area.top).max(0.0),
        shifted,
    )
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    #[test]
    fn orthogonal_positioned_grid_descendant_uses_grid_area_and_vertical_size() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .grid {
                display: grid;
                grid: 150px 100px / 200px 300px;
                margin: 1px 2px 3px 4px;
                padding: 20px 15px 10px 5px;
                border-width: 9px 3px 12px 6px;
                border-style: solid;
                width: 550px;
                height: 400px;
                position: relative;
                font: 25px/1 sans-serif;
            }
            .abspos { position: absolute; display: inline; }
            .orthogonal { writing-mode: vertical-lr; }
        </style></head><body>
            <div class="grid">
                <div style="grid-area: 1 / 1">X<br>XX<div id="a1" class="abspos orthogonal" style="grid-column: 1 / 2; grid-row: 1 / 2; left: 25px; top: auto; right: auto; bottom: 40px;">XX</div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 800.0,
                height: 600.0,
                ..Viewport::default()
            },
        );
        let grid_slot = dom
            .iter_slots()
            .find(|s| s.attr("class") == Some("grid"))
            .unwrap()
            .slot_index;
        let a1_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("a1"))
            .unwrap()
            .slot_index;
        let gb = tree.get(grid_slot).unwrap().bounds;
        let ab = tree.get(a1_slot).unwrap().bounds;
        let ox = ab.x - (gb.x + 6.0);
        let oy = ab.y - (gb.y + 9.0);
        assert!(
            (ab.width - 25.0).abs() < 1.0
                && ab.height > 25.0
                && (ox - 30.0).abs() < 1.0
                && (oy - (130.0 - ab.height)).abs() < 1.0,
            "grid={gb:?} a1={ab:?} offset=({ox},{oy}) expected w=25 h>25 x=30 y={}",
            130.0 - ab.height
        );
    }
}
