//! What the user sees of a page, and which of its frames has the focus.

use axp_browser_ipc::WirePageAttention;

use super::frame_tree::EngineFrameTree;
use super::input_context::bump_version;
use super::renderer::CoreRenderer;

/// Attention that the user gives to a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PageFocus {
    attention: WirePageAttention,
    /// Frame of this process with the focus. `None` is the main document.
    frame: Option<u64>,
}

impl EngineFrameTree {
    /// Return what the user sees of the page.
    pub(crate) fn attention(&self) -> WirePageAttention {
        self.page_focus.attention
    }

    /// Record what the user sees of the page. Return whether that is new.
    pub(crate) fn set_attention(&mut self, attention: WirePageAttention) -> bool {
        std::mem::replace(&mut self.page_focus.attention, attention) != attention
    }

    /// Record that `frame_id` has the focus among the frames of this process.
    pub(crate) fn focus_frame(&mut self, frame_id: u64) {
        self.page_focus.frame = Some(frame_id);
    }

    /// Return the focus for the scripts of one iframe agent.
    pub(super) fn focus_for_agent(&self) -> PageFocus {
        PageFocus {
            frame: Some(self.focus_holder()),
            ..self.page_focus
        }
    }

    fn focus_holder(&self) -> u64 {
        let held = match self.page_focus.attention {
            WirePageAttention::FocusInFrame(frame_id) => Some(frame_id),
            _ => self.page_focus.frame,
        };
        held.filter(|id| self.nodes.contains_key(id))
            .unwrap_or_else(|| self.current_doc_frame_id())
    }

    /// Return the frame whose window has the focus. `None` when no window of this process has it.
    pub(crate) fn focused_window(&self) -> Option<u64> {
        let has_focus = match self.page_focus.attention {
            WirePageAttention::Focused => true,
            // The page of this process can also hold a document of an iframe in another process.
            WirePageAttention::FocusInFrame(id) => self
                .nodes
                .get(&id)
                .is_some_and(|node| !node.remote_process && self.entry_of(id).is_some()),
            _ => false,
        };
        has_focus.then(|| self.focus_holder())
    }

    /// Return whether the document `doc_id`, or a frame inside it, has the focus.
    pub(crate) fn has_focus(&self, doc_id: Option<u32>) -> bool {
        if !matches!(
            self.page_focus.attention,
            WirePageAttention::Focused | WirePageAttention::FocusInFrame(_)
        ) {
            return false;
        }
        let Some(frame_id) = self.frame_id_for_doc(doc_id) else {
            return false;
        };
        let mut at = Some(self.focus_holder());
        // A broken tree with a loop still ends.
        for _ in 0..=self.nodes.len() {
            match at {
                Some(id) if id == frame_id => return true,
                Some(id) => at = self.nodes.get(&id).and_then(|node| node.parent),
                None => break,
            }
        }
        false
    }

    /// Return the documents of this process, the main document first.
    pub(crate) fn local_docs(&self) -> Vec<Option<u32>> {
        let mut docs: Vec<(Option<u32>, u64)> =
            self.by_doc_id.iter().map(|(&doc, &id)| (doc, id)).collect();
        docs.sort_unstable_by_key(|&(doc, id)| (doc.is_some(), id));
        docs.into_iter().map(|(doc, _)| doc).collect()
    }
}

impl CoreRenderer {
    /// Record what the user sees of the page. Its scripts learn it in the next turn.
    pub(super) fn set_page_attention(
        &mut self,
        frame_id: u64,
        document_epoch: Option<u64>,
        attention: Option<WirePageAttention>,
    ) {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .filter(|frame| document_epoch.is_none_or(|epoch| epoch == frame.document_epoch));
        let (Some(frame), Some(attention)) = (frame, attention) else {
            return;
        };
        let has_caret = frame.focused_slot.is_some() || frame.child_input.focused.is_some();
        if frame.frame_tree.set_attention(attention) && has_caret {
            // Only a page with the focus shows its caret.
            bump_version(frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documents_around_the_focused_frame_have_the_focus() {
        let mut tree = EngineFrameTree::new(1, "https://a.example/");
        let (outer, outer_doc) = tree.resolve_or_attach_child(None, 5, "");
        let (inner, inner_doc) = tree.resolve_or_attach_child(Some(outer_doc), 7, "");
        let (_, other_doc) = tree.resolve_or_attach_child(None, 9, "");
        let focused = |tree: &EngineFrameTree| {
            [None, Some(outer_doc), Some(inner_doc), Some(other_doc)].map(|doc| tree.has_focus(doc))
        };
        assert_eq!(focused(&tree), [true, false, false, false]);
        tree.focus_frame(inner);
        assert_eq!(focused(&tree), [true, true, true, false]);
        assert_eq!(tree.focused_window(), Some(inner));
        assert!(tree.set_attention(WirePageAttention::FocusInFrame(outer)));
        assert_eq!(focused(&tree), [true, true, false, false]);
        assert_eq!(tree.focused_window(), None);
        assert!(tree.set_attention(WirePageAttention::Visible));
        assert!(!tree.set_attention(WirePageAttention::Visible));
        assert_eq!(focused(&tree), [false; 4]);
        assert!(!tree.has_focus(Some(u32::MAX)));
    }

    #[test]
    fn a_removed_frame_gives_the_focus_back_to_the_main_document() {
        let mut tree = EngineFrameTree::new(1, "https://a.example/");
        let (child, doc) = tree.resolve_or_attach_child(None, 5, "");
        tree.focus_frame(child);
        tree.remove_doc(doc);
        assert_eq!(tree.focused_window(), Some(1));
    }
}
