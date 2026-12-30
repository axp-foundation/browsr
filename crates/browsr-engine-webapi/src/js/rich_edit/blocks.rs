//! Headings, lists, quotes, and other styles of whole paragraphs.

use crate::dom::{NodeKind, SlabDom};

use super::delete::insert_at;
use super::format::set_css;
use super::insert::{copy_element, move_children, new_element};
use super::tree::{Editor, Point, ancestors, children, has_tag, is_block, place};

const LISTS: &[&str] = &["ul", "ol"];

/// Blocks whose content is not a paragraph itself.
const CONTAINERS: &[&str] = &[
    "td",
    "th",
    "blockquote",
    "body",
    "section",
    "article",
    "main",
];

const QUOTE_STYLE: &str = "margin: 0 0 0 40px; border: none; padding: 0px;";

/// What a command does with the selected paragraphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockChange {
    /// New element, such as `h1`.
    Tag(String),
    /// Turn a list of this kind on or off.
    List(&'static str),
    /// Set block text alignment.
    Align(&'static str),
    /// Increase block indentation.
    Indent,
    /// Decrease block indentation.
    Outdent,
}

impl BlockChange {
    pub(super) fn input_type(&self) -> &'static str {
        match self {
            Self::Tag(_) => "formatBlock",
            Self::List("ol") => "insertOrderedList",
            Self::List(_) => "insertUnorderedList",
            Self::Align("center") => "formatJustifyCenter",
            Self::Align("right") => "formatJustifyRight",
            Self::Align("justify") => "formatJustifyFull",
            Self::Align(_) => "formatJustifyLeft",
            Self::Indent => "formatIndent",
            Self::Outdent => "formatOutdent",
        }
    }
}

/// Return the list item at or around `slot`.
pub(super) fn item_around(dom: &SlabDom, host: u32, slot: u32) -> Option<(u32, u32)> {
    let item = ancestors(dom, slot)
        .take_while(|&cur| cur != host)
        .find(|&cur| has_tag(dom, cur, &["li"]))?;
    let list = dom.get(item)?.parent;
    (list != host && has_tag(dom, list, LISTS)).then_some((item, list))
}

impl Editor {
    /// Return the paragraphs between two points. A line without its own block gets a `<div>`.
    fn paragraphs(self, dom: &mut SlabDom, start: Point, end: Point) -> Vec<u32> {
        let mut leaves = self.texts_between(dom, start, end);
        if leaves.is_empty() {
            leaves.push(start.slot);
        }
        let mut found: Vec<u32> = Vec::new();
        for leaf in leaves {
            let block = self.block(dom, leaf);
            let is_bare = block == self.host || has_tag(dom, block, CONTAINERS);
            let paragraph = if is_bare {
                self.own_block(dom, block, leaf, start)
            } else {
                block
            };
            if !found.contains(&paragraph) {
                found.push(paragraph);
            }
        }
        found
    }

    /// Put the line at `leaf`, which is directly in `parent`, into a new `<div>`.
    fn own_block(self, dom: &mut SlabDom, parent: u32, leaf: u32, start: Point) -> u32 {
        let nodes = children(dom, parent).to_vec();
        let ends_line = |slot: u32| is_block(dom, slot) || has_tag(dom, slot, &["br"]);
        let inside = super::tree::child_toward(dom, parent, leaf);
        let at = inside
            .and_then(|slot| nodes.iter().position(|&node| node == slot))
            .unwrap_or_else(|| start.offset.min(nodes.len()));
        let from = nodes[..at]
            .iter()
            .rposition(|&slot| ends_line(slot))
            .map_or(0, |index| index + 1);
        let mut to = at;
        while to < nodes.len() && !ends_line(nodes[to]) {
            to += 1;
        }
        if nodes
            .get(to)
            .is_some_and(|&slot| has_tag(dom, slot, &["br"]))
        {
            to += 1;
        }
        let block = new_element(dom, "div");
        insert_at(dom, parent, from, block);
        for &slot in &nodes[from..to] {
            dom.append_child(block, slot);
        }
        self.fill_empty_block(dom, block);
        block
    }

