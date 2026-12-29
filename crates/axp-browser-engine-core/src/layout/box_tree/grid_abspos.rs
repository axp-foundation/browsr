//! CSS Grid §9.1 absolute-positioning containing block area resolution.

use crate::css::{AlignKeyword, Alignment, ComputedStyle, Length, Position, StyleMap};
use crate::text_shaping::TextDirection;

use super::block_fc::{
    BoxEdgesResolved, FontContext, layout_block_box_with_known_size, resolve_edges,
};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::memo::LayoutMemo;
use super::positioned_fc::{
    OutOfFlowEntry, is_abs_containing_block, is_fixed_containing_block, layout_out_of_flow_box,
    padding_box_rect,
};
use super::tree::{BoxId, BoxTree, FormattingContext};

/// Threshold above which `BoxTreeTaffyAdapter` allocates a `HashMap` for child lookup.
pub(super) const CHILD_INDEX_MAP_THRESHOLD: usize = 16;

/// Map a [`BoxId`] directly to a `taffy::NodeId`.
#[inline]
pub(super) fn box_to_node(id: BoxId) -> taffy::NodeId {
    taffy::NodeId::from(id.0 as usize)
}

/// Map a `taffy::NodeId` back to a [`BoxId`].
#[inline]
pub(super) fn node_to_box(id: taffy::NodeId) -> BoxId {
    BoxId(usize::from(id) as u32)
}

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

/// Resolved physical alignment inside an inset-modified containing block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PhysicalAlign {
    Start,
    Center,
    End,
}

pub(super) fn resolve_axis_align(
    alignment: Alignment,
    cb_style: &ComputedStyle,
    self_style: &ComputedStyle,
    is_x: bool,
) -> Option<(PhysicalAlign, bool)> {
    let cb_rev = axis_dir_reversed(cb_style, is_x);
    let self_rev = axis_dir_reversed(self_style, is_x);
    let safe = alignment.safe == Some(true);
    let phys = match alignment.keyword {
        AlignKeyword::Auto | AlignKeyword::Normal | AlignKeyword::Stretch => return None,
        AlignKeyword::Start | AlignKeyword::FlexStart | AlignKeyword::Baseline => {
            if cb_rev {
                PhysicalAlign::End
            } else {
                PhysicalAlign::Start
            }
        }
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => {
            if cb_rev {
                PhysicalAlign::Start
            } else {
                PhysicalAlign::End
            }
        }
        AlignKeyword::SelfStart => {
            if self_rev {
                PhysicalAlign::End
            } else {
                PhysicalAlign::Start
            }
        }
        AlignKeyword::SelfEnd => {
            if self_rev {
                PhysicalAlign::Start
            } else {
                PhysicalAlign::End
            }
        }
        AlignKeyword::Center => PhysicalAlign::Center,
        AlignKeyword::Left => PhysicalAlign::Start,
        AlignKeyword::Right => PhysicalAlign::End,
        AlignKeyword::SpaceBetween | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => {
            return None;
        }
    };
    Some((phys, safe))
}

/// Compute static positions for direct absolutely positioned children of a flex container.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_flex_oof_static_positions(
    tree: &BoxTree,
    root_id: BoxId,
    styles: &StyleMap,
    edges: BoxEdgesResolved,
    root_width: f32,
    root_height: f32,
    viewport: crate::layout::Viewport,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    direct_oof: &mut [OutOfFlowEntry],
) {
    if direct_oof.is_empty() {
        return;
    }
    let Some(node) = tree.get(root_id) else {
        return;
    };
    if node.formatting_context != FormattingContext::Flex {
        return;
    }
    let default_style = ComputedStyle::default();
    let pstyle = tree.node_style(node, styles, &default_style);
    let (cx, cy) = (
        edges.border[3] + edges.padding[3],
        edges.border[0] + edges.padding[0],
    );
    let (cw, ch) = (
        (root_width - edges.h_bp()).max(0.0),
        (root_height - edges.v_bp()).max(0.0),
    );
    let abs_space = ConstraintSpace {
        available_width: AvailableSize::Definite(cw),
        available_height: AvailableSize::Definite(ch),
        pct_base_width: Some(cw),
        pct_base_height: Some(ch),
        sizing_mode: SizingMode::FitContent,
        viewport,
    };
    for entry in direct_oof {
        if entry.position != Position::Absolute {
            continue;
        }
        let cs = tree.box_style_of(entry.box_id, styles, &default_style);
        let (mut floats, mut ignored_oof) = (FloatSpace::new(), Vec::new());
        let frag = layout_block_box_with_known_size(
            tree,
            entry.box_id,
            styles,
            abs_space,
            &mut floats,
            fonts,
            None,
            true,
            &mut ignored_oof,
            None,
            memo,
        );
        let margin = resolve_edges(cs, abs_space).margin;
        let (sx, sy) = crate::layout::taffy_style::compute_flex_abspos_static_pos(
            pstyle,
            cs,
            frag.width,
            frag.height,
            margin,
            cx,
            cy,
            cw,
            ch,
        );
        entry.static_x = sx;
        entry.static_y = sy;
    }
}

