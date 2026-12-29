//! Open dialogs and popovers of a document, in the order that they opened.
//!
//! Layout, painting, focus, and scripts read the list here, so they agree on what is on top and on
//! what a modal dialog blocks.

use crate::dom::{NO_NODE, NodeSlot, SlabDom};

/// How an open element behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerKind {
    /// Dialog that blocks the rest of the document.
    Modal,
    /// Dialog in the normal flow of the document.
    Dialog,
    /// Popover that the user closes with a click elsewhere or with the Escape key.
    AutoPopover,
    /// Popover for a hint. It leaves the other popovers open.
    HintPopover,
    /// Popover that only a script or a button closes.
    ManualPopover,
}

impl LayerKind {
    /// Return the kind of popover for the value of a `popover` attribute.
    pub(crate) fn of_popover(value: &str) -> Self {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("auto") {
            Self::AutoPopover
        } else if value.eq_ignore_ascii_case("hint") {
            Self::HintPopover
        } else {
            Self::ManualPopover
        }
    }

    /// Return whether the element is a dialog.
    pub(crate) const fn is_dialog(self) -> bool {
        matches!(self, Self::Modal | Self::Dialog)
    }

    /// Return whether a click elsewhere closes the popover.
    pub(crate) const fn is_light_popover(self) -> bool {
        matches!(self, Self::AutoPopover | Self::HintPopover)
    }
}

/// One open dialog or popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpenLayer {
    pub(crate) slot: u32,
    pub(crate) generation: u32,
    pub(crate) kind: LayerKind,
}

impl SlabDom {
    /// Put the element in `slot` on top of the other open elements.
    pub(crate) fn open_layer(&mut self, slot: u32, kind: LayerKind) {
        self.close_layer(slot);
        let Some(node) = self.get_mut(slot) else {
            return;
        };
        let generation = node.generation;
        if !kind.is_dialog() {
            node.popover_open = true;
        }
        self.open_layers.push(OpenLayer {
            slot,
            generation,
            kind,
        });
    }

    /// Forget that the element in `slot` is open. Return its kind when it was.
    pub(crate) fn close_layer(&mut self, slot: u32) -> Option<LayerKind> {
        let index = self.open_layers.iter().position(|l| l.slot == slot)?;
        let layer = self.open_layers.remove(index);
        let node = self.get_mut(slot)?;
        if node.generation == layer.generation && !layer.kind.is_dialog() {
            node.popover_open = false;
        }
        Some(layer.kind)
    }

    /// Close what left the document. It stays closed when a script puts it back.
    pub(crate) fn close_removed_layers(&mut self) {
        if self.open_layers.is_empty() {
            return;
        }
        let gone: Vec<OpenLayer> = self
            .open_layers
            .iter()
            .copied()
            .filter(|l| !self.is_connected(l.slot))
            .collect();
        for layer in gone {
            self.close_layer(layer.slot);
        }
    }

