//! Document (iframe) subresource ingestion and pending iframe finalization for [`CoreRenderer`].

use std::sync::Arc;

use crate::dom::parse_html_chunked;
use crate::subresource::CompletedSubresource;

use super::frame_state::{diff_local_storage, normalized_origin, target_frame_id};
use super::iframe_ingest::{collect_iframe_scripts, run_same_origin_iframe_turn};
use super::renderer::CoreRenderer;
use super::subresource_ingest::{resolve_url_against_base, strip_url_fragment};
use super::subresource_ingest_helpers::attach_oopif_remote_child;

fn header_trimmed<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find_map(|(k, v)| k.eq_ignore_ascii_case(name).then(|| v.trim()))
}

impl CoreRenderer {
    pub(super) fn ingest_document_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let has_bom = raw.starts_with('\u{FEFF}');
        let html = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let Some(raw_url) = super::bench_subresources::subresource_url_header(&completed.headers)
        else {
            return Vec::new();
        };
        let final_url_header = header_trimmed(&completed.headers, "x-axp-final-url")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let resolved_url = resolve_url_against_base(&frame.url, &raw_url);
        let effective_base_url = final_url_header.unwrap_or_else(|| resolved_url.clone());
        let top_site = frame.storage_site();
        super::navigation::apply_child_storage_header(
            &mut self.local_storage_by_origin,
            &completed.headers,
            top_site,
            &effective_base_url,
        );
        let resolved_no_frag = strip_url_fragment(&resolved_url);
        let raw_no_frag = strip_url_fragment(&raw_url);
        let addressed_slot = super::iframe_ingest::addressed_iframe_slot(
            frame,
            &completed.headers,
            &effective_base_url,
        );
        let is_addressed = addressed_slot.is_some();
        let matching_slots = addressed_slot.unwrap_or_else(|| {
            super::iframe_ingest::collect_matching_iframe_slots(
                frame,
                resolved_no_frag,
                raw_no_frag,
            )
        });

