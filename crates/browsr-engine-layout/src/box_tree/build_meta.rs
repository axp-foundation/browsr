//! Table and replaced-element metadata extraction during [`BoxTree`] construction.

use crate::css::{ComputedStyle, Length, StyleMap};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};
use crate::image_dims::ImageDimensions;

use super::tree::{
    BoxId, BoxKind, BoxTree, FormattingContext, ReplacedKind, ReplacedMeta, TableCellMeta,
    TableColSpec, TableSectionKind, TextAreaText,
};

/// Return `true` when `slot`/`style` represents a table column group (`<colgroup>` or `display: table-column-group`).
pub(super) fn is_table_col_group(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    match style.and_then(|s| s.display_computed.as_deref()) {
        Some("table-column-group") => true,
        Some(_) => false,
        None => slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("colgroup")),
    }
}

/// Return `true` when `slot`/`style` represents a table column (`<col>` or `display: table-column`).
pub(super) fn is_table_col(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    match style.and_then(|s| s.display_computed.as_deref()) {
        Some("table-column") => true,
        Some(_) => false,
        None => slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("col")),
    }
}

/// Collect `<col>` and `<colgroup>` column specs into the nearest enclosing `<table>` box.
pub(super) fn collect_table_col_specs(
    dom: &SlabDom,
    slot_idx: u32,
    styles: &StyleMap,
    table_box_id: Option<BoxId>,
    tree: &mut BoxTree,
) {
    let Some(table_id) = table_box_id else {
        return;
    };
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };
    let table_slot = tree.get(table_id).and_then(|n| n.dom_slot);
    let is_colgroup = is_table_col_group(slot, styles.get(&slot_idx));
    if is_colgroup {
        let mut saw_col = false;
        for &child in &slot.children {
            if let Some(cs) = dom.get(child)
                && is_table_col(cs, styles.get(&child))
            {
                saw_col = true;
                let zoom = effective_col_zoom(dom, child, styles, table_slot);
                let spec = col_spec_from_slot(cs, styles.get(&child), zoom);
                tree.table_cols.entry(table_id.0).or_default().push(spec);
            }
        }
        if saw_col {
            return;
        }
    }
    if !is_colgroup
        && slot.parent != NO_NODE
        && let Some(parent_slot) = dom.get(slot.parent)
        && is_table_col_group(parent_slot, styles.get(&slot.parent))
    {
        return;
    }
    let zoom = effective_col_zoom(dom, slot_idx, styles, table_slot);
    let spec = col_spec_from_slot(slot, styles.get(&slot_idx), zoom);
    tree.table_cols.entry(table_id.0).or_default().push(spec);
}

fn parse_zoom_factor(style: Option<&ComputedStyle>) -> f32 {
    let Some(raw) = style
        .and_then(|s| s.computed_colors.as_deref())
        .and_then(|m| m.get("zoom"))
    else {
        return 1.0;
    };
    raw.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(1.0)
}

fn effective_col_zoom(
    dom: &SlabDom,
    slot_idx: u32,
    styles: &StyleMap,
    table_slot: Option<u32>,
) -> f32 {
    let mut zoom = 1.0f32;
    let mut cursor = slot_idx;
    let mut steps = 0usize;
    while cursor != NO_NODE && steps < 64 {
        steps += 1;
        zoom *= parse_zoom_factor(styles.get(&cursor));
        if table_slot == Some(cursor) {
            break;
        }
        let Some(node) = dom.get(cursor) else {
            break;
        };
        cursor = node.parent;
    }
    if zoom.is_finite() && zoom >= 0.0 {
        zoom
    } else {
        1.0
    }
}

