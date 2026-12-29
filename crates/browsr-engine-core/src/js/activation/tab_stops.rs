//! Order in which the Tab key goes through the elements of a document.

use super::focusable::{is_focusable, is_tab_stop, tab_index};
use crate::css::{StyleMap, Visibility};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::focus_forms::radio_group;
use crate::js::layout_bridge::is_not_rendered;

/// Shadow trees inside shadow trees that the walk enters.
const MAX_SHADOW_DEPTH: usize = 32;

/// Element that the Tab key can go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stop {
    slot: u32,
    /// Place of the element in the document.
    place: usize,
}

/// Elements of one document in the order of the Tab key.
#[derive(Debug, Default)]
pub(crate) struct TabStops {
    stops: Vec<Stop>,
    /// Place of the element that the key starts from.
    start: Option<usize>,
}

impl TabStops {
    /// Read the order from `dom`, for a key press that starts at the node `start`.
    pub(crate) fn of(dom: &SlabDom, styles: &StyleMap, start: Option<u32>) -> Self {
        let mut walk = Walk {
            dom,
            styles,
            from: start,
            next_place: 0,
            start: None,
            // The arrow keys move inside a group of radio buttons, not the Tab key.
            skipped: start.map_or_else(Vec::new, |start| {
                let mut group = radio_group(dom, start);
                group.retain(|&slot| slot != start);
                group
            }),
        };
        let stops = walk.scope(dom.document_slot(), 0);
        Self {
            stops,
            start: walk.start,
        }
    }

    /// Return the element after the start, or before it for `backward`. `None` is the end.
    pub(crate) fn next(&self, backward: bool) -> Option<u32> {
        let Some(start) = self.start else {
            let end = if backward {
                self.stops.last()
            } else {
                self.stops.first()
            };
            return end.map(|stop| stop.slot);
        };
        let next = match self.stops.iter().position(|stop| stop.place == start) {
            Some(index) if backward => index.checked_sub(1).and_then(|at| self.stops.get(at)),
            Some(index) => self.stops.get(index + 1),
            None if backward => {
                let before = self.stops.iter().filter(|stop| stop.place < start);
                before.max_by_key(|stop| stop.place)
            }
            None => {
                let after = self.stops.iter().filter(|stop| stop.place > start);
                after.min_by_key(|stop| stop.place)
            }
        };
        next.map(|stop| stop.slot)
    }

    /// Return whether the document has nothing to go to.
    pub(crate) fn is_empty(&self) -> bool {
        self.stops.is_empty()
    }
}

struct Walk<'a> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    from: Option<u32>,
    next_place: usize,
    start: Option<usize>,
    skipped: Vec<u32>,
}

impl Walk<'_> {
    /// Return the stops below `root`. A shadow tree is one step of the tree around it.
    fn scope(&mut self, root: u32, depth: usize) -> Vec<Stop> {
        let mut parts: Vec<(i32, Vec<Stop>)> = Vec::new();
        let mut stack = vec![(root, false)];
        while let Some((slot, is_hidden)) = stack.pop() {
            let Some(node) = self.dom.get(slot) else {
                continue;
            };
            let place = self.next_place;
            self.next_place += 1;
            if self.from == Some(slot) {
                self.start = Some(place);
            }
            let style = self.styles.get(&slot);
            let is_hidden =
                is_hidden || is_not_rendered(node, style) || node.attr("inert").is_some();
            let is_visible =
                !is_hidden && style.is_none_or(|style| style.visibility == Visibility::Visible);
            let mut part = Vec::new();
            if is_visible && is_tab_stop(self.dom, slot) && self.takes_radio(slot) {
                part.push(Stop { slot, place });
            }
            let index = tab_index(node).unwrap_or(0);
            if let Some(shadow) = node
                .shadow_root
                .filter(|_| !is_hidden && index >= 0 && depth < MAX_SHADOW_DEPTH)
            {
                part.extend(self.scope(shadow, depth + 1));
            }
            if !part.is_empty() {
                // Elements with a number come first, from the lowest number on.
                let rank = if index > 0 { index } else { i32::MAX };
                parts.push((rank, part));
            }
            let shown = closed_details_summary(self.dom, slot);
            for &child in node.children.iter().rev() {
                let is_folded = shown.is_some_and(|summary| summary != Some(child));
                stack.push((child, is_hidden || is_folded));
            }
        }
        parts.sort_by_key(|(rank, _)| *rank);
        parts.into_iter().flat_map(|(_, part)| part).collect()
    }

    /// Return whether the key goes to `slot`, or it is not the radio button for its group.
    fn takes_radio(&self, slot: u32) -> bool {
        if self.skipped.contains(&slot) {
            return false;
        }
        let is_checked = |slot| self.dom.get(slot).is_some_and(|node| node.is_checked());
        let group = radio_group(self.dom, slot);
        self.from == Some(slot) || is_checked(slot) || !group.into_iter().any(is_checked)
    }
}

/// Return the element that a closed `<details>` at `slot` still shows. `None` is another element.
fn closed_details_summary(dom: &SlabDom, slot: u32) -> Option<Option<u32>> {
    let has_tag = |slot: u32, tag: &str| {
        dom.get(slot)
            .and_then(|node| node.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case(tag))
    };
    let node = dom.get(slot)?;
    if !has_tag(slot, "details") || node.attr("open").is_some() {
        return None;
    }
    let mut children = node.children.iter().copied();
    Some(children.find(|&child| has_tag(child, "summary")))
}

/// Return the radio button after `slot` in its group, or before it for `backward`.
///
/// The first one follows the last one. `None` means that `slot` is no radio button.
pub(crate) fn next_radio(dom: &SlabDom, slot: u32, backward: bool) -> Option<u32> {
    let group = radio_group(dom, slot);
    if group.is_empty() {
        return None;
    }
    let mut root = slot;
    for _ in 0..dom.slot_capacity() {
        match dom.get(root)?.parent {
            NO_NODE => break,
            parent => root = parent,
        }
    }
    let mut ordered = Vec::with_capacity(group.len());
    let mut stack = vec![root];
    while let Some(at) = stack.pop() {
        if group.contains(&at) && (at == slot || is_focusable(dom, at)) {
            ordered.push(at);
        }
        if let Some(node) = dom.get(at) {
            stack.extend(node.children.iter().rev());
        }
    }
    let index = ordered.iter().position(|&at| at == slot)?;
    let step = if backward { ordered.len() - 1 } else { 1 };
    ordered.get((index + step) % ordered.len()).copied()
}
