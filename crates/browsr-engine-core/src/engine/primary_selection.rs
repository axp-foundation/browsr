//! The primary selection of Linux: a middle click pastes the text that the user selected last.

use browsr_ipc::MAX_COPIED_TEXT_BYTES;

use crate::dom::TextSelection;
use crate::selection::{PageSelection, SlabDomSelectionExt};

use super::input_context::{ElementRef, InputContext};
use super::menu_target::{is_password, selected_in_field};

/// Whether the system has a primary selection.
pub(super) const HAS_PRIMARY_SELECTION: bool = cfg!(target_os = "linux");

/// Selected part of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shared {
    /// Frame of the document, and its selection. `None` is the page.
    Page(Option<u64>, PageSelection),
    /// Frame, node, and selected part of a text field.
    Field(Option<u64>, u32, TextSelection),
}

impl InputContext<'_> {
    /// Return the selected text when the user changed the selection.
    pub(super) fn newly_selected(&mut self) -> Option<String> {
        if !HAS_PRIMARY_SELECTION {
            return None;
        }
        let focused = self.focused();
        let child = focused.as_ref().and_then(|target| target.child.clone());
        let frame_id = child.as_ref().map(|child| child.frame_id);
        let field = focused.filter(|target| self.is_text_field(target));
        let dom = self.dom(child.as_ref())?;
        let shared = match &field {
            Some(target) => {
                let node = dom.get(target.slot).filter(|node| !is_password(node))?;
                Shared::Field(frame_id, target.slot, node.selection?)
            }
            None => Shared::Page(frame_id, dom.page_selection()?),
        };
        if self.frame.selecting.shared == Some(shared) {
            return None;
        }
        let text = match &field {
            Some(target) => selected_in_field(dom, target.slot),
            None => self.selected_text(child.as_ref()),
        };
        self.frame.selecting.shared = Some(shared);
        (!text.is_empty() && text.len() <= MAX_COPIED_TEXT_BYTES).then_some(text)
    }

    /// Return whether a middle click on `element` pastes the primary selection.
    pub(super) fn takes_primary_selection(&self, element: &ElementRef) -> bool {
        HAS_PRIMARY_SELECTION
            && if self.is_text_field(element) {
                self.focused().as_ref() == Some(element)
            } else {
                self.editor(element).is_some()
            }
    }
}
