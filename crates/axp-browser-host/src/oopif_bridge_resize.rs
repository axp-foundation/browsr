//! Sizes of iframes that run in another process than the page that shows them.

use std::collections::HashMap;

use axp_browser_ipc::WireCrossProcessMessage;

use crate::oopif_bridge::OopifProcessPoolBridge;
use crate::socket_adapter::SocketPairAdapter;

/// Iframe sizes that the child processes already know.
#[derive(Debug, Default)]
pub(super) struct IframeSizes {
    /// Last size sent to each child frame.
    sent: HashMap<u64, (u32, u32)>,
    /// Mutation sequence of each parent document at its last check.
    parent_seqs: HashMap<u64, u64>,
}

impl IframeSizes {
    /// Forget `frame_id` as a child and as a parent.
    pub(super) fn remove(&mut self, frame_id: u64) {
        self.sent.remove(&frame_id);
        self.parent_seqs.remove(&frame_id);
    }

    pub(super) fn clear(&mut self) {
        self.sent.clear();
        self.parent_seqs.clear();
    }
}

impl OopifProcessPoolBridge {
    /// Send each child of `parent_frame_id` the size of its `<iframe>` box.
    ///
    /// `parent` and `remote_frame_id` name the parent document in its own process. Runs only after
    /// the parent document changed or got a new child. Returns `true` when a size changed.
    pub(super) async fn resize_children(
        &self,
        parent_frame_id: u64,
        parent: &SocketPairAdapter,
        remote_frame_id: u64,
        mutation_seq: u64,
    ) -> bool {
        {
            let mut state = self.state.lock().await;
            let mut children = state
                .bindings
                .values()
                .filter(|b| b.parent_frame_id == parent_frame_id && !b.crashed)
                .map(|b| b.child_frame_id)
                .peekable();
            if children.peek().is_none() {
                return false;
            }
            let sizes = &state.iframe_sizes;
            let all_known = children.all(|id| sizes.sent.contains_key(&id));
            if all_known && sizes.parent_seqs.get(&parent_frame_id) == Some(&mutation_seq) {
                return false;
            }
            state
                .iframe_sizes
                .parent_seqs
                .insert(parent_frame_id, mutation_seq);
        }
        let Ok(rects) = parent.query_oopif_rects(remote_frame_id).await else {
            return false;
        };
        let mut resized = false;
        for rect in rects {
            let size = (rect.width, rect.height);
            let target = {
                let mut state = self.state.lock().await;
                let is_child = state
                    .bindings
                    .get(&rect.child_frame_id)
                    .is_some_and(|b| b.parent_frame_id == parent_frame_id);
                if !is_child
                    || state.iframe_sizes.sent.insert(rect.child_frame_id, size) == Some(size)
                {
                    continue;
                }
                state.adapter_for_frame(rect.child_frame_id)
            };
            let Some((adapter, child_remote_id)) = target else {
                continue;
            };
            let message = WireCrossProcessMessage::Resize {
                target_frame_id: rect.child_frame_id,
                width: rect.width,
                height: rect.height,
            };
            resized |= adapter
                .deliver_cross_process_message(child_remote_id, message)
                .await
                .is_ok();
        }
        resized
    }
}
