//! HTML presentational attribute hints mapped at lowest author priority.

use crate::dom::{NodeKind, NodeSlot, SlabDom};

use super::border_props::{BorderSide, BorderSideStyle, BorderSides};
use super::color::parse_color_with_current;
use super::text_props::{TextAlign, VerticalAlign};
use super::types::{ComputedStyle, InheritedFlags, Length, WhiteSpace};

/// Apply HTML presentational attributes to `style` after UA defaults and before author CSS.
///
/// Author stylesheet rules and inline `style` declarations always override these hints.
pub(super) fn apply_presentational_attributes(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
) {
    apply_bgcolor(slot, tag, style);
    apply_align(slot, tag, style, flags);
    apply_valign(slot, tag, style);
    apply_dimension_attr(slot, tag, "width", &mut style.width);
    apply_dimension_attr(slot, tag, "height", &mut style.height);
    apply_cellspacing(slot, tag, style);
    apply_cellpadding(dom, slot, tag, style);
    apply_border_attr(slot, tag, style);
    apply_nowrap(slot, tag, style, flags);
    apply_hspace_vspace(slot, tag, style);
    if tag == "font" {
        apply_font_element_attrs(slot, style, flags);
    }
}

fn apply_bgcolor(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if !matches!(
        tag,
        "body" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "marquee"
    ) {
        return;
    }
    let Some(raw) = slot.attr("bgcolor") else {
        return;
    };
    if let Some(color) = parse_color_with_current(raw.trim(), style.color) {
        style.background = Some(color);
    }
}

fn apply_align(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle, flags: &mut InheritedFlags) {
    let Some(raw) = slot.attr("align") else {
        return;
    };
    if matches!(tag, "table" | "img" | "object" | "iframe" | "embed") {
        return;
    }
    let norm = raw.trim().to_ascii_lowercase();
    let aligned = match norm.as_str() {
        "left" => Some(TextAlign::Left),
        "right" => Some(TextAlign::Right),
        "center" | "middle" => Some(TextAlign::Center),
        "justify" => Some(TextAlign::Justify),
        "start" => Some(TextAlign::Start),
        "end" => Some(TextAlign::End),
        _ => None,
    };
    if let Some(text_align) = aligned {
        style.text_align = text_align;
        flags.text_align_set = true;
    }
}

fn apply_valign(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if !matches!(tag, "tr" | "td" | "th" | "thead" | "tbody" | "tfoot") {
        return;
    }
    let Some(raw) = slot.attr("valign") else {
        return;
    };
    let norm = raw.trim().to_ascii_lowercase();
    let valign = match norm.as_str() {
        "top" => Some(VerticalAlign::Top),
        "middle" => Some(VerticalAlign::Middle),
        "bottom" => Some(VerticalAlign::Bottom),
        "baseline" => Some(VerticalAlign::Baseline),
        _ => None,
    };
    if let Some(v) = valign {
        style.vertical_align = v;
    }
}

fn apply_dimension_attr(slot: &NodeSlot, tag: &str, attr: &str, dst: &mut Length) {
    let allowed = if attr == "width" {
        matches!(
            tag,
            "table"
                | "td"
                | "th"
                | "img"
                | "svg"
                | "canvas"
                | "video"
                | "iframe"
                | "hr"
                | "pre"
                | "col"
                | "colgroup"
                | "embed"
                | "object"
        )
    } else {
        matches!(
            tag,
            "table"
                | "td"
                | "th"
                | "tr"
                | "img"
                | "svg"
                | "canvas"
                | "video"
                | "iframe"
                | "embed"
                | "object"
        )
    };
    if !allowed {
        return;
    }
    let Some(raw) = slot.attr(attr) else {
        return;
    };
    if let Some(len) = parse_html_dimension(raw) {
        *dst = len;
    }
}

/// Parse an HTML presentational dimension (`"400"`, `"400px"`, or `"50%"`).
pub(super) fn parse_html_dimension(raw: &str) -> Option<Length> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct = pct_str.trim().parse::<f32>().ok()?;
        return (pct.is_finite() && pct >= 0.0).then_some(Length::Percent(pct));
    }
    let num_str = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("PX"))
        .unwrap_or(trimmed);
    let px = num_str.trim().parse::<f32>().ok()?;
    (px.is_finite() && px >= 0.0).then_some(Length::Px(px))
}

fn apply_cellspacing(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if tag != "table" {
        return;
    }
    let Some(raw) = slot.attr("cellspacing") else {
        return;
    };
    if let Some(Length::Px(px)) = parse_html_dimension(raw) {
        style.table_props.border_spacing.horizontal = px;
        style.table_props.border_spacing.vertical = px;
    }
}

fn apply_cellpadding(dom: &SlabDom, slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if !matches!(tag, "td" | "th") {
        return;
    }
    let Some(px) = ancestor_table_cellpadding(dom, slot) else {
        return;
    };
    let len = Length::Px(px);
    style.padding.top = px;
    style.padding.right = px;
    style.padding.bottom = px;
    style.padding.left = px;
    style.padding_lengths = [len; 4];
}

fn ancestor_table_cellpadding(dom: &SlabDom, slot: &NodeSlot) -> Option<f32> {
    let mut cur = slot.parent;
    let mut hops = 0usize;
    while hops < 8 {
        let ancestor = dom.get(cur)?;
        if let NodeKind::Element { ref tag } = ancestor.kind {
            if tag == "table" {
                let raw = ancestor.attr("cellpadding")?;
                return match parse_html_dimension(raw) {
                    Some(Length::Px(px)) => Some(px),
                    _ => None,
                };
            }
            if !matches!(tag.as_str(), "tr" | "thead" | "tbody" | "tfoot") {
                return None;
            }
        } else {
            return None;
        }
        if ancestor.parent == cur {
            return None;
        }
        cur = ancestor.parent;
        hops += 1;
    }
    None
}