/// Resolve static positions for direct out-of-flow children of a flex or grid container and
/// append them to `parent_oof`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_grid_direct_oof(
    tree: &BoxTree,
    root_id: BoxId,
    styles: &StyleMap,
    container_w: f32,
    container_h: f32,
    edges: BoxEdgesResolved,
    direct_oof: &mut Vec<OutOfFlowEntry>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
) {
    let default_style = ComputedStyle::default();
    let container_style = tree.box_style_of(root_id, styles, &default_style);
    for entry in direct_oof.iter_mut() {
        let child_style = tree.box_style_of(entry.box_id, styles, &default_style);
        let (sx, sy) = super::positioned_fc::resolve_flex_grid_oof_static_pos(
            container_style,
            child_style,
            true,
            container_w,
            container_h,
            edges,
        );
        entry.static_x = sx;
        entry.static_y = sy;
    }
    parent_oof.append(direct_oof);
}

/// Derive a child [`ConstraintSpace`] from `taffy` `LayoutInput` for direct box-tree layout.
pub(super) fn taffy_child_constraint_space(
    is_grid: bool,
    root_flex_dir: taffy::FlexDirection,
    base_space: ConstraintSpace,
    inputs: taffy::LayoutInput,
) -> ConstraintSpace {
    use crate::layout::taffy_tracks::taffy_to_available;
    use taffy::{AvailableSpace, FlexDirection, RunMode};

    let is_flex_measure = !is_grid && inputs.run_mode == RunMode::ComputeSize;
    let is_row_flex = is_flex_measure
        && matches!(
            root_flex_dir,
            FlexDirection::Row | FlexDirection::RowReverse
        );
    let is_col_flex = is_flex_measure
        && matches!(
            root_flex_dir,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
    let definite_known_w = inputs
        .known_dimensions
        .width
        .filter(|_| inputs.known_dimensions_are_definite.width);
    let definite_known_h = inputs
        .known_dimensions
        .height
        .filter(|_| inputs.known_dimensions_are_definite.height);
    let pct_base_width = inputs
        .parent_size
        .width
        .or_else(|| is_col_flex.then_some(definite_known_w).flatten())
        .or(match inputs.available_space.width {
            AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            AvailableSpace::Definite(w) if is_col_flex => Some(w),
            AvailableSpace::Definite(_) => base_space.pct_base_width,
        });
    let pct_base_height =
        inputs
            .parent_size
            .height
            .or(definite_known_h)
            .or(match inputs.available_space.height {
                AvailableSpace::Definite(h) if is_row_flex => Some(h),
                _ => None,
            });
    ConstraintSpace {
        available_width: taffy_to_available(inputs.available_space.width),
        available_height: taffy_to_available(inputs.available_space.height),
        pct_base_width,
        pct_base_height,
        sizing_mode: match (inputs.known_dimensions.width, inputs.available_space.width) {
            (Some(_), _) => super::fc::SizingMode::Normal,
            (None, AvailableSpace::MinContent) => super::fc::SizingMode::MinContent,
            (None, AvailableSpace::MaxContent) => super::fc::SizingMode::MaxContent,
            (None, AvailableSpace::Definite(_)) => super::fc::SizingMode::FitContent,
        },
        viewport: base_space.viewport,
    }
}

/// Resolve direct out-of-flow children for a flex or grid container.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_flex_grid_direct_oof(
    is_grid: bool,
    tree: &BoxTree,
    root_id: BoxId,
    styles: &StyleMap,
    container_edges: BoxEdgesResolved,
    rw: f32,
    rh: f32,
    edges: BoxEdgesResolved,
    viewport: crate::layout::Viewport,
    fonts: super::block_fc::FontContext<'_>,
    memo: &mut LayoutMemo,
    direct_oof: &mut Vec<OutOfFlowEntry>,
    parent_oof: &mut Vec<OutOfFlowEntry>,
) {
    if is_grid {
        resolve_grid_direct_oof(tree, root_id, styles, rw, rh, edges, direct_oof, parent_oof);
    } else {
        apply_flex_oof_static_positions(
            tree,
            root_id,
            styles,
            container_edges,
            rw,
            rh,
            viewport,
            fonts,
            memo,
            direct_oof,
        );
        parent_oof.append(direct_oof);
    }
}

