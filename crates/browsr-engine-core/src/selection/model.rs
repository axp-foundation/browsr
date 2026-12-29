//! The selection of a document and the text in it.

use std::collections::HashMap;
use std::ops::Range;

use crate::css::StyleMap;
use crate::dom::{NodeKind, ShadowMode, SlabDom};

use super::selectable::is_selectable;

/// Place in a document, as in the DOM `Range` interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextPoint {
    /// Slot of a text node or of an element.
    pub(crate) slot: u32,
    pub(crate) generation: u32,
    /// UTF-16 offset in a text node, or number of children before the place in an element.
    pub(crate) offset: usize,
}

/// Selection of a document. Both ends are equal when it is only a caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PageSelection {
    /// End that stays when the user extends the selection.
    pub(crate) anchor: TextPoint,
    pub(crate) focus: TextPoint,
}

impl crate::attachments::DomAttachment for PageSelection {
    fn clone_box(&self) -> Box<dyn crate::attachments::DomAttachment> {
        Box::new(*self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Selection accessors attached lazily to [`SlabDom`].
pub(crate) trait SlabDomSelectionExt {
    /// Return the selection, also when it is only a caret.
    fn page_selection(&self) -> Option<PageSelection>;
    /// Replace the selection. Return whether it changed.
    fn set_page_selection(&mut self, selection: Option<PageSelection>) -> bool;
}

impl SlabDomSelectionExt for SlabDom {
    fn page_selection(&self) -> Option<PageSelection> {
        self.page_selection.get::<PageSelection>().copied()
    }

    fn set_page_selection(&mut self, selection: Option<PageSelection>) -> bool {
        let prev = self.page_selection.get::<PageSelection>().copied();
        self.page_selection.set_opt(selection);
        prev != selection
    }
}

/// Place of one end between the nodes of the visible tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// Byte offset in the text node.
    Text(u32, usize),
    Before(u32),
    After(u32),
}

fn text_of(dom: &SlabDom, slot: u32) -> Option<&str> {
    match &dom.get(slot)?.kind {
        NodeKind::Text(text) | NodeKind::CDataSection(text) => Some(text),
        _ => None,
    }
}

/// Return the byte offset for a UTF-16 offset. An offset inside a character moves to its start.
pub(super) fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units = units.saturating_add(ch.len_utf16());
        if units > utf16 {
            return index;
        }
    }
    text.len()
}

/// Return the UTF-16 offset for a byte offset.
pub(super) fn utf16_offset(text: &str, byte: usize) -> usize {
    text.get(..byte).unwrap_or(text).encode_utf16().count()
}

fn edge(dom: &SlabDom, point: TextPoint) -> Option<Edge> {
    let node = dom.get_checked(point.slot, point.generation)?;
    if let Some(text) = text_of(dom, point.slot) {
        return Some(Edge::Text(point.slot, byte_offset(text, point.offset)));
    }
    Some(match node.children.get(point.offset) {
        Some(&child) if text_of(dom, child).is_some() => Edge::Text(child, 0),
        Some(&child) => Edge::Before(child),
        None => Edge::After(point.slot),
    })
}

/// Return the children that the page shows for `slot`.
pub(crate) fn shown_children(dom: &SlabDom, slot: u32) -> &[u32] {
    let Some(node) = dom.get(slot) else {
        return &[];
    };
    let shadow = node.shadow_root.and_then(|root| dom.get(root));
    match shadow {
        Some(root) if matches!(root.kind, NodeKind::ShadowRoot(ShadowMode::Open)) => &root.children,
        _ => &node.children,
    }
}

/// Text between two places of a document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SelectedText {
    parts: HashMap<u32, Range<usize>>,
    /// Last text node of the selection.
    last: Option<u32>,
    /// The focus comes before the anchor.
    pub(crate) is_backward: bool,
}

impl SelectedText {
    /// Return the selected text of `dom` that the user can select. `None` when there is none.
    pub(crate) fn of(dom: &SlabDom, styles: Option<&StyleMap>) -> Option<Self> {
        let selection = dom.page_selection()?;
        Self::between(dom, styles, selection.anchor, selection.focus)
    }

    /// Return the text between `anchor` and `focus`. `None` when there is none.
    pub(crate) fn between(
        dom: &SlabDom,
        styles: Option<&StyleMap>,
        anchor: TextPoint,
        focus: TextPoint,
    ) -> Option<Self> {
        let (is_backward, mut parts) = walk(dom, edge(dom, anchor)?, edge(dom, focus)?)?;
        if let Some(styles) = styles {
            parts.retain(|(slot, _)| is_selectable(dom, styles, *slot));
        }
        parts.retain(|(_, range)| !range.is_empty());
        let last = parts.last()?.0;
        Some(Self {
            parts: parts.into_iter().collect(),
            last: Some(last),
            is_backward,
        })
    }

    /// Return the selected bytes of the text node `slot`.
    pub(crate) fn part(&self, slot: u32) -> Option<&Range<usize>> {
        self.parts.get(&slot)
    }

