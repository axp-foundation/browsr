//! Iterative (stack-safe) builder transforming `SlabDom` + `StyleMap` into a [`BoxTree`].

use std::collections::HashMap;

use crate::css::{
    ComputedStyle, ContentItem, ContentValue, Display, Float, ListStyleType, MulticolSpec,
    Overflow, Position, PseudoElementKind, StyleMap,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::images::DecodedImageCache;

use super::build_meta::{collect_table_col_specs, record_element_metadata};
use super::tree::{
    ABSENT_BOX, BoxId, BoxKind, BoxTree, FormattingContext, LayoutBoxNode, PseudoKind,
};

/// Optional map supplying resolved styles for `::before`, `::after`, and `::marker` pseudo-elements.
pub type PseudoStyleMap = HashMap<(u32, PseudoElementKind), ComputedStyle>;

/// Build a [`BoxTree`] from `dom` and `styles` without external pseudo-element styles.
#[must_use]
pub fn build_box_tree(dom: &SlabDom, styles: &StyleMap) -> BoxTree {
    build_box_tree_with_resources(dom, styles, None, None, None)
}

/// Build a [`BoxTree`] iteratively from `dom`, `styles`, and optional `pseudo_styles`.
///
/// Uses an explicit stack so deeply nested DOM trees (200+ levels) never overflow the call stack.
#[must_use]
pub fn build_box_tree_with_pseudos(
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
) -> BoxTree {
    build_box_tree_with_resources(dom, styles, pseudo_styles, None, None)
}

/// Build a [`BoxTree`] iteratively with optional pseudo-element styles and decoded image cache.
#[must_use]
pub(crate) fn build_box_tree_with_resources(
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> BoxTree {
    let mut tree = BoxTree {
        boxes: Vec::with_capacity(dom.len()),
        child_ids: Vec::with_capacity(dom.len()),
        root: None,
        by_dom_slot: vec![ABSENT_BOX; dom.slot_capacity()],
        table_cells: HashMap::new(),
        table_cols: HashMap::new(),
        table_sections: HashMap::new(),
        replaced_meta: HashMap::new(),
    };

    let doc_slot = dom.document_slot();
    let Some(doc_node) = dom.get(doc_slot) else {
        return tree;
    };

    let root_node = LayoutBoxNode {
        dom_slot: Some(doc_slot),
        slot_generation: doc_node.generation,
        kind: BoxKind::Block,
        formatting_context: FormattingContext::Block,
        is_bfc: true,
        out_of_flow: None,
        float: Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    let Some(root_id) = tree.alloc(root_node) else {
        return tree;
    };
    tree.root = Some(root_id);

    let mut stack = vec![Frame::new_box(doc_slot, root_id)];
    push_dom_children(&mut stack, dom, doc_slot, false);

    while let Some(frame) = stack.last_mut() {
        if frame.next_child < frame.raw_children.len() {
            let child_slot = frame.raw_children[frame.next_child];
            frame.next_child += 1;
            visit_child_slot(
                child_slot,
                &mut stack,
                &mut tree,
                dom,
                styles,
                pseudo_styles,
                images,
                base_url,
            );
            continue;
        }
        let Some(done) = stack.pop() else {
            break;
        };
        finalize_frame(done, &mut stack, &mut tree, styles, pseudo_styles);
    }

    tree
}

struct Frame {
    dom_slot: u32,
    box_id: Option<BoxId>,
    raw_children: Vec<u32>,
    next_child: usize,
    collected_children: Vec<BoxId>,
    is_contents: bool,
}

impl Frame {
    fn new_box(dom_slot: u32, box_id: BoxId) -> Self {
        Self {
            dom_slot,
            box_id: Some(box_id),
            raw_children: Vec::new(),
            next_child: 0,
            collected_children: Vec::new(),
            is_contents: false,
        }
    }

    fn new_contents(dom_slot: u32) -> Self {
        Self {
            dom_slot,
            box_id: None,
            raw_children: Vec::new(),
            next_child: 0,
            collected_children: Vec::new(),
            is_contents: true,
        }
    }
}

fn push_dom_children(stack: &mut [Frame], dom: &SlabDom, slot_idx: u32, closed_details: bool) {
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };
    let Some(top) = stack.last_mut() else {
        return;
    };
    if let Some(shadow_slot) = slot.shadow_root
        && let Some(shadow) = dom.get(shadow_slot)
        && matches!(shadow.kind, NodeKind::ShadowRoot(ShadowMode::Open))
    {
        top.raw_children.extend_from_slice(&shadow.children);
        return;
    }
    if closed_details {
        for &c in &slot.children {
            if dom
                .get(c)
                .and_then(NodeSlot::tag)
                .is_some_and(|t| t.eq_ignore_ascii_case("summary"))
            {
                top.raw_children.push(c);
            }
        }
        return;
    }
    top.raw_children.extend_from_slice(&slot.children);
}

#[allow(clippy::too_many_arguments)]
fn visit_child_slot(
    child_slot: u32,
    stack: &mut Vec<Frame>,
    tree: &mut BoxTree,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) {
    let Some(slot) = dom.get(child_slot) else {
        return;
    };
    let style = styles.get(&child_slot);
    if should_skip_node(slot, style) {
        return;
    }
    if let NodeKind::Text(text) = &slot.kind {
        if text.is_empty() {
            return;
        }
        let text_node = LayoutBoxNode {
            dom_slot: Some(child_slot),
            slot_generation: slot.generation,
            kind: BoxKind::Text,
            formatting_context: FormattingContext::None,
            is_bfc: false,
            out_of_flow: None,
            float: Float::None,
            pseudo: None,
            text: Some(text.clone()),
            parent: None,
            children: 0..0,
        };
        if let Some(id) = tree.alloc(text_node)
            && let Some(parent) = stack.last_mut()
        {
            parent.collected_children.push(id);
        }
        return;
    }
    if is_display_contents(style) {
        let closed = is_closed_details(slot);
        stack.push(Frame::new_contents(child_slot));
        push_dom_children(stack, dom, child_slot, closed);
        return;
    }
    if let Some(tag) = slot.tag()
        && (tag.eq_ignore_ascii_case("col") || tag.eq_ignore_ascii_case("colgroup"))
    {
        let table_box_id = stack.iter().rev().find_map(|f| {
            let id = f.box_id?;
            tree.get(id)
                .is_some_and(|n| n.kind == BoxKind::Table)
                .then_some(id)
        });
        collect_table_col_specs(dom, child_slot, styles, table_box_id, tree);
        return;
    }
    let Some(box_node) = make_element_box_node(slot, style) else {
        return;
    };
    let node_kind = box_node.kind;
    let node_fc = box_node.formatting_context;
    let is_list_item = is_list_item_node(slot, style);
    let Some(box_id) = tree.alloc(box_node) else {
        return;
    };
    record_element_metadata(
        tree, box_id, node_kind, node_fc, slot, style, images, base_url,
    );
    let mut next_frame = Frame::new_box(child_slot, box_id);
    if let Some(before_id) = alloc_pseudo_box(
        tree,
        child_slot,
        slot.generation,
        PseudoKind::Before,
        pseudo_styles,
    ) {
        next_frame.collected_children.push(before_id);
    }
    if is_list_item
        && let Some(marker_id) =
            alloc_marker_box(tree, child_slot, slot.generation, style, pseudo_styles)
    {
        next_frame.collected_children.push(marker_id);
    }
    let closed = is_closed_details(slot);
    stack.push(next_frame);
    push_dom_children(stack, dom, child_slot, closed);
}

fn finalize_frame(
    mut done: Frame,
    stack: &mut [Frame],
    tree: &mut BoxTree,
    _styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
) {
    if done.is_contents {
        if let Some(parent) = stack.last_mut() {
            parent.collected_children.extend(done.collected_children);
        }
        return;
    }
    let Some(box_id) = done.box_id else {
        return;
    };
    let generation = tree.get(box_id).map_or(0, |n| n.slot_generation);
    if let Some(after_id) = alloc_pseudo_box(
        tree,
        done.dom_slot,
        generation,
        PseudoKind::After,
        pseudo_styles,
    ) {
        done.collected_children.push(after_id);
    }
    let kind = tree.get(box_id).map_or(BoxKind::Block, |n| n.kind);
    let children = if matches!(
        kind,
        BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid
    ) {
        done.collected_children
            .into_iter()
            .filter(|&cid| {
                !tree.get(cid).is_some_and(|n| {
                    n.kind == BoxKind::Text
                        && n.text
                            .as_deref()
                            .is_some_and(|t| t.chars().all(char::is_whitespace))
                })
            })
            .collect()
    } else {
        done.collected_children
    };
    let wrapped = wrap_anonymous_children(tree, kind, children);
    let has_block_child = wrapped.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.kind.is_block_level() || n.out_of_flow.is_some())
    });
    if matches!(
        kind,
        BoxKind::Block
            | BoxKind::AnonymousBlock
            | BoxKind::InlineBlock
            | BoxKind::TableCell
            | BoxKind::TableCaption
    ) && !has_block_child
        && !wrapped.is_empty()
        && let Some(node) = tree.get_mut(box_id)
        && node.formatting_context != FormattingContext::Replaced
    {
        node.formatting_context = FormattingContext::Inline;
    }
    tree.set_children(box_id, &wrapped);
    if let Some(parent) = stack.last_mut() {
        parent.collected_children.push(box_id);
    }
}

