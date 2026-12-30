//! Removal of text, breaks, and block edges.

use unicode_segmentation::UnicodeSegmentation;

use crate::dom::{NodeKind, SlabDom};
use crate::dom_offsets::{utf8_to_utf16_offset, utf16_to_utf8_offset};

use super::spaces::join;
use super::tree::{
    Editor, Leaf, Point, ancestors, child_toward, children, has_tag, is_block, is_space, place,
    text, text_len,
};

/// How much one key press removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Amount {
    /// Delete a single grapheme cluster.
    Character,
    /// Delete a single word.
    Word,
}

/// Return the byte for a UTF-16 offset in `text`.
pub(super) fn byte_at(text: &str, offset: usize) -> usize {
    utf16_to_utf8_offset(text, offset).unwrap_or(text.len())
}

fn units(text: &str, byte: usize) -> usize {
    utf8_to_utf16_offset(text, byte).unwrap_or(byte)
}

/// Replace the text of the text node `slot`.
pub(super) fn set_text(dom: &mut SlabDom, slot: u32, value: String) {
    if text(dom, slot) != Some(&value)
        && let Some(NodeKind::Text(text)) = dom.get_mut(slot).map(|node| &mut node.kind)
    {
        *text = value;
    }
}

/// Return the bytes before `before.len()` that one key press removes.
fn len_before(before: &str, amount: Amount, keeps_spaces: bool) -> usize {
    let mut kept = before;
    if amount == Amount::Word {
        kept = kept.trim_end_matches(|ch: char| ch.is_whitespace());
        let start = kept.split_word_bound_indices().next_back();
        return before.len() - start.map_or(0, |(start, _)| start);
    }
    if !keeps_spaces && kept.ends_with(is_space) {
        kept = kept.trim_end_matches(is_space);
    } else {
        let last = kept.graphemes(true).next_back().map_or(0, str::len);
        kept = &kept[..kept.len() - last];
    }
    before.len() - kept.len()
}

/// Return the bytes at the start of `after` that one key press removes.
fn len_after(after: &str, amount: Amount, keeps_spaces: bool) -> usize {
    if amount == Amount::Word {
        let rest = after.trim_start_matches(|ch: char| ch.is_whitespace());
        let word = rest.split_word_bounds().next().map_or(0, str::len);
        return after.len() - rest.len() + word;
    }
    if !keeps_spaces && after.starts_with(is_space) {
        return after.len() - after.trim_start_matches(is_space).len();
    }
    after.graphemes(true).next().map_or(0, str::len)
}

/// Return the range of the node `slot` in its parent.
fn node_range(dom: &SlabDom, slot: u32) -> Option<(Point, Point)> {
    let (parent, index) = place(dom, slot)?;
    let point = |offset| Point {
        slot: parent,
        offset,
    };
    Some((point(index), point(index + 1)))
}

impl Editor {
    /// Return what one press of Backspace, or of Delete for `forward`, removes at `caret`.
    pub(super) fn key_range(
        self,
        dom: &SlabDom,
        caret: Point,
        amount: Amount,
        forward: bool,
    ) -> Option<(Point, Point)> {
        if forward {
            self.range_after(dom, caret, amount)
        } else {
            self.range_before(dom, caret, amount)
        }
    }

    fn range_before(self, dom: &SlabDom, caret: Point, amount: Amount) -> Option<(Point, Point)> {
        if let Some(text) = text(dom, caret.slot) {
            let before = &text[..byte_at(text, caret.offset)];
            let is_hidden = !self.keeps_spaces
                && before.chars().all(is_space)
                && self.is_line_edge(dom, caret, true);
            if !before.is_empty() && !is_hidden {
                let start = before.len() - len_before(before, amount, self.keeps_spaces);
                let start = Point {
                    slot: caret.slot,
                    offset: units(text, start),
                };
                return Some((start, caret));
            }
        }
        let leaf = self.next_leaf(dom, caret, true)?;
        let is_same_block = self.block(dom, leaf.slot()) == self.block(dom, caret.slot);
        match leaf {
            Leaf::Text(slot) => {
                let end = Point {
                    slot,
                    offset: text_len(dom, slot),
                };
                if is_same_block {
                    self.range_before(dom, end, amount)
                } else {
                    Some((end, caret))
                }
            }
            Leaf::Break(slot) if !is_same_block => Some((node_range(dom, slot)?.0, caret)),
            Leaf::Break(slot) | Leaf::Atom(slot) => node_range(dom, slot),
        }
    }