    /// Change the paragraphs between two points.
    pub(super) fn change_blocks(
        self,
        dom: &mut SlabDom,
        (start, end): (Point, Point),
        change: &BlockChange,
        removed: &mut Vec<u32>,
    ) -> Option<()> {
        let paragraphs = self.paragraphs(dom, start, end);
        match change {
            BlockChange::Tag(tag) => {
                for slot in paragraphs {
                    if has_tag(dom, slot, &["li"]) {
                        let block = new_element(dom, tag);
                        move_children(dom, slot, 0, block);
                        dom.append_child(slot, block);
                    } else if !has_tag(dom, slot, &[tag]) {
                        rename(dom, slot, tag, removed)?;
                    }
                }
            }
            BlockChange::Align(side) => {
                for slot in paragraphs {
                    set_css(dom, slot, "text-align", Some(side));
                }
            }
            BlockChange::List(tag) => self.toggle_list(dom, &paragraphs, tag, removed)?,
            BlockChange::Indent => self.indent(dom, &paragraphs)?,
            BlockChange::Outdent => {
                for slot in paragraphs {
                    self.outdent(dom, slot, removed)?;
                }
            }
        }
        Some(())
    }

    fn toggle_list(
        self,
        dom: &mut SlabDom,
        paragraphs: &[u32],
        tag: &str,
        removed: &mut Vec<u32>,
    ) -> Option<()> {
        let list_of = |dom: &SlabDom, slot| item_around(dom, self.host, slot);
        let is_on = paragraphs
            .iter()
            .all(|&slot| list_of(dom, slot).is_some_and(|(_, list)| has_tag(dom, list, &[tag])));
        if is_on {
            for &slot in paragraphs {
                let (item, list) = list_of(dom, slot)?;
                self.lift_item(dom, item, list, removed)?;
            }
            return Some(());
        }
        let mut last_item: Option<u32> = None;
        for &slot in paragraphs {
            if let Some((_, list)) = list_of(dom, slot) {
                if !has_tag(dom, list, &[tag]) {
                    rename(dom, list, tag, removed)?;
                }
                continue;
            }
            let (parent, index) = place(dom, slot)?;
            let item = new_element(dom, "li");
            // The item joins the list just before it.
            let before = index
                .checked_sub(1)
                .and_then(|index| children(dom, parent).get(index).copied())
                .filter(|&before| has_tag(dom, before, &[tag]))
                .filter(|_| last_item.is_some() || index > 0);
            let list = before.unwrap_or_else(|| {
                let list = new_element(dom, tag);
                insert_at(dom, parent, index, list);
                list
            });
            dom.append_child(list, item);
            if has_tag(dom, slot, &["div", "p"]) {
                move_children(dom, slot, 0, item);
                dom.detach(slot);
                removed.push(slot);
            } else {
                dom.append_child(item, slot);
            }
            last_item = Some(item);
        }
        Some(())
    }

    /// Take `item` out of `list`. The items after it stay in a list of their own.
    fn lift_item(
        self,
        dom: &mut SlabDom,
        item: u32,
        list: u32,
        removed: &mut Vec<u32>,
    ) -> Option<()> {
        let (_, index) = place(dom, item)?;
        let (parent, position) = place(dom, list)?;
        let outer = (parent != self.host && has_tag(dom, parent, &["li"]))
            .then(|| item_around(dom, self.host, parent))
            .flatten();
        let rest = if index + 1 < children(dom, list).len() {
            let rest = copy_element(dom, list)?;
            move_children(dom, list, index + 1, rest);
            Some(rest)
        } else {
            None
        };
        if let Some((outer_item, outer_list)) = outer {
            let (_, at) = place(dom, outer_item)?;
            insert_at(dom, outer_list, at + 1, item);
            if let Some(rest) = rest {
                dom.append_child(item, rest);
            }
        } else {
            let has_blocks = children(dom, item).iter().any(|&slot| is_block(dom, slot));
            let mut at = position + 1;
            if has_blocks {
                for slot in children(dom, item).to_vec() {
                    insert_at(dom, parent, at, slot);
                    at += 1;
                }
            } else {
                let block = new_element(dom, "div");
                move_children(dom, item, 0, block);
                insert_at(dom, parent, at, block);
                self.fill_empty_block(dom, block);
                at += 1;
            }
            dom.detach(item);
            removed.push(item);
            if let Some(rest) = rest {
                insert_at(dom, parent, at, rest);
            }
        }
        if children(dom, list).is_empty() {
            dom.detach(list);
            removed.push(list);
        }
        Some(())
    }