fn wrap_anonymous_children(
    tree: &mut BoxTree,
    parent_kind: BoxKind,
    children: Vec<BoxId>,
) -> Vec<BoxId> {
    if children.is_empty() {
        return children;
    }
    let table_wrapped = if !matches!(
        parent_kind,
        BoxKind::Table | BoxKind::TableSection | BoxKind::TableRow
    ) {
        wrap_orphaned_table_parts(tree, children, BoxKind::Table, FormattingContext::Table)
    } else if parent_kind == BoxKind::Table {
        wrap_direct_table_cells(tree, children)
    } else {
        children
    };
    if !matches!(
        parent_kind,
        BoxKind::Block
            | BoxKind::InlineBlock
            | BoxKind::TableCell
            | BoxKind::TableCaption
            | BoxKind::AnonymousBlock
    ) {
        return table_wrapped;
    }
    let has_block = table_wrapped.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.out_of_flow.is_none() && n.kind.is_block_level())
    });
    let has_inline = table_wrapped.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.out_of_flow.is_none() && n.kind.is_inline_level())
    });
    if !(has_block && has_inline) {
        return table_wrapped;
    }
    wrap_inline_runs_in_anonymous_blocks(tree, table_wrapped)
}

fn wrap_inline_runs_in_anonymous_blocks(tree: &mut BoxTree, children: Vec<BoxId>) -> Vec<BoxId> {
    let mut out = Vec::with_capacity(children.len());
    let mut inline_run: Vec<BoxId> = Vec::new();
    for cid in children {
        let is_block_or_oof = tree
            .get(cid)
            .is_some_and(|n| n.kind.is_block_level() || n.out_of_flow.is_some());
        if is_block_or_oof {
            flush_anon_block(tree, &mut inline_run, &mut out);
            out.push(cid);
        } else {
            inline_run.push(cid);
        }
    }
    flush_anon_block(tree, &mut inline_run, &mut out);
    out
}

