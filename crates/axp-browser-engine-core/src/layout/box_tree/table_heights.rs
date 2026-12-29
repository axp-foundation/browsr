//! Table row-height and percentage cell-height resolution helpers.

use std::sync::Arc;

use crate::css::{ComputedStyle, Length, StyleMap, VerticalAlign, Visibility};

use super::block_fc::resolve_edges;
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::table_fc::{GridCell, GridRow, is_anon_col_only_cell, is_col_or_group};
use super::table_widths::resolve_row_height_hint;
use super::tree::{BoxId, BoxKind, BoxTree};

pub(super) fn resolve_cell_pct_h(
    style: &ComputedStyle,
    base_h: f32,
    space: ConstraintSpace,
) -> Option<f32> {
    let raw = match style.height {
        Length::Percent(pct) => base_h * pct / 100.0,
        Length::Calc { px, pct } if pct.abs() > 0.0 => base_h * pct / 100.0 + px,
        _ => return None,
    };
    let v_bp = if style.border_box_sizing {
        0.0
    } else {
        resolve_edges(style, space).v_bp()
    };
    let total = raw + v_bp;
    (total.is_finite() && total > 0.0).then_some(total)
}

/// Collapsed track geometry returned after zeroing collapsed rows and columns.
pub(super) struct CollapsedTracks {
    pub(super) row_y: Vec<f32>,
    pub(super) total_grid_h: f32,
    pub(super) eff_col_widths: Vec<f32>,
    pub(super) col_x: Vec<f32>,
    pub(super) total_grid_w: f32,
}

/// Return a per-row mask indicating rows collapsed via `visibility: collapse`
/// on either the row box or its enclosing section box.
pub(super) fn collapsed_rows(
    tree: &BoxTree,
    rows: &[GridRow],
    styles: &StyleMap,
    default_style: &ComputedStyle,
) -> Vec<bool> {
    rows.iter()
        .map(|r| {
            let collapsed_id = |id| {
                tree.box_style_of(id, styles, default_style).visibility == Visibility::Collapse
            };
            r.row_box.is_some_and(collapsed_id) || r.section_box.is_some_and(collapsed_id)
        })
        .collect()
}

/// Seed row heights and fixed flags from explicit row `height` and `min-height` hints.
pub(super) fn init_row_heights(
    tree: &BoxTree,
    rows: &[GridRow],
    styles: &StyleMap,
    default_style: &ComputedStyle,
    space: ConstraintSpace,
) -> (Vec<f32>, Vec<bool>) {
    let mut row_heights = vec![0.0f32; rows.len()];
    let mut row_fixed = vec![false; rows.len()];
    for (r_idx, grid_row) in rows.iter().enumerate() {
        let Some(row_box_id) = grid_row.row_box else {
            continue;
        };
        let rstyle = tree.box_style_of(row_box_id, styles, default_style);
        if let Some(h) = resolve_row_height_hint(rstyle.height, space) {
            row_heights[r_idx] = row_heights[r_idx].max(h);
            row_fixed[r_idx] = true;
        }
        if let Some(mh) = resolve_row_height_hint(rstyle.min_height, space) {
            row_heights[r_idx] = row_heights[r_idx].max(mh);
        }
    }
    (row_heights, row_fixed)
}

/// Collapse row/column tracks to zero size and drop their border-spacing gaps.
pub(super) fn finalize_collapsed_tracks(
    row_heights: &mut [f32],
    row_collapsed: &[bool],
    col_widths: &[f32],
    col_collapsed: &[bool],
    gap_h: f32,
    gap_v: f32,
) -> CollapsedTracks {
    // Compute row top coordinates, collapsing rows/row-groups to 0 height and dropping their gap.
    let mut row_y = Vec::with_capacity(row_heights.len());
    let mut ry = gap_v;
    for (r_idx, rh) in row_heights.iter_mut().enumerate() {
        row_y.push(ry);
        if row_collapsed[r_idx] {
            *rh = 0.0;
        } else {
            ry += *rh + gap_v;
        }
    }
    let total_grid_h = ry.max(0.0);

    // Collapse column widths to 0 and drop horizontal border-spacing for collapsed tracks.
    let mut eff_col_widths = col_widths.to_vec();
    let mut col_x = Vec::with_capacity(col_widths.len());
    let mut cx = gap_h;
    for (c_idx, cw) in eff_col_widths.iter_mut().enumerate() {
        col_x.push(cx);
        if col_collapsed.get(c_idx).copied().unwrap_or(false) {
            *cw = 0.0;
        } else {
            cx += *cw + gap_h;
        }
    }
    let total_grid_w = cx.max(0.0);

    CollapsedTracks {
        row_y,
        total_grid_h,
        eff_col_widths,
        col_x,
        total_grid_w,
    }
}

