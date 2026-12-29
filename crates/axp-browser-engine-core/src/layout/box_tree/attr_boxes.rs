//! Boxes that depend on attributes of their element, and not only on its style.

use crate::dom::{NodeSlot, SlabDom};

use super::build_meta::is_empty_editor;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, HtmlLayoutHint};

impl BoxTree {
    /// Return whether the box of one of `slots` can change without a new style, because it
    /// depends on attributes or the value of the element.
    pub(crate) fn depend_on_attributes(&self, dom: &SlabDom, slots: &[u32]) -> bool {
        slots
            .iter()
            .any(|&slot| self.depends_on_attributes(dom, slot))
    }

    fn depends_on_attributes(&self, dom: &SlabDom, slot: u32) -> bool {
        let (Some(id), Some(node)) = (self.box_for_slot(slot), dom.get(slot)) else {
            return false;
        };
        let Some(existing) = self.get(id) else {
            return false;
        };
        let is_known_tag = |tag: &str| {
            ["ol", "li", "details", "summary"]
                .iter()
                .any(|known| tag.eq_ignore_ascii_case(known))
        };
        existing.formatting_context == FormattingContext::Replaced
            || existing.kind == BoxKind::Replaced
            || existing.kind.is_table_part()
            || node.tag().is_some_and(is_known_tag)
            || has_other_editor_hint(self, id, node)
    }
}

/// Return whether `node` became an editor without content, or stopped to be one.
pub(super) fn has_other_editor_hint(tree: &BoxTree, box_id: BoxId, node: &NodeSlot) -> bool {
    match tree.html_hint(box_id) {
        Some(HtmlLayoutHint::EmptyEditor) => !is_empty_editor(node),
        Some(_) => false,
        None => is_empty_editor(node),
    }
}