    fn indent(self, dom: &mut SlabDom, paragraphs: &[u32]) -> Option<()> {
        let mut quote: Option<u32> = None;
        for &slot in paragraphs {
            if let Some((item, list)) = item_around(dom, self.host, slot) {
                let (_, index) = place(dom, item)?;
                let before = index.checked_sub(1).map(|i| children(dom, list)[i]);
                let nested = before.and_then(|before| {
                    let last = children(dom, before).last().copied()?;
                    has_tag(dom, last, LISTS).then_some(last)
                });
                let nested = match nested {
                    Some(nested) => nested,
                    None => {
                        let tag = dom.get(list)?.tag()?.to_owned();
                        let nested = new_element(dom, &tag);
                        match before {
                            Some(before) => dom.append_child(before, nested),
                            None => insert_at(dom, list, index, nested),
                        }
                        nested
                    }
                };
                dom.append_child(nested, item);
                continue;
            }
            let previous = dom.get(slot)?.prev_sibling;
            let into = match quote.filter(|&quote| quote == previous) {
                Some(quote) => quote,
                None => {
                    let (parent, index) = place(dom, slot)?;
                    let tag = "blockquote".to_owned();
                    let style = vec![("style".to_owned(), QUOTE_STYLE.to_owned())];
                    let new = dom.alloc_slot(NodeKind::Element { tag }, style);
                    insert_at(dom, parent, index, new);
                    new
                }
            };
            dom.append_child(into, slot);
            quote = Some(into);
        }
        Some(())
    }

    fn outdent(self, dom: &mut SlabDom, slot: u32, removed: &mut Vec<u32>) -> Option<()> {
        if let Some((item, list)) = item_around(dom, self.host, slot) {
            return self.lift_item(dom, item, list, removed);
        }
        let quote = ancestors(dom, slot)
            .take_while(|&cur| cur != self.host)
            .find(|&cur| has_tag(dom, cur, &["blockquote"]));
        let Some(quote) = quote.filter(|&quote| quote != slot) else {
            return Some(());
        };
        let inner = super::tree::child_toward(dom, quote, slot)?;
        let (_, index) = place(dom, inner)?;
        let (parent, position) = place(dom, quote)?;
        if index + 1 < children(dom, quote).len() {
            let rest = copy_element(dom, quote)?;
            move_children(dom, quote, index + 1, rest);
            insert_at(dom, parent, position + 1, rest);
        }
        insert_at(dom, parent, position + 1, inner);
        if children(dom, quote).is_empty() {
            dom.detach(quote);
            removed.push(quote);
        }
        Some(())
    }
}

/// Replace the element `slot` by one with another tag and the same children.
fn rename(dom: &mut SlabDom, slot: u32, tag: &str, removed: &mut Vec<u32>) -> Option<u32> {
    let (parent, index) = place(dom, slot)?;
    let attributes = dom.get(slot)?.attrs.clone();
    let kind = NodeKind::Element {
        tag: tag.to_owned(),
    };
    let new = dom.alloc_slot(kind, attributes);
    insert_at(dom, parent, index, new);
    move_children(dom, slot, 0, new);
    dom.detach(slot);
    removed.push(slot);
    Some(new)
}
