//! Release of cross-site iframes when their page is replaced or closed.

use std::collections::HashSet;

use crate::process_pool::ProcessSlotId;
use crate::socket_adapter::SocketPairAdapter;

use super::oopif_bridge::{
    BridgeState, LiveSiteProcess, OopifFrameBinding, OopifProcessPoolBridge,
};

/// Work that must run after the bridge lock is released.
struct Released {
    /// Processes that no remaining page uses. Dropping them ends them.
    idle: Vec<LiveSiteProcess>,
    /// Shared processes that must discard the documents of the released page.
    shared: Vec<SocketPairAdapter>,
}

impl OopifProcessPoolBridge {
    /// Discard every cross-site iframe below `root_frame_id` of `tab_id`.
    ///
    /// An iframe process ends when no other page uses it. A shared process closes the
    /// documents of `tab_id` and stays alive.
    pub(crate) async fn release_root_frame(&self, tab_id: u64, root_frame_id: u64) {
        let released = self.state.lock().await.release_root_frame(root_frame_id);
        drop(released.idle);
        for adapter in released.shared {
            adapter.discard_tab_documents(tab_id).await;
        }
    }

    /// Prepare the iframe at `iframe_slot` of `parent_frame_id` for a new document.
    ///
    /// The iframes and message ports of its current document end. The document itself stays until
    /// [`Self::retire_replaced`], because the new one can use the same process.
    pub(super) async fn vacate_child(
        &self,
        parent_frame_id: u64,
        iframe_slot: u32,
    ) -> Option<ReplacedDocument> {
        let (nested, replaced) = {
            let mut state = self.state.lock().await;
            let key = (parent_frame_id, iframe_slot);
            let child_id = *state.parent_slot_to_child.get(&key)?;
            let binding = state.bindings.get(&child_id)?.clone();
            let target = state.adapter_and_target_for_binding(&binding);
            let mut nested = state.frames_below(child_id);
            nested.remove(&child_id);
            state.child_mutation_seqs.remove(&child_id);
            state.iframe_sizes.remove(child_id);
            state.release_ports(&HashSet::from([child_id]));
            let nested = state.retire_frames(&nested);
            (nested, ReplacedDocument { binding, target })
        };
        nested.close().await;
        Some(replaced)
    }

    /// Close `replaced` when its frame moved to another process.
    pub(super) async fn retire_replaced(&self, replaced: Option<ReplacedDocument>) {
        let Some(ReplacedDocument { binding, target }) = replaced else {
            return;
        };
        let mut retired = Retired::default();
        {
            let mut state = self.state.lock().await;
            let current = state.bindings.get(&binding.child_frame_id);
            if current.is_some_and(|new| new.slot_id != binding.slot_id) {
                state.retire_document(&binding, target, &mut retired);
            }
        }
        retired.close().await;
    }

    /// Discard the cross-site iframe at `iframe_slot` of `parent_frame_id`, if there is one.
    pub(crate) async fn release_child_at(&self, parent_frame_id: u64, iframe_slot: u32) {
        let retired = {
            let mut state = self.state.lock().await;
            let key = (parent_frame_id, iframe_slot);
            let Some(&child) = state.parent_slot_to_child.get(&key) else {
                return;
            };
            let frames = state.frames_below(child);
            state.retire_frames(&frames)
        };
        retired.close().await;
    }
}

/// The document that an iframe showed before a new one took its place.
pub(super) struct ReplacedDocument {
    binding: OopifFrameBinding,
    target: Option<(SocketPairAdapter, u64)>,
}

/// Documents that no iframe shows any more.
#[derive(Default)]
struct Retired {
    /// Processes that no remaining page uses. Dropping them ends them.
    idle: Vec<LiveSiteProcess>,
    /// Frames to close in processes that stay alive.
    frames: Vec<(SocketPairAdapter, u64)>,
}

impl Retired {
    /// Close the documents. Call this without the bridge lock.
    async fn close(self) {
        drop(self.idle);
        for (adapter, frame_id) in self.frames {
            adapter.close_frame(frame_id).await;
        }
    }
}

impl BridgeState {
    fn release_root_frame(&mut self, root_frame_id: u64) -> Released {
        let frames = self.frames_below(root_frame_id);
        let mut slots = HashSet::new();
        for &frame_id in &frames {
            slots.extend(self.forget_child(frame_id).map(|b| b.slot_id));
            slots.extend(self.parent_slots.remove(&frame_id));
            self.parent_adapters.remove(&frame_id);
            self.parent_origins.remove(&frame_id);
            self.parent_urls.remove(&frame_id);
            self.hidden_pages.remove(&frame_id);
            self.parent_pids.remove(&frame_id);
        }
        self.release_ports(&frames);

        let mut released = Released {
            idle: Vec::new(),
            shared: Vec::new(),
        };
        for slot_id in slots {
            if self.slot_hosts_iframe(slot_id) {
                if let Some(process) = self.processes.get(&slot_id) {
                    released.shared.push(process.adapter().clone());
                }
                continue;
            }
            released.idle.extend(self.retire_slot(slot_id));
        }
        released
    }