fn col_spec_from_slot(slot: &NodeSlot, style: Option<&ComputedStyle>, zoom: f32) -> TableColSpec {
    let span = slot
        .attr("span")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map_or(1, |v| v.clamp(1, 1000));
    let css_w = style.map_or(Length::Auto, |s| s.width);
    let raw_width = if css_w != Length::Auto {
        css_w
    } else if let Some(raw) = slot.attr("width") {
        let trimmed = raw.trim();
        if let Some(pct_s) = trimmed.strip_suffix('%') {
            pct_s
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map_or(Length::Auto, Length::Percent)
        } else {
            parse_attr_px(Some(trimmed)).map_or(Length::Auto, Length::Px)
        }
    } else {
        Length::Auto
    };
    let width = match raw_width {
        Length::Px(px) if px.is_finite() && (zoom - 1.0).abs() > 1e-6 => {
            Length::Px((px * zoom).max(0.0))
        }
        other => other,
    };
    TableColSpec { span, width, zoom }
}

/// Record `<option>` label texts inside a `<select>` box for intrinsic width sizing.
pub(super) fn collect_select_options(
    tree: &mut BoxTree,
    box_id: BoxId,
    dom: &SlabDom,
    slot_idx: u32,
) {
    if !tree
        .replaced_meta(box_id)
        .is_some_and(|m| m.kind == ReplacedKind::Select)
    {
        return;
    }
    const MAX_OPTIONS: usize = 256;
    let mut labels = Vec::new();
    let mut stack = vec![slot_idx];
    while let Some(cur) = stack.pop() {
        let Some(node) = dom.get(cur) else {
            continue;
        };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            let mut text = String::new();
            let mut tstack: Vec<u32> = node.children.iter().copied().rev().collect();
            while let Some(tid) = tstack.pop() {
                if let Some(tn) = dom.get(tid) {
                    if let crate::dom::NodeKind::Text(ref s) = tn.kind {
                        text.push_str(s);
                    }
                    tstack.extend(tn.children.iter().copied().rev());
                }
            }
            let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !trimmed.is_empty() {
                labels.push(trimmed);
                if labels.len() >= MAX_OPTIONS {
                    break;
                }
            }
            continue;
        }
        for &cid in node.children.iter().rev() {
            stack.push(cid);
        }
    }
    if !labels.is_empty() {
        tree.select_options.insert(box_id.0, labels);
    }
}

/// Record the text of a `<textarea>` box, which decides how far it scrolls.
pub(super) fn collect_textarea_text(
    tree: &mut BoxTree,
    box_id: BoxId,
    dom: &SlabDom,
    slot_idx: u32,
) {
    if !tree
        .replaced_meta(box_id)
        .is_some_and(|m| m.kind == ReplacedKind::Textarea)
    {
        return;
    }
    let Some(root) = dom.get(slot_idx) else {
        return;
    };
    let text = root
        .value
        .clone()
        .unwrap_or_else(|| crate::dom_predicates::initial_field_value(dom, slot_idx))
        .replace("\r\n", "\n");
    if !text.is_empty() {
        let is_unwrapped = crate::layout::has_wrap_off(root);
        let text = TextAreaText { text, is_unwrapped };
        tree.textarea_text.insert(box_id.0, text);
    }
}

