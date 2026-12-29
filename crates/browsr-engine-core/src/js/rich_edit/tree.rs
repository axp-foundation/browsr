//! Lines, blocks, and leaves of an editable element.

use crate::dom::{NO_NODE, NodeKind, SlabDom};

const MAX_ANCESTOR_HOPS: usize = 512;

const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// Elements that the caret cannot enter.
const ATOMS: &[&str] = &[
    "audio", "button", "canvas", "embed", "hr", "iframe", "img", "input", "math", "object",
    "select", "svg", "textarea", "video",
];

/// Place in an editable element: a UTF-16 offset in a text node, else a number of children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Point {
    pub(crate) slot: u32,
    pub(crate) offset: usize,
}

/// Visible thing without children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leaf {
    Text(u32),
    Break(u32),
    Atom(u32),
}

impl Leaf {
    pub(super) const fn slot(self) -> u32 {
        match self {
            Self::Text(slot) | Self::Break(slot) | Self::Atom(slot) => slot,
        }
    }
}

/// Editable element and the rule for the white space in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Editor {
    pub(super) host: u32,
    /// All white space is visible, as with `white-space: pre-wrap`.
    pub(super) keeps_spaces: bool,
}

pub(super) const fn is_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

pub(super) fn text(dom: &SlabDom, slot: u32) -> Option<&str> {
    match &dom.get(slot)?.kind {
        NodeKind::Text(text) => Some(text),
        _ => None,
    }
}

pub(super) fn text_len(dom: &SlabDom, slot: u32) -> usize {
    text(dom, slot).map_or(0, |text| text.encode_utf16().count())
}

pub(super) fn has_tag(dom: &SlabDom, slot: u32, tags: &[&str]) -> bool {
    dom.get(slot)
        .and_then(|node| node.tag())
        .is_some_and(|tag| tags.iter().any(|t| tag.eq_ignore_ascii_case(t)))
}

pub(super) fn is_block(dom: &SlabDom, slot: u32) -> bool {
    has_tag(dom, slot, BLOCKS)
}

fn editable_value(dom: &SlabDom, slot: u32) -> Option<&str> {
    dom.get(slot)?.attr("contenteditable").map(str::trim)
}

fn is_atom(dom: &SlabDom, slot: u32) -> bool {
    has_tag(dom, slot, ATOMS)
        || editable_value(dom, slot).is_some_and(|value| value.eq_ignore_ascii_case("false"))
}

pub(super) fn ancestors(dom: &SlabDom, slot: u32) -> impl Iterator<Item = u32> + '_ {
    std::iter::successors(Some(slot), |&cur| {
        dom.get(cur).map(|n| n.parent).filter(|&p| p != NO_NODE)
    })
    .take(MAX_ANCESTOR_HOPS)
}

/// Return the outermost editable element at or around `slot`.
pub(crate) fn editing_host(dom: &SlabDom, slot: u32) -> Option<u32> {
    let mut host = None;
    for slot in ancestors(dom, slot) {
        match editable_value(dom, slot) {
            Some(value) if value.eq_ignore_ascii_case("false") => break,
            Some(value) if !value.eq_ignore_ascii_case("inherit") => host = Some(slot),
            _ => {}
        }
    }
    host
}

pub(super) fn is_plain_text(dom: &SlabDom, host: u32) -> bool {
    editable_value(dom, host).is_some_and(|value| value.eq_ignore_ascii_case("plaintext-only"))
}

pub(super) fn children(dom: &SlabDom, slot: u32) -> &[u32] {
    dom.get(slot).map_or(&[], |node| &node.children)
}

/// Return the parent of `slot` and the index in it.
pub(super) fn place(dom: &SlabDom, slot: u32) -> Option<(u32, usize)> {
    let parent = dom.get(slot)?.parent;
    let index = children(dom, parent).iter().position(|&c| c == slot)?;
    Some((parent, index))
}

/// Return the child of `ancestor` that is or contains `slot`.
pub(super) fn child_toward(dom: &SlabDom, ancestor: u32, slot: u32) -> Option<u32> {
    ancestors(dom, slot).find(|&cur| dom.get(cur).is_some_and(|node| node.parent == ancestor))
}

impl Editor {
    /// Return the block at or around `slot`, at most the editable element itself.
    pub(super) fn block(self, dom: &SlabDom, slot: u32) -> u32 {
        ancestors(dom, slot)
            .take_while(|&cur| cur != self.host)
            .find(|&cur| is_block(dom, cur))
            .unwrap_or(self.host)
    }

