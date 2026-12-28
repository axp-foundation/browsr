//! Table and replaced-element metadata extraction during [`BoxTree`] construction.

use crate::css::{ComputedStyle, Length, StyleMap};
use crate::dom::{NodeSlot, SlabDom};
use crate::images::DecodedImageCache;

use super::tree::{
    BoxId, BoxKind, BoxTree, FormattingContext, ReplacedKind, ReplacedMeta, TableCellMeta,
    TableColSpec, TableSectionKind,
};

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
    let is_colgroup = slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("colgroup"));
    if is_colgroup && !slot.children.is_empty() {
        for &child in &slot.children {
            if let Some(cs) = dom.get(child)
                && cs.tag().is_some_and(|t| t.eq_ignore_ascii_case("col"))
            {
                let spec = col_spec_from_slot(cs, styles.get(&child));
                tree.table_cols.entry(table_id.0).or_default().push(spec);
            }
        }
        return;
    }
    let spec = col_spec_from_slot(slot, styles.get(&slot_idx));
    tree.table_cols.entry(table_id.0).or_default().push(spec);
}

fn col_spec_from_slot(slot: &NodeSlot, style: Option<&ComputedStyle>) -> TableColSpec {
    let span = slot
        .attr("span")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map_or(1, |v| v.clamp(1, 1000));
    let css_w = style.map_or(Length::Auto, |s| s.width);
    let width = if css_w != Length::Auto {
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
    TableColSpec { span, width }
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

/// Record child text content inside a `<textarea>` box when `slot.value` is not set.
///
/// Skipping when `slot.value` is non-empty avoids double-painting with the form-control painter.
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
    if root.value.as_deref().is_some_and(|v| !v.is_empty()) {
        return;
    }
    let mut text = String::new();
    let mut stack: Vec<u32> = root.children.iter().copied().rev().collect();
    while let Some(cid) = stack.pop() {
        let Some(node) = dom.get(cid) else {
            continue;
        };
        if let crate::dom::NodeKind::Text(ref s) = node.kind {
            text.push_str(s);
        }
        stack.extend(node.children.iter().copied().rev());
    }
    if !text.is_empty() {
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
    images: Option<&DecodedImageCache>,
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
                }
            }
        }
    }
}

fn replaced_meta_from_slot(
    slot: &NodeSlot,
    style: Option<&ComputedStyle>,
    root_font_size: f32,
    images: Option<&DecodedImageCache>,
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
            crate::svg::parse_svg_length_px(slot.attr("width"), font_size, root_font_size),
            crate::svg::parse_svg_length_px(slot.attr("height"), font_size, root_font_size),
        )
    } else {
        (
            parse_attr_px(slot.attr("width")),
            parse_attr_px(slot.attr("height")),
        )
    };
    let (natural_width, natural_height, natural_ratio) = match kind {
        ReplacedKind::Svg => {
            let vb = slot.attr("viewBox").and_then(crate::svg::parse_viewbox);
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
        ReplacedKind::Canvas | ReplacedKind::Video => {
            let w = attr_width.unwrap_or(300.0);
            let h = attr_height.unwrap_or(150.0);
            let r = (h > 0.0).then_some(w / h);
            (Some(w), Some(h), r)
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
        text_cols,
        text_rows,
    })
}

fn parse_attr_px(raw: Option<&str>) -> Option<f32> {
    raw.and_then(|s| s.trim().trim_end_matches("px").trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}
