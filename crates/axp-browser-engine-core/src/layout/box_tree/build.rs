//! Iterative (stack-safe) builder transforming `SlabDom` + `StyleMap` into a [`BoxTree`].

use std::collections::HashMap;

use crate::css::{
    ComputedStyle, Display, Float, ListStyleType, MulticolSpec, Overflow, Position,
    PseudoElementKind, StyleMap,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::images::DecodedImageCache;

use super::build_meta::{
    collect_select_options, collect_slot_assigned_nodes, collect_table_col_specs,
    collect_textarea_text, is_table_col, is_table_col_group, record_element_metadata,
    wrap_direct_table_cells,
};
use super::build_pseudo::{alloc_marker_box, alloc_pseudo_box};
use super::tree::{
    ABSENT_BOX, BoxId, BoxKind, BoxTree, FormattingContext, HtmlLayoutHint, LayoutBoxNode,
    PseudoKind,
};

pub use crate::css::PseudoStyleMap;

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
        select_options: HashMap::new(),
        textarea_text: HashMap::new(),
        pseudo_styles: HashMap::new(),
        html_hints: HashMap::new(),
    };
    if let Some(ps_map) = pseudo_styles {
        tree.pseudo_styles.reserve(ps_map.len());
        for (&(slot, kind), style) in ps_map {
            let pk = match kind {
                PseudoElementKind::Before => PseudoKind::Before,
                PseudoElementKind::After => PseudoKind::After,
                PseudoElementKind::Marker => PseudoKind::Marker,
                _ => continue,
            };
            tree.pseudo_styles.insert((slot, pk), style.clone());
        }
    }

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
    push_dom_children(&mut stack, dom, doc_slot);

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

pub(super) struct Frame {
    dom_slot: u32,
    box_id: Option<BoxId>,
    pub(super) raw_children: Vec<u32>,
    pub(super) next_child: usize,
    pub(super) collected_children: Vec<BoxId>,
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