fn flush_anon_block(tree: &mut BoxTree, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>) {
    if run.is_empty() {
        return;
    }
    let anon = LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind: BoxKind::AnonymousBlock,
        formatting_context: FormattingContext::Inline,
        is_bfc: false,
        out_of_flow: None,
        float: Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    if let Some(anon_id) = tree.alloc(anon) {
        tree.set_children(anon_id, run);
        out.push(anon_id);
    }
    run.clear();
}

fn wrap_orphaned_table_parts(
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

fn wrap_direct_table_cells(tree: &mut BoxTree, children: Vec<BoxId>) -> Vec<BoxId> {
    let mut out = Vec::with_capacity(children.len());
    let mut cell_run: Vec<BoxId> = Vec::new();
    for cid in children {
        let is_cell = tree.get(cid).is_some_and(|n| n.kind == BoxKind::TableCell);
        if is_cell {
            cell_run.push(cid);
        } else {
            flush_anon_wrapper(
                tree,
                &mut cell_run,
                &mut out,
                BoxKind::TableRow,
                FormattingContext::Table,
            );
            out.push(cid);
        }
    }
    flush_anon_wrapper(
        tree,
        &mut cell_run,
        &mut out,
        BoxKind::TableRow,
        FormattingContext::Table,
    );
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
    let wrapper = LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind,
        formatting_context: fc,
        is_bfc: kind == BoxKind::Table,
        out_of_flow: None,
        float: Float::None,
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

fn should_skip_node(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    if matches!(
        slot.kind,
        NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
            | NodeKind::ShadowRoot(ShadowMode::Closed)
    ) {
        return true;
    }
    if let Some(tag) = slot.tag()
        && is_non_rendered_tag(tag)
    {
        return true;
    }
    if slot.attr("hidden").is_some() {
        return true;
    }
    style.is_some_and(|s| s.display == Display::None)
}

fn is_non_rendered_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "head" | "script" | "style" | "meta" | "link" | "title" | "noscript" | "template"
    )
}