    /// Remove `frame_id` from all tables and return its binding when it was a child frame.
    fn forget_child(&mut self, frame_id: u64) -> Option<OopifFrameBinding> {
        self.child_mutation_seqs.remove(&frame_id);
        self.iframe_sizes.remove(frame_id);
        self.child_navigations
            .retain(|n| n.child_frame_id != frame_id);
        self.window_messages
            .retain(|(sender, _)| *sender != frame_id);
        self.frame_sandbox_flags.remove(&frame_id);
        self.policy.unbind_frame(frame_id);
        self.frame_tree.remove(frame_id);
        let binding = self.bindings.remove(&frame_id)?;
        self.parent_slot_to_child
            .remove(&(binding.parent_frame_id, binding.iframe_slot));
        self.pool.detach_oopif_frame(frame_id);
        Some(binding)
    }

    /// Forget a process that hosts no iframe any more, and return it.
    fn retire_slot(&mut self, slot_id: ProcessSlotId) -> Option<LiveSiteProcess> {
        if !self.parent_slots.values().any(|&slot| slot == slot_id) {
            self.slot_origins.remove(&slot_id);
            self.process_queued_counts.remove(&slot_id);
            self.policy.unbind_process(slot_id);
            self.pool.reclaim_slot(slot_id);
        }
        self.processes.remove(&slot_id)
    }

    /// Remove the child `frames` and return the documents to close.
    fn retire_frames(&mut self, frames: &HashSet<u64>) -> Retired {
        // Look up every document first, as the tables below lose the way to it.
        let documents: Vec<_> = frames
            .iter()
            .filter_map(|id| self.bindings.get(id))
            .map(|b| (b.clone(), self.adapter_and_target_for_binding(b)))
            .collect();
        for &frame_id in frames {
            self.forget_child(frame_id);
        }
        self.release_ports(frames);
        let mut retired = Retired::default();
        for (binding, target) in documents {
            self.retire_document(&binding, target, &mut retired);
        }
        retired
    }

    /// Add the document that `binding` showed to `retired`, once no table names it any more.
    fn retire_document(
        &mut self,
        binding: &OopifFrameBinding,
        target: Option<(SocketPairAdapter, u64)>,
        retired: &mut Retired,
    ) {
        if binding.shared_host_frame_id.is_some() {
            // The page itself hosts this document, so its frame must stay open.
            return;
        }
        let slot_id = binding.slot_id;
        let hosts_page = self.parent_slots.values().any(|&slot| slot == slot_id);
        if hosts_page || self.slot_hosts_iframe(slot_id) {
            retired.frames.extend(target);
        } else {
            retired.idle.extend(self.retire_slot(slot_id));
        }
    }

    /// Return `root_frame_id` and the host IDs of all iframes nested below it.
    fn frames_below(&self, root_frame_id: u64) -> HashSet<u64> {
        let mut frames = HashSet::from([root_frame_id]);
        loop {
            let nested: Vec<u64> = self
                .bindings
                .iter()
                .filter(|(id, binding)| {
                    !frames.contains(id)
                        && (frames.contains(&binding.parent_frame_id)
                            || frames.contains(&binding.top_frame_id))
                })
                .map(|(&id, _)| id)
                .collect();
            if nested.is_empty() {
                return frames;
            }
            frames.extend(nested);
        }
    }

    /// Check whether `slot_id` hosts an iframe, including one that still commits.
    fn slot_hosts_iframe(&self, slot_id: ProcessSlotId) -> bool {
        self.pool.oopif_frame_count(slot_id) > 0
            || self
                .bindings
                .values()
                .any(|binding| binding.slot_id == slot_id && !binding.crashed)
    }

    fn release_ports(&mut self, frames: &HashSet<u64>) {
        let ports: Vec<u64> = self
            .port_owners
            .iter()
            .filter(|(_, owner)| frames.contains(owner))
            .map(|(&port, _)| port)
            .collect();
        for port in ports {
            self.port_owners.remove(&port);
            self.port_in_transit.remove(&port);
            for message in self.port_queues.remove(&port).into_iter().flatten() {
                super::oopif_bridge_security::release_queued_for_slot(self, message.sender_slot);
            }
            if let Some(peer) = self.port_peers.remove(&port) {
                self.port_peers.remove(&peer);
            }
        }
    }
}