/// Apply spanned column/row dimensions and `vertical-align` offset to a cell fragment.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_cell_span_geometry(
    cell: &GridCell,
    frag: &mut Fragment,
    cstyle: &ComputedStyle,
    num_rows: usize,
    col_widths: &[f32],
    col_collapsed: &[bool],
    row_heights: &[f32],
    row_collapsed: &[bool],
    gap_h: f32,
    gap_v: f32,
) {
    let end_r = (cell.row + cell.rowspan).min(num_rows);
    let vis_r = (cell.row..end_r).filter(|&r| !row_collapsed[r]).count();
    let span_h =
        row_heights[cell.row..end_r].iter().sum::<f32>() + gap_v * vis_r.saturating_sub(1) as f32;
    let align_dy = match cstyle.vertical_align {
        VerticalAlign::Top | VerticalAlign::TextTop => 0.0,
        VerticalAlign::Bottom | VerticalAlign::TextBottom => (span_h - frag.height).max(0.0),
        VerticalAlign::Middle | VerticalAlign::Baseline => ((span_h - frag.height) * 0.5).max(0.0),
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
        if let Some(ref mut b) = frag.baseline {
            *b += align_dy;
        }
        if let Some(ref mut lb) = frag.last_baseline {
            *lb += align_dy;
        }
    }
    let end_c = (cell.col + cell.colspan).min(col_widths.len());
    let vis_c = (cell.col..end_c)
        .filter(|&c| !col_collapsed.get(c).copied().unwrap_or(false))
        .count();
    let cell_w =
        col_widths[cell.col..end_c].iter().sum::<f32>() + gap_h * vis_c.saturating_sub(1) as f32;
    frag.width = cell_w;
    frag.height = span_h;
}

/// Update a row's accumulated `(first_baseline, last_baseline)` from one placed cell fragment.
pub(super) fn record_table_row_baselines(
    frag: &Fragment,
    row_origin_y: f32,
    row_first_bl: &mut Option<f32>,
    row_last_bl: &mut Option<f32>,
) {
    if let Some(b) = frag.baseline {
        let abs_b = row_origin_y + b;
        *row_first_bl = Some(row_first_bl.map_or(abs_b, |cur| cur.max(abs_b)));
    }
    if let Some(lb) = frag.last_baseline.or(frag.baseline) {
        let abs_lb = row_origin_y + lb;
        *row_last_bl = Some(row_last_bl.map_or(abs_lb, |cur| cur.max(abs_lb)));
    }
}