/// Record table cell/section or replaced-element metadata captured from `slot`.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_element_metadata(
    tree: &mut BoxTree,
    box_id: BoxId,
    kind: BoxKind,
    fc: FormattingContext,
    slot: &NodeSlot,
    style: Option<&ComputedStyle>,
    root_font_size: f32,
    images: Option<&dyn ImageDimensions>,
    base_url: Option<&str>,
) {
    if fc == FormattingContext::Replaced || kind == BoxKind::Replaced {
        if let Some(meta) = replaced_meta_from_slot(slot, style, root_font_size, images, base_url) {
            tree.replaced_meta.insert(box_id.0, meta);
        }
        return;
    }
    match kind {
        BoxKind::TableCell => {
            let colspan = slot
                .attr("colspan")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map_or(1, |v| v.clamp(1, 1000));
            let rowspan = slot
                .attr("rowspan")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map_or(1, |v| v.clamp(1, 65534));
            if colspan != 1 || rowspan != 1 {
                tree.table_cells
                    .insert(box_id.0, TableCellMeta { colspan, rowspan });
            }
        }
        BoxKind::TableSection => {
            let sec_kind = match (
                style.and_then(|s| s.display_computed.as_deref()),
                slot.tag().map(str::to_ascii_lowercase).as_deref(),
            ) {
                (Some("table-header-group"), _) | (_, Some("thead")) => TableSectionKind::Header,
                (Some("table-footer-group"), _) | (_, Some("tfoot")) => TableSectionKind::Footer,
                _ => TableSectionKind::Body,
            };
            if sec_kind != TableSectionKind::Body {
                tree.table_sections.insert(box_id.0, sec_kind);
            }
        }
        _ => {
            if let Some(tag) = slot.tag() {
                if tag.eq_ignore_ascii_case("center") {
                    tree.html_hints
                        .insert(box_id.0, super::tree::HtmlLayoutHint::Center);
                } else if tag.eq_ignore_ascii_case("fieldset") {
                    tree.html_hints
                        .insert(box_id.0, super::tree::HtmlLayoutHint::Fieldset);
                } else if tag.eq_ignore_ascii_case("legend") {
                    tree.html_hints
                        .insert(box_id.0, super::tree::HtmlLayoutHint::Legend);
                } else if tag.eq_ignore_ascii_case("br") {
                    tree.html_hints
                        .insert(box_id.0, super::tree::HtmlLayoutHint::Br);
                } else if is_empty_editor(slot) {
                    tree.html_hints
                        .insert(box_id.0, super::tree::HtmlLayoutHint::EmptyEditor);
                }
            }
        }
    }
}

/// Return whether `slot` is an editor without content.
pub(super) fn is_empty_editor(slot: &NodeSlot) -> bool {
    slot.children.is_empty()
        && slot.attr("contenteditable").is_some_and(|value| {
            let value = value.trim();
            !value.eq_ignore_ascii_case("false") && !value.eq_ignore_ascii_case("inherit")
        })
}

fn replaced_meta_from_slot(
    slot: &NodeSlot,
    style: Option<&ComputedStyle>,
    root_font_size: f32,
    images: Option<&dyn ImageDimensions>,
    base_url: Option<&str>,
) -> Option<ReplacedMeta> {
    let tag = slot.tag()?.to_ascii_lowercase();
    let kind = match tag.as_str() {
        "img" => ReplacedKind::Img,
        "svg" => ReplacedKind::Svg,
        "canvas" => ReplacedKind::Canvas,
        "video" => ReplacedKind::Video,
        "audio" => ReplacedKind::Audio,
        "iframe" => ReplacedKind::Iframe,
        "embed" | "object" => ReplacedKind::Embed,
        "input" => ReplacedKind::Input,
        "button" => ReplacedKind::Button,
        "select" => ReplacedKind::Select,
        "textarea" => ReplacedKind::Textarea,
        _ => return None,
    };
    let font_size = style.map_or(16.0, |s| s.font_size);
    let (attr_width, attr_height) = if kind == ReplacedKind::Svg {
        (
            crate::svg_geom::parse_svg_length_px(slot.attr("width"), font_size, root_font_size),
            crate::svg_geom::parse_svg_length_px(slot.attr("height"), font_size, root_font_size),
        )
    } else {
        (
            parse_attr_px(slot.attr("width")),
            parse_attr_px(slot.attr("height")),
        )
    };
    let (natural_width, natural_height, natural_ratio) = match kind {
        ReplacedKind::Svg => {
            let vb = slot
                .attr("viewBox")
                .and_then(crate::svg_geom::parse_viewbox);
            let ratio = match (attr_width, attr_height) {
                (Some(w), Some(h)) if h > 0.0 => Some(w / h),
                _ => vb.and_then(|v| (v.height > 0.0).then_some(v.width / v.height)),
            };
            (attr_width, attr_height, ratio)
        }
        ReplacedKind::Img => {
            let decoded = crate::layout::intrinsic::natural_size(slot, images, base_url);
            let nw = attr_width.or_else(|| decoded.and_then(|n| n.width));
            let nh = attr_height.or_else(|| decoded.and_then(|n| n.height));
            let ratio = match (nw, nh) {
                (Some(w), Some(h)) if h > 0.0 => Some(w / h),
                _ => decoded.and_then(|n| n.ratio),
            };
            (nw, nh, ratio)
        }
        ReplacedKind::Canvas => {
            let w = attr_width.unwrap_or(300.0);
            let h = attr_height.unwrap_or(150.0);
            let r = (h > 0.0).then_some(w / h);
            (Some(w), Some(h), r)
        }
        ReplacedKind::Video => {
            let loaded = slot.natural_size.map(|(w, h)| (w as f32, h as f32));
            let nw = attr_width.or_else(|| loaded.map(|(w, _)| w));
            let nh = attr_height.or_else(|| loaded.map(|(_, h)| h));
            let r = match (nw, nh) {
                (Some(w), Some(h)) if h > 0.0 => Some(w / h),
                _ => None,
            };
            (nw, nh, r)
        }
        _ => (attr_width, attr_height, None),
    };
    let is_check_or_radio = kind == ReplacedKind::Input
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"));
    let text_cols = slot
        .attr(if kind == ReplacedKind::Textarea {
            "cols"
        } else {
            "size"
        })
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&v| v > 0);
    let text_rows = slot
        .attr("rows")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&v| v > 0);
    Some(ReplacedMeta {
        kind,
        attr_width,
        attr_height,
        natural_width,
        natural_height,
        natural_ratio,
        has_controls: slot.attr("controls").is_some(),
        is_check_or_radio,
        has_text_line: kind == ReplacedKind::Select || has_text_line(slot),
        text_cols,
        text_rows,
    })
}

