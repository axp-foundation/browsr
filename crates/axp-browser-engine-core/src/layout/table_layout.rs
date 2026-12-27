//! CSS 2.1 / CSS Tables Level 3 layout computation over `SlabDom` and `StyleMap`.

#![allow(dead_code)]

use crate::css::{
    BorderCollapse, BorderSides, CaptionSide, ComputedStyle, Length, StyleMap, TableStyleProps,
};
use crate::dom::{NodeSlot, SlabDom};

use super::table_helpers::{
    fallback_height_attr, is_cell_empty, is_hidden, is_ignorable_text, parse_rowspan, parse_span,
    resolve_table_borders, transpose_result,
};
pub(super) use super::table_sizing::match_section_for;
use super::table_sizing::{
    build_cell_placements, build_col_placements, build_row_placements, caption_min_width,
    cell_borders, clean_pos, compute_row_heights, is_caption_node, is_cell_node, is_col_node,
    is_colgroup_node, is_row_node, layout_captions, prefix_positions, resolve_columns,
    resolve_length_px, widen_columns,
};
use super::tree::Rect;

pub(super) const MAX_TABLE_SPAN: usize = 1000;

/// Intrinsic content measurements for a table cell or caption in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TableIntrinsicSize {
    /// Minimum content width (longest unbreakable unit).
    pub min_width: f32,
    /// Maximum content width (unwrapped single line).
    pub max_width: f32,
    /// Intrinsic height when laid out at the measured width.
    pub height: f32,
}

/// Row-group section matching CSS 2.1 visual table order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableSection {
    /// `<thead>` row group (rendered first).
    Header,
    /// `<tbody>` or anonymous row group.
    Body,
    /// `<tfoot>` row group (rendered last).
    Footer,
}

/// Placed `<caption>` box in table-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableCaptionPlacement {
    /// DOM slot index of the `<caption>` element.
    pub slot_index: u32,
    /// Placement side (`top` or `bottom`).
    pub side: CaptionSide,
    /// Border-box bounds relative to table wrapper origin `(0, 0)`.
    pub rect: Rect,
}

/// Placed table row in table-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableRowPlacement {
    /// DOM slot index of the `<tr>` element (`None` for anonymous rows).
    pub slot_index: Option<u32>,
    /// 0-based visual row index (`thead` -> `tbody` -> `tfoot`).
    pub row_index: usize,
    /// Owning row-group section.
    pub section: TableSection,
    /// Border-box bounds relative to table wrapper origin `(0, 0)`.
    pub rect: Rect,
}

/// Placed table cell with grid coordinates, spans, and final bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableCellPlacement {
    /// DOM slot index of the cell element (`None` for anonymous cells).
    pub slot_index: Option<u32>,
    /// 0-based starting row index.
    pub row: usize,
    /// 0-based starting column index.
    pub col: usize,
    /// Effective horizontal span (`>= 1`).
    pub colspan: usize,
    /// Effective vertical span (`>= 1`, clamped to the row group).
    pub rowspan: usize,
    /// Border-box bounds relative to table wrapper origin `(0, 0)`.
    pub rect: Rect,
    /// Resolved border widths `[top, right, bottom, left]` (halved when collapsed).
    pub border_widths: [f32; 4],
    /// Whether the cell has no visible content (`empty-cells: hide`).
    pub is_empty: bool,
    /// Whether this cell paints its background and borders.
    pub paint_box: bool,
    /// Whether this cell belongs to `<thead>`.
    pub in_header: bool,
    /// Whether this cell belongs to `<tfoot>`.
    pub in_footer: bool,
}

/// Placed table column or column-group box in table-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableColPlacement {
    /// DOM slot index of the `<col>` or `<colgroup>` element.
    pub slot_index: u32,
    /// 0-based starting column index.
    pub col_start: usize,
    /// Effective horizontal column span (`>= 1`).
    pub span: usize,
    /// Border-box bounds relative to table wrapper origin `(0, 0)`.
    pub rect: Rect,
}

/// Complete CSS 2.1 / CSS Tables 3 layout result for a `<table>` element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableLayoutResult {
    /// Number of grid columns.
    pub col_count: usize,
    /// Number of grid rows.
    pub row_count: usize,
    /// Computed column widths in CSS pixels (excluding `border-spacing`).
    pub col_widths: Vec<f32>,
    /// Computed row heights in CSS pixels (excluding `border-spacing`).
    pub row_heights: Vec<f32>,
    /// Bounds of the table grid box (excluding captions).
    pub grid_rect: Rect,
    /// Total table wrapper width in CSS pixels.
    pub total_width: f32,
    /// Total table wrapper height in CSS pixels (including captions).
    pub total_height: f32,
    /// Placed captions (`top` first, `bottom` last).
    pub captions: Vec<TableCaptionPlacement>,
    /// Placed column groups in DOM order.
    pub colgroups: Vec<TableColPlacement>,
    /// Placed columns in DOM order.
    pub cols: Vec<TableColPlacement>,
    /// Placed rows in visual order.
    pub rows: Vec<TableRowPlacement>,
    /// Placed cells in visual row/column order.
    pub cells: Vec<TableCellPlacement>,
    /// Resolved outer table border widths `[top, right, bottom, left]`.
    pub outer_border: [f32; 4],
}

