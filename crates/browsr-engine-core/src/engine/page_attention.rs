//! What the user sees of a page, and which of its frames has the focus.

use super::input_context::bump_version;
use super::renderer::CoreRenderer;

impl CoreRenderer {
    /// Record what the user sees of the page. Its scripts learn it in the next turn.
    pub(super) fn set_page_attention(
        &mut self,
        frame_id: u64,
        document_epoch: Option<u64>,
        attention: Option<browsr_ipc::WirePageAttention>,
    ) {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .filter(|frame| document_epoch.is_none_or(|epoch| epoch == frame.document_epoch));
        let (Some(frame), Some(attention)) = (frame, attention) else {
            return;
        };
        let has_caret = frame.focused_slot.is_some() || frame.child_input.focused.is_some();
        if frame.frame_tree.set_attention(attention.into()) && has_caret {
            // Only a page with the focus shows its caret.
            bump_version(frame);
        }
    }
}
