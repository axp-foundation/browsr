//! Release of cross-site iframes when their page is replaced or closed.

use std::collections::HashSet;

use crate::process_pool::ProcessSlotId;
use crate::socket_adapter::SocketPairAdapter;

use super::oopif_bridge::{BridgeState, LiveSiteProcess, OopifProcessPoolBridge};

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
}

impl BridgeState {
    fn release_root_frame(&mut self, root_frame_id: u64) -> Released {
        let frames = self.frames_below(root_frame_id);
        let mut slots = HashSet::new();
        for &frame_id in &frames {
            self.child_mutation_seqs.remove(&frame_id);
            if let Some(binding) = self.bindings.remove(&frame_id) {
                self.parent_slot_to_child
                    .remove(&(binding.parent_frame_id, binding.iframe_slot));
                self.pool.detach_oopif_frame(frame_id);
                slots.insert(binding.slot_id);
            }
            slots.extend(self.parent_slots.remove(&frame_id));
            self.parent_adapters.remove(&frame_id);
            self.parent_origins.remove(&frame_id);
            self.parent_urls.remove(&frame_id);
            self.parent_pids.remove(&frame_id);
            self.frame_sandbox_flags.remove(&frame_id);
            self.policy.unbind_frame(frame_id);
            self.frame_tree.remove(frame_id);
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
            released.idle.extend(self.processes.remove(&slot_id));
            if !self.parent_slots.values().any(|&slot| slot == slot_id) {
                self.slot_origins.remove(&slot_id);
                self.process_queued_counts.remove(&slot_id);
                self.policy.unbind_process(slot_id);
                self.pool.reclaim_slot(slot_id);
            }
        }
        released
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
