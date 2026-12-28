//! Table formatting context (`<table>`, `<thead>`, `<tbody>`, `<tfoot>`, `<tr>`, `<td>`, `<th>`,
//! `<caption>`, `<col>`/`<colgroup>`, `table-layout: auto|fixed`, `colspan`/`rowspan`,
//! `border-collapse`, `border-spacing`, and cell `vertical-align`).

use std::sync::Arc;

use crate::css::{
    BorderCollapse, CaptionSide, ComputedStyle, Length, StyleMap, TableLayoutMode, VerticalAlign,
};

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo};
use super::fc::{ConstraintSpace, FloatSpace, Fragment, PlacedChild};
use super::memo::LayoutMemo;
use super::sizing::resolve_edges;
use super::table_heights::resolve_cell_pct_h;
use super::table_widths::{
    compute_column_widths, distribute_row_heights, expand_columns_to_width,
    measure_caption_min_width, resolve_row_height_hint,
};
use super::tree::{BoxId, BoxKind, BoxTree, TableSectionKind};

/// Single table cell mapped onto the occupancy grid.
pub(super) struct GridCell {
    pub(super) box_id: BoxId,
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) rowspan: usize,
    pub(super) colspan: usize,
    pub(super) pref_width: Length,
    pub(super) min_w: f32,
    pub(super) max_w: f32,
}

/// Logical row containing references to its source box and cell indices.
pub(super) struct GridRow {
    pub(super) row_box: Option<BoxId>,
    pub(super) section_box: Option<BoxId>,
    pub(super) cell_indices: Vec<usize>,
}

/// Collected structural parts of a table before sizing.
pub(super) struct TableParts {
    pub(super) top_captions: Vec<BoxId>,
    pub(super) bottom_captions: Vec<BoxId>,
    pub(super) rows: Vec<GridRow>,
    pub(super) cells: Vec<GridCell>,
    pub(super) num_cols: usize,
}

