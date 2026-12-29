//! Scroll offsets of the elements in a document.
//!
//! Layout, painting, hit tests, and scripts all read the offsets here.

use std::collections::HashMap;

use crate::dom::SlabDom;

/// Slot and generation of an element.
type Node = (u32, u32);

/// Offsets of the scrolled elements of one document.
#[derive(Debug, Clone, Default)]
pub(crate) struct ElementScrolls {
    offsets: HashMap<Node, (f32, f32)>,
    /// Elements that scrolled after their last `scroll` event.
    moved: Vec<Node>,
    epoch: u64,
}

impl SlabDom {
    /// Return a number that changes with each scroll of an element.
    pub(crate) fn scroll_epoch(&self) -> u64 {
        self.scrolls.epoch
    }

    /// Return the scroll offset that `slot` asks for. Its content can be too small for it.
    pub(crate) fn element_scroll(&self, slot: u32) -> (f32, f32) {
        if self.scrolls.offsets.is_empty() {
            return (0.0, 0.0);
        }
        self.get(slot)
            .and_then(|node| self.scrolls.offsets.get(&(slot, node.generation)))
            .copied()
            .unwrap_or((0.0, 0.0))
    }

    /// Scroll the element `slot` to `to`. Return whether it moved.
    pub(crate) fn set_element_scroll(&mut self, slot: u32, to: (f32, f32)) -> bool {
        if !to.0.is_finite() || !to.1.is_finite() || self.element_scroll(slot) == to {
            return false;
        }
        let Some(key) = self.get(slot).map(|node| (slot, node.generation)) else {
            return false;
        };
        let mut scrolls = std::mem::take(&mut self.scrolls);
        scrolls
            .offsets
            .retain(|&(slot, generation), _| self.get_checked(slot, generation).is_some());
        scrolls.offsets.insert(key, to);
        if !scrolls.moved.contains(&key) {
            scrolls.moved.push(key);
        }
        scrolls.epoch = scrolls.epoch.wrapping_add(1);
        self.scrolls = scrolls;
        true
    }

    /// Return whether an element scrolled after its last `scroll` event.
    pub(crate) fn has_moved_elements(&self) -> bool {
        !self.scrolls.moved.is_empty()
    }

    /// Take the slot and generation of each element that waits for its `scroll` event.
    pub(crate) fn take_moved_elements(&mut self) -> Vec<Node> {
        std::mem::take(&mut self.scrolls.moved)
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    #[test]
    fn an_offset_belongs_to_one_element() {
        let mut dom = parse_html_chunked("<div id=a></div>");
        let slot = dom
            .iter_slots()
            .find(|node| node.attr("id") == Some("a"))
            .map(|node| node.slot_index)
            .expect("a");
        let before = dom.scroll_epoch();
        assert!(dom.set_element_scroll(slot, (0.0, 40.0)));
        assert!(!dom.set_element_scroll(slot, (0.0, 40.0)));
        assert!(!dom.set_element_scroll(slot, (0.0, f32::NAN)));
        assert_ne!(dom.scroll_epoch(), before);
        assert_eq!(dom.element_scroll(slot), (0.0, 40.0));
        assert_eq!(dom.take_moved_elements().len(), 1);
        assert!(!dom.has_moved_elements());
        assert_eq!(dom.element_scroll(slot + 1), (0.0, 0.0));
    }
}