    /// Return whether `slot` is text that the page shows.
    fn is_shown_text(self, dom: &SlabDom, slot: u32) -> bool {
        let Some(text) = text(dom, slot) else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        if self.keeps_spaces || !text.chars().all(is_space) {
            return true;
        }
        // White space between two blocks only formats the source.
        let is_inline = |sibling: u32| dom.get(sibling).is_some() && !is_block(dom, sibling);
        dom.get(slot)
            .is_some_and(|node| is_inline(node.prev_sibling) && is_inline(node.next_sibling))
    }

    fn leaf(self, dom: &SlabDom, slot: u32) -> Option<Leaf> {
        if self.is_shown_text(dom, slot) {
            Some(Leaf::Text(slot))
        } else if has_tag(dom, slot, &["br"]) {
            Some(Leaf::Break(slot))
        } else if is_atom(dom, slot) {
            Some(Leaf::Atom(slot))
        } else {
            None
        }
    }

    /// Return the first or the last leaf in `slot`.
    pub(super) fn edge_leaf(self, dom: &SlabDom, slot: u32, from_end: bool) -> Option<Leaf> {
        let mut stack = vec![slot];
        while let Some(slot) = stack.pop() {
            if let Some(leaf) = self.leaf(dom, slot) {
                return Some(leaf);
            }
            let children = children(dom, slot).iter().copied();
            if from_end {
                stack.extend(children);
            } else {
                stack.extend(children.rev());
            }
        }
        None
    }

    /// Return the leaf before or after `point`, without the text node of the point.
    pub(super) fn next_leaf(self, dom: &SlabDom, point: Point, backward: bool) -> Option<Leaf> {
        let (mut parent, mut index) = if text(dom, point.slot).is_some() {
            let (parent, index) = place(dom, point.slot)?;
            (parent, if backward { index } else { index + 1 })
        } else {
            (point.slot, point.offset)
        };
        for _ in 0..MAX_ANCESTOR_HOPS {
            let nodes = children(dom, parent);
            let index_in = index.min(nodes.len());
            let found = if backward {
                let mut before = nodes[..index_in].iter().rev();
                before.find_map(|&slot| self.edge_leaf(dom, slot, true))
            } else {
                let mut after = nodes[index_in..].iter();
                after.find_map(|&slot| self.edge_leaf(dom, slot, false))
            };
            if found.is_some() {
                return found;
            }
            if parent == self.host {
                return None;
            }
            let (outer, position) = place(dom, parent)?;
            index = if backward { position } else { position + 1 };
            parent = outer;
        }
        None
    }

    /// Return whether nothing visible is between `point` and the start or end of its line.
    pub(super) fn is_line_edge(self, dom: &SlabDom, point: Point, at_start: bool) -> bool {
        match self.next_leaf(dom, point, at_start) {
            None | Some(Leaf::Break(_)) => true,
            Some(leaf) => self.block(dom, leaf.slot()) != self.block(dom, point.slot),
        }
    }

    /// Return the place in a text node next to `point`, if one touches it.
    pub(super) fn in_text(self, dom: &SlabDom, point: Point) -> Point {
        let nodes = children(dom, point.slot);
        let at = |index: Option<usize>| {
            let slot = *nodes.get(index?)?;
            text(dom, slot).is_some().then_some(slot)
        };
        if let Some(slot) = at(point.offset.checked_sub(1)) {
            return Point {
                slot,
                offset: text_len(dom, slot),
            };
        }
        at(Some(point.offset)).map_or(point, |slot| Point { slot, offset: 0 })
    }
}

/// Return the first place for the caret in the element `host`.
pub(crate) fn first_caret(dom: &SlabDom, host: u32) -> Point {
    let editor = Editor {
        host,
        keeps_spaces: false,
    };
    let start = Point {
        slot: host,
        offset: 0,
    };
    match editor.edge_leaf(dom, host, false) {
        None => start,
        Some(Leaf::Text(slot)) => {
            let hidden = text(dom, slot).map_or(0, |text| {
                text.chars().take_while(|&ch| is_space(ch)).count()
            });
            Point {
                slot,
                offset: hidden,
            }
        }
        Some(Leaf::Break(slot) | Leaf::Atom(slot)) => {
            place(dom, slot).map_or(start, |(slot, offset)| Point { slot, offset })
        }
    }
}