fn is_closed_details(slot: &NodeSlot) -> bool {
    slot.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("details"))
        && slot.attr("open").is_none()
}

fn is_display_contents(style: Option<&ComputedStyle>) -> bool {
    style.is_some_and(|s| {
        s.display == Display::Contents || s.display_computed.as_deref() == Some("contents")
    })
}

fn is_list_item_node(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
    if let Some(s) = style {
        if s.list_style_type == ListStyleType::None {
            return false;
        }
        if s.display_computed
            .as_deref()
            .is_some_and(|d| d.contains("list-item"))
        {
            return true;
        }
    }
    slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("li"))
}

fn make_element_box_node(slot: &NodeSlot, style: Option<&ComputedStyle>) -> Option<LayoutBoxNode> {
    let tag = slot.tag()?;
    let (kind, fc, is_bfc, out_of_flow, float) = classify_element(tag, style);
    Some(LayoutBoxNode {
        dom_slot: Some(slot.slot_index),
        slot_generation: slot.generation,
        kind,
        formatting_context: fc,
        is_bfc,
        out_of_flow,
        float,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    })
}

fn classify_element(
    tag: &str,
    style: Option<&ComputedStyle>,
) -> (BoxKind, FormattingContext, bool, Option<Position>, Float) {
    if is_replaced_tag(tag) {
        let is_block_outer = style.is_some_and(|s| {
            matches!(
                s.display_computed.as_deref(),
                Some("block" | "flow-root" | "list-item" | "flex" | "grid" | "table")
            )
        });
        let kind = if is_block_outer {
            BoxKind::Block
        } else {
            BoxKind::Replaced
        };
        return (
            kind,
            FormattingContext::Replaced,
            true,
            style.and_then(out_of_flow_of),
            style.map_or(Float::None, |s| s.float),
        );
    }
    let Some(s) = style else {
        let kind = default_tag_box_kind(tag);
        let fc = match kind {
            BoxKind::Table | BoxKind::TableSection | BoxKind::TableRow | BoxKind::TableCell => {
                FormattingContext::Table
            }
            BoxKind::Inline => FormattingContext::Inline,
            _ => FormattingContext::Block,
        };
        let is_bfc = matches!(kind, BoxKind::Table | BoxKind::TableCell);
        return (kind, fc, is_bfc, None, Float::None);
    };
    let out_of_flow = out_of_flow_of(s);
    let float = s.float;
    let disp_str = s.display_computed.as_deref();
    let kind = match (disp_str, s.display) {
        (Some("inline-block"), _) => BoxKind::InlineBlock,
        (Some("inline-flex"), _) => BoxKind::InlineFlex,
        (_, Display::Flex) => BoxKind::Flex,
        (Some("inline-grid"), _) => BoxKind::InlineGrid,
        (_, Display::Grid) => BoxKind::Grid,
        (Some("inline-table"), _) | (_, Display::Table) => BoxKind::Table,
        (Some("table-row-group" | "table-header-group" | "table-footer-group"), _) => {
            BoxKind::TableSection
        }
        (_, Display::TableRow) | (Some("table-row"), _) => BoxKind::TableRow,
        (_, Display::TableCell) | (Some("table-cell"), _) => BoxKind::TableCell,
        (Some("table-caption"), _) => BoxKind::TableCaption,
        (_, Display::Inline) => BoxKind::Inline,
        (_, Display::FlowRoot) => BoxKind::Block,
        _ => match tag.to_ascii_lowercase().as_str() {
            "caption" => BoxKind::TableCaption,
            "thead" | "tbody" | "tfoot" => BoxKind::TableSection,
            "tr" => BoxKind::TableRow,
            "td" | "th" => BoxKind::TableCell,
            _ => BoxKind::Block,
        },
    };
    let fc = match kind {
        BoxKind::Flex | BoxKind::InlineFlex => FormattingContext::Flex,
        BoxKind::Grid | BoxKind::InlineGrid => FormattingContext::Grid,
        BoxKind::Table | BoxKind::TableSection | BoxKind::TableRow => FormattingContext::Table,
        BoxKind::TableCell | BoxKind::TableCaption => FormattingContext::Block,
        BoxKind::Inline => FormattingContext::Inline,
        _ if s.multicol.as_deref().is_some_and(MulticolSpec::is_multicol) => {
            FormattingContext::Columns
        }
        _ => FormattingContext::Block,
    };
    let creates_bfc = s.display == Display::FlowRoot
        || s.overflow_x != Overflow::Visible
        || s.overflow_y != Overflow::Visible
        || s.float != Float::None
        || out_of_flow.is_some()
        || s.multicol.as_deref().is_some_and(MulticolSpec::is_multicol)
        || matches!(
            kind,
            BoxKind::InlineBlock
                | BoxKind::Flex
                | BoxKind::InlineFlex
                | BoxKind::Grid
                | BoxKind::InlineGrid
                | BoxKind::Table
                | BoxKind::TableCell
                | BoxKind::TableCaption
        );
    (kind, fc, creates_bfc, out_of_flow, float)
}

