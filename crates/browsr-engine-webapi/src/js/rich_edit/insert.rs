//! New text, lines, and paragraphs at the caret.

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::dom_offsets::utf8_to_utf16_offset;

use super::blocks::BlockChange;
use super::delete::{byte_at, insert_at, new_break, set_text};
use super::spaces::join;
use super::tree::{
    Editor, Leaf, Point, child_toward, children, has_tag, is_block, place, text, text_len,
};

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const CELLS: &[&str] = &["td", "th", "caption"];

pub(super) fn new_element(dom: &mut SlabDom, tag: &str) -> u32 {
    let tag = tag.to_owned();
    dom.alloc_slot(NodeKind::Element { tag }, Vec::new())
}

/// Return a copy of the element `slot` without its children and its `id`.
pub(super) fn copy_element(dom: &mut SlabDom, slot: u32) -> Option<u32> {
    let node = dom.get(slot)?;
    let kind = node.kind.clone();
    let mut attributes = node.attrs.clone();
    attributes.retain(|(name, _)| !name.eq_ignore_ascii_case("id"));
    Some(dom.alloc_slot(kind, attributes))
}

pub(super) fn move_children(dom: &mut SlabDom, from: u32, index: usize, into: u32) {
    let nodes = children(dom, from)
        .get(index..)
        .unwrap_or_default()
        .to_vec();
    for slot in nodes {
        dom.append_child(into, slot);
    }
}

/// Divide the tree at `point` up to `ancestor`. Return the index in it where the rest starts.
pub(super) fn split_up_to(dom: &mut SlabDom, point: Point, ancestor: u32) -> Option<usize> {
    let mut cur = point;
    if let Some(value) = text(dom, point.slot) {
        let (parent, index) = place(dom, point.slot)?;
        let byte = byte_at(value, point.offset);
        let offset = if byte == 0 {
            index
        } else if byte == value.len() {
            index + 1
        } else {
            let (head, tail) = (value[..byte].to_owned(), value[byte..].to_owned());
            set_text(dom, point.slot, head);
            let rest = dom.alloc_slot(NodeKind::Text(tail), Vec::new());
            insert_at(dom, parent, index + 1, rest);
            index + 1
        };
        cur = Point {
            slot: parent,
            offset,
        };
    }
    while cur.slot != ancestor {
        let (parent, index) = place(dom, cur.slot)?;
        let offset = if cur.offset == 0 {
            index
        } else {
            if cur.offset < children(dom, cur.slot).len() {
                let rest = copy_element(dom, cur.slot)?;
                insert_at(dom, parent, index + 1, rest);
                move_children(dom, cur.slot, cur.offset, rest);
            }
            index + 1
        };
        cur = Point {
            slot: parent,
            offset,
        };
    }
    Some(cur.offset)
}

impl Editor {
    /// Insert `value` at the caret. Return the new caret.
    pub(super) fn insert_text(
        self,
        dom: &mut SlabDom,
        caret: Point,
        value: &str,
        removed: &mut Vec<u32>,
    ) -> Point {
        let mut caret = self.in_text(dom, caret);
        // The break of an empty line goes away when the line has text.
        let filler = self.filler_at(dom, caret);
        if let Some((slot, index)) = filler.and_then(|slot| place(dom, slot))
            && caret.slot == slot
            && caret.offset > index
        {
            caret.offset = index;
        }
        if text(dom, caret.slot).is_none() {
            let slot = dom.alloc_slot(NodeKind::Text(String::new()), Vec::new());
            insert_at(dom, caret.slot, caret.offset, slot);
            caret = Point { slot, offset: 0 };
        }
        if let Some(slot) = filler {
            dom.detach(slot);
            removed.push(slot);
        }
        let Some(old) = text(dom, caret.slot) else {
            return caret;
        };
        let (before, after) = old.split_at(byte_at(old, caret.offset));
        let (new, byte) = if self.keeps_spaces {
            (
                format!("{before}{value}{after}"),
                before.len() + value.len(),
            )
        } else {
            let edge = |at_start| self.is_line_edge(dom, caret, at_start);
            join(before, value, after, edge(true), edge(false))
        };
        let offset = utf8_to_utf16_offset(&new, byte).unwrap_or(0);
        set_text(dom, caret.slot, new);
        Point {
            slot: caret.slot,
            offset,
        }
    }