    fn range_after(self, dom: &SlabDom, caret: Point, amount: Amount) -> Option<(Point, Point)> {
        if let Some(text) = text(dom, caret.slot) {
            let byte = byte_at(text, caret.offset);
            let after = &text[byte..];
            let is_hidden = !self.keeps_spaces
                && after.chars().all(is_space)
                && self.is_line_edge(dom, caret, false);
            if !after.is_empty() && !is_hidden {
                let end = byte + len_after(after, amount, self.keeps_spaces);
                let end = Point {
                    slot: caret.slot,
                    offset: units(text, end),
                };
                return Some((caret, end));
            }
        }
        let leaf = self.next_leaf(dom, caret, false)?;
        let block = self.block(dom, caret.slot);
        if self.block(dom, leaf.slot()) == block {
            return match leaf {
                Leaf::Text(slot) => self.range_after(dom, Point { slot, offset: 0 }, amount),
                Leaf::Atom(slot) => node_range(dom, slot),
                Leaf::Break(slot) => {
                    let (start, end) = node_range(dom, slot)?;
                    // The last break of a block only gives an empty line its height.
                    let next = self.next_leaf(dom, end, false);
                    match next.filter(|next| self.block(dom, next.slot()) != block) {
                        Some(next) => Some((start, self.start_of(dom, next)?)),
                        None => next.map(|_| (start, end)),
                    }
                }
            };
        }
        match leaf {
            Leaf::Atom(slot) => node_range(dom, slot),
            _ => Some((caret, self.start_of(dom, leaf)?)),
        }
    }

    /// Return the place before the content of another block that starts with `leaf`.
    fn start_of(self, dom: &SlabDom, leaf: Leaf) -> Option<Point> {
        match leaf {
            Leaf::Text(slot) => Some(Point { slot, offset: 0 }),
            Leaf::Atom(slot) => Some(node_range(dom, slot)?.0),
            Leaf::Break(slot) => {
                let (start, end) = node_range(dom, slot)?;
                let is_only = self.is_line_edge(dom, start, true)
                    && self
                        .next_leaf(dom, end, false)
                        .is_none_or(|next| self.block(dom, next.slot()) != self.block(dom, slot));
                Some(if is_only { end } else { start })
            }
        }
    }

    /// Remove everything from `start` to `end` and join the two lines. Return the caret.
    pub(super) fn remove(
        self,
        dom: &mut SlabDom,
        start: Point,
        end: Point,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        let (start_block, end_block) = (self.block(dom, start.slot), self.block(dom, end.slot));
        remove_contents(dom, start, end, removed)?;
        let mut caret = start;
        if start_block != end_block {
            self.join_blocks(dom, (start_block, start), (end_block, end), removed);
        }
        // An empty text or format element leaves nothing to type into.
        while caret.slot != self.host && !is_block(dom, caret.slot) {
            let is_empty = match text(dom, caret.slot) {
                Some(text) => text.is_empty(),
                None => children(dom, caret.slot).is_empty(),
            };
            if !is_empty {
                break;
            }
            let (parent, index) = place(dom, caret.slot)?;
            dom.detach(caret.slot);
            removed.push(caret.slot);
            caret = Point {
                slot: parent,
                offset: index,
            };
        }
        let caret = self.in_text(dom, caret);
        self.fill_empty_block(dom, self.block(dom, caret.slot));
        self.settle_spaces(dom, caret);
        Some(caret)
    }

    /// Keep the white space at the caret visible after a change.
    pub(super) fn settle_spaces(self, dom: &mut SlabDom, caret: Point) {
        if self.keeps_spaces {
            return;
        }
        let Some(value) = text(dom, caret.slot) else {
            return;
        };
        let (before, after) = value.split_at(byte_at(value, caret.offset));
        let edge = |at_start| self.is_line_edge(dom, caret, at_start);
        if before.ends_with(is_space) || after.starts_with(is_space) {
            let is_hidden = |part: &str| !part.is_empty() && part.chars().all(is_space);
            if (is_hidden(before) && edge(true)) || is_hidden(after) {
                return;
            }
            let (value, _) = join(before, "", after, edge(true), edge(false));
            // The caret stays, because `join` changes no visible character before it.
            if value.chars().count() == before.chars().count() + after.chars().count() {
                set_text(dom, caret.slot, value);
            }
        }
    }

    /// Give the block `slot` a line when nothing in it is visible.
    pub(super) fn fill_empty_block(self, dom: &mut SlabDom, slot: u32) {
        if self.edge_leaf(dom, slot, false).is_none() {
            let line = new_break(dom);
            dom.append_child(slot, line);
        }
    }