/// Append a laid-out table row directly or inside its enclosing section fragment.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_emitted_row(
    placed_top: &mut Vec<PlacedChild>,
    grid_row: &GridRow,
    row_children: Vec<PlacedChild>,
    origin_x: f32,
    origin_y: f32,
    r_top: f32,
    r_h: f32,
    total_grid_w: f32,
) {
    if let Some(sec_box_id) = grid_row.section_box {
        push_row_in_section(
            placed_top,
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

fn col_placed(
    box_id: BoxId,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    children: Vec<PlacedChild>,
) -> PlacedChild {
    PlacedChild {
        box_id,
        x,
        y,
        fragment: Arc::new(Fragment {
            width: w,
            height: h,
            overflow_width: w,
            overflow_height: h,
            children,
            ..Fragment::default()
        }),
    }
}

fn collect_col_nodes(t: &BoxTree, table_id: BoxId, s: &StyleMap, d: &ComputedStyle) -> Vec<BoxId> {
    let mut out = Vec::new();
    for &cid in t.children(table_id) {
        if is_col_or_group(t, cid, s, d) {
            out.push(cid);
        } else if t
            .get(cid)
            .is_some_and(|n| n.kind == BoxKind::TableRow && n.dom_slot.is_none())
        {
            for &cell in t.children(cid) {
                if is_anon_col_only_cell(t, cell, s, d) {
                    out.extend(
                        t.children(cell)
                            .iter()
                            .copied()
                            .filter(|&g| is_col_or_group(t, g, s, d)),
                    );
                }
            }
        }
    }
    out
}

/// Return a per-column mask indicating columns collapsed via `visibility: collapse`.
pub(super) fn collapsed_columns(
    tree: &BoxTree,
    table_id: BoxId,
    num_cols: usize,
    styles: &StyleMap,
) -> Vec<bool> {
    let default_style = ComputedStyle::default();
    let specs = tree.table_cols(table_id);
    let mut collapsed = vec![false; num_cols];
    let (mut col_idx, mut spec_idx) = (0usize, 0usize);
    let mut mark = |is_col: bool, span: usize| {
        for _ in 0..span {
            if let Some(slot) = collapsed.get_mut(col_idx) {
                *slot = is_col;
            }
            col_idx += 1;
        }
    };
    for cid in collect_col_nodes(tree, table_id, styles, &default_style) {
        let cstyle = tree.box_style_of(cid, styles, &default_style);
        let disp = cstyle.display_computed.as_deref();
        if disp == Some("table-column-group") {
            let grp_vis = cstyle.visibility == Visibility::Collapse;
            let group_cols: Vec<BoxId> = tree
                .children(cid)
                .iter()
                .copied()
                .filter(|&g| {
                    tree.box_style_of(g, styles, &default_style)
                        .display_computed
                        .as_deref()
                        == Some("table-column")
                })
                .collect();
            if group_cols.is_empty() {
                let span = specs.get(spec_idx).map_or(1, |s| s.span.max(1) as usize);
                spec_idx += 1;
                mark(grp_vis, span);
            } else {
                for g in group_cols {
                    let span = specs.get(spec_idx).map_or(1, |s| s.span.max(1) as usize);
                    spec_idx += 1;
                    let col_vis = tree.box_style_of(g, styles, &default_style).visibility
                        == Visibility::Collapse;
                    mark(grp_vis || col_vis, span);
                }
            }
        } else if disp == Some("table-column") {
            let span = specs.get(spec_idx).map_or(1, |s| s.span.max(1) as usize);
            spec_idx += 1;
            mark(cstyle.visibility == Visibility::Collapse, span);
        }
    }
    collapsed
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_table_col_boxes(
    tree: &BoxTree,
    table_id: BoxId,
    col_widths: &[f32],
    col_collapsed: &[bool],
    origin_x: f32,
    origin_y: f32,
    gap_h: f32,
    gap_v: f32,
    total_grid_h: f32,
    styles: &StyleMap,
    out: &mut Vec<PlacedChild>,
) {
    let default_style = ComputedStyle::default();
    let col_h = (total_grid_h - 2.0 * gap_v).max(0.0);
    let col_y = origin_y + gap_v;
    let mut col_idx = 0usize;
    let mut cur_x = origin_x + gap_h;

    for cid in collect_col_nodes(tree, table_id, styles, &default_style) {
        let disp = tree
            .box_style_of(cid, styles, &default_style)
            .display_computed
            .as_deref();
        if disp == Some("table-column-group") {
            let group_cols: Vec<BoxId> = tree
                .children(cid)
                .iter()
                .copied()
                .filter(|&gid| {
                    tree.box_style_of(gid, styles, &default_style)
                        .display_computed
                        .as_deref()
                        == Some("table-column")
                })
                .collect();
            let mut group_w = 0.0f32;
            let mut saw_vis = false;
            let mut group_children = Vec::with_capacity(group_cols.len());
            for col_id in group_cols.iter().copied() {
                let is_col = col_collapsed.get(col_idx).copied().unwrap_or(false);
                if !is_col && saw_vis {
                    group_w += gap_h;
                }
                let cw = if is_col {
                    0.0
                } else {
                    saw_vis = true;
                    col_widths.get(col_idx).copied().unwrap_or(0.0)
                };
                group_children.push(col_placed(col_id, group_w, 0.0, cw, col_h, Vec::new()));
                group_w += cw;
                col_idx += 1;
            }
            if group_cols.is_empty() {
                let is_col = col_collapsed.get(col_idx).copied().unwrap_or(false);
                if !is_col {
                    saw_vis = true;
                    group_w = col_widths.get(col_idx).copied().unwrap_or(0.0);
                }
                col_idx += 1;
            }
            out.push(col_placed(
                cid,
                cur_x,
                col_y,
                group_w,
                col_h,
                group_children,
            ));
            if saw_vis {
                cur_x += group_w + gap_h;
            }
        } else if disp == Some("table-column") {
            let is_col = col_collapsed.get(col_idx).copied().unwrap_or(false);
            let cw = if is_col {
                0.0
            } else {
                col_widths.get(col_idx).copied().unwrap_or(0.0)
            };
            out.push(col_placed(cid, cur_x, col_y, cw, col_h, Vec::new()));
            if !is_col {
                cur_x += cw + gap_h;
            }
            col_idx += 1;
        }
    }
}