        if header_trimmed(&completed.headers, "x-axp-replace-crashed") == Some("1") {
            super::iframe_ingest::replace_crashed_iframe_slots(
                frame,
                &matching_slots,
                &effective_base_url,
                html,
            );
            return Vec::new();
        }
        if let Some(oopif_fid) = header_trimmed(&completed.headers, "x-axp-oopif-frame-id")
            .and_then(|v| v.parse::<u64>().ok())
        {
            attach_oopif_remote_child(
                frame,
                &completed.headers,
                &matching_slots,
                oopif_fid,
                &effective_base_url,
            );
            return Vec::new();
        }
        let effective_no_frag = strip_url_fragment(&effective_base_url);
        super::iframe_ingest::register_matching_iframe_slots(
            frame,
            matching_slots,
            html,
            resolved_no_frag,
            effective_no_frag,
            &effective_base_url,
            max_hints,
        );
        let matching_agent_slots = if is_addressed {
            Vec::new()
        } else {
            super::agent_routing::match_agent_iframe_slots(
                &mut frame.agent_pool,
                resolved_no_frag,
                raw_no_frag,
            )
        };
        let mut writes = self.try_finalize_pending_iframes(frame_id);
        if !matching_agent_slots.is_empty() {
            writes.extend(self.finalize_matching_agent_slots(
                frame_id,
                matching_agent_slots,
                &effective_base_url,
                html,
                has_bom,
            ));
        }
        writes
    }

    fn finalize_matching_agent_slots(
        &mut self,
        frame_id: u64,
        matching_agent_slots: Vec<(u64, u32, u32, String, Option<String>)>,
        effective_base_url: &str,
        html: &str,
        has_bom: bool,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let top_key = frame.storage_key();
        let before_ls = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        for (parent_fid, iframe_slot, generation, slot_resolved, sandbox_attr) in
            matching_agent_slots
        {
            let effective_url = if !effective_base_url.contains('#')
                && let Some(frag_idx) = slot_resolved.find('#')
            {
                format!("{effective_base_url}{}", &slot_resolved[frag_idx..])
            } else {
                effective_base_url.to_owned()
            };
            let (opaque_origin, allow_scripts) =
                crate::js::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
            let mut child_dom = parse_html_chunked(html);
            child_dom.has_utf8_bom = has_bom;
            super::agent_routing::finalize_nested_agent_iframe(
                frame,
                parent_fid,
                iframe_slot,
                generation,
                &effective_url,
                child_dom,
                opaque_origin,
                allow_scripts,
                limits,
                &fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let after_ls = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }

    pub(super) fn try_finalize_pending_iframes(
        &mut self,
        frame_id: u64,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if !frame.pending_script_urls.is_empty() && !frame.lifecycle_dispatched {
            return Vec::new();
        }
        let mut ready_slots: Vec<u32> = frame
            .pending_iframes
            .iter()
            .filter_map(|(&slot, p)| p.pending_script_urls.is_empty().then_some(slot))
            .collect();
        if ready_slots.is_empty() {
            return Vec::new();
        }
        ready_slots.sort_unstable();
        let top_key = frame.storage_key();
        let before_storage = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        let fetch_cache = Arc::clone(&self.fetch_cache);

        for iframe_slot in ready_slots {
            self.finalize_one_pending_iframe(frame_id, iframe_slot, &top_key, limits, &fetch_cache);
        }
        let after_storage = self
            .local_storage_by_origin
            .get(&top_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_storage, &after_storage)
    }

    fn finalize_one_pending_iframe(
        &mut self,
        frame_id: u64,
        iframe_slot: u32,
        top_key: &(String, String),
        limits: crate::js::JsLimits,
        fetch_cache: &Arc<crate::js::FetchCacheMap>,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let Some(pending) = frame.pending_iframes.remove(&iframe_slot) else {
            return;
        };
        let still_live = frame
            .dom
            .get_checked(iframe_slot, pending.generation)
            .is_some()
            && frame.dom.is_connected(iframe_slot);
        if !still_live {
            frame.child_frames.remove(&iframe_slot);
            return;
        }
        let iframe_url = pending.resolved_url.clone();
        let (classic_scripts, module_entries) =
            collect_iframe_scripts(frame, &iframe_url, pending.pending_script_order);
        let (opaque_origin, allow_scripts) = frame
            .child_frames
            .get(&iframe_slot)
            .map_or((false, true), |c| (c.opaque_origin, c.allow_scripts));
        if let Some(child) = frame.child_frames.get_mut(&iframe_slot) {
            child.loaded = true;
            child.url = pending.resolved_url;
        }
        if super::agent_routing::finalize_cross_origin_iframe(
            frame,
            iframe_slot,
            pending.generation,
            &iframe_url,
            opaque_origin,
            allow_scripts,
            classic_scripts.clone(),
            module_entries.clone(),
            limits,
            fetch_cache,
            Arc::clone(&pending.import_map),
            &mut self.local_storage_by_origin,
            &mut self.pending_fetch_meta,
        )
        .is_some()
        {
            return;
        }
        let local_storage = self
            .local_storage_by_origin
            .entry(top_key.clone())
            .or_default();
        let outcome = run_same_origin_iframe_turn(
            frame,
            local_storage,
            iframe_slot,
            pending.generation,
            classic_scripts,
            module_entries,
            limits,
            fetch_cache,
            pending.import_map,
        );
        let mut outbound = outcome.outbound_agent_messages;
        if !outbound.is_empty() {
            super::agent_routing::drain_agent_messages(
                frame,
                &mut outbound,
                limits,
                fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let default_origin = normalized_origin(&frame.url);
        for pf in &outcome.pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.clone());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
    }
}

pub(super) fn has_document_hint(
    hints: &[axp_browser_ipc::WireSubresourceHint],
    base_url: &str,
    src: &str,
    resolved: &str,
    iframe_slot: Option<u32>,
) -> bool {
    let target = super::subresource_ingest::strip_url_fragment(resolved);
    let src_no_frag = super::subresource_ingest::strip_url_fragment(src);
    hints.iter().any(|h| {
        if h.kind != axp_browser_ipc::WireSubresourceKind::Document {
            return false;
        }
        if let (Some(want), Some(have)) = (iframe_slot, h.iframe_slot) {
            return want == have;
        }
        super::subresource_ingest::strip_url_fragment(&h.raw_url) == src_no_frag
            || super::subresource_ingest::strip_url_fragment(
                &super::subresource_ingest::resolve_url_against_base(base_url, &h.raw_url),
            ) == target
    })
}