/// Lay out a table formatting context box (`BoxKind::Table`).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_table_box(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    is_auto_w: bool,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let default_style = ComputedStyle::default();
    let content_x0 = edges.border[3] + edges.padding[3];
    let content_y0 = edges.border[0] + edges.padding[0];

    let (gap_h, gap_v) = table_border_gaps(style);

    let mut parts = collect_table_parts(tree, box_id, style, styles, &default_style);
    if parts.rows.is_empty() && parts.top_captions.is_empty() && parts.bottom_captions.is_empty() {
        let w = content_w + edges.h_bp();
        let h = explicit_h.unwrap_or(0.0) + edges.v_bp();
        return Fragment {
            width: w,
            height: h,
            overflow_width: w,
            overflow_height: h,
            ..Fragment::default()
        };
    }

    let is_fixed = style.table_props.table_layout == TableLayoutMode::Fixed && !is_auto_w;
    let mut col_widths = compute_column_widths(
        tree, box_id, &mut parts, content_w, !is_auto_w, is_fixed, gap_h, styles, space, fonts,
        memo,
    );
    let num_cols = col_widths.len();
    let total_gap_h = if num_cols > 0 {
        gap_h * (num_cols + 1) as f32
    } else {
        0.0
    };
    let grid_w = col_widths.iter().sum::<f32>() + total_gap_h;
    let table_content_w = if is_auto_w {
        let cap_min_w = measure_caption_min_width(
            tree,
            &parts.top_captions,
            &parts.bottom_captions,
            styles,
            space,
            fonts,
            memo,
        );
        let target = ((grid_w + edges.h_bp()).max(cap_min_w) - edges.h_bp()).max(0.0);
        if target > grid_w {
            expand_columns_to_width(&mut col_widths, (target - total_gap_h).max(0.0));
        }
        target
    } else {
        content_w.max(grid_w)
    };

    let (cursor_y, children, overflow_w) = layout_table_body_and_captions(
        tree,
        box_id,
        &parts,
        &col_widths,
        table_content_w,
        content_x0,
        content_y0,
        edges.h_bp(),
        gap_h,
        gap_v,
        explicit_h,
        styles,
        space,
        fonts,
        memo,
    );

    let natural_h = (cursor_y - content_y0).max(0.0);
    let final_h = explicit_h.unwrap_or(natural_h) + edges.v_bp();
    let final_w = table_content_w + edges.h_bp();
    Fragment {
        width: final_w,
        height: final_h,
        baseline: None,
        overflow_width: overflow_w.max(final_w),
        overflow_height: final_h.max(cursor_y + edges.border[2] + edges.padding[2]),
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: Vec::new(),
        inline_fragments: Vec::new(),
        children,
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_table_body_and_captions(
    tree: &BoxTree,
    box_id: BoxId,
    parts: &TableParts,
    col_widths: &[f32],
    table_content_w: f32,
    content_x0: f32,
    content_y0: f32,
    h_bp: f32,
    gap_h: f32,
    gap_v: f32,
    explicit_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (f32, Vec<PlacedChild>, f32) {
    let mut cursor_y = content_y0;
    let mut children = Vec::new();
    let mut overflow_w = table_content_w + h_bp;
    place_captions(
        tree,
        &parts.top_captions,
        table_content_w,
        content_x0,
        &mut cursor_y,
        &mut overflow_w,
        &mut children,
        styles,
        space,
        fonts,
        memo,
    );
    let top_h = (cursor_y - content_y0).max(0.0);
    let (mut bot_h, mut bot_children) = (0.0, Vec::new());
    place_captions(
        tree,
        &parts.bottom_captions,
        table_content_w,
        content_x0,
        &mut bot_h,
        &mut overflow_w,
        &mut bot_children,
        styles,
        space,
        fonts,
        memo,
    );
    let target_grid_h = explicit_h.map(|h| (h - top_h - bot_h).max(0.0));
    let (grid_h, placed_rows, grid_overflow_w) = layout_grid_rows(
        tree,
        parts,
        col_widths,
        content_x0,
        cursor_y,
        gap_h,
        gap_v,
        target_grid_h,
        styles,
        space,
        fonts,
        memo,
    );
    overflow_w = overflow_w.max(grid_overflow_w);
    super::table_widths::emit_table_col_boxes(
        tree,
        box_id,
        col_widths,
        content_x0,
        cursor_y,
        gap_h,
        gap_v,
        grid_h,
        styles,
        &mut children,
    );
    children.extend(placed_rows);
    cursor_y += grid_h;
    children.extend(bot_children.into_iter().map(|mut c| {
        c.y += cursor_y;
        c
    }));
    cursor_y += bot_h;
    (cursor_y, children, overflow_w)
}

#[allow(clippy::too_many_arguments)]
fn place_captions(
    tree: &BoxTree,
    captions: &[BoxId],
    table_content_w: f32,
    content_x0: f32,
    cursor_y: &mut f32,
    overflow_w: &mut f32,
    children: &mut Vec<PlacedChild>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) {
    let default_style = ComputedStyle::default();
    let cap_space = space.for_child(table_content_w, None);
    for &cap_id in captions {
        let cap_style = tree.box_style_of(cap_id, styles, &default_style);
        let cap_edges = resolve_edges(cap_style, cap_space);
        let mut local_floats = FloatSpace::new();
        let mut ignored_oof = Vec::new();
        let cap_frag = layout_block_box_with_memo(
            tree,
            cap_id,
            styles,
            cap_space,
            &mut local_floats,
            fonts,
            &mut ignored_oof,
            memo,
        );
        let h = cap_frag.height;
        let cap_x = content_x0
            + resolve_caption_offset_x(cap_style, cap_edges, cap_frag.width, table_content_w);
        let cap_y = *cursor_y + cap_edges.margin[0];
        *overflow_w = overflow_w.max(cap_x + cap_frag.overflow_width.max(cap_frag.width));
        children.push(PlacedChild {
            box_id: cap_id,
            x: cap_x,
            y: cap_y,
            fragment: Arc::new(cap_frag),
        });
        *cursor_y = cap_y + h + cap_edges.margin[2];
    }
}

fn resolve_caption_offset_x(
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    cap_w: f32,
    container_w: f32,
) -> f32 {
    let auto_l = style.margin_auto.left;
    let auto_r = style.margin_auto.right;
    let rem = (container_w - cap_w - edges.margin[3] - edges.margin[1]).max(0.0);
    match (auto_l, auto_r) {
        (true, true) => edges.margin[3] + rem * 0.5,
        (true, false) => edges.margin[3] + rem,
        _ => edges.margin[3],
    }
}

pub(super) fn collect_table_parts(
    tree: &BoxTree,
    table_id: BoxId,
    table_style: &ComputedStyle,
    styles: &StyleMap,
    default_style: &ComputedStyle,
) -> TableParts {
    let mut top_captions = Vec::new();
    let mut bottom_captions = Vec::new();
    let mut header_rows: Vec<(Option<BoxId>, BoxId)> = Vec::new();
    let mut body_rows: Vec<(Option<BoxId>, BoxId)> = Vec::new();
    let mut footer_rows: Vec<(Option<BoxId>, BoxId)> = Vec::new();
    let mut loose_cells: Vec<BoxId> = Vec::new();

    for &cid in tree.children(table_id) {
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        let cstyle = tree.node_style(cnode, styles, default_style);
        match cnode.kind {
            BoxKind::TableCaption => {
                let side = if cstyle.table_props.caption_side != CaptionSide::Top {
                    cstyle.table_props.caption_side
                } else {
                    table_style.table_props.caption_side
                };
                if side == CaptionSide::Bottom {
                    bottom_captions.push(cid);
                } else {
                    top_captions.push(cid);
                }
            }
            BoxKind::TableSection => {
                let sec_kind = tree.table_section_kind(cid);
                let target = match sec_kind {
                    TableSectionKind::Header => &mut header_rows,
                    TableSectionKind::Body => &mut body_rows,
                    TableSectionKind::Footer => &mut footer_rows,
                };
                for &rid in tree.children(cid) {
                    if tree.get(rid).is_some_and(|n| n.kind == BoxKind::TableRow) {
                        target.push((Some(cid), rid));
                    }
                }
            }
            BoxKind::TableRow => body_rows.push((None, cid)),
            BoxKind::TableCell if !is_anon_col_only_cell(tree, cid, styles, default_style) => {
                loose_cells.push(cid);
            }
            _ => {}
        }
    }

    let ordered_rows: Vec<(Option<BoxId>, Option<BoxId>, Vec<BoxId>)> = header_rows
        .into_iter()
        .chain(body_rows)
        .chain(footer_rows)
        .filter_map(|(sec, rid)| {
            let is_anon_row = tree.get(rid).is_some_and(|n| n.dom_slot.is_none());
            let cell_ids: Vec<BoxId> = tree
                .children(rid)
                .iter()
                .copied()
                .filter(|&id| {
                    tree.get(id).is_some_and(|n| n.kind == BoxKind::TableCell)
                        && !is_anon_col_only_cell(tree, id, styles, default_style)
                })
                .collect();
            if is_anon_row && cell_ids.is_empty() {
                None
            } else {
                Some((sec, Some(rid), cell_ids))
            }
        })
        .chain((!loose_cells.is_empty()).then_some((None, None, loose_cells)))
        .collect();

    let (rows, cells, num_cols) = build_occupancy_grid(tree, ordered_rows, styles, default_style);
    TableParts {
        top_captions,
        bottom_captions,
        rows,
        cells,
        num_cols,
    }
}

pub(super) fn is_col_or_group(t: &BoxTree, id: BoxId, s: &StyleMap, d: &ComputedStyle) -> bool {
    let is_replaced = t.get(id).is_some_and(|n| {
        n.kind == BoxKind::Replaced
            || n.formatting_context == super::tree::FormattingContext::Replaced
    });
    !is_replaced
        && matches!(
            t.box_style_of(id, s, d).display_computed.as_deref(),
            Some("table-column" | "table-column-group")
        )
}

pub(super) fn is_anon_col_only_cell(
    t: &BoxTree,
    cid: BoxId,
    s: &StyleMap,
    d: &ComputedStyle,
) -> bool {
    if !t
        .get(cid)
        .is_some_and(|n| n.kind == BoxKind::TableCell && n.dom_slot.is_none())
    {
        return false;
    }
    let mut saw_col = false;
    for &gcid in t.children(cid) {
        let Some(gn) = t.get(gcid) else { continue };
        if gn.kind == BoxKind::Text
            && gn
                .text
                .as_deref()
                .is_some_and(|x| x.chars().all(char::is_whitespace))
        {
            continue;
        }
        if !is_col_or_group(t, gcid, s, d) {
            return false;
        }
        saw_col = true;
    }
    saw_col
}

fn build_occupancy_grid(
    tree: &BoxTree,
    ordered_rows: Vec<(Option<BoxId>, Option<BoxId>, Vec<BoxId>)>,
    styles: &StyleMap,
    default_style: &ComputedStyle,
) -> (Vec<GridRow>, Vec<GridCell>, usize) {
    let mut occupied: Vec<Vec<bool>> = Vec::with_capacity(ordered_rows.len());
    let mut rows = Vec::with_capacity(ordered_rows.len());
    let mut cells = Vec::new();
    let mut num_cols = 0usize;

    for (r_idx, (sec_box, row_box, cell_ids)) in ordered_rows.into_iter().enumerate() {
        while occupied.len() <= r_idx {
            occupied.push(Vec::new());
        }
        let mut col = 0usize;
        let mut cell_indices = Vec::with_capacity(cell_ids.len());
        for cid in cell_ids {
            while occupied[r_idx].get(col).copied().unwrap_or(false) {
                col += 1;
            }
            let meta = tree.table_cell_meta(cid);
            let colspan = meta.colspan.max(1) as usize;
            let rowspan = meta.rowspan.max(1) as usize;
            while occupied.len() < r_idx + rowspan {
                occupied.push(Vec::new());
            }
            for row_vec in &mut occupied[r_idx..r_idx + rowspan] {
                if row_vec.len() < col + colspan {
                    row_vec.resize(col + colspan, false);
                }
                for slot in &mut row_vec[col..col + colspan] {
                    *slot = true;
                }
            }
            let cstyle = tree.box_style_of(cid, styles, default_style);
            let idx = cells.len();
            cells.push(GridCell {
                box_id: cid,
                row: r_idx,
                col,
                rowspan,
                colspan,
                pref_width: cstyle.width,
                min_w: 0.0,
                max_w: 0.0,
            });
            cell_indices.push(idx);
            col += colspan;
            num_cols = num_cols.max(col);
        }
        rows.push(GridRow {
            row_box,
            section_box: sec_box,
            cell_indices,
        });
    }
    (rows, cells, num_cols)
}

#[allow(clippy::too_many_arguments)]
fn layout_grid_rows(
    tree: &BoxTree,
    parts: &TableParts,
    col_widths: &[f32],
    origin_x: f32,
    origin_y: f32,
    gap_h: f32,
    gap_v: f32,
    target_grid_h: Option<f32>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> (f32, Vec<PlacedChild>, f32) {
    let num_rows = parts.rows.len();
    if num_rows == 0 {
        return (0.0, Vec::new(), origin_x);
    }

    // Column left offsets relative to table content origin.
    let mut col_x = Vec::with_capacity(col_widths.len());
    let mut cx = gap_h;
    for &cw in col_widths {
        col_x.push(cx);
        cx += cw + gap_h;
    }

    // Lay out every cell at its spanned column width.
    let mut cell_frags: Vec<Fragment> = Vec::with_capacity(parts.cells.len());
    let mut row_heights = vec![0.0f32; num_rows];
    let mut row_fixed = vec![false; num_rows];
    let default_style = ComputedStyle::default();
    let inner_grid_h = target_grid_h.map(|h| (h - gap_v * (num_rows + 1) as f32).max(0.0));
    for (r_idx, grid_row) in parts.rows.iter().enumerate() {
        let Some(row_box_id) = grid_row.row_box else {
            continue;
        };
        let rstyle = tree.box_style_of(row_box_id, styles, &default_style);
        if let Some(h) = resolve_row_height_hint(rstyle.height, space) {
            row_heights[r_idx] = row_heights[r_idx].max(h);
            row_fixed[r_idx] = true;
        }
        if let Some(mh) = resolve_row_height_hint(rstyle.min_height, space) {
            row_heights[r_idx] = row_heights[r_idx].max(mh);
        }
    }

    for cell in &parts.cells {
        let end = (cell.col + cell.colspan).min(col_widths.len());
        let span = end.saturating_sub(cell.col);
        let cell_w =
            col_widths[cell.col..end].iter().sum::<f32>() + gap_h * span.saturating_sub(1) as f32;
        let mut local_floats = FloatSpace::new();
        let mut ignored_oof = Vec::new();
        let frag = layout_block_box_with_memo(
            tree,
            cell.box_id,
            styles,
            space.for_child(cell_w, None),
            &mut local_floats,
            fonts,
            &mut ignored_oof,
            memo,
        );
        if cell.rowspan == 1 && cell.row < num_rows {
            row_heights[cell.row] = row_heights[cell.row].max(frag.height);
            let cstyle = tree.box_style_of(cell.box_id, styles, &default_style);
            if let Some(gh) = inner_grid_h
                && let Some(ph) = resolve_cell_pct_h(cstyle, gh, space)
            {
                row_heights[cell.row] = row_heights[cell.row].max(ph);
            }
        }
        cell_frags.push(frag);
    }

    distribute_row_heights(
        &parts.cells,
        &cell_frags,
        &mut row_heights,
        &row_fixed,
        gap_v,
        target_grid_h,
    );

    // Compute row top coordinates.
    let mut row_y = Vec::with_capacity(num_rows);
    let mut ry = gap_v;
    for &rh in &row_heights {
        row_y.push(ry);
        ry += rh + gap_v;
    }
    let total_grid_h = ry.max(0.0);
    let total_grid_w = cx.max(0.0);

    let (placed_top, overflow_w) = emit_placed_rows(
        tree,
        parts,
        col_widths,
        &col_x,
        &row_y,
        &row_heights,
        cell_frags,
        origin_x,
        origin_y,
        gap_h,
        gap_v,
        total_grid_w,
        styles,
    );
    (total_grid_h, placed_top, overflow_w)
}

#[allow(clippy::too_many_arguments)]
fn emit_placed_rows(
    tree: &BoxTree,
    parts: &TableParts,
    col_widths: &[f32],
    col_x: &[f32],
    row_y: &[f32],
    row_heights: &[f32],
    cell_frags: Vec<Fragment>,
    origin_x: f32,
    origin_y: f32,
    gap_h: f32,
    gap_v: f32,
    total_grid_w: f32,
    styles: &StyleMap,
) -> (Vec<PlacedChild>, f32) {
    let default_style = ComputedStyle::default();
    let num_rows = parts.rows.len();
    let mut placed_top = Vec::new();
    let mut overflow_w = origin_x + total_grid_w;
    let mut cell_frags_opt: Vec<Option<Fragment>> = cell_frags.into_iter().map(Some).collect();

    for (r_idx, grid_row) in parts.rows.iter().enumerate() {
        let mut row_children = Vec::with_capacity(grid_row.cell_indices.len());
        let r_top = row_y[r_idx];
        let r_h = row_heights[r_idx];
        for &ci in &grid_row.cell_indices {
            let cell = &parts.cells[ci];
            let Some(mut frag) = cell_frags_opt[ci].take() else {
                continue;
            };
            let end_r = (cell.row + cell.rowspan).min(num_rows);
            let span_h = row_heights[cell.row..end_r].iter().sum::<f32>()
                + gap_v * end_r.saturating_sub(cell.row).saturating_sub(1) as f32;
            let cstyle = tree.box_style_of(cell.box_id, styles, &default_style);
            let align_dy = match cstyle.vertical_align {
                VerticalAlign::Top | VerticalAlign::TextTop => 0.0,
                VerticalAlign::Bottom | VerticalAlign::TextBottom => {
                    (span_h - frag.height).max(0.0)
                }
                VerticalAlign::Middle | VerticalAlign::Baseline => {
                    ((span_h - frag.height) * 0.5).max(0.0)
                }
                _ => 0.0,
            };
            if align_dy > 0.0 {
                for ch in &mut frag.children {
                    ch.y += align_dy;
                }
                for run in &mut frag.inline_runs {
                    run.y += align_dy;
                }
                for ifrag in &mut frag.inline_fragments {
                    ifrag.rect.y += align_dy;
                }
            }
            let end_c = (cell.col + cell.colspan).min(col_widths.len());
            let span_c = end_c.saturating_sub(cell.col);
            let cell_w = col_widths[cell.col..end_c].iter().sum::<f32>()
                + gap_h * span_c.saturating_sub(1) as f32;
            frag.width = cell_w;
            frag.height = span_h;
            let cell_x = col_x.get(cell.col).copied().unwrap_or(0.0);
            overflow_w = overflow_w.max(origin_x + cell_x + frag.overflow_width.max(frag.width));
            row_children.push(PlacedChild {
                box_id: cell.box_id,
                x: cell_x,
                y: 0.0,
                fragment: Arc::new(frag),
            });
        }
        if let Some(sec_box_id) = grid_row.section_box {
            push_row_in_section(
                &mut placed_top,
                sec_box_id,
                grid_row.row_box,
                row_children,
                origin_x,
                origin_y,
                r_top,
                r_h,
                total_grid_w,
            );
        } else if let Some(row_box_id) = grid_row.row_box {
            placed_top.push(PlacedChild {
                box_id: row_box_id,
                x: origin_x,
                y: origin_y + r_top,
                fragment: Arc::new(Fragment {
                    width: total_grid_w,
                    height: r_h,
                    overflow_width: total_grid_w,
                    overflow_height: r_h,
                    children: row_children,
                    ..Fragment::default()
                }),
            });
        } else {
            for mut ch in row_children {
                ch.x += origin_x;
                ch.y += origin_y + r_top;
                placed_top.push(ch);
            }
        }
    }
    (placed_top, overflow_w)
}

#[allow(clippy::too_many_arguments)]
fn push_row_in_section(
    placed_top: &mut Vec<PlacedChild>,
    sec_box_id: BoxId,
    row_box: Option<BoxId>,
    row_children: Vec<PlacedChild>,
    origin_x: f32,
    origin_y: f32,
    r_top: f32,
    r_h: f32,
    total_grid_w: f32,
) {
    let row_placed = if let Some(row_box_id) = row_box {
        vec![PlacedChild {
            box_id: row_box_id,
            x: 0.0,
            y: r_top,
            fragment: Arc::new(Fragment {
                width: total_grid_w,
                height: r_h,
                overflow_width: total_grid_w,
                overflow_height: r_h,
                children: row_children,
                ..Fragment::default()
            }),
        }]
    } else {
        row_children
            .into_iter()
            .map(|mut ch| {
                ch.y += r_top;
                ch
            })
            .collect()
    };
    if let Some(sec) = placed_top
        .last_mut()
        .filter(|p: &&mut PlacedChild| p.box_id == sec_box_id)
    {
        let sec_top = sec.y - origin_y;
        let sec_bottom = (r_top + r_h).max(sec_top + sec.fragment.height);
        let sec_frag = Arc::make_mut(&mut sec.fragment);
        sec_frag.height = (sec_bottom - sec_top).max(0.0);
        sec_frag.overflow_height = sec_frag.height;
        for mut ch in row_placed {
            ch.y -= sec_top;
            sec_frag.children.push(ch);
        }
    } else {
        let sec_children: Vec<PlacedChild> = row_placed
            .into_iter()
            .map(|mut ch| {
                ch.y -= r_top;
                ch
            })
            .collect();
        placed_top.push(PlacedChild {
            box_id: sec_box_id,
            x: origin_x,
            y: origin_y + r_top,
            fragment: Arc::new(Fragment {
                width: total_grid_w,
                height: r_h,
                overflow_width: total_grid_w,
                overflow_height: r_h,
                children: sec_children,
                ..Fragment::default()
            }),
        });
    }
}

pub(super) fn table_border_gaps(style: &ComputedStyle) -> (f32, f32) {
    if style.table_props.border_collapse == BorderCollapse::Collapse {
        (0.0, 0.0)
    } else {
        (
            style.table_props.border_spacing.horizontal.max(0.0),
            style.table_props.border_spacing.vertical.max(0.0),
        )
    }
}