#[derive(Clone)]
pub(super) struct RawCell {
    pub(super) slot_index: Option<u32>,
    pub(super) colspan: usize,
    rowspan_attr: usize,
    pub(super) style_width: Length,
    pub(super) style_height: Length,
    pub(super) border_box_sizing: bool,
    pub(super) padding: [f32; 4],
    pub(super) borders: BorderSides,
    pub(super) is_empty: bool,
}
struct RawRow {
    slot_index: Option<u32>,
    style_height: Length,
    cells: Vec<RawCell>,
}
struct RawRowGroup {
    section: TableSection,
    rows: Vec<RawRow>,
}
pub(super) struct PlacedCell {
    pub(super) raw: RawCell,
    pub(super) row: usize,
    pub(super) col: usize,
    pub(super) rowspan: usize,
    pub(super) used_borders: [f32; 4],
    pub(super) section: TableSection,
}
pub(super) struct PlacedRow {
    pub(super) slot_index: Option<u32>,
    pub(super) row_index: usize,
    pub(super) section: TableSection,
    pub(super) style_height: Length,
}
pub(super) struct RawCaption {
    pub(super) slot_index: u32,
    pub(super) side: CaptionSide,
    pub(super) width: Length,
    pub(super) height: Length,
    pub(super) margins: [f32; 4],
    pub(super) margin_left_auto: bool,
    pub(super) margin_right_auto: bool,
}
pub(super) struct RawCol {
    pub(super) slot_index: u32,
    pub(super) col_start: usize,
    pub(super) span: usize,
}
#[derive(Default)]
struct TableParts {
    captions: Vec<RawCaption>,
    col_widths: Vec<Length>,
    colgroups: Vec<RawCol>,
    cols: Vec<RawCol>,
    groups: Vec<RawRowGroup>,
}
pub(super) struct GridGeometry {
    pub(super) h_space: f32,
    pub(super) v_space: f32,
    pub(super) gaps_y: f32,
    pub(super) collapse: bool,
    pub(super) outer: [f32; 4],
    pub(super) pad: [f32; 4],
    gaps_x: f32,
}