/// Return whether `slot` is an `<input>` that shows one line of text.
fn has_text_line(slot: &NodeSlot) -> bool {
    const WITHOUT_TEXT: &[&str] = &[
        "hidden", "checkbox", "radio", "range", "color", "image", "file",
    ];
    slot.tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
        && !slot.attr("type").is_some_and(|kind| {
            WITHOUT_TEXT
                .iter()
                .any(|other| kind.trim().eq_ignore_ascii_case(other))
        })
}

fn parse_attr_px(raw: Option<&str>) -> Option<f32> {
    raw.and_then(|s| s.trim().trim_end_matches("px").trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Resolve the light-DOM children projected into a `<slot>` element inside an open `ShadowRoot`.
/// Returns `None` when `slot_idx` is not a `<slot>` inside an open shadow root, or when no light
/// nodes match (allowing the caller to use `<slot>`'s fallback children).
pub(super) fn collect_slot_assigned_nodes(dom: &SlabDom, slot_idx: u32) -> Option<Vec<u32>> {
    let slot = dom.get(slot_idx)?;
    if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("slot")) {
        return None;
    }
    let slot_name = slot.attr("name").unwrap_or("");
    let mut cur = slot.parent;
    let mut steps = 0usize;
    let host_slot = loop {
        if cur == crate::dom::NO_NODE || steps > 256 {
            return None;
        }
        let anc = dom.get(cur)?;
        if matches!(
            anc.kind,
            crate::dom::NodeKind::ShadowRoot(crate::dom::ShadowMode::Open)
        ) {
            break anc.shadow_host?;
        }
        cur = anc.parent;
        steps += 1;
    };
    let host = dom.get(host_slot)?;
    let assigned: Vec<u32> = host
        .children
        .iter()
        .copied()
        .filter(|&cid| {
            let Some(child) = dom.get(cid) else {
                return false;
            };
            let target = child.attr("slot").unwrap_or("");
            if slot_name.is_empty() {
                target.is_empty()
            } else {
                target == slot_name
            }
        })
        .collect();
    (!assigned.is_empty()).then_some(assigned)
}

/// CSS Tables anonymous object fixup for direct children of `BoxKind::Table`:
/// wrap consecutive non-table-part children (skipping whitespace-only text) in an anonymous
/// `TableCell`, and wrap consecutive `TableCell` children in an anonymous `TableRow`.
pub(super) fn wrap_direct_table_cells(
    tree: &mut BoxTree,
    children: Vec<super::tree::BoxId>,
) -> Vec<super::tree::BoxId> {
    let mut out = Vec::with_capacity(children.len());
    let mut cell_run: Vec<super::tree::BoxId> = Vec::new();
    let mut loose_run: Vec<super::tree::BoxId> = Vec::new();
    for cid in children {
        let Some(kind) = tree.get(cid).map(|n| n.kind) else {
            continue;
        };
        if matches!(
            kind,
            BoxKind::TableCaption | BoxKind::TableSection | BoxKind::TableRow
        ) {
            flush_anon_cell(tree, &mut loose_run, &mut cell_run);
            flush_anon_row(tree, &mut cell_run, &mut out);
            out.push(cid);
        } else if kind == BoxKind::TableCell {
            flush_anon_cell(tree, &mut loose_run, &mut cell_run);
            cell_run.push(cid);
        } else {
            loose_run.push(cid);
        }
    }
    flush_anon_cell(tree, &mut loose_run, &mut cell_run);
    flush_anon_row(tree, &mut cell_run, &mut out);
    out
}

fn flush_anon_cell(
    tree: &mut BoxTree,
    run: &mut Vec<super::tree::BoxId>,
    out: &mut Vec<super::tree::BoxId>,
) {
    if run.is_empty() {
        return;
    }
    let only_ws = run.iter().all(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.kind == BoxKind::Text
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.chars().all(char::is_whitespace))
        })
    });
    if only_ws {
        run.clear();
        return;
    }
    let has_block = run.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.out_of_flow.is_none() && n.kind.is_block_level())
    });
    let has_inline = run.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.out_of_flow.is_none() && n.kind.is_inline_level())
    });
    let fc = if !has_block && has_inline {
        FormattingContext::Inline
    } else {
        FormattingContext::Block
    };
    let cell = super::tree::LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind: BoxKind::TableCell,
        formatting_context: fc,
        is_bfc: true,
        out_of_flow: None,
        float: crate::css::Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    if let Some(id) = tree.alloc(cell) {
        tree.set_children(id, run);
        out.push(id);
    }
    run.clear();
}

