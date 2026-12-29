//! Lines without text, where the caret can stand.

use crate::css::{Display, StyleMap};
use crate::dom::{NodeKind, SlabDom};
use crate::layout::{LayoutTree, Rect};

use super::caret::{Caret, caret_at, is_break};
use super::model::{TextPoint, shown_children};
use super::runs::RunFonts;

const MAX_DEPTH: usize = 512;

/// A line that has only a line break.
pub(super) struct EmptyLine {
    /// Line break that ends it.
    pub(super) line_break: u32,
    /// Place before the line break.
    pub(super) point: TextPoint,
    /// Place of the line in the document. It is as wide as the box around it.
    pub(super) rect: Rect,
}

fn is_inline(styles: &StyleMap, slot: u32) -> bool {
    styles
        .get(&slot)
        .is_some_and(|style| matches!(style.display, Display::Inline | Display::Contents))
}

/// Return whether nothing visible comes before `slot` in its line.
fn starts_line(dom: &SlabDom, styles: &StyleMap, slot: u32) -> bool {
    let mut cur = slot;
    for _ in 0..MAX_DEPTH {
        let Some(parent) = dom.get(cur).map(|node| node.parent) else {
            return false;
        };
        let children = shown_children(dom, parent);
        let Some(index) = children.iter().position(|&child| child == cur) else {
            return false;
        };
        for &before in children[..index].iter().rev() {
            let Some(node) = dom.get(before) else {
                continue;
            };
            match &node.kind {
                NodeKind::Text(text) if text.trim().is_empty() => {}
                NodeKind::Element { .. } => {
                    return is_break(dom, before) || !is_inline(styles, before);
                }
                NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => {}
                _ => return false,
            }
        }
        if !is_inline(styles, parent) {
            return true;
        }
        cur = parent;
    }
    false
}

/// Return the empty lines that end with one of `line_breaks`.
pub(super) fn empty_lines(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    fonts: RunFonts,
    line_breaks: impl Iterator<Item = u32>,
) -> Vec<EmptyLine> {
    line_breaks
        .filter(|&slot| starts_line(dom, styles, slot))
        .filter_map(|line_break| {
            let parent = dom.get(dom.get(line_break)?.parent)?;
            let index = shown_children(dom, parent.slot_index)
                .iter()
                .position(|&child| child == line_break)?;
            let point = TextPoint {
                slot: parent.slot_index,
                generation: parent.generation,
                offset: index,
            };
            let Caret { owner, line } = caret_at(dom, layout.boxes(), styles, fonts, point)?;
            let bounds = layout.get(owner)?.bounds;
            Some(EmptyLine {
                line_break,
                point,
                rect: Rect {
                    x: bounds.x,
                    width: bounds.width,
                    ..line
                },
            })
        })
        .collect()
}
