//! Window `load` event timing: the event waits until every child frame has settled.

use std::sync::Arc;

use axp_browser_ipc::WireCrossProcessMessage;

use crate::dom_readiness::DocumentReadiness;
use crate::js::JsLimits;
use crate::subresource::CompletedSubresource;

use super::agent_pool::{AgentKey, CrossAgentMessage};
use super::agent_routing::{
    PendingFetchMetaMap, record_child_outcome, restore_agent_turn_state, take_agent_turn_state,
};
use super::bench_scripts::dispatch_lifecycle_step;
use super::frame_state::{
    FetchCacheMap, FrameState, diff_local_storage, normalized_origin, target_frame_id,
};
use super::frame_tree::EngineFrameTree;
use super::renderer::CoreRenderer;
use super::subresource_ingest::resolve_url_against_base;

impl EngineFrameTree {
    /// Record that the remote document at `(None, iframe_slot)` loaded.
    pub(super) fn mark_remote_child_loaded(&mut self, iframe_slot: u32) {
        if let Some(fid) = self.remote_child_for_slot(iframe_slot)
            && let Some(node) = self.nodes.get_mut(&fid)
        {
            node.remote_loaded = true;
        }
    }

    /// Return whether `(None, iframe_slot)` hosts a remote document that loaded.
    pub(super) fn remote_child_loaded(&self, iframe_slot: u32) -> bool {
        self.remote_child_for_slot(iframe_slot)
            .and_then(|fid| self.nodes.get(&fid))
            .is_some_and(|n| n.remote_loaded)
    }
}

/// Return whether the frame of `<iframe>` `(slot, generation)` finished loading.
pub(super) fn iframe_settled(frame: &FrameState, slot: u32, generation: u32) -> bool {
    !frame.pending_iframes.contains_key(&slot)
        && (frame
            .child_frames
            .get(&slot)
            .is_some_and(|c| c.loaded && c.generation == generation)
            || frame.agent_pool.hosts_iframe(slot, generation)
            || frame.frame_tree.remote_child_loaded(slot))
}

/// Return whether `load` was sent, or waits for the parser or for a resource of the page.
fn is_load_held(frame: &FrameState) -> bool {
    let is_sheet_missing = |&(slot, generation): &(u32, u32)| {
        frame.dom.get_checked(slot, generation).is_some()
            && frame.dom.is_connected(slot)
            && !frame.completed_script_slots.contains(&(slot, generation))
    };
    frame.dom.readiness == DocumentReadiness::Complete
        || !frame.lifecycle_dispatched
        || !frame.pending_image_urls.is_empty()
        || !frame.pending_stylesheet_urls.is_empty()
        || !frame.pending_dynamic_scripts.is_empty()
        || frame.style_waits.sheets.iter().any(is_sheet_missing)
        || frame
            .dom
            .load_delaying_iframes()
            .into_iter()
            .any(|(slot, generation)| !iframe_settled(frame, slot, generation))
}

impl CoreRenderer {
    /// Fire the held `load` event of `frame_id` once all that it waits for is there.
    ///
    /// The page around a frame of another process hears of it too. Returns the `localStorage`
    /// changes that the handlers made.
    pub(super) fn try_fire_load_event(&mut self, frame_id: u64) -> Vec<(String, Option<String>)> {
        let writes = self.fire_held_load_event(frame_id);
        if let Some(frame) = self.frames.get_mut(&frame_id)
            && frame.dom.readiness == DocumentReadiness::Complete
            && let Some(page) = &mut frame.remote_page
            && !page.is_load_reported
        {
            page.is_load_reported = true;
            // The host knows which page and which `<iframe>` it is.
            let loaded = WireCrossProcessMessage::FrameLoaded {
                parent_frame_id: 0,
                child_frame_id: frame_id,
                iframe_slot: 0,
            };
            frame.pending_cross_process_messages.push(loaded);
        }
        writes
    }