fn flush_anon_row(
    tree: &mut BoxTree,
    run: &mut Vec<super::tree::BoxId>,
    out: &mut Vec<super::tree::BoxId>,
) {
    if run.is_empty() {
        return;
    }
    let row = super::tree::LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind: BoxKind::TableRow,
        formatting_context: FormattingContext::Table,
        is_bfc: false,
        out_of_flow: None,
        float: crate::css::Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    if let Some(id) = tree.alloc(row) {
        tree.set_children(id, run);
        out.push(id);
    }
    run.clear();
}

/// Wrap consecutive orphaned table-part children in an anonymous table wrapper box.
pub(super) fn wrap_orphaned_table_parts(
    tree: &mut BoxTree,
    children: Vec<BoxId>,
    wrapper_kind: BoxKind,
    fc: FormattingContext,
) -> Vec<BoxId> {
    let mut out = Vec::with_capacity(children.len());
    let mut table_run: Vec<BoxId> = Vec::new();
    for cid in children {
        let is_part = tree.get(cid).is_some_and(|n| n.kind.is_table_part());
        if is_part {
            table_run.push(cid);
        } else {
            flush_anon_wrapper(tree, &mut table_run, &mut out, wrapper_kind, fc);
            out.push(cid);
        }
    }
    flush_anon_wrapper(tree, &mut table_run, &mut out, wrapper_kind, fc);
    out
}

fn flush_anon_wrapper(
    tree: &mut BoxTree,
    run: &mut Vec<BoxId>,
    out: &mut Vec<BoxId>,
    kind: BoxKind,
    fc: FormattingContext,
) {
    if run.is_empty() {
        return;
    }
    let wrapper = super::tree::LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind,
        formatting_context: fc,
        is_bfc: kind == BoxKind::Table,
        out_of_flow: None,
        float: crate::css::Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    if let Some(id) = tree.alloc(wrapper) {
        tree.set_children(id, run);
        out.push(id);
    }
    run.clear();
}