    /// Return whether `slot` is the last text node of the selection.
    pub(crate) fn is_last(&self, slot: u32) -> bool {
        self.last == Some(slot)
    }

    /// Return the text as the user sees it, with line breaks between blocks.
    pub(crate) fn visible_text(&self, dom: &SlabDom, styles: &StyleMap) -> String {
        crate::inner_text::extract_selected_text(dom, styles, self)
    }
}

/// Text nodes with their selected bytes, in document order.
type Parts = Vec<(u32, Range<usize>)>;

/// Collect the text between two places, in document order. Return whether `focus` comes first.
fn walk(dom: &SlabDom, anchor: Edge, focus: Edge) -> Option<(bool, Parts)> {
    let mut parts = Vec::new();
    // `Some(true)` after the walk met the focus first.
    let mut started: Option<bool> = None;
    // Return whether the walk met the second end.
    let meet = |started: &mut Option<bool>, here: Edge| {
        for (is_focus, end) in [(false, anchor), (true, focus)] {
            if end != here || *started == Some(is_focus) {
                continue;
            }
            if started.is_some() {
                return true;
            }
            *started = Some(is_focus);
        }
        false
    };
    let offset_in = |end: Edge, slot: u32| match end {
        Edge::Text(text, offset) if text == slot => Some(offset),
        _ => None,
    };
    let mut stack = vec![(dom.document_slot(), false)];
    while let Some((slot, is_end)) = stack.pop() {
        if is_end {
            if meet(&mut started, Edge::After(slot)) {
                return Some((started?, parts));
            }
            continue;
        }
        if meet(&mut started, Edge::Before(slot)) {
            return Some((started?, parts));
        }
        let Some(text) = text_of(dom, slot) else {
            stack.push((slot, true));
            stack.extend(shown_children(dom, slot).iter().rev().map(|&c| (c, false)));
            continue;
        };
        match (offset_in(anchor, slot), offset_in(focus, slot), started) {
            (Some(a), Some(f), _) => {
                parts.push((slot, a.min(f)..a.max(f)));
                return Some((f < a, parts));
            }
            (None, None, Some(_)) => parts.push((slot, 0..text.len())),
            (None, None, None) => {}
            (_, end, None) => {
                let from = offset_in(anchor, slot).or(end)?;
                started = Some(end.is_some());
                parts.push((slot, from..text.len()));
            }
            (start, end, Some(is_backward)) => {
                parts.push((slot, 0..start.or(end)?));
                return Some((is_backward, parts));
            }
        }
    }
    None
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;

    /// Return the place at `offset` in the first child of the element `id`.
    pub(crate) fn text_point(dom: &SlabDom, id: &str, offset: usize) -> TextPoint {
        let element = element_point(dom, id, 0);
        let slot = dom.get(element.slot).expect("element").children[0];
        TextPoint {
            slot,
            generation: dom.get(slot).expect("text").generation,
            offset,
        }
    }

    pub(crate) fn element_point(dom: &SlabDom, id: &str, offset: usize) -> TextPoint {
        let node = dom.iter_slots().find(|n| n.attr("id") == Some(id));
        let node = node.expect("id");
        TextPoint {
            slot: node.slot_index,
            generation: node.generation,
            offset,
        }
    }

    fn visible(dom: &SlabDom, anchor: TextPoint, focus: TextPoint) -> Option<(String, bool)> {
        let styles = compute_styles(dom);
        let text = SelectedText::between(dom, Some(&styles), anchor, focus)?;
        Some((text.visible_text(dom, &styles), text.is_backward))
    }

    const PAGE: &str = "<body><p id=a>one <b id=b>two</b> three</p>\
        <style>x{}</style><p id=c>four\n   five</p><div id=n style='user-select:none'>no</div>\
        <div id=d>end<br><i id=i>last</i></div></body>";

    #[test]
    fn the_text_between_two_places_reads_as_on_the_page() {
        let dom = parse_html_chunked(PAGE);
        let (a, b) = (text_point(&dom, "a", 1), text_point(&dom, "b", 2));
        assert_eq!(visible(&dom, a, b), Some(("ne tw".to_owned(), false)));
        assert_eq!(visible(&dom, b, a), Some(("ne tw".to_owned(), true)));
        let c = text_point(&dom, "c", 10);
        assert_eq!(
            visible(&dom, b, c),
            Some(("o three\n\nfour fi".to_owned(), false))
        );
        let i = text_point(&dom, "i", 2);
        assert_eq!(
            visible(&dom, c, i),
            Some(("ve\n\nend\nla".to_owned(), false))
        );
    }

    #[test]
    fn a_place_between_children_works_as_an_end() {
        let dom = parse_html_chunked(PAGE);
        let (start, end) = (element_point(&dom, "a", 1), element_point(&dom, "a", 2));
        assert_eq!(visible(&dom, start, end), Some(("two".to_owned(), false)));
        let all = element_point(&dom, "a", 3);
        let start = element_point(&dom, "a", 0);
        assert_eq!(
            visible(&dom, start, all),
            Some(("one two three".to_owned(), false))
        );
        assert_eq!(visible(&dom, start, start), None);
    }
}