    pub(super) fn new_contents(dom_slot: u32) -> Self {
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

fn push_dom_children(stack: &mut [Frame], dom: &SlabDom, slot_idx: u32) {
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
    if let Some(assigned) = collect_slot_assigned_nodes(dom, slot_idx) {
        top.raw_children.extend(assigned);
        return;
    }
    top.raw_children.extend_from_slice(&slot.children);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn visit_child_slot(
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
        stack.push(Frame::new_contents(child_slot));
        push_dom_children(stack, dom, child_slot);
        return;
    }
    if is_table_col_group(slot, style) || is_table_col(slot, style) {
        let table_box_id = stack.iter().rev().find_map(|f| {
            let id = f.box_id?;
            tree.get(id)
                .is_some_and(|n| n.kind == BoxKind::Table)
                .then_some(id)
        });
        collect_table_col_specs(dom, child_slot, styles, table_box_id, tree);
    }
    push_element_box(
        child_slot,
        slot,
        style,
        stack,
        tree,
        dom,
        styles,
        pseudo_styles,
        images,
        base_url,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_element_box(
    child_slot: u32,
    slot: &crate::dom::NodeSlot,
    style: Option<&ComputedStyle>,
    stack: &mut Vec<Frame>,
    tree: &mut BoxTree,
    dom: &SlabDom,
    styles: &StyleMap,
    pseudo_styles: Option<&PseudoStyleMap>,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) {
    let Some(mut box_node) = make_element_box_node(slot, style) else {
        return;
    };
    box_node.is_bfc |= stack
        .last()
        .is_some_and(|f| f.dom_slot == dom.document_slot());
    let node_kind = box_node.kind;
    let node_fc = box_node.formatting_context;
    let is_list_item = is_list_item_node(slot, style);
    let Some(box_id) = tree.alloc(box_node) else {
        return;
    };
    let root_font_size = dom
        .get(dom.document_slot())
        .and_then(|doc| {
            doc.children.iter().copied().find(|&cid| {
                dom.get(cid)
                    .and_then(|s| s.tag())
                    .is_some_and(|t| t.eq_ignore_ascii_case("html"))
            })
        })
        .and_then(|idx| styles.get(&idx))
        .map_or(16.0, |s| s.font_size);
    record_element_metadata(
        tree,
        box_id,
        node_kind,
        node_fc,
        slot,
        style,
        root_font_size,
        images,
        base_url,
    );
    collect_select_options(tree, box_id, dom, slot.slot_index);
    collect_textarea_text(tree, box_id, dom, slot.slot_index);
    let parent_is_flex_or_grid = matches!(
        node_kind,
        BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid
    );
    let mut next_frame = Frame::new_box(child_slot, box_id);
    if let Some(before_id) = alloc_pseudo_box(
        tree,
        child_slot,
        slot.generation,
        PseudoKind::Before,
        parent_is_flex_or_grid,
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
    if is_closed_details(slot) {
        tree.html_hints
            .insert(box_id.0, HtmlLayoutHint::ClosedDetails);
    } else if slot
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("summary"))
    {
        tree.html_hints.insert(box_id.0, HtmlLayoutHint::Summary);
    }
    stack.push(next_frame);
    push_dom_children(stack, dom, child_slot);
}

pub(super) fn finalize_frame(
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
    let (generation, kind) = tree
        .get(box_id)
        .map_or((0, BoxKind::Block), |n| (n.slot_generation, n.kind));
    let parent_is_flex_or_grid = matches!(
        kind,
        BoxKind::Flex | BoxKind::InlineFlex | BoxKind::Grid | BoxKind::InlineGrid
    );
    if let Some(after_id) = alloc_pseudo_box(
        tree,
        done.dom_slot,
        generation,
        PseudoKind::After,
        parent_is_flex_or_grid,
        pseudo_styles,
    ) {
        done.collected_children.push(after_id);
    }
    if parent_is_flex_or_grid {
        done.collected_children.retain(|&cid| {
            let keep = !tree.get(cid).is_some_and(is_whitespace_text);
            if keep && let Some(child) = tree.get_mut(cid) {
                child.is_bfc = true;
            }
            keep
        });
    }
    let wrapped = wrap_anonymous_children(tree, kind, done.collected_children);
    let has_block_child = wrapped.iter().any(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none() && n.float == Float::None && n.kind.is_block_level()
        })
    });
    let has_inline_child = wrapped.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.out_of_flow.is_none() && n.kind.is_inline_level())
    });
    let has_non_ws_inline_child = wrapped.iter().any(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none() && n.kind.is_inline_level() && !is_whitespace_text(n)
        })
    });
    let has_float_block_child = wrapped.iter().any(|&cid| {
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none() && n.float != Float::None && n.kind.is_block_level()
        })
    });
    if matches!(
        kind,
        BoxKind::Block
            | BoxKind::AnonymousBlock
            | BoxKind::InlineBlock
            | BoxKind::TableCell
            | BoxKind::TableCaption
    ) && !has_block_child
        && has_inline_child
        && (has_non_ws_inline_child || !has_float_block_child)
        && tree.html_hint(box_id) != Some(HtmlLayoutHint::ClosedDetails)
        && let Some(node) = tree.get_mut(box_id)
        && node.formatting_context != FormattingContext::Replaced
        && node.formatting_context != FormattingContext::Columns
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
        tree.get(cid).is_some_and(|n| {
            n.out_of_flow.is_none() && n.float == Float::None && n.kind.is_block_level()
        })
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
        let is_block_or_oof = tree.get(cid).is_some_and(|n| {
            (n.kind.is_block_level() && n.float == Float::None) || n.out_of_flow.is_some()
        });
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
    let has_float = run
        .iter()
        .any(|&cid| tree.get(cid).is_some_and(|n| n.float != Float::None));
    let has_non_float_inline = run.iter().any(|&cid| {
        tree.get(cid)
            .is_some_and(|n| n.float == Float::None && !is_whitespace_text(n))
    });
    if has_float && !has_non_float_inline {
        for &cid in run.iter() {
            if tree.get(cid).is_some_and(|n| n.float != Float::None) {
                out.push(cid);
            }
        }
        run.clear();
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

pub(super) fn should_skip_node(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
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

pub(super) fn is_display_contents(style: Option<&ComputedStyle>) -> bool {
    style.is_some_and(|s| {
        s.display == Display::Contents || s.display_computed.as_deref() == Some("contents")
    })
}

pub(super) fn is_whitespace_text(n: &LayoutBoxNode) -> bool {
    n.kind == BoxKind::Text
        && n.text
            .as_deref()
            .is_some_and(|t| t.chars().all(char::is_whitespace))
}

pub(super) fn is_list_item_node(slot: &NodeSlot, style: Option<&ComputedStyle>) -> bool {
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

pub(super) fn make_element_box_node(
    slot: &NodeSlot,
    style: Option<&ComputedStyle>,
) -> Option<LayoutBoxNode> {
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
    if is_replaced_tag(tag) && !is_button_layout_container(tag, style) {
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
    let blockify = float != Float::None || out_of_flow.is_some();
    let disp_str = s.display_computed.as_deref();
    let kind = match (disp_str, s.display) {
        (Some("inline-block"), _) if blockify => BoxKind::Block,
        (Some("inline-block"), _) => BoxKind::InlineBlock,
        (Some("inline-flex"), _) if blockify => BoxKind::Flex,
        (Some("inline-flex"), _) => BoxKind::InlineFlex,
        (_, Display::Flex) => BoxKind::Flex,
        (Some("inline-grid"), _) if blockify => BoxKind::Grid,
        (Some("inline-grid"), _) => BoxKind::InlineGrid,
        (_, Display::Grid) => BoxKind::Grid,
        (Some("table-row-group" | "table-header-group" | "table-footer-group"), _) => {
            BoxKind::TableSection
        }
        (_, Display::TableRow) | (Some("table-row"), _) => BoxKind::TableRow,
        (_, Display::TableCell) | (Some("table-cell"), _) => BoxKind::TableCell,
        (Some("table-caption"), _) => BoxKind::TableCaption,
        (Some("table-column-group" | "table-column"), _) => BoxKind::Block,
        (Some("inline-table"), _) | (_, Display::Table) => BoxKind::Table,
        (_, Display::Inline) if blockify => BoxKind::Block,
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

pub(super) fn out_of_flow_of(s: &ComputedStyle) -> Option<Position> {
    matches!(s.position, Position::Absolute | Position::Fixed).then_some(s.position)
}

fn is_button_layout_container(tag: &str, style: Option<&ComputedStyle>) -> bool {
    tag.eq_ignore_ascii_case("button")
        && style.is_some_and(|s| {
            matches!(
                s.display,
                Display::Flex | Display::Grid | Display::FlowRoot | Display::Table
            ) || matches!(
                s.display_computed.as_deref(),
                Some(
                    "flex"
                        | "inline-flex"
                        | "grid"
                        | "inline-grid"
                        | "flow-root"
                        | "table"
                        | "inline-table"
                )
            )
        })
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