    /// Return the break that only gives the empty line at `caret` its height.
    fn filler_at(self, dom: &SlabDom, caret: Point) -> Option<u32> {
        if text_len(dom, caret.slot) > 0 {
            return None;
        }
        let block = self.block(dom, caret.slot);
        let in_block = |leaf: Option<Leaf>| match leaf {
            Some(Leaf::Break(slot)) if self.block(dom, slot) == block => Some(slot),
            _ => None,
        };
        if let Some(slot) = in_block(self.next_leaf(dom, caret, false)) {
            let is_filler = self.is_line_edge(dom, caret, true) && self.is_last_break(dom, slot);
            return is_filler.then_some(slot);
        }
        // The caret is after the only break of the block.
        let slot = in_block(self.next_leaf(dom, caret, true))?;
        let (parent, offset) = place(dom, slot)?;
        let before = Point {
            slot: parent,
            offset,
        };
        let is_alone = self.is_last_break(dom, slot)
            && self
                .next_leaf(dom, before, true)
                .is_none_or(|leaf| self.block(dom, leaf.slot()) != block);
        is_alone.then_some(slot)
    }

    /// Return whether nothing visible follows the break `slot` in its block.
    fn is_last_break(self, dom: &SlabDom, slot: u32) -> bool {
        let Some((parent, index)) = place(dom, slot) else {
            return false;
        };
        let end = Point {
            slot: parent,
            offset: index + 1,
        };
        self.next_leaf(dom, end, false)
            .is_none_or(|next| self.block(dom, next.slot()) != self.block(dom, slot))
    }

    /// Start a new line in an element that holds only plain text. Return the caret.
    pub(super) fn insert_plain_break(
        self,
        dom: &mut SlabDom,
        caret: Point,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        if !self.keeps_spaces {
            return self.insert_break(dom, caret);
        }
        let caret = self.in_text(dom, caret);
        let is_at_end = text_len(dom, caret.slot) == caret.offset
            && self.next_leaf(dom, caret, false).is_none();
        // The page shows a last line only when something is in it.
        let breaks = if is_at_end { "\n\n" } else { "\n" };
        let mut caret = self.insert_text(dom, caret, breaks, removed);
        if is_at_end {
            caret.offset = caret.offset.saturating_sub(1);
        }
        Some(caret)
    }

    /// Leave a list or a quote with Backspace. Return `None` when the caret is not at its start.
    pub(super) fn leave_block(
        self,
        dom: &mut SlabDom,
        caret: Point,
        removed: &mut Vec<u32>,
    ) -> Option<(Point, Point)> {
        if !self.is_line_edge(dom, caret, true) {
            return None;
        }
        let block = self.block(dom, caret.slot);
        if !has_tag(dom, block, &["li"]) {
            return None;
        }
        let before = self.next_leaf(dom, caret, true);
        if before.is_some_and(|leaf| self.block(dom, leaf.slot()) == block) {
            return None;
        }
        let is_empty = !matches!(
            self.edge_leaf(dom, block, false),
            Some(Leaf::Text(_) | Leaf::Atom(_))
        );
        if is_empty {
            return self
                .leave_list(dom, block, removed)
                .map(|caret| (caret, caret));
        }
        if before.is_some() {
            return None;
        }
        self.change_blocks(dom, (caret, caret), &BlockChange::Outdent, removed)?;
        Some((caret, caret))
    }