fn apply_border_attr(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if !matches!(tag, "table" | "img" | "object" | "iframe") {
        return;
    }
    let Some(raw) = slot.attr("border") else {
        return;
    };
    let Some(Length::Px(px)) = parse_html_dimension(raw) else {
        return;
    };
    style.border_width = px;
    style.border_sides = if px > 0.0 {
        BorderSides::uniform(BorderSide {
            width: px,
            style: BorderSideStyle::Solid,
            color: style.border_color.or(style.color),
        })
    } else {
        BorderSides::default()
    };
}

fn apply_nowrap(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle, flags: &mut InheritedFlags) {
    if !matches!(tag, "td" | "th") || slot.attr("nowrap").is_none() {
        return;
    }
    style.white_space = WhiteSpace::NoWrap;
    flags.white_space_set = true;
}

fn apply_hspace_vspace(slot: &NodeSlot, tag: &str, style: &mut ComputedStyle) {
    if !matches!(
        tag,
        "img" | "object" | "embed" | "iframe" | "marquee" | "table"
    ) {
        return;
    }
    if let Some(raw) = slot.attr("hspace")
        && let Some(Length::Px(px)) = parse_html_dimension(raw)
    {
        style.margin.left = px;
        style.margin.right = px;
        style.margin_lengths[1] = Length::Px(px);
        style.margin_lengths[3] = Length::Px(px);
    }
    if let Some(raw) = slot.attr("vspace")
        && let Some(Length::Px(px)) = parse_html_dimension(raw)
    {
        style.margin.top = px;
        style.margin.bottom = px;
        style.margin_lengths[0] = Length::Px(px);
        style.margin_lengths[2] = Length::Px(px);
    }
}

fn apply_font_element_attrs(
    slot: &NodeSlot,
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
) {
    if let Some(raw) = slot.attr("color")
        && let Some(color) = parse_color_with_current(raw.trim(), style.color)
    {
        style.color = Some(color);
        flags.color_set = true;
    }
    if let Some(raw) = slot.attr("face") {
        let face = raw.trim();
        if !face.is_empty() {
            style.font_family = Some(face.to_owned());
        }
    }
    if let Some(raw) = slot.attr("size")
        && let Some(px) = parse_legacy_font_size(raw.trim())
    {
        style.font_size = px;
        flags.font_size_set = true;
    }
}

fn parse_legacy_font_size(raw: &str) -> Option<f32> {
    let n = raw.parse::<i32>().ok()?;
    let px = match n.clamp(1, 7) {
        1 => 10.0,
        2 => 13.0,
        3 => 16.0,
        4 => 18.0,
        5 => 24.0,
        6 => 32.0,
        _ => 48.0,
    };
    Some(px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_html_dimension_handles_px_numbers_and_percents() {
        assert_eq!(parse_html_dimension("400"), Some(Length::Px(400.0)));
        assert_eq!(parse_html_dimension(" 24px "), Some(Length::Px(24.0)));
        assert_eq!(parse_html_dimension("50%"), Some(Length::Percent(50.0)));
        assert_eq!(parse_html_dimension("-5"), None);
        assert_eq!(parse_html_dimension(""), None);
    }

    #[test]
    fn presentational_attrs_apply_below_author_css() {
        let mut dom = crate::dom::SlabDom::new();
        let root = dom.document_slot();
        let center = dom.alloc_slot(
            NodeKind::Element {
                tag: "center".to_owned(),
            },
            Vec::new(),
        );
        let table = dom.alloc_slot(
            NodeKind::Element {
                tag: "table".to_owned(),
            },
            vec![
                ("bgcolor".to_owned(), "#ff6600".to_owned()),
                ("width".to_owned(), "400".to_owned()),
                ("cellpadding".to_owned(), "5".to_owned()),
                ("cellspacing".to_owned(), "0".to_owned()),
            ],
        );
        let tr = dom.alloc_slot(
            NodeKind::Element {
                tag: "tr".to_owned(),
            },
            Vec::new(),
        );
        let td = dom.alloc_slot(
            NodeKind::Element {
                tag: "td".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(root, center);
        dom.append_child(center, table);
        dom.append_child(table, tr);
        dom.append_child(tr, td);

        let styles = crate::css::compute_styles(&dom);
        let table_style = styles.get(&table).unwrap();
        assert_eq!(
            table_style.background,
            Some(super::super::types::Color {
                r: 255,
                g: 102,
                b: 0,
                a: 255
            })
        );
        assert_eq!(table_style.width, Length::Px(400.0));
        assert_eq!(table_style.table_props.border_spacing.horizontal, 0.0);
        let td_style = styles.get(&td).unwrap();
        assert_eq!(td_style.padding.left, 5.0);
        assert_eq!(td_style.text_align, TextAlign::Start);

        let style_el = dom.alloc_slot(
            NodeKind::Element {
                tag: "style".to_owned(),
            },
            Vec::new(),
        );
        let style_txt = dom.alloc_slot(
            NodeKind::Text(
                "table { background-color: #0000ff; width: 200px; } td { padding: 0; }".to_owned(),
            ),
            Vec::new(),
        );
        dom.append_child(root, style_el);
        dom.append_child(style_el, style_txt);

        let overridden = crate::css::compute_styles(&dom);
        assert_eq!(
            overridden.get(&table).unwrap().background,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        assert_eq!(overridden.get(&table).unwrap().width, Length::Px(200.0));
        assert_eq!(overridden.get(&td).unwrap().padding.left, 0.0);
    }
}