/// Compute CSS 2.1 / CSS Tables 3 layout for the table element at `table_slot`.
///
/// `measure_node` returns `(min_width, max_width, height)` for a cell or caption
/// slot given an optional resolved content width (`None` for width pass).
#[must_use]
pub fn compute_table_layout(
    dom: &SlabDom,
    styles: &StyleMap,
    table_slot: u32,
    available_width: f32,
    props: TableStyleProps,
    measure_node: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> TableLayoutResult {
    compute_table_layout_with_basis(
        dom,
        styles,
        table_slot,
        available_width,
        None,
        None,
        props,
        measure_node,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_table_layout_with_basis(
    dom: &SlabDom,
    styles: &StyleMap,
    table_slot: u32,
    available_width: f32,
    explicit_w_override: Option<f32>,
    explicit_h_override: Option<f32>,
    props: TableStyleProps,
    measure_node: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> TableLayoutResult {
    let default_style = ComputedStyle::default();
    let table_style = styles.get(&table_slot).unwrap_or(&default_style);
    let vertical = table_style.writing_mode.is_vertical();
    let table_zoom = super::table_bridge::style_zoom(Some(table_style));
    let parts = collect_table_parts(
        dom,
        styles,
        table_slot,
        props.caption_side,
        table_zoom,
        vertical,
    );
    let (rows, mut cells, col_count) = place_occupancy_grid(&parts.groups);
    let geom = build_geometry(table_style, &mut cells, rows.len(), col_count, props);
    let scaled_measure = |s, w| super::table_bridge::measure_zoomed(measure_node, table_zoom, s, w);

    let (ov_w, ov_h) = if vertical {
        (explicit_h_override, explicit_w_override)
    } else {
        (explicit_w_override, explicit_h_override)
    };
    let (tbl_w_len, tbl_h_len) = if vertical {
        (table_style.height, table_style.width)
    } else {
        (table_style.width, table_style.height)
    };
    let explicit_w = ov_w.or_else(|| resolve_length_px(tbl_w_len, available_width));
    let explicit_h = ov_h.or_else(|| resolve_length_px(tbl_h_len, 0.0));
    let avail_cols_w =
        (explicit_w.unwrap_or_else(|| clean_pos(available_width)) - geom.gaps_x).max(0.0);
    let col_widths = resolve_columns(
        col_count,
        avail_cols_w,
        explicit_w.is_some(),
        &parts.col_widths,
        &cells,
        &geom,
        props.table_layout,
        &scaled_measure,
    );
    let row_heights = compute_row_heights(
        &rows,
        &cells,
        &col_widths,
        &geom,
        explicit_h,
        &scaled_measure,
    );

    assemble_table_result(
        col_count,
        &parts,
        &rows,
        &cells,
        col_widths,
        row_heights,
        &geom,
        props,
        explicit_w.is_some(),
        vertical,
        &scaled_measure,
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble_table_result(
    col_count: usize,
    parts: &TableParts,
    rows: &[PlacedRow],
    cells: &[PlacedCell],
    col_widths: Vec<f32>,
    row_heights: Vec<f32>,
    geom: &GridGeometry,
    props: TableStyleProps,
    has_explicit_w: bool,
    vertical: bool,
    scaled_measure: &dyn Fn(u32, Option<f32>) -> TableIntrinsicSize,
) -> TableLayoutResult {
    let raw_grid_w = col_widths.iter().copied().sum::<f32>() + geom.gaps_x;
    let cap_min_w = parts
        .captions
        .iter()
        .map(|cap| caption_min_width(cap, scaled_measure))
        .fold(0.0_f32, f32::max);
    let grid_w = if has_explicit_w {
        raw_grid_w
    } else {
        raw_grid_w.max(cap_min_w)
    };
    let col_widths = widen_columns(col_widths, grid_w - raw_grid_w);
    let (pad_x, pad_y) = if geom.collapse {
        (0.0, 0.0)
    } else {
        (geom.pad[3] + geom.h_space, geom.pad[0] + geom.v_space)
    };
    let col_x = prefix_positions(&col_widths, geom.outer[3] + pad_x, geom.h_space);
    let grid_h = row_heights.iter().copied().sum::<f32>() + geom.gaps_y;
    let (captions, grid_y, total_height) =
        layout_captions(&parts.captions, grid_w, grid_h, scaled_measure);
    let row_y = prefix_positions(&row_heights, grid_y + geom.outer[0] + pad_y, geom.v_space);

    let mut result = TableLayoutResult {
        col_count,
        row_count: rows.len(),
        rows: build_row_placements(rows, &row_y, &row_heights, grid_w, geom),
        cells: build_cell_placements(
            cells,
            &col_x,
            &col_widths,
            &row_y,
            &row_heights,
            geom,
            props,
        ),
        colgroups: build_col_placements(
            &parts.colgroups,
            &col_x,
            &col_widths,
            grid_y,
            grid_h,
            geom,
            pad_x,
            pad_y,
        ),
        cols: build_col_placements(
            &parts.cols,
            &col_x,
            &col_widths,
            grid_y,
            grid_h,
            geom,
            pad_x,
            pad_y,
        ),
        col_widths,
        row_heights,
        grid_rect: Rect {
            x: 0.0,
            y: grid_y,
            width: grid_w,
            height: grid_h,
        },
        total_width: grid_w,
        total_height,
        captions,
        outer_border: geom.outer,
    };
    if vertical {
        transpose_result(&mut result);
    }
    result
}

fn build_geometry(
    ts: &ComputedStyle,
    cells: &mut [PlacedCell],
    rc: usize,
    cc: usize,
    props: TableStyleProps,
) -> GridGeometry {
    let collapse = props.border_collapse == BorderCollapse::Collapse;
    let h_space = if collapse {
        0.0
    } else {
        clean_pos(props.border_spacing.horizontal)
    };
    let v_space = if collapse {
        0.0
    } else {
        clean_pos(props.border_spacing.vertical)
    };
    let outer = resolve_table_borders(ts, cells, rc, cc, collapse);
    let p = ts.padding;
    let pad = [
        clean_pos(p.top),
        clean_pos(p.right),
        clean_pos(p.bottom),
        clean_pos(p.left),
    ];
    let (gaps_x, gaps_y) = if collapse {
        (outer[1] + outer[3], outer[0] + outer[2])
    } else {
        let sx = if cc == 0 {
            0.0
        } else {
            (cc as f32 + 1.0) * h_space
        };
        let sy = if rc == 0 {
            0.0
        } else {
            (rc as f32 + 1.0) * v_space
        };
        (
            sx + outer[1] + outer[3] + pad[1] + pad[3],
            sy + outer[0] + outer[2] + pad[0] + pad[2],
        )
    };
    GridGeometry {
        collapse,
        h_space,
        v_space,
        outer,
        pad,
        gaps_x,
        gaps_y,
    }
}

fn collect_table_parts(
    dom: &SlabDom,
    styles: &StyleMap,
    table_slot: u32,
    side: CaptionSide,
    table_zoom: f32,
    vertical: bool,
) -> TableParts {
    let mut parts = TableParts::default();
    let Some(table) = dom.get(table_slot) else {
        return parts;
    };
    let (mut heads, mut bodies, mut foots) = (Vec::new(), Vec::new(), Vec::new());
    let (mut anon_rows, mut anon_cells) = (Vec::new(), Vec::new());
    for &cid in &table.children {
        let Some(ch) = dom.get(cid).filter(|n| !is_hidden(n, styles)) else {
            continue;
        };
        let tag = ch.tag().unwrap_or("");
        let cst = styles.get(&cid);
        if is_caption_node(tag, cst) {
            flush_anon(&mut anon_cells, &mut anon_rows, &mut bodies);
            let cap_side = cst.map_or(side, |s| s.table_props.caption_side);
            let (margins, ml_auto, mr_auto) = cst.map_or(([0.0; 4], false, false), |s| {
                (
                    [
                        clean_pos(s.margin.top),
                        clean_pos(s.margin.right),
                        clean_pos(s.margin.bottom),
                        clean_pos(s.margin.left),
                    ],
                    s.margin_auto.left,
                    s.margin_auto.right,
                )
            });
            parts.captions.push(RawCaption {
                slot_index: cid,
                side: cap_side,
                width: cst.map_or(Length::Auto, |s| s.width),
                height: cst.map_or(Length::Auto, |s| s.height),
                margins,
                margin_left_auto: ml_auto,
                margin_right_auto: mr_auto,
            });
        } else if is_colgroup_node(tag, cst) {
            collect_colgroup(dom, styles, ch, table_zoom, &mut parts);
        } else if is_col_node(tag, cst) {
            let start = parts.col_widths.len();
            let span = push_col_widths(ch, cst, table_zoom, &mut parts.col_widths);
            parts.cols.push(RawCol {
                slot_index: cid,
                col_start: start,
                span,
            });
        } else if let Some(sec) = match_section_for(tag, cst) {
            flush_anon(&mut anon_cells, &mut anon_rows, &mut bodies);
            let grp = collect_row_group(dom, styles, cid, sec, vertical);
            match sec {
                TableSection::Header => heads.push(grp),
                TableSection::Body => bodies.push(grp),
                TableSection::Footer => foots.push(grp),
            }
        } else if is_row_node(ch, cst.map(|s| s.display)) {
            flush_cells(&mut anon_cells, &mut anon_rows);
            anon_rows.push(collect_row(dom, styles, cid, vertical));
        } else if !is_ignorable_text(ch) {
            let anon = !is_cell_node(ch, cst.map(|s| s.display));
            anon_cells.push(make_cell(dom, styles, cid, ch, anon, vertical));
        }
    }
    flush_anon(&mut anon_cells, &mut anon_rows, &mut bodies);
    parts.groups.extend(heads);
    parts.groups.extend(bodies);
    parts.groups.extend(foots);
    parts
}

fn collect_colgroup(
    dom: &SlabDom,
    styles: &StyleMap,
    grp: &NodeSlot,
    tz: f32,
    parts: &mut TableParts,
) {
    let grp_start = parts.col_widths.len();
    let gz = tz * super::table_bridge::style_zoom(styles.get(&grp.slot_index));
    let mut saw_col = false;
    for &cid in &grp.children {
        if let Some(col) = dom.get(cid) {
            let cst = styles.get(&cid);
            if is_col_node(col.tag().unwrap_or(""), cst) {
                saw_col = true;
                let start = parts.col_widths.len();
                let span = push_col_widths(col, cst, gz, &mut parts.col_widths);
                parts.cols.push(RawCol {
                    slot_index: cid,
                    col_start: start,
                    span,
                });
            }
        }
    }
    if !saw_col {
        let _ = push_col_widths(grp, styles.get(&grp.slot_index), tz, &mut parts.col_widths);
    }
    let grp_span = parts.col_widths.len().saturating_sub(grp_start).max(1);
    parts.colgroups.push(RawCol {
        slot_index: grp.slot_index,
        col_start: grp_start,
        span: grp_span,
    });
}

fn push_col_widths(
    slot: &NodeSlot,
    st: Option<&ComputedStyle>,
    pz: f32,
    out: &mut Vec<Length>,
) -> usize {
    let span = parse_span(slot.attr("span"), 1, MAX_TABLE_SPAN);
    let ez = pz * super::table_bridge::style_zoom(st);
    let w = match st.map_or(Length::Auto, |s| s.width) {
        Length::Px(px) if (ez - 1.0).abs() > 1e-6 => Length::Px(px * ez),
        other => other,
    };
    out.extend(std::iter::repeat_n(w, span));
    span
}

fn collect_row_group(
    dom: &SlabDom,
    styles: &StyleMap,
    group_slot: u32,
    section: TableSection,
    vertical: bool,
) -> RawRowGroup {
    let (mut rows, mut anon_cells) = (Vec::new(), Vec::new());
    if let Some(group) = dom.get(group_slot) {
        for &cid in &group.children {
            let Some(ch) = dom.get(cid).filter(|n| !is_hidden(n, styles)) else {
                continue;
            };
            let disp = styles.get(&cid).map(|s| s.display);
            if is_row_node(ch, disp) {
                flush_cells(&mut anon_cells, &mut rows);
                rows.push(collect_row(dom, styles, cid, vertical));
            } else if !is_ignorable_text(ch) {
                anon_cells.push(make_cell(
                    dom,
                    styles,
                    cid,
                    ch,
                    !is_cell_node(ch, disp),
                    vertical,
                ));
            }
        }
    }
    flush_cells(&mut anon_cells, &mut rows);
    RawRowGroup { section, rows }
}

fn collect_row(dom: &SlabDom, styles: &StyleMap, row_slot: u32, vertical: bool) -> RawRow {
    let st = styles.get(&row_slot);
    let row_node = dom.get(row_slot);
    let raw_h = if vertical {
        st.map_or(Length::Auto, |s| s.width)
    } else {
        fallback_height_attr(
            st.map_or(Length::Auto, |s| s.height),
            row_node.and_then(|n| n.attr("height")),
        )
    };
    let mut cells = Vec::new();
    if let Some(row) = row_node {
        for &cid in &row.children {
            let Some(ch) = dom.get(cid).filter(|n| !is_hidden(n, styles)) else {
                continue;
            };
            if !is_ignorable_text(ch) {
                let anon = !is_cell_node(ch, styles.get(&cid).map(|s| s.display));
                cells.push(make_cell(dom, styles, cid, ch, anon, vertical));
            }
        }
    }
    RawRow {
        slot_index: Some(row_slot),
        style_height: raw_h,
        cells,
    }
}

fn make_cell(
    dom: &SlabDom,
    styles: &StyleMap,
    slot: u32,
    node: &NodeSlot,
    anon: bool,
    vertical: bool,
) -> RawCell {
    let st = styles.get(&slot);
    let (colspan, rowspan_attr) = if anon {
        (1, 1)
    } else {
        (
            parse_span(node.attr("colspan"), 1, MAX_TABLE_SPAN),
            parse_rowspan(node.attr("rowspan")),
        )
    };
    let padding = if anon {
        [0.0; 4]
    } else {
        st.map_or([0.0; 4], |s| {
            [
                clean_pos(s.padding.top),
                clean_pos(s.padding.right),
                clean_pos(s.padding.bottom),
                clean_pos(s.padding.left),
            ]
        })
    };
    let is_empty = if anon {
        is_ignorable_text(node) && node.children.is_empty()
    } else {
        is_cell_empty(dom, styles, node)
    };
    let (style_width, style_height) = if anon {
        (Length::Auto, Length::Auto)
    } else if vertical {
        (
            st.map_or(Length::Auto, |s| s.height),
            st.map_or(Length::Auto, |s| s.width),
        )
    } else {
        (
            st.map_or(Length::Auto, |s| s.width),
            fallback_height_attr(st.map_or(Length::Auto, |s| s.height), node.attr("height")),
        )
    };
    RawCell {
        slot_index: Some(slot),
        colspan,
        rowspan_attr,
        style_width,
        style_height,
        border_box_sizing: !anon && st.is_some_and(|s| s.border_box_sizing),
        padding,
        borders: if anon {
            BorderSides::default()
        } else {
            cell_borders(st)
        },
        is_empty,
    }
}

fn flush_cells(cells: &mut Vec<RawCell>, rows: &mut Vec<RawRow>) {
    if !cells.is_empty() {
        rows.push(RawRow {
            slot_index: None,
            style_height: Length::Auto,
            cells: std::mem::take(cells),
        });
    }
}
fn flush_anon(cells: &mut Vec<RawCell>, rows: &mut Vec<RawRow>, groups: &mut Vec<RawRowGroup>) {
    flush_cells(cells, rows);
    if !rows.is_empty() {
        groups.push(RawRowGroup {
            section: TableSection::Body,
            rows: std::mem::take(rows),
        });
    }
}

fn place_occupancy_grid(groups: &[RawRowGroup]) -> (Vec<PlacedRow>, Vec<PlacedCell>, usize) {
    let (mut rows, mut cells, mut col_count) = (Vec::new(), Vec::new(), 0usize);
    for group in groups {
        let (group_rows, group_start) = (group.rows.len(), rows.len());
        let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); group_rows];
        for (lr, raw_row) in group.rows.iter().enumerate() {
            let gr = group_start + lr;
            rows.push(PlacedRow {
                slot_index: raw_row.slot_index,
                row_index: gr,
                section: group.section,
                style_height: raw_row.style_height,
            });
            let mut col = 0usize;
            for raw in &raw_row.cells {
                while occupied
                    .get(lr)
                    .and_then(|r| r.get(col))
                    .copied()
                    .unwrap_or(false)
                {
                    col += 1;
                }
                let rem = group_rows.saturating_sub(lr);
                let rowspan = if raw.rowspan_attr == 0 {
                    rem.max(1)
                } else {
                    raw.rowspan_attr.min(rem).max(1)
                };
                let end_col = col + raw.colspan.max(1);
                for occ_row in occupied.iter_mut().take(lr + rowspan).skip(lr) {
                    if occ_row.len() < end_col {
                        occ_row.resize(end_col, false);
                    }
                    for f in occ_row.iter_mut().take(end_col).skip(col) {
                        *f = true;
                    }
                }
                col_count = col_count.max(end_col);
                cells.push(PlacedCell {
                    raw: raw.clone(),
                    row: gr,
                    col,
                    rowspan,
                    used_borders: raw.borders.used_widths(),
                    section: group.section,
                });
                col = end_col;
            }
        }
    }
    (rows, cells, col_count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{BorderSide, BorderSideStyle, Display, EmptyCells, TableLayoutMode};
    use crate::dom::{NodeKind, parse_html_chunked};

    fn find_first_tag(dom: &SlabDom, tag: &str) -> Option<u32> {
        let mut stack = vec![dom.document_slot()];
        while let Some(id) = stack.pop() {
            let slot = dom.get(id)?;
            if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)) {
                return Some(id);
            }
            stack.extend(slot.children.iter().copied().rev());
        }
        None
    }
    fn collect_tags(dom: &SlabDom, tag: &str) -> Vec<u32> {
        (0..dom.slot_capacity() as u32)
            .filter(|&id| {
                dom.get(id)
                    .and_then(NodeSlot::tag)
                    .is_some_and(|t| t.eq_ignore_ascii_case(tag))
            })
            .collect()
    }
    fn text_of(dom: &SlabDom, slot: u32) -> String {
        let (mut out, mut stack) = (String::new(), vec![slot]);
        while let Some(id) = stack.pop() {
            if let Some(node) = dom.get(id) {
                match &node.kind {
                    NodeKind::Text(t) => out.push_str(t),
                    _ => stack.extend(node.children.iter().copied().rev()),
                }
            }
        }
        out
    }
    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn colspan_rowspan_and_section_order() {
        let html = "<table><tfoot><tr><td>F1</td><td>F2</td></tr></tfoot><tbody><tr><td rowspan=\"2\">R</td><td>B1</td></tr><tr><td>B2</td></tr></tbody><thead><tr><th colspan=\"2\">H</th></tr></thead></table>";
        let dom = parse_html_chunked(html);
        let styles = StyleMap::new();
        let table = find_first_tag(&dom, "table").unwrap();
        let res = compute_table_layout(
            &dom,
            &styles,
            table,
            200.0,
            TableStyleProps::default(),
            &|slot, _| {
                let len = text_of(&dom, slot).len() as f32 * 10.0;
                TableIntrinsicSize {
                    min_width: len,
                    max_width: len,
                    height: 20.0,
                }
            },
        );
        assert_eq!((res.col_count, res.row_count), (2, 4));
        let header = res.cells.iter().find(|c| c.in_header).unwrap();
        assert_eq!((header.row, header.col, header.colspan), (0, 0, 2));
        let spanning = res.cells.iter().find(|c| c.rowspan == 2).unwrap();
        assert_eq!((spanning.row, spanning.col), (1, 0));
        assert!(approx(spanning.rect.height, 40.0));
        let b2 = res
            .cells
            .iter()
            .find(|c| c.slot_index.is_some_and(|s| text_of(&dom, s) == "B2"))
            .unwrap();
        assert_eq!((b2.row, b2.col), (2, 1));
        assert_eq!(res.cells.iter().find(|c| c.in_footer).unwrap().row, 3);
    }

    #[test]
    fn border_spacing_and_empty_cells() {
        let dom = parse_html_chunked(
            "<table><tr><td>A</td><td></td></tr><tr><td>B</td><td>C</td></tr></table>",
        );
        let table = find_first_tag(&dom, "table").unwrap();
        let props = TableStyleProps {
            border_spacing: crate::css::BorderSpacing {
                horizontal: 10.0,
                vertical: 6.0,
            },
            empty_cells: EmptyCells::Hide,
            ..TableStyleProps::default()
        };
        let res = compute_table_layout(&dom, &StyleMap::new(), table, 300.0, props, &|_, _| {
            TableIntrinsicSize {
                min_width: 40.0,
                max_width: 40.0,
                height: 20.0,
            }
        });
        assert!(approx(res.cells[0].rect.x, 10.0) && approx(res.cells[0].rect.y, 6.0));
        assert!(approx(res.cells[1].rect.x, 60.0) && approx(res.cells[2].rect.y, 32.0));
        assert!(!res.cells[1].paint_box && res.cells[0].paint_box);
        assert!(approx(res.grid_rect.width, 110.0) && approx(res.grid_rect.height, 58.0));
    }

    #[test]
    fn border_collapse_merges_widest_and_hidden_wins() {
        let dom = parse_html_chunked("<table><tr><td>A</td><td>B</td><td>C</td></tr></table>");
        let mut styles = StyleMap::new();
        let table = find_first_tag(&dom, "table").unwrap();
        let tds = collect_tags(&dom, "td");
        let mut s_a = ComputedStyle::default();
        s_a.border_sides.right = BorderSide {
            width: 4.0,
            style: BorderSideStyle::Solid,
            color: None,
        };
        let mut s_b = ComputedStyle::default();
        s_b.border_sides.left = BorderSide {
            width: 8.0,
            style: BorderSideStyle::Solid,
            color: None,
        };
        s_b.border_sides.right = BorderSide {
            width: 8.0,
            style: BorderSideStyle::Solid,
            color: None,
        };
        let mut s_c = ComputedStyle::default();
        s_c.border_sides.left = BorderSide {
            width: 2.0,
            style: BorderSideStyle::Hidden,
            color: None,
        };
        styles.insert(tds[0], s_a);
        styles.insert(tds[1], s_b);
        styles.insert(tds[2], s_c);
        let props = TableStyleProps {
            border_collapse: BorderCollapse::Collapse,
            border_spacing: crate::css::BorderSpacing {
                horizontal: 20.0,
                vertical: 20.0,
            },
            ..TableStyleProps::default()
        };
        let res = compute_table_layout(&dom, &styles, table, 300.0, props, &|_, _| {
            TableIntrinsicSize {
                min_width: 50.0,
                max_width: 50.0,
                height: 20.0,
            }
        });
        assert!(
            approx(res.cells[0].border_widths[1], 4.0)
                && approx(res.cells[1].border_widths[3], 4.0)
        );
        assert!(
            approx(res.cells[1].border_widths[1], 0.0)
                && approx(res.cells[2].border_widths[3], 0.0)
        );
        assert!(
            approx(res.cells[0].rect.x, 0.0)
                && approx(res.cells[1].rect.x, res.cells[0].rect.width)
        );
    }

    #[test]
    fn fixed_table_layout_and_caption_sides() {
        let dom = parse_html_chunked(
            "<table><caption>Title</caption><tr><td>A</td><td>B</td><td>C</td></tr></table>",
        );
        let mut styles = StyleMap::new();
        let table = find_first_tag(&dom, "table").unwrap();
        let ts = ComputedStyle {
            width: Length::Px(300.0),
            ..ComputedStyle::default()
        };
        styles.insert(table, ts);
        let first = ComputedStyle {
            width: Length::Px(60.0),
            ..ComputedStyle::default()
        };
        styles.insert(collect_tags(&dom, "td")[0], first);

        let mut props = TableStyleProps {
            table_layout: TableLayoutMode::Fixed,
            caption_side: CaptionSide::Top,
            ..TableStyleProps::default()
        };
        let res = compute_table_layout(&dom, &styles, table, 300.0, props, &|_, _| {
            TableIntrinsicSize {
                min_width: 100.0,
                max_width: 150.0,
                height: 24.0,
            }
        });
        assert!(
            approx(res.col_widths[0], 60.0)
                && approx(res.col_widths[1], 120.0)
                && approx(res.col_widths[2], 120.0)
        );
        assert!(approx(res.captions[0].rect.y, 0.0) && approx(res.grid_rect.y, 24.0));

        props.caption_side = CaptionSide::Bottom;
        let bottom = compute_table_layout(&dom, &styles, table, 300.0, props, &|_, _| {
            TableIntrinsicSize {
                min_width: 40.0,
                max_width: 40.0,
                height: 20.0,
            }
        });
        assert!(
            approx(bottom.grid_rect.y, 0.0)
                && approx(bottom.captions[0].rect.y, 20.0)
                && approx(bottom.total_height, 40.0)
        );
    }

    #[test]
    fn anonymous_rows_and_cells_wrapped() {
        let mut dom = SlabDom::new();
        let doc = dom.document_slot();
        let table = dom.alloc_slot(
            NodeKind::Element {
                tag: "table".to_owned(),
            },
            Vec::new(),
        );
        let td = dom.alloc_slot(
            NodeKind::Element {
                tag: "td".to_owned(),
            },
            Vec::new(),
        );
        let div = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(doc, table);
        dom.append_child(table, td);
        dom.append_child(table, div);
        let res = compute_table_layout(
            &dom,
            &StyleMap::new(),
            table,
            200.0,
            TableStyleProps::default(),
            &|_, _| TableIntrinsicSize {
                min_width: 30.0,
                max_width: 30.0,
                height: 15.0,
            },
        );
        assert_eq!((res.row_count, res.col_count, res.cells.len()), (1, 2, 2));
        assert!(res.rows[0].slot_index.is_none());
    }

    #[test]
    fn td_box_sizing_and_caption_margins_and_side() {
        let dom = parse_html_chunked(
            "<table><caption id=\"c1\">top</caption><caption id=\"c2\">bot</caption><tr><td id=\"a\">A</td><td id=\"b\">B</td></tr></table>",
        );
        let table = find_first_tag(&dom, "table").unwrap();
        let c1 = collect_tags(&dom, "caption")[0];
        let c2 = collect_tags(&dom, "caption")[1];
        let td_a = collect_tags(&dom, "td")[0];
        let td_b = collect_tags(&dom, "td")[1];
        let mut styles = StyleMap::new();
        styles.insert(
            table,
            ComputedStyle {
                // Both cells fit: 100 and 100 plus 40 of padding.
                width: Length::Px(240.0),
                ..ComputedStyle::default()
            },
        );
        let mut c1_style = ComputedStyle {
            width: Length::Percent(50.0),
            margin: crate::css::BoxEdges {
                top: 20.0,
                right: 0.0,
                bottom: 20.0,
                left: 0.0,
            },
            ..ComputedStyle::default()
        };
        c1_style.margin_auto.left = true;
        c1_style.margin_auto.right = true;
        styles.insert(c1, c1_style);
        let mut c2_style = ComputedStyle::default();
        c2_style.table_props.caption_side = CaptionSide::Bottom;
        styles.insert(c2, c2_style);
        let pad = crate::css::BoxEdges {
            top: 20.0,
            right: 20.0,
            bottom: 20.0,
            left: 20.0,
        };
        styles.insert(
            td_a,
            ComputedStyle {
                width: Length::Px(100.0),
                height: Length::Px(100.0),
                border_box_sizing: true,
                padding: pad,
                ..ComputedStyle::default()
            },
        );
        styles.insert(
            td_b,
            ComputedStyle {
                width: Length::Px(100.0),
                border_box_sizing: false,
                padding: pad,
                ..ComputedStyle::default()
            },
        );
        let res = compute_table_layout(
            &dom,
            &styles,
            table,
            500.0,
            TableStyleProps::default(),
            &|_, _| TableIntrinsicSize {
                min_width: 20.0,
                max_width: 20.0,
                height: 30.0,
            },
        );
        assert_eq!(res.captions.len(), 2);
        assert!(approx(res.captions[0].rect.width, 120.0));
        assert!(approx(res.captions[0].rect.x, 60.0));
        assert!(approx(res.captions[0].rect.y, 20.0));
        assert_eq!(res.captions[1].side, CaptionSide::Bottom);
        assert!(approx(res.grid_rect.y, 70.0));
        assert!(approx(res.row_heights[0], 100.0));
    }

    #[test]
    fn auto_layout_percent_cell_and_empty_table_border() {
        let dom = parse_html_chunked("<table><tr><td>50%</td><td>Auto</td></tr></table>");
        let table = find_first_tag(&dom, "table").unwrap();
        let td_a = collect_tags(&dom, "td")[0];
        let td_b = collect_tags(&dom, "td")[1];
        let mut styles = StyleMap::new();
        let pad = crate::css::BoxEdges {
            top: 20.0,
            right: 20.0,
            bottom: 20.0,
            left: 20.0,
        };
        styles.insert(
            td_a,
            ComputedStyle {
                width: Length::Percent(50.0),
                padding: pad,
                ..ComputedStyle::default()
            },
        );
        styles.insert(
            td_b,
            ComputedStyle {
                padding: pad,
                ..ComputedStyle::default()
            },
        );
        let props = TableStyleProps {
            border_spacing: crate::css::BorderSpacing {
                horizontal: 10.0,
                vertical: 10.0,
            },
            ..TableStyleProps::default()
        };
        let res = compute_table_layout(&dom, &styles, table, 1200.0, props, &|s, _| {
            if s == td_a {
                TableIntrinsicSize {
                    min_width: 100.0,
                    max_width: 100.0,
                    height: 20.0,
                }
            } else {
                TableIntrinsicSize {
                    min_width: 20.0,
                    max_width: 20.0,
                    height: 20.0,
                }
            }
        });
        assert!(approx(res.total_width, 310.0));
        assert!(approx(res.cells[0].rect.width, 140.0));
        assert!(approx(res.cells[1].rect.width, 140.0));

        // Empty table with 50px border and 10px border-spacing should be 100px wide (not 110px).
        let empty_dom = parse_html_chunked("<table><caption>c</caption></table>");
        let et = find_first_tag(&empty_dom, "table").unwrap();
        let mut estyles = StyleMap::new();
        estyles.insert(
            et,
            ComputedStyle {
                border_width: 50.0,
                ..ComputedStyle::default()
            },
        );
        let eres = compute_table_layout(&empty_dom, &estyles, et, 800.0, props, &|_, _| {
            TableIntrinsicSize {
                min_width: 50.0,
                max_width: 50.0,
                height: 20.0,
            }
        });
        assert!(approx(eres.total_width, 100.0));
    }

    #[test]
    fn replaced_elements_are_not_table_rows_or_cells() {
        let dom = parse_html_chunked("<table><input><img></table>");
        let inp = collect_tags(&dom, "input")[0];
        let img = collect_tags(&dom, "img")[0];
        assert!(!is_row_node(dom.get(inp).unwrap(), Some(Display::TableRow)));
        assert!(!is_cell_node(
            dom.get(img).unwrap(),
            Some(Display::TableCell)
        ));
    }

    #[test]
    fn abspos_vertical_table_preserves_physical_dimensions() {
        let html = r#"<!doctype html><style>
            body { margin: 0; }
            .cb { position: relative; border: 5px solid black; width: 60px; height: 60px; padding: 5px 7px 11px 13px; }
            .tbl { display: table; position: absolute; width: 50%; height: 50%; left: 0; top: 0; }
            .cell { display: table-cell; }
            .vertical { writing-mode: vertical-lr; }
        </style>
        <div class="cb"><span id="ht" class="tbl"><span id="hc" class="cell">abc</span></span></div>
        <div class="cb vertical"><span id="vt" class="tbl"><span id="vc" class="cell">abc</span></span></div>"#;
        let dom = parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let rect_of = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        for id in ["ht", "hc", "vt", "vc"] {
            let r = rect_of(id);
            assert!(
                approx(r.width, 40.0) && approx(r.height, 38.0),
                "{id}: expected 40x38, got {}x{}",
                r.width,
                r.height
            );
        }
    }
}
