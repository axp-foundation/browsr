//! Pure DOM classification, height-attribute fallback, and writing-mode transpose helpers
//! for table layout.

use crate::css::{ComputedStyle, Display, Length, StyleMap};
use crate::dom::{NodeKind, NodeSlot, SlabDom};

use super::table_layout::{MAX_TABLE_SPAN, PlacedCell, TableLayoutResult, TableSection};
use super::table_sizing::{apply_edge, cell_borders};
use super::tree::Rect;

fn is_replaced_table_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("input")
        || tag.eq_ignore_ascii_case("img")
        || tag.eq_ignore_ascii_case("textarea")
        || tag.eq_ignore_ascii_case("select")
        || tag.eq_ignore_ascii_case("video")
        || tag.eq_ignore_ascii_case("canvas")
        || tag.eq_ignore_ascii_case("iframe")
        || tag.eq_ignore_ascii_case("object")
        || tag.eq_ignore_ascii_case("embed")
}

pub(super) fn is_replaced_table_child(slot: &NodeSlot) -> bool {
    slot.tag().is_some_and(is_replaced_table_tag)
}

pub(super) fn is_row_node(slot: &NodeSlot, d: Option<Display>) -> bool {
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("tr"))
        || (!is_replaced_table_child(slot) && d == Some(Display::TableRow))
}

pub(super) fn is_cell_node(slot: &NodeSlot, d: Option<Display>) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th"))
        || (!is_replaced_table_child(slot) && d == Some(Display::TableCell))
}

pub(super) fn is_caption_node(tag: &str, style: Option<&ComputedStyle>) -> bool {
    tag.eq_ignore_ascii_case("caption")
        || (!is_replaced_table_tag(tag)
            && style
                .and_then(|s| s.display_computed.as_deref())
                .is_some_and(|d| d.eq_ignore_ascii_case("table-caption")))
}

pub(super) fn is_colgroup_node(tag: &str, style: Option<&ComputedStyle>) -> bool {
    tag.eq_ignore_ascii_case("colgroup")
        || (!is_replaced_table_tag(tag)
            && style
                .and_then(|s| s.display_computed.as_deref())
                .is_some_and(|d| d.eq_ignore_ascii_case("table-column-group")))
}

pub(super) fn is_col_node(tag: &str, style: Option<&ComputedStyle>) -> bool {
    tag.eq_ignore_ascii_case("col")
        || (!is_replaced_table_tag(tag)
            && style
                .and_then(|s| s.display_computed.as_deref())
                .is_some_and(|d| d.eq_ignore_ascii_case("table-column")))
}

pub(super) fn match_section_for(tag: &str, style: Option<&ComputedStyle>) -> Option<TableSection> {
    if tag.eq_ignore_ascii_case("thead") {
        return Some(TableSection::Header);
    }
    if tag.eq_ignore_ascii_case("tbody") {
        return Some(TableSection::Body);
    }
    if tag.eq_ignore_ascii_case("tfoot") {
        return Some(TableSection::Footer);
    }
    if is_replaced_table_tag(tag) {
        return None;
    }
    match style.and_then(|s| s.display_computed.as_deref()) {
        Some(d) if d.eq_ignore_ascii_case("table-header-group") => Some(TableSection::Header),
        Some(d) if d.eq_ignore_ascii_case("table-row-group") => Some(TableSection::Body),
        Some(d) if d.eq_ignore_ascii_case("table-footer-group") => Some(TableSection::Footer),
        _ => None,
    }
}

/// Fall back to HTML `height` attribute (px or %) when CSS `height` is `auto`.
pub(super) fn fallback_height_attr(style_h: Length, raw: Option<&str>) -> Length {
    if style_h != Length::Auto {
        return style_h;
    }
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Length::Auto;
    };
    if let Some(p) = s
        .strip_suffix('%')
        .and_then(|v| v.trim().parse::<f32>().ok())
    {
        return if p.is_finite() && p >= 0.0 {
            Length::Percent(p)
        } else {
            Length::Auto
        };
    }
    let num = s.strip_suffix("px").unwrap_or(s).trim().parse::<f32>().ok();
    num.filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(Length::Auto, Length::Px)
}

