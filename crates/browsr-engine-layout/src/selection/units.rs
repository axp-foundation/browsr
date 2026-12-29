//! Words and paragraphs for double and triple clicks.

use unicode_segmentation::UnicodeSegmentation;

use crate::css::{Display, StyleMap};
use crate::dom::{NO_NODE, NodeKind, SlabDom};

use super::model::{TextPoint, byte_offset, utf16_offset};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Smallest part that a mouse selection grows by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// Single grapheme or character unit.
    Character,
    /// Word boundary unit.
    Word,
    /// Block or paragraph unit.
    Paragraph,
}

/// Return the start and the end of the `unit` around `at`.
pub fn unit_around(
    dom: &SlabDom,
    styles: &StyleMap,
    at: TextPoint,
    unit: Unit,
) -> (TextPoint, TextPoint) {
    match unit {
        Unit::Character => (at, at),
        Unit::Word => word_around(dom, at),
        Unit::Paragraph => {
            block_around(dom, styles, at.slot).map_or((at, at), |slot| whole_node(dom, slot, at))
        }
    }
}

fn word_around(dom: &SlabDom, at: TextPoint) -> (TextPoint, TextPoint) {
    let Some(NodeKind::Text(text) | NodeKind::CDataSection(text)) =
        dom.get(at.slot).map(|node| &node.kind)
    else {
        return (at, at);
    };
    let (start, end) = word_range(text, byte_offset(text, at.offset));
    let point = |byte| TextPoint {
        offset: utf16_offset(text, byte),
        ..at
    };
    (point(start), point(end))
}

/// Return the bytes of the word around `at`. A place after the last word belongs to it.
pub fn word_range(text: &str, at: usize) -> (usize, usize) {
    text.split_word_bound_indices()
        .map(|(start, word)| (start, start + word.len()))
        .find(|&(start, end)| start <= at && (at < end || end == text.len()))
        .unwrap_or((at, at))
}

/// Return the block that holds the line with `slot`.
fn block_around(dom: &SlabDom, styles: &StyleMap, slot: u32) -> Option<u32> {
    let mut cur = dom.get(slot)?.parent;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let node = dom.get(cur)?;
        let is_inline = styles
            .get(&cur)
            .is_some_and(|style| matches!(style.display, Display::Inline | Display::Contents));
        if !is_inline {
            return Some(cur);
        }
        if node.parent == NO_NODE {
            return node.shadow_host;
        }
        cur = node.parent;
    }
    None
}

/// Return the start and the end of all content in `slot`, or `other` twice when it is gone.
pub fn whole_node(dom: &SlabDom, slot: u32, other: TextPoint) -> (TextPoint, TextPoint) {
    let Some(node) = dom.get(slot) else {
        return (other, other);
    };
    let point = |offset| TextPoint {
        slot,
        generation: node.generation,
        offset,
    };
    (point(0), point(node.children.len()))
}

#[cfg(test)]
mod tests {
    use super::word_range;

    #[test]
    fn a_word_ends_at_spaces_and_signs() {
        let text = "Hello, wörld!";
        let word = |at| {
            let (start, end) = word_range(text, at);
            &text[start..end]
        };
        assert_eq!(word(2), "Hello");
        assert_eq!(word(5), ",");
        assert_eq!(word(8), "wörld");
        assert_eq!(word(text.len()), "!");
        assert_eq!(word_range("", 0), (0, 0));
    }
}
