//! Input and focus of iframes that run in another process.

use axp_browser_ipc::WireInputEvent;

use crate::adapter::InputResult;
use crate::error::HostError;
use crate::socket_adapter::{InputFrame, SocketPairAdapter};

use super::oopif_bridge::OopifProcessPoolBridge;
use super::oopif_bridge_navigate::ChildNavigation;

/// Frames inside each other that the browser follows to the one with the focus.
const MAX_FOCUS_DEPTH: usize = 32;

impl OopifProcessPoolBridge {
    /// Return the process of the document in the iframe `child_frame_id`, and its name there.
    pub(super) async fn document_of(
        &self,
        child_frame_id: u64,
    ) -> Option<(SocketPairAdapter, u64)> {
        let state = self.state.lock().await;
        let binding = state.bindings.get(&child_frame_id)?;
        let is_shared = binding.shared_host_frame_id.is_some();
        let (adapter, frame_id) = state.adapter_for_frame(child_frame_id)?;
        // The process of the page keeps a document of its own site under the id of the iframe.
        Some((adapter, if is_shared { child_frame_id } else { frame_id }))
    }

    /// Return the innermost iframe of another process that receives the keys of the page.
    pub(crate) async fn focused_frame(
        &self,
        page: &SocketPairAdapter,
        page_frame_id: u64,
    ) -> Option<u64> {
        let mut focused = page.child_input(page_frame_id).await.focused?;
        for _ in 0..MAX_FOCUS_DEPTH {
            let Some((adapter, frame_id)) = self.document_of(focused).await else {
                break;
            };
            let Some(inner) = adapter.child_input(frame_id).await.focused else {
                break;
            };
            focused = inner;
        }
        Some(focused)
    }

    /// Return whether the iframe `child_frame_id` is in the document `parent_frame_id`.
    pub(crate) async fn is_child_of(&self, child_frame_id: u64, parent_frame_id: u64) -> bool {
        let state = self.state.lock().await;
        let binding = state.bindings.get(&child_frame_id);
        binding.is_some_and(|binding| binding.parent_frame_id == parent_frame_id)
    }

    /// Forward an input event to an OOPIF child frame's dedicated site process.
    pub async fn send_input_to_child(
        &self,
        child_frame_id: u64,
        event: WireInputEvent,
    ) -> Result<Option<InputResult>, HostError> {
        let binding = self.binding_of(child_frame_id).await;
        if binding.is_none_or(|binding| binding.crashed) {
            return Ok(None);
        }
        let Some((adapter, id)) = self.document_of(child_frame_id).await else {
            return Ok(None);
        };
        let frame = InputFrame {
            id,
            global_id: child_frame_id,
            is_inner: true,
        };
        let mut outcome = Box::pin(adapter.route_input(self, frame, event)).await?;
        // The link belongs to the iframe, so the page around it stays.
        if let Some(request) = outcome.navigation.take() {
            Box::pin(self.navigate_child(ChildNavigation {
                child_frame_id,
                source_frame_id: child_frame_id,
                request,
            }))
            .await;
        }
        Ok(Some(outcome))
    }
}