    /// Return the open elements, from the first to the last that opened.
    pub(crate) fn live_layers(&self) -> impl DoubleEndedIterator<Item = OpenLayer> + '_ {
        self.open_layers.iter().copied().filter(|layer| {
            self.get_checked(layer.slot, layer.generation)
                .is_some_and(|node| {
                    if layer.kind.is_dialog() {
                        node.attr("open").is_some()
                    } else {
                        node.popover_open && node.attr("popover").is_some()
                    }
                })
        })
    }

    /// Return how the element in `slot` is open. `None` is a closed element.
    pub(crate) fn layer_kind(&self, slot: u32) -> Option<LayerKind> {
        let mut layers = self.live_layers();
        layers.find(|l| l.slot == slot).map(|l| l.kind)
    }

    /// Return the place of `slot` among the elements that paint above the document.
    pub(crate) fn top_layer_place(&self, slot: u32) -> Option<usize> {
        self.live_layers()
            .filter(|layer| layer.kind != LayerKind::Dialog)
            .position(|layer| layer.slot == slot)
    }

    /// Return the modal dialog that blocks the rest of the document.
    pub(crate) fn modal_dialog(&self) -> Option<u32> {
        let mut layers = self.live_layers().rev();
        layers
            .find(|layer| layer.kind == LayerKind::Modal)
            .map(|layer| layer.slot)
    }

    /// Return whether the user cannot reach the node in `slot`.
    pub(crate) fn is_inert(&self, slot: u32) -> bool {
        let modal = self.modal_dialog();
        for node in self.with_ancestors(slot) {
            if node.attr("inert").is_some() {
                return true;
            }
            // Only its own attribute makes the dialog inert.
            if modal == Some(node.slot_index) {
                return false;
            }
        }
        modal.is_some()
    }

    /// Return whether `slot` is `ancestor` or inside it, also through shadow trees.
    pub(crate) fn is_within(&self, slot: u32, ancestor: u32) -> bool {
        self.with_ancestors(slot)
            .any(|node| node.slot_index == ancestor)
    }

    /// Return the node in `slot` and everything around it, also through shadow trees.
    pub(crate) fn with_ancestors(&self, slot: u32) -> impl Iterator<Item = &NodeSlot> {
        std::iter::successors(self.get(slot), |node| {
            let next = if node.parent == NO_NODE {
                node.shadow_host?
            } else {
                node.parent
            };
            self.get(next)
        })
        .take(self.slot_capacity().max(1))
    }

    /// Return the element that gets the mouse at a point where the layout found `slot`.
    ///
    /// A modal dialog also gets what the user does around it.
    pub(crate) fn pointer_target(&self, slot: u32) -> Option<u32> {
        if !self.is_inert(slot) {
            return Some(slot);
        }
        let behind = self
            .with_ancestors(slot)
            .find(|node| node.is_real_element() && !self.is_inert(node.slot_index));
        behind.map(|node| node.slot_index).or(self.modal_dialog())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    fn slot(dom: &SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .unwrap()
            .slot_index
    }

    #[test]
    fn the_topmost_modal_dialog_blocks_everything_outside_it() {
        let mut dom = parse_html_chunked(
            "<body><p id=out>x</p><dialog id=a open><i id=ina>x</i></dialog>\
             <dialog id=b open><i id=inb>x</i><b inert id=no>x</b></dialog></body>",
        );
        let at = |dom: &SlabDom, id| slot(dom, id);
        assert!(!dom.is_inert(at(&dom, "out")));
        dom.open_layer(at(&dom, "a"), LayerKind::Modal);
        assert!(dom.is_inert(at(&dom, "out")) && !dom.is_inert(at(&dom, "ina")));
        dom.open_layer(at(&dom, "b"), LayerKind::Modal);
        assert!(dom.is_inert(at(&dom, "ina")) && !dom.is_inert(at(&dom, "inb")));
        assert!(dom.is_inert(at(&dom, "no")));
        assert_eq!(dom.top_layer_place(at(&dom, "b")), Some(1));
        assert_eq!(dom.pointer_target(at(&dom, "out")), Some(at(&dom, "b")));
        assert_eq!(dom.pointer_target(at(&dom, "no")), Some(at(&dom, "b")));
        let b = at(&dom, "b");
        dom.get_mut(b).unwrap().remove_attr("open");
        assert!(!dom.is_inert(at(&dom, "ina")) && dom.is_inert(at(&dom, "out")));
    }

    #[test]
    fn an_element_that_leaves_the_document_is_closed() {
        let mut dom = parse_html_chunked("<body><div id=w><div id=p popover>x</div></div></body>");
        let (wrap, popover) = (slot(&dom, "w"), slot(&dom, "p"));
        dom.open_layer(popover, LayerKind::AutoPopover);
        assert_eq!(dom.top_layer_place(popover), Some(0));
        dom.detach(wrap);
        assert_eq!(dom.layer_kind(popover), None);
        assert!(!dom.get(popover).unwrap().popover_open);
    }
}