    /// Start a new line in the same block. Return the caret.
    pub(super) fn insert_break(self, dom: &mut SlabDom, caret: Point) -> Option<Point> {
        let parent = if text(dom, caret.slot).is_some() {
            place(dom, caret.slot)?.0
        } else {
            caret.slot
        };
        let index = split_up_to(dom, caret, parent)?;
        let after = Point {
            slot: parent,
            offset: index,
        };
        let is_last = match self.next_leaf(dom, after, false) {
            None => true,
            Some(leaf) => self.block(dom, leaf.slot()) != self.block(dom, parent),
        };
        let line = new_break(dom);
        insert_at(dom, parent, index, line);
        if is_last {
            // The page shows a last line only when something is in it.
            let filler = new_break(dom);
            insert_at(dom, parent, index + 1, filler);
        }
        Some(Point {
            slot: parent,
            offset: index + 1,
        })
    }

    /// Start a new paragraph. Return the caret in it.
    pub(super) fn insert_paragraph(
        self,
        dom: &mut SlabDom,
        caret: Point,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        let block = self.block(dom, caret.slot);
        if block == self.host || has_tag(dom, block, CELLS) {
            return self.split_bare_line(dom, caret, block);
        }
        let is_empty = !matches!(
            self.edge_leaf(dom, block, false),
            Some(Leaf::Text(_) | Leaf::Atom(_))
        );
        if has_tag(dom, block, &["li"]) && is_empty {
            return self.leave_list(dom, block, removed);
        }
        let index = split_up_to(dom, caret, block)?;
        let rest = Point {
            slot: block,
            offset: index,
        };
        let is_at_end = self
            .next_leaf(dom, rest, false)
            .is_none_or(|leaf| self.block(dom, leaf.slot()) != block);
        let new = if is_at_end && has_tag(dom, block, HEADINGS) {
            new_element(dom, "div")
        } else {
            copy_element(dom, block)?
        };
        let (parent, position) = place(dom, block)?;
        insert_at(dom, parent, position + 1, new);
        move_children(dom, block, index, new);
        self.fill_empty_block(dom, block);
        self.fill_empty_block(dom, new);
        let start = self.start_in(dom, new);
        self.settle_spaces(dom, caret);
        self.settle_spaces(dom, start);
        Some(start)
    }

    /// Put the line after the caret, which is directly in `parent`, into a new `<div>`.
    fn split_bare_line(self, dom: &mut SlabDom, caret: Point, parent: u32) -> Option<Point> {
        let index = split_up_to(dom, caret, parent)?;
        let nodes = children(dom, parent);
        let is_line_end = |slot: &u32| is_block(dom, *slot) || has_tag(dom, *slot, &["br"]);
        let line = nodes[index.min(nodes.len())..].iter();
        let line: Vec<u32> = line
            .take_while(|slot| !is_line_end(slot))
            .copied()
            .collect();
        let last_break = nodes
            .get(index + line.len())
            .copied()
            .filter(|&slot| has_tag(dom, slot, &["br"]));
        let before = Point {
            slot: parent,
            offset: index,
        };
        let is_first_empty = self.is_line_edge(dom, before, true);
        let new = new_element(dom, "div");
        insert_at(dom, parent, index, new);
        for slot in line.into_iter().chain(last_break) {
            dom.append_child(new, slot);
        }
        self.fill_empty_block(dom, new);
        if is_first_empty {
            let first = new_element(dom, "div");
            insert_at(dom, parent, index, first);
            self.fill_empty_block(dom, first);
        }
        let start = self.start_in(dom, new);
        self.settle_spaces(dom, caret);
        self.settle_spaces(dom, start);
        Some(start)
    }