/// Build `taffy::LayoutInput` for a flex or grid container node.
pub(super) fn build_flex_grid_layout_inputs(
    run_mode: taffy::RunMode,
    known_w: Option<f32>,
    known_h: Option<f32>,
    space: ConstraintSpace,
) -> taffy::LayoutInput {
    taffy::LayoutInput {
        run_mode,
        sizing_mode: taffy::SizingMode::InherentSize,
        axis: taffy::RequestedAxis::Both,
        known_dimensions: taffy::Size {
            width: known_w,
            height: known_h,
        },
        known_dimensions_are_definite: taffy::Size {
            width: known_w.is_some(),
            height: known_h.is_some(),
        },
        parent_size: taffy::Size {
            width: space.pct_base_width,
            height: space.pct_base_height,
        },
        available_space: taffy::Size {
            width: crate::layout::taffy_tracks::available_to_taffy(space.available_width),
            height: crate::layout::taffy_tracks::available_to_taffy(space.available_height),
        },
        vertical_margins_are_collapsible: taffy::Line::FALSE,
    }
}

/// Run post-layout baseline alignment and resolve `(first, last)` baselines for flex/grid.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_flex_grid_post_layout_baselines(
    is_grid: bool,
    tree: &BoxTree,
    root_id: BoxId,
    styles: &StyleMap,
    root_style: &taffy::Style,
    root_writing_mode: crate::css::WritingMode,
    container_edges: BoxEdgesResolved,
    base_space: ConstraintSpace,
    is_auto_w: bool,
    is_vertical_grid: bool,
    fonts: super::block_fc::FontContext<'_>,
    memo: &mut LayoutMemo,
    children: &mut [super::fc::PlacedChild],
    detailed_grid_info: Option<&taffy::DetailedGridInfo>,
    child_styles: &[taffy::Style],
    root_size: &mut taffy::Size<f32>,
    overflow_w: f32,
    overflow_h: f32,
    baselines: taffy::Baselines,
) -> (f32, f32, Option<f32>, Option<f32>) {
    if is_grid {
        let ds = ComputedStyle::default();
        let cs = tree.box_style_of(root_id, styles, &ds);
        let bl_ctx = super::grid_baseline::GridBaselineContext {
            tree,
            styles,
            container_style: cs,
            root_style,
            root_writing_mode,
            container_edges,
            space: base_space,
            is_auto_w,
            is_vertical_grid,
        };
        let (ow, oh) = super::grid_baseline::apply_grid_baseline_alignment(
            &bl_ctx,
            fonts,
            memo,
            children,
            detailed_grid_info,
            child_styles,
            root_size,
            overflow_w,
            overflow_h,
        );
        let fb = crate::layout::taffy_tracks::resolve_grid_first_baseline(
            children,
            detailed_grid_info,
            child_styles,
            root_style.align_items,
            root_size.height,
            container_edges.margin[2],
            is_vertical_grid,
            baselines.first,
        );
        (ow, oh, fb, baselines.last)
    } else {
        let (ow, oh) = super::flex_baseline::apply_flex_baseline_alignment(
            tree,
            root_id,
            styles,
            container_edges,
            base_space,
            children,
            *root_size,
            overflow_w,
            overflow_h,
        );
        let (fb, lb) = super::flex_baseline::resolve_flex_baselines(children, baselines);
        (ow, oh, fb, lb)
    }
}

/// Clamp available space for an auto-sized replaced abspos box to its IMCB.
pub(super) fn apply_replaced_imcb_space(
    space: &mut ConstraintSpace,
    style: &ComputedStyle,
    is_replaced: bool,
    cb: (f32, f32),
    insets: (Option<f32>, Option<f32>, Option<f32>, Option<f32>),
) {
    if !is_replaced {
        return;
    }
    if let (Some(l), Some(r)) = (insets.0, insets.1)
        && style.width == crate::css::Length::Auto
    {
        space.available_width = super::fc::AvailableSize::Definite((cb.0 - l - r).max(0.0));
    }
    if let (Some(t), Some(b)) = (insets.2, insets.3)
        && style.height == crate::css::Length::Auto
    {
        space.available_height = super::fc::AvailableSize::Definite((cb.1 - t - b).max(0.0));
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