    fn fire_held_load_event(&mut self, frame_id: u64) -> Vec<(String, Option<String>)> {
        let is_ready = |frame: &FrameState| !is_load_held(frame);
        if !self.frames.get(&frame_id).is_some_and(is_ready) {
            return Vec::new();
        }
        // Scripts can add images and iframes until the last moment.
        self.request_added_resources(frame_id);
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if is_load_held(frame) {
            return Vec::new();
        }
        let key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let before = local_storage.clone();
        let outcome = dispatch_lifecycle_step(
            frame,
            true,
            limits,
            max_hints,
            &self.fetch_cache,
            local_storage,
        );
        let writes = diff_local_storage(&before, local_storage);
        // A document without a script realm has no handler to call, and `load` never fires twice.
        frame.dom.readiness = DocumentReadiness::Complete;
        if let Some(outcome) = outcome {
            let default_origin = normalized_origin(&frame.url);
            for pf in &outcome.pending_fetches {
                let origin = pf
                    .request_origin
                    .clone()
                    .unwrap_or_else(|| default_origin.clone());
                self.pending_fetch_meta
                    .insert(pf.request_id, (pf.cache_mode, pf.headers.clone(), origin));
            }
            // The step put its messages behind the older ones of the document.
            let mut outbound = std::mem::take(&mut frame.queued_agent_messages);
            if !outbound.is_empty() {
                super::agent_routing::drain_agent_messages(
                    frame,
                    &mut outbound,
                    limits,
                    &self.fetch_cache,
                    &mut self.local_storage_by_origin,
                    &mut self.pending_fetch_meta,
                );
            }
        }
        writes
    }

    /// Show an empty, isolated error document in every `<iframe>` whose document fetch failed.
    ///
    /// The `<iframe>` still fires `load`, as it does for a network error page. After an answer
    /// with no document (status 204), an `<iframe>` that has a document keeps it.
    pub(super) fn ingest_failed_document(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let (Some(frame), Some(raw_url)) = (
            self.frames.get_mut(&frame_id),
            super::bench_subresources::subresource_url_header(&completed.headers),
        ) else {
            return Vec::new();
        };
        if super::agent_routing::is_javascript_url(&raw_url) {
            return Vec::new();
        }
        let resolved = resolve_url_against_base(&frame.url, &raw_url);
        let (mut slots, _) = super::iframe_ingest::target_iframe_slots(
            frame,
            &completed.headers,
            &raw_url,
            &resolved,
            &resolved,
        );
        if completed.status == 204 {
            // An answer without a document leaves the document that is there.
            for (slot, ..) in &slots {
                if let Some(child) = frame.child_frames.get_mut(slot) {
                    child.loaded |= child.keeps_document;
                }
            }
            slots.retain(|&(slot, generation, _, _)| !iframe_settled(frame, slot, generation));
        }
        super::iframe_ingest::replace_crashed_iframe_slots(frame, &slots, &resolved, "");
        frame.styles_dirty = true;
        frame.layout_dirty = true;
        let key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let before = local_storage.clone();
        if frame.js_actor.is_some() {
            for (slot, generation, _, _) in slots {
                super::iframe_ingest::run_same_origin_iframe_turn(
                    frame,
                    local_storage,
                    slot,
                    generation,
                    Vec::new(),
                    Vec::new(),
                    limits,
                    &self.fetch_cache,
                    Arc::default(),
                );
            }
        }
        diff_local_storage(&before, local_storage)
    }
}

/// Fire the `load` event that the lead document of agent `key` holds back for its child frames.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_agent_document_load(
    frame: &mut FrameState,
    key: &AgentKey,
    iframe_url: &str,
    child_origin: &str,
    limits: JsLimits,
    fetch_cache: &Arc<FetchCacheMap>,
    pending_fetch_meta: &mut PendingFetchMetaMap,
    outbound: &mut Vec<CrossAgentMessage>,
) {
    let parent_tree = frame.frame_tree.clone();
    let module_sources = Arc::clone(&frame.module_sources);
    let (raf_mode, farbling_seed) = (frame.js_raf_mode, frame.js_farbling_seed);
    let Some(agent) = frame.agent_pool.get_agent_mut(key) else {
        return;
    };
    let turn_state = take_agent_turn_state(agent, &parent_tree);
    let (mut returned, outcome, err) = agent.actor.dispatch_lifecycle(
        turn_state,
        true,
        limits,
        Some(iframe_url.to_owned()),
        Arc::clone(fetch_cache),
        module_sources,
        raf_mode,
        farbling_seed,
    );
    returned.dom.readiness = DocumentReadiness::Complete;
    restore_agent_turn_state(agent, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    record_child_outcome(frame, child_origin, &outcome, pending_fetch_meta, outbound);
}
