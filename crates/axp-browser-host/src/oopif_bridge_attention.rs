//! What the user sees of iframes that run in another process.

use axp_browser_ipc::WirePageAttention;

use super::oopif_bridge::{BridgeState, OopifFrameBinding, OopifProcessPoolBridge};

impl OopifProcessPoolBridge {
    /// Return what the user sees of a frame of `page_frame_id` when its first script runs.
    pub(super) async fn first_child_attention(&self, page_frame_id: u64) -> WirePageAttention {
        if self
            .state
            .lock()
            .await
            .hidden_pages
            .contains(&page_frame_id)
        {
            WirePageAttention::Hidden
        } else {
            WirePageAttention::Visible
        }
    }
}

impl BridgeState {
    /// Record what the user sees of a page. `None` keeps the last state.
    pub(super) fn note_page_attention(
        &mut self,
        page_frame_id: u64,
        attention: Option<WirePageAttention>,
    ) {
        match attention {
            Some(WirePageAttention::Hidden) => {
                self.hidden_pages.insert(page_frame_id);
            }
            Some(_) => {
                self.hidden_pages.remove(&page_frame_id);
            }
            None => {}
        }
    }

    /// Return what the user sees of the frame of `binding` in a page with the attention `page`.
    pub(super) fn child_attention(
        &self,
        binding: &OopifFrameBinding,
        page: WirePageAttention,
    ) -> WirePageAttention {
        let focused = match page {
            WirePageAttention::Hidden => return WirePageAttention::Hidden,
            WirePageAttention::Visible | WirePageAttention::Focused => {
                return WirePageAttention::Visible;
            }
            WirePageAttention::FocusInFrame(focused) => focused,
        };
        if focused == binding.child_frame_id {
            return WirePageAttention::Focused;
        }
        let mut at = self.bindings.get(&focused);
        for _ in 0..self.bindings.len() {
            let Some(inner) = at else {
                break;
            };
            if inner.parent_frame_id == binding.child_frame_id {
                return WirePageAttention::FocusInFrame(focused);
            }
            at = self.bindings.get(&inner.parent_frame_id);
        }
        WirePageAttention::Visible
    }
}