    /// Move the first line of the second block to the end of the first one.
    fn join_blocks(
        self,
        dom: &mut SlabDom,
        (into, start): (u32, Point),
        (from, end): (u32, Point),
        removed: &mut Vec<u32>,
    ) {
        let first = if end.slot == from {
            let around_start = child_toward(dom, from, start.slot);
            let index = around_start
                .and_then(|slot| place(dom, slot))
                .map_or(0, |(_, index)| index + 1);
            children(dom, from).get(index).copied()
        } else {
            child_toward(dom, from, end.slot)
        };
        let mut line = Vec::new();
        let mut last_break = None;
        let mut next = first;
        while let Some(slot) = next.filter(|&slot| !is_block(dom, slot)) {
            if has_tag(dom, slot, &["br"]) {
                last_break = Some(slot);
                break;
            }
            line.push(slot);
            next = dom.get(slot).map(|node| node.next_sibling);
            next = next.filter(|&slot| dom.get(slot).is_some());
        }
        let index = if start.slot == into {
            start.offset
        } else {
            child_toward(dom, into, start.slot)
                .and_then(|slot| place(dom, slot))
                .map_or(0, |(_, index)| index + 1)
        };
        for (shift, slot) in line.into_iter().enumerate() {
            insert_at(dom, into, index + shift, slot);
        }
        if let Some(slot) = last_break {
            dom.detach(slot);
            removed.push(slot);
        }
        // Remove what became empty, but nothing around the first block.
        let mut empty = from;
        while empty != self.host
            && self.edge_leaf(dom, empty, false).is_none()
            && !ancestors(dom, into).any(|slot| slot == empty)
        {
            let Some((parent, _)) = place(dom, empty) else {
                break;
            };
            dom.detach(empty);
            removed.push(empty);
            empty = parent;
        }
    }
}

pub(super) fn new_break(dom: &mut SlabDom) -> u32 {
    let tag = "br".to_owned();
    dom.alloc_slot(NodeKind::Element { tag }, Vec::new())
}

/// Insert `child` as the child number `index` of `parent`.
pub(super) fn insert_at(dom: &mut SlabDom, parent: u32, index: usize, child: u32) {
    match children(dom, parent).get(index).copied() {
        Some(next) => {
            dom.insert_before(parent, child, next);
        }
        None => dom.append_child(parent, child),
    }
}

fn detach_all(dom: &mut SlabDom, nodes: &[u32], removed: &mut Vec<u32>) {
    for &slot in nodes {
        dom.detach(slot);
        removed.push(slot);
    }
}

/// Remove everything from `start` to `end`, as `Range.deleteContents`.
pub(crate) fn remove_contents(
    dom: &mut SlabDom,
    start: Point,
    end: Point,
    removed: &mut Vec<u32>,
) -> Option<()> {
    if start.slot == end.slot {
        if let Some(value) = text(dom, start.slot) {
            let (from, to) = (byte_at(value, start.offset), byte_at(value, end.offset));
            if from < to {
                let value = format!("{}{}", &value[..from], &value[to..]);
                set_text(dom, start.slot, value);
            }
            return Some(());
        }
        let nodes = children(dom, start.slot);
        let to = end.offset.min(nodes.len());
        let nodes = nodes[start.offset.min(to)..to].to_vec();
        detach_all(dom, &nodes, removed);
        return Some(());
    }
    let above_start: Vec<u32> = ancestors(dom, start.slot).collect();
    let common = ancestors(dom, end.slot).find(|slot| above_start.contains(slot))?;

    let mut from = start.offset;
    let mut cur = start;
    while cur.slot != common {
        if let Some(value) = text(dom, cur.slot) {
            let value = value[..byte_at(value, cur.offset)].to_owned();
            set_text(dom, cur.slot, value);
        } else {
            let nodes = children(dom, cur.slot);
            let nodes = nodes[cur.offset.min(nodes.len())..].to_vec();
            detach_all(dom, &nodes, removed);
        }
        let (parent, index) = place(dom, cur.slot)?;
        cur = Point {
            slot: parent,
            offset: index + 1,
        };
        from = cur.offset;
    }
    let mut to = end.offset;
    let mut cur = end;
    while cur.slot != common {
        if let Some(value) = text(dom, cur.slot) {
            let value = value[byte_at(value, cur.offset)..].to_owned();
            set_text(dom, cur.slot, value);
        } else {
            let nodes = children(dom, cur.slot);
            let nodes = nodes[..cur.offset.min(nodes.len())].to_vec();
            detach_all(dom, &nodes, removed);
        }
        let (parent, index) = place(dom, cur.slot)?;
        cur = Point {
            slot: parent,
            offset: index,
        };
        to = cur.offset;
    }
    let nodes = children(dom, common);
    let to = to.min(nodes.len());
    let nodes = nodes[from.min(to)..to].to_vec();
    detach_all(dom, &nodes, removed);
    Some(())
}