/// Resolve outer table border widths and per-cell collapsed borders.
pub(super) fn resolve_table_borders(
    ts: &ComputedStyle,
    cells: &mut [PlacedCell],
    rc: usize,
    cc: usize,
    collapse: bool,
) -> [f32; 4] {
    let table_sides = cell_borders(Some(ts));
    if !collapse {
        return table_sides.used_widths();
    }
    let mut h_e = vec![vec![0.0_f32; cc]; rc.saturating_add(1)];
    let mut h_h = vec![vec![false; cc]; rc.saturating_add(1)];
    let mut v_e = vec![vec![0.0_f32; cc.saturating_add(1)]; rc];
    let mut v_h = vec![vec![false; cc.saturating_add(1)]; rc];
    for c in 0..cc {
        apply_edge(&mut h_e, &mut h_h, 0, c, table_sides.top);
        apply_edge(&mut h_e, &mut h_h, rc, c, table_sides.bottom);
    }
    for r in 0..rc {
        apply_edge(&mut v_e, &mut v_h, r, 0, table_sides.left);
        apply_edge(&mut v_e, &mut v_h, r, cc, table_sides.right);
    }
    for cell in cells.iter() {
        let (r0, r1) = (cell.row, cell.row + cell.rowspan);
        let (c0, c1) = (cell.col, cell.col + cell.raw.colspan);
        let b = cell.raw.borders;
        for c in c0..c1 {
            apply_edge(&mut h_e, &mut h_h, r0, c, b.top);
            apply_edge(&mut h_e, &mut h_h, r1, c, b.bottom);
        }
        for r in r0..r1 {
            apply_edge(&mut v_e, &mut v_h, r, c0, b.left);
            apply_edge(&mut v_e, &mut v_h, r, c1, b.right);
        }
    }
    let mh = |r: usize, c0: usize, c1: usize| {
        let s = h_e.get(r).and_then(|row| row.get(c0..c1)).unwrap_or(&[]);
        s.iter().copied().fold(0.0_f32, f32::max) * 0.5
    };
    let mv = |c: usize, r0: usize, r1: usize| {
        let rs = v_e.get(r0..r1).unwrap_or(&[]);
        rs.iter()
            .filter_map(|r| r.get(c))
            .copied()
            .fold(0.0_f32, f32::max)
            * 0.5
    };
    for cell in cells.iter_mut() {
        let (r0, r1) = (cell.row, cell.row + cell.rowspan);
        let (c0, c1) = (cell.col, cell.col + cell.raw.colspan);
        cell.used_borders = [
            mh(r0, c0, c1),
            mv(c1, r0, r1),
            mh(r1, c0, c1),
            mv(c0, r0, r1),
        ];
    }
    [mh(0, 0, cc), mv(cc, 0, rc), mh(rc, 0, cc), mv(0, 0, rc)]
}

fn transpose_rect(r: &mut Rect) {
    std::mem::swap(&mut r.x, &mut r.y);
    std::mem::swap(&mut r.width, &mut r.height);
}

/// Parse a positive span attribute clamped to `max`, falling back to `default`.
pub(super) fn parse_span(raw: Option<&str>, default: usize, max: usize) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map_or(default, |n| n.min(max))
}

/// Parse a `rowspan` attribute (`0` means rest of section), clamped to `MAX_TABLE_SPAN`.
pub(super) fn parse_rowspan(raw: Option<&str>) -> usize {
    match raw.and_then(|s| s.trim().parse::<usize>().ok()) {
        Some(0) => 0,
        Some(n) => n.min(MAX_TABLE_SPAN),
        None => 1,
    }
}

/// Return whether `slot` has `display: none`.
pub(super) fn is_hidden(slot: &NodeSlot, styles: &StyleMap) -> bool {
    styles
        .get(&slot.slot_index)
        .is_some_and(|s| s.display == Display::None)
}

/// Return whether `slot` is a comment or whitespace-only text/CDATA node.
pub(super) fn is_ignorable_text(slot: &NodeSlot) -> bool {
    match &slot.kind {
        NodeKind::Comment(_) => true,
        NodeKind::Text(t) | NodeKind::CDataSection(t) => t.trim().is_empty(),
        _ => false,
    }
}

/// Return whether a table cell contains only hidden or ignorable descendants.
pub(super) fn is_cell_empty(dom: &SlabDom, styles: &StyleMap, cell: &NodeSlot) -> bool {
    cell.children.iter().all(|&cid| {
        dom.get(cid).is_none_or(|ch| {
            is_hidden(ch, styles) || (is_ignorable_text(ch) && ch.children.is_empty())
        })
    })
}

/// Swap inline and block axes on a computed table layout for vertical writing modes.
pub(super) fn transpose_result(res: &mut TableLayoutResult) {
    res.rows
        .iter_mut()
        .for_each(|r| transpose_rect(&mut r.rect));
    res.cells
        .iter_mut()
        .for_each(|c| transpose_rect(&mut c.rect));
    res.cols
        .iter_mut()
        .for_each(|c| transpose_rect(&mut c.rect));
    res.colgroups
        .iter_mut()
        .for_each(|c| transpose_rect(&mut c.rect));
    res.captions
        .iter_mut()
        .for_each(|c| transpose_rect(&mut c.rect));
    transpose_rect(&mut res.grid_rect);
    std::mem::swap(&mut res.total_width, &mut res.total_height);
}
