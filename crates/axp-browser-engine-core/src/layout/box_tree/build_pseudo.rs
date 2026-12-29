//! Pseudo-element (`::before`, `::after`, `::marker`) box allocation for [`BoxTree`].

use crate::css::{
    ComputedStyle, ContentItem, ContentValue, Display, Float, ListStyleType, Overflow,
    PseudoElementKind, PseudoStyleMap,
};

use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind};

pub(super) fn alloc_pseudo_box(
    tree: &mut BoxTree,
    dom_slot: u32,
    generation: u32,
    pseudo: PseudoKind,
    parent_is_flex_or_grid: bool,
    pseudo_styles: Option<&PseudoStyleMap>,
) -> Option<BoxId> {
    let kind_key = match pseudo {
        PseudoKind::Before => PseudoElementKind::Before,
        PseudoKind::After => PseudoElementKind::After,
        PseudoKind::Marker => PseudoElementKind::Marker,
    };
    let style = pseudo_styles?.get(&(dom_slot, kind_key))?;
    if style.display == Display::None {
        return None;
    }
    let text = content_to_plain_text(&style.content)?;
    let (kind, fc, is_bfc) = classify_pseudo_box(style, parent_is_flex_or_grid);
    let is_leaf_pseudo = kind == BoxKind::Pseudo;
    let node_text = is_leaf_pseudo.then(|| text.clone());
    let has_child_text = !is_leaf_pseudo && !text.is_empty();
    let effective_fc = if has_child_text && matches!(kind, BoxKind::Block | BoxKind::InlineBlock) {
        FormattingContext::Inline
    } else {
        fc
    };
    let box_id = tree.alloc(LayoutBoxNode {
        dom_slot: Some(dom_slot),
        slot_generation: generation,
        kind,
        formatting_context: effective_fc,
        is_bfc,
        out_of_flow: super::build::out_of_flow_of(style),
        float: style.float,
        pseudo: Some(pseudo),
        text: node_text,
        parent: None,
        children: 0..0,
    })?;
    if has_child_text
        && let Some(text_id) = tree.alloc(LayoutBoxNode {
            dom_slot: Some(dom_slot),
            slot_generation: generation,
            kind: BoxKind::Text,
            formatting_context: FormattingContext::None,
            is_bfc: false,
            out_of_flow: None,
            float: Float::None,
            pseudo: Some(pseudo),
            text: Some(text),
            parent: Some(box_id),
            children: 0..0,
        })
    {
        tree.set_children(box_id, &[text_id]);
    }
    Some(box_id)
}

fn classify_pseudo_box(
    style: &ComputedStyle,
    parent_is_flex_or_grid: bool,
) -> (BoxKind, FormattingContext, bool) {
    let disp_str = style.display_computed.as_deref();
    let oof = super::build::out_of_flow_of(style).is_some();
    match (disp_str, style.display) {
        (Some("inline-block"), _) => (BoxKind::InlineBlock, FormattingContext::Block, true),
        (Some("inline-flex"), _) => (BoxKind::InlineFlex, FormattingContext::Flex, true),
        (_, Display::Flex) => (BoxKind::Flex, FormattingContext::Flex, true),
        (Some("inline-grid"), _) => (BoxKind::InlineGrid, FormattingContext::Grid, true),
        (_, Display::Grid) => (BoxKind::Grid, FormattingContext::Grid, true),
        (Some("inline-table"), _) | (_, Display::Table) => {
            (BoxKind::Table, FormattingContext::Table, true)
        }
        (_, Display::Block) | (_, Display::FlowRoot) => (
            BoxKind::Block,
            FormattingContext::Block,
            style.display == Display::FlowRoot
                || style.overflow_x != Overflow::Visible
                || style.overflow_y != Overflow::Visible
                || style.float != Float::None
                || oof,
        ),
        _ if parent_is_flex_or_grid || style.float != Float::None || oof => {
            (BoxKind::Block, FormattingContext::Block, true)
        }
        _ => (BoxKind::Pseudo, FormattingContext::None, false),
    }
}

pub(super) fn alloc_marker_box(
    tree: &mut BoxTree,
    dom_slot: u32,
    generation: u32,
    style: Option<&ComputedStyle>,
    pseudo_styles: Option<&PseudoStyleMap>,
) -> Option<BoxId> {
    let text = if let Some(ms) =
        pseudo_styles.and_then(|m| m.get(&(dom_slot, PseudoElementKind::Marker)))
    {
        content_to_plain_text(&ms.content).unwrap_or_else(|| "\u{2022}\u{00A0}\u{00A0}".to_owned())
    } else {
        match style.map(|s| &s.list_style_type) {
            Some(ListStyleType::Circle) => "\u{25E6}\u{00A0}\u{00A0}".to_owned(),
            Some(ListStyleType::Square) => "\u{25AA}\u{00A0}\u{00A0}".to_owned(),
            Some(ListStyleType::String(s)) => s.clone(),
            Some(ListStyleType::None) => return None,
            _ => "\u{2022}\u{00A0}\u{00A0}".to_owned(),
        }
    };
    tree.alloc(LayoutBoxNode {
        dom_slot: Some(dom_slot),
        slot_generation: generation,
        kind: BoxKind::Marker,
        formatting_context: FormattingContext::None,
        is_bfc: false,
        out_of_flow: None,
        float: Float::None,
        pseudo: Some(PseudoKind::Marker),
        text: Some(text),
        parent: None,
        children: 0..0,
    })
}

fn content_to_plain_text(content: &ContentValue) -> Option<String> {
    let ContentValue::Items(items) = content else {
        return None;
    };
    let mut out = String::new();
    for item in items {
        if let ContentItem::String(t) = item {
            out.push_str(t);
        }
    }
    Some(out)
}