    /// Replace the empty item `item` by a paragraph after its list.
    fn leave_list(self, dom: &mut SlabDom, item: u32, removed: &mut Vec<u32>) -> Option<Point> {
        let (list, index) = place(dom, item)?;
        if list == self.host {
            return None;
        }
        let (parent, position) = place(dom, list)?;
        // An item of an inner list becomes an item of the outer one.
        let outer_item = (parent != self.host && has_tag(dom, parent, &["li"])).then_some(parent);
        let (parent, position, new) = match outer_item {
            Some(outer) => {
                let (outer_list, outer_index) = place(dom, outer)?;
                (outer_list, outer_index, new_element(dom, "li"))
            }
            None => (parent, position, new_element(dom, "div")),
        };
        insert_at(dom, parent, position + 1, new);
        if index + 1 < children(dom, list).len() {
            let rest = copy_element(dom, list)?;
            move_children(dom, list, index + 1, rest);
            if outer_item.is_some() {
                dom.append_child(new, rest);
            } else {
                insert_at(dom, parent, position + 2, rest);
            }
        }
        dom.detach(item);
        removed.push(item);
        if self.edge_leaf(dom, list, false).is_none() {
            dom.detach(list);
            removed.push(list);
        }
        let line = new_break(dom);
        insert_at(dom, new, 0, line);
        Some(Point {
            slot: new,
            offset: 0,
        })
    }

    /// Return the first place for the caret in the block `slot`.
    fn start_in(self, dom: &SlabDom, slot: u32) -> Point {
        let start = Point { slot, offset: 0 };
        match self.edge_leaf(dom, slot, false) {
            Some(Leaf::Text(slot)) => Point { slot, offset: 0 },
            Some(leaf) => {
                place(dom, leaf.slot()).map_or(start, |(slot, offset)| Point { slot, offset })
            }
            None => start,
        }
    }

    /// Insert `nodes` at the caret. Return the caret after them.
    pub(super) fn insert_nodes(
        self,
        dom: &mut SlabDom,
        caret: Point,
        nodes: &[u32],
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        let mut caret = caret;
        if let Some(filler) = self.filler_at(dom, caret) {
            if let Some((parent, index)) = place(dom, filler)
                && caret.slot == parent
                && caret.offset > index
            {
                caret.offset = index;
            }
            dom.detach(filler);
            removed.push(filler);
        }
        let block = self.block(dom, caret.slot);
        let has_block = nodes.iter().any(|&slot| is_block(dom, slot));
        let parent = if has_block && block != self.host {
            // A paragraph cannot hold another block, so the nodes go beside it.
            let index = split_up_to(dom, caret, block)?;
            let (parent, position) = place(dom, block)?;
            if index < children(dom, block).len() {
                let rest = copy_element(dom, block)?;
                insert_at(dom, parent, position + 1, rest);
                move_children(dom, block, index, rest);
                if self.edge_leaf(dom, rest, false).is_none() {
                    dom.detach(rest);
                }
            }
            parent
        } else if text(dom, caret.slot).is_some() {
            place(dom, caret.slot)?.0
        } else {
            caret.slot
        };
        let index = if parent == block || !has_block || block == self.host {
            split_up_to(dom, caret, parent)?
        } else {
            place(dom, block)?.1 + 1
        };
        for (shift, &slot) in nodes.iter().enumerate() {
            insert_at(dom, parent, index + shift, slot);
        }
        let is_replaced = has_block
            && block != self.host
            && !matches!(
                self.edge_leaf(dom, block, false),
                Some(Leaf::Text(_) | Leaf::Atom(_))
            );
        let last = nodes.last().copied()?;
        if is_replaced && child_toward(dom, block, last).is_none() {
            dom.detach(block);
            removed.push(block);
        }
        let end = match self.edge_leaf(dom, last, true) {
            Some(Leaf::Text(slot)) => Point {
                slot,
                offset: text_len(dom, slot),
            },
            _ => {
                let (slot, offset) = place(dom, last)?;
                Point {
                    slot,
                    offset: offset + 1,
                }
            }
        };
        debug_assert_ne!(end.slot, NO_NODE);
        Some(end)
    }
}
