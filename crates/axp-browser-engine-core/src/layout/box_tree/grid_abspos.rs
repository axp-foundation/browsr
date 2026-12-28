//! CSS Grid §9.1 absolute-positioning containing block area resolution.

use crate::css::{AlignKeyword, Alignment, ComputedStyle, Length, Position, StyleMap};
use crate::text_shaping::TextDirection;

use super::block_fc::{BoxEdgesResolved, FontContext, resolve_edges};
use super::fc::{AvailableSize, ConstraintSpace, Fragment, PlacedChild, SizingMode};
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
    let default_style = ComputedStyle::default();
    for entry in local_oof {
        let captured = if entry.position == Position::Fixed {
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
            let mut placed = layout_out_of_flow_box(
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
            if grid_info.is_some()
                && let Some(enode) = tree.get(entry.box_id)
            {
                let estyle = tree.node_style(enode, styles, &default_style);
                align_grid_abspos_if_auto_insets(
                    &mut placed,
                    estyle,
                    style,
                    area_x,
                    area_y,
                    area_w,
                    area_h,
                    space,
                );
            }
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
    let is_vertical = container_style.writing_mode.is_vertical();
    let is_rtl = container_style.direction == Some(TextDirection::Rtl);
    let (taffy_row, taffy_col) = if is_vertical {
        (estyle.grid_column, estyle.grid_row)
    } else {
        (estyle.grid_row, estyle.grid_column)
    };
    let pad_box = taffy::Rect {
        left: cb_x,
        right: cb_x + cb_w,
        top: cb_y,
        bottom: cb_y + cb_h,
    };
    // Taffy stores grid track positions in un-mirrored LTR coordinates; mirror afterwards.
    let mut area = info.resolve_absolute_grid_area(
        crate::layout::taffy_style::map_grid_placement(taffy_row),
        crate::layout::taffy_style::map_grid_placement(taffy_col),
        taffy::Direction::Ltr,
        pad_box,
    );
    let mirror_x = if is_vertical {
        container_style.writing_mode.is_block_rtl()
    } else {
        is_rtl
    };
    let mirror_y = is_vertical && is_rtl;
    if mirror_x {
        let new_left = cb_x + cb_w - (area.right - cb_x);
        let new_right = cb_x + cb_w - (area.left - cb_x);
        area.left = new_left;
        area.right = new_right;
    }
    if mirror_y {
        let new_top = cb_y + cb_h - (area.bottom - cb_y);
        let new_bottom = cb_y + cb_h - (area.top - cb_y);
        area.top = new_top;
        area.bottom = new_bottom;
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridPhysicalAlign {
    Start,
    Center,
    End,
}

#[allow(clippy::too_many_arguments)]
fn align_grid_abspos_if_auto_insets(
    placed: &mut PlacedChild,
    estyle: &ComputedStyle,
    container_style: &ComputedStyle,
    area_x: f32,
    area_y: f32,
    area_w: f32,
    area_h: f32,
    space: ConstraintSpace,
) {
    let auto_x = estyle.left == Length::Auto && estyle.right == Length::Auto;
    let auto_y = estyle.top == Length::Auto && estyle.bottom == Length::Auto;
    if !auto_x && !auto_y {
        return;
    }
    let area_space = ConstraintSpace {
        available_width: AvailableSize::Definite(area_w.max(0.0)),
        available_height: AvailableSize::Definite(area_h.max(0.0)),
        pct_base_width: Some(area_w.max(0.0)),
        pct_base_height: Some(area_h.max(0.0)),
        sizing_mode: SizingMode::FitContent,
        viewport: space.viewport,
    };
    let edges = resolve_edges(estyle, area_space);
    if auto_x {
        let align = grid_abspos_axis_align(estyle, container_style, true);
        placed.x = solve_grid_auto_axis(
            area_x,
            area_w,
            placed.fragment.width,
            edges.margin[3],
            edges.margin[1],
            estyle.margin_auto.left,
            estyle.margin_auto.right,
            align,
            container_style,
            estyle,
            true,
        );
    }
    if auto_y {
        let align = grid_abspos_axis_align(estyle, container_style, false);
        placed.y = solve_grid_auto_axis(
            area_y,
            area_h,
            placed.fragment.height,
            edges.margin[0],
            edges.margin[2],
            estyle.margin_auto.top,
            estyle.margin_auto.bottom,
            align,
            container_style,
            estyle,
            false,
        );
    }
}

fn grid_abspos_axis_align(
    self_style: &ComputedStyle,
    cb_style: &ComputedStyle,
    is_x: bool,
) -> Alignment {
    let is_block_axis = cb_style.writing_mode.is_vertical() == is_x;
    let (self_align, container_align) = if is_block_axis {
        (self_style.align_self, cb_style.align_items)
    } else {
        (self_style.justify_self, cb_style.justify_items)
    };
    if self_align.keyword == AlignKeyword::Auto {
        container_align
    } else {
        self_align
    }
}

fn axis_dir_reversed(style: &ComputedStyle, is_x: bool) -> bool {
    let wm = style.writing_mode;
    let is_rtl = style.direction == Some(TextDirection::Rtl);
    if is_x {
        if wm.is_vertical() {
            wm.is_block_rtl()
        } else {
            is_rtl
        }
    } else if wm.is_vertical() {
        wm.is_inline_reversed() != is_rtl
    } else {
        false
    }
}

fn resolve_grid_physical_align(
    alignment: Alignment,
    cb_style: &ComputedStyle,
    self_style: &ComputedStyle,
    is_x: bool,
) -> (GridPhysicalAlign, bool) {
    let cb_rev = axis_dir_reversed(cb_style, is_x);
    let self_rev = axis_dir_reversed(self_style, is_x);
    let safe = alignment.safe == Some(true);
    let phys = match alignment.keyword {
        AlignKeyword::Auto
        | AlignKeyword::Normal
        | AlignKeyword::Stretch
        | AlignKeyword::Start
        | AlignKeyword::FlexStart
        | AlignKeyword::Baseline
        | AlignKeyword::SpaceBetween
        | AlignKeyword::SpaceAround
        | AlignKeyword::SpaceEvenly => {
            if cb_rev {
                GridPhysicalAlign::End
            } else {
                GridPhysicalAlign::Start
            }
        }
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => {
            if cb_rev {
                GridPhysicalAlign::Start
            } else {
                GridPhysicalAlign::End
            }
        }
        AlignKeyword::SelfStart => {
            if self_rev {
                GridPhysicalAlign::End
            } else {
                GridPhysicalAlign::Start
            }
        }
        AlignKeyword::SelfEnd => {
            if self_rev {
                GridPhysicalAlign::Start
            } else {
                GridPhysicalAlign::End
            }
        }
        AlignKeyword::Center => GridPhysicalAlign::Center,
        AlignKeyword::Left => GridPhysicalAlign::Start,
        AlignKeyword::Right => GridPhysicalAlign::End,
    };
    (phys, safe)
}

#[allow(clippy::too_many_arguments)]
fn solve_grid_auto_axis(
    area_origin: f32,
    area_size: f32,
    border_box_size: f32,
    margin_start: f32,
    margin_end: f32,
    auto_start: bool,
    auto_end: bool,
    align: Alignment,
    cb_style: &ComputedStyle,
    self_style: &ComputedStyle,
    is_x: bool,
) -> f32 {
    if auto_start && auto_end {
        let remaining = (area_size - border_box_size).max(0.0);
        return area_origin + remaining * 0.5;
    }
    if auto_start {
        return area_origin + area_size - margin_end - border_box_size;
    }
    if auto_end {
        return area_origin + margin_start;
    }
    let (phys, safe) = resolve_grid_physical_align(align, cb_style, self_style, is_x);
    let free = area_size - margin_start - margin_end - border_box_size;
    if safe && free < 0.0 {
        return area_origin + margin_start;
    }
    let offset = match phys {
        GridPhysicalAlign::Start => 0.0,
        GridPhysicalAlign::Center => free * 0.5,
        GridPhysicalAlign::End => free,
    };
    area_origin + margin_start + offset
}

pub(super) fn layout_text_item(
    tree: &BoxTree,
    node: &super::tree::LayoutBoxNode,
    styles: &StyleMap,
    parent_dec: crate::css::TextDecoration,
    fonts: super::block_fc::FontContext<'_>,
    inputs: taffy::LayoutInput,
) -> Fragment {
    let default_style = ComputedStyle::default();
    let style = tree.node_style(node, styles, &default_style);
    let text_decoration = if style.text_decoration.is_none() {
        parent_dec
    } else {
        style.text_decoration
    };
    let raw = node.text.as_deref().unwrap_or("");
    let text = crate::layout::text_measure::normalize_whitespace(raw, style.white_space, false);
    if text.is_empty() {
        return Fragment::default();
    }
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (measured_w, lh) = fonts.with_font(style, &text, |font, font_id| {
        let w = crate::layout::text_measure::measure_line_width_identified(
            font,
            font_id,
            &text,
            style.font_size,
            axes,
        )
        .max(0.0);
        let h = crate::layout::text_measure::resolve_line_height_px(
            font,
            style.font_size,
            axes,
            style.line_height,
        )
        .max(style.font_size);
        (w, h)
    });
    let w = inputs.known_dimensions.width.unwrap_or(measured_w);
    let h = inputs.known_dimensions.height.unwrap_or(lh);
    let baseline = (h > 0.0).then_some(h * 0.8);
    let run = crate::layout::tree::InlineRun {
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