fn out_of_flow_of(s: &ComputedStyle) -> Option<Position> {
    matches!(s.position, Position::Absolute | Position::Fixed).then_some(s.position)
}

fn is_replaced_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "img"
            | "svg"
            | "canvas"
            | "video"
            | "audio"
            | "iframe"
            | "embed"
            | "object"
            | "input"
            | "button"
            | "select"
            | "textarea"
    )
}

fn default_tag_box_kind(tag: &str) -> BoxKind {
    match tag.to_ascii_lowercase().as_str() {
        "table" => BoxKind::Table,
        "thead" | "tbody" | "tfoot" => BoxKind::TableSection,
        "tr" => BoxKind::TableRow,
        "td" | "th" => BoxKind::TableCell,
        "caption" => BoxKind::TableCaption,
        "span" | "a" | "em" | "strong" | "b" | "i" | "u" | "s" | "small" | "code" | "label"
        | "sub" | "sup" | "abbr" | "cite" | "q" | "mark" | "time" | "br" => BoxKind::Inline,
        _ => BoxKind::Block,
    }
}

fn alloc_pseudo_box(
    tree: &mut BoxTree,
    dom_slot: u32,
    generation: u32,
    pseudo: PseudoKind,
    pseudo_styles: Option<&PseudoStyleMap>,
) -> Option<BoxId> {
    let kind_key = match pseudo {
        PseudoKind::Before => PseudoElementKind::Before,
        PseudoKind::After => PseudoElementKind::After,
        PseudoKind::Marker => PseudoElementKind::Marker,
    };
    let style = pseudo_styles?.get(&(dom_slot, kind_key))?;
    let text = content_to_plain_text(&style.content)?;
    tree.alloc(LayoutBoxNode {
        dom_slot: Some(dom_slot),
        slot_generation: generation,
        kind: BoxKind::Pseudo,
        formatting_context: FormattingContext::None,
        is_bfc: false,
        out_of_flow: out_of_flow_of(style),
        float: style.float,
        pseudo: Some(pseudo),
        text: Some(text),
        parent: None,
        children: 0..0,
    })
}

fn alloc_marker_box(
    tree: &mut BoxTree,
    dom_slot: u32,
    generation: u32,
    style: Option<&ComputedStyle>,
    pseudo_styles: Option<&PseudoStyleMap>,
) -> Option<BoxId> {
    let text = if let Some(ms) =
        pseudo_styles.and_then(|m| m.get(&(dom_slot, PseudoElementKind::Marker)))
    {
        content_to_plain_text(&ms.content).unwrap_or_else(|| "\u{2022} ".to_owned())
    } else {
        match style.map(|s| &s.list_style_type) {
            Some(ListStyleType::Circle) => "\u{25E6} ".to_owned(),
            Some(ListStyleType::Square) => "\u{25AA} ".to_owned(),
            Some(ListStyleType::None) => return None,
            _ => "\u{2022} ".to_owned(),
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
