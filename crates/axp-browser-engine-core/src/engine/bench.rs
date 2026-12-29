//! Benchmark-mode limits, spec-ordered external/defer/module script execution,
//! event-loop ticking, CSS-selector clicking, and text querying for [`CoreRenderer`].

use std::sync::Arc;

use axp_browser_ipc::{
    MAX_SUBRESOURCE_HINTS, RendererToHost, WireSubresourceHint, WireSubresourceKind,
};

use crate::error::CoreEngineError;
use crate::js::parse_selector_cached;
use crate::js::{
    JsLimits, JsRealmActor, parse_dynamic_module_imports, parse_static_module_imports,
};

use super::bench_agent_tick::{finish_turn_outcome, run_top_agent_tick};
use super::bench_scripts::{
    run_ordered_script_phases, run_unblocked_classic_entries, take_unblocked_classic_entries,
};
use super::bench_subresources::{
    discover_dynamic_dom_subresources, find_selector_text, restore_turn_state, take_turn_state,
};
use super::frame_state::{FrameState, diff_local_storage, normalized_origin};
use super::renderer::CoreRenderer;
pub(super) use super::script_manifest::{
    MAX_MODULE_GRAPH_SCRIPTS, PendingScriptEntry, ScriptManifest, collect_inline_module_deps,
    collect_ordered_scripts,
};
use super::subresource_ingest::resolve_url_against_base;

/// Check whether `url` (raw or resolved) is part of `frame.pending_script_order`.
pub(super) fn is_tracked_script_url(frame: &FrameState, raw_or_resolved: &str) -> bool {
    let resolved = resolve_url_against_base(&frame.url, raw_or_resolved);
    frame.pending_script_order.iter().any(|entry| match entry {
        PendingScriptEntry::ExternalClassic {
            raw_url,
            resolved_url,
        }
        | PendingScriptEntry::ExternalDefer {
            raw_url,
            resolved_url,
        }
        | PendingScriptEntry::ExternalModule {
            raw_url,
            resolved_url,
        } => raw_url == raw_or_resolved || resolved_url == &resolved,
        _ => false,
    })
}

/// Extract static and dynamic ES module imports from `source`, resolve against `module_url`,
/// and queue any un-fetched URLs into `frame.pending_script_urls` and
/// `frame.pending_tick_subresources`, bounded by [`MAX_MODULE_GRAPH_SCRIPTS`].
///
/// Dynamic `import()` string literals are also awaited in `pending_script_urls` because
/// `ecmar` currently resolves `ModuleLoader::load` synchronously during `import()`.
pub(super) fn queue_module_static_imports(
    frame: &mut FrameState,
    module_url: &str,
    source: &str,
    max_hints: usize,
) {
    let mut specifiers = parse_static_module_imports(source);
    for dyn_spec in parse_dynamic_module_imports(source) {
        if !specifiers.contains(&dyn_spec) {
            specifiers.push(dyn_spec);
        }
    }
    for spec in specifiers {
        if frame.module_script_urls.len() >= MAX_MODULE_GRAPH_SCRIPTS {
            break;
        }
        let Some(resolved) = frame.import_map.resolve(&spec, Some(module_url)) else {
            continue;
        };
        if frame.module_sources.contains_key(&resolved)
            || frame.pending_script_urls.contains(&resolved)
        {
            continue;
        }
        if frame.seen_subresource_urls.contains(&resolved) {
            if !frame.failed_script_urls.contains(&resolved) {
                // Already queued/in-flight (e.g. via <link rel="modulepreload">):
                // do not duplicate the network hint, but wait for it before evaluating.
                frame.module_script_urls.insert(resolved.clone());
                frame.pending_script_urls.insert(resolved);
            }
            continue;
        }
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        frame.seen_subresource_urls.insert(resolved.clone());
        frame.module_script_urls.insert(resolved.clone());
        frame.pending_script_urls.insert(resolved.clone());
        frame
            .pending_tick_subresources
            .push(WireSubresourceHint::get(
                WireSubresourceKind::Script,
                resolved,
            ));
    }
}

impl CoreRenderer {
    /// Return the active [`JsLimits`] respecting opt-in benchmark mode and JIT policy.
    pub(super) fn active_js_limits(&self) -> JsLimits {
        let mut limits = if self.bench_mode {
            JsLimits::benchmark()
        } else {
            JsLimits::web_page()
        };
        limits.allow_jit = self.allow_jit;
        limits
    }

    /// Return the per-round subresource hint cap.
    pub(super) fn max_subresource_hints(&self) -> usize {
        MAX_SUBRESOURCE_HINTS
    }

    /// Toggle opt-in benchmark mode for subsequent script executions and subresource rounds.
    pub(super) fn set_bench_mode(&mut self, enabled: bool) -> RendererToHost {
        self.bench_mode = enabled;
        RendererToHost::BenchModeAck { enabled }
    }

    /// Advance a frame's event loop, draining due timers and one `rAF` wave.
    #[cfg(test)]
    pub(super) fn tick_frame(
        &mut self,
        frame_id: u64,
        advance_ms: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.tick_frame_with_raf(frame_id, advance_ms, true)
    }

    /// Run a turn of the document `document_epoch`. A page that replaced it keeps its own turn, so
    /// nobody takes its first requests and navigations by mistake.
    pub(super) fn tick_document(
        &mut self,
        frame_id: u64,
        document_epoch: Option<u64>,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if document_epoch.is_none_or(|epoch| epoch == frame.document_epoch) {
            return self.tick_frame_with_raf(frame_id, advance_ms, run_raf);
        }
        Ok(RendererToHost::TickFrameResult {
            frame_id,
            pending_subresources: Vec::new(),
            pending_timers: 0,
            pending_raf: 0,
            mutation_seq: frame.mutation_seq,
            next_due_ms: None,
            needs_paint: false,
            last_script_error: None,
            navigation: None,
            cancelled_fetch_ids: Vec::new(),
            cookie_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            outbound_cross_process_messages: Vec::new(),
            realtime_commands: Vec::new(),
            idb_ops: Vec::new(),
        })
    }

    /// Advance a frame's event loop, draining due timers and optionally one `rAF` wave.
    pub(super) fn tick_frame_with_raf(
        &mut self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let frame_times = frame.before_animation_frame(advance_ms);

        let (
            mut pending_timers,
            mut pending_raf,
            mut next_due_ms,
            mut pending_fetches,
            settled_fetch_ids,
            missing_modules,
            mut outbound_agent_messages,
        ) = run_top_agent_tick(
            frame,
            advance_ms,
            run_raf,
            limits,
            &self.fetch_cache,
            &mut self.local_storage_by_origin,
        );
        outbound_agent_messages.splice(..0, std::mem::take(&mut frame.queued_agent_messages));
        pending_fetches.splice(..0, std::mem::take(&mut frame.queued_fetches));

        if !outbound_agent_messages.is_empty() {
            super::agent_routing::drain_agent_messages(
                frame,
                &mut outbound_agent_messages,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
        let (agent_timers, agent_raf, agent_due) = super::agent_routing::tick_agent_pool(
            frame,
            advance_ms,
            run_raf,
            limits,
            &self.fetch_cache,
            &mut self.local_storage_by_origin,
            &mut self.pending_fetch_meta,
        );
        pending_timers = pending_timers.saturating_add(agent_timers);
        pending_raf = pending_raf.saturating_add(agent_raf);
        if let Some(due) = agent_due {
            next_due_ms = Some(next_due_ms.map_or(due, |cur| cur.min(due)));
        }

        super::bench_subresources::append_missing_module_hints(frame, &missing_modules, max_hints);
        self.request_added_resources(frame_id);
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let has_ready_iframes = frame
            .pending_iframes
            .values()
            .any(|p| p.pending_script_urls.is_empty());
        super::frame_state::append_pending_fetch_hints(
            &mut frame.pending_tick_subresources,
            &pending_fetches,
        );
        if has_ready_iframes {
            let _ = self.try_finalize_pending_iframes(frame_id);
        }
        let _ = self.drain_ready_dynamic_scripts(frame_id, limits);
        self.expire_stale_font_waits(frame_id);
        let _ = self.try_fire_load_event(frame_id);
        self.apply_autofocus(frame_id);
        if self.refresh_iframe_sizes(frame_id) || self.restore_page_scroll(frame_id) {
            next_due_ms = Some(0);
        }
        let animations_due_ms = self
            .frames
            .get_mut(&frame_id)
            .and_then(|frame| frame.after_animation_frame(&frame_times, run_raf));
        let next_due_ms = next_due_ms.into_iter().chain(animations_due_ms).min();
        self.build_tick_frame_result(
            frame_id,
            advance_ms,
            max_hints,
            pending_timers,
            pending_raf,
            next_due_ms,
            &pending_fetches,
            &settled_fetch_ids,
        )
    }

    /// Request the images, scripts, style sheets and iframes that script added to `frame_id`.
    pub(super) fn request_added_resources(&mut self, frame_id: u64) {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let agent_srcdocs = discover_dynamic_dom_subresources(frame, max_hints);
        if !agent_srcdocs.is_empty() {
            super::agent_routing::finalize_agent_srcdoc_iframes(
                frame,
                agent_srcdocs,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
    }

    fn expire_stale_font_waits(&mut self, frame_id: u64) {
        let expire_fonts = self.frames.get_mut(&frame_id).is_some_and(|frame| {
            if frame.pending_font_urls.is_empty() && frame.pending_stylesheet_urls.is_empty() {
                frame.style_waits.font_ticks = 0;
                return false;
            }
            let has_queued = frame.pending_tick_subresources.iter().any(|h| {
                matches!(
                    h.kind,
                    WireSubresourceKind::Font | WireSubresourceKind::Stylesheet
                )
            });
            if has_queued {
                frame.style_waits.font_ticks = 0;
                return false;
            }
            frame.style_waits.font_ticks = frame.style_waits.font_ticks.saturating_add(1);
            if frame.style_waits.font_ticks >= 2 {
                frame.pending_font_urls.clear();
                frame.pending_stylesheet_urls.clear();
                frame.style_waits.font_ticks = 0;
                return true;
            }
            false
        });
        if expire_fonts {
            let _ = self.try_finalize_pending_scripts(frame_id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tick_frame_result(
        &mut self,
        frame_id: u64,
        advance_ms: u64,
        max_hints: usize,
        pending_timers: u32,
        pending_raf: u32,
        next_due_ms: Option<u64>,
        pending_fetches: &[crate::js::JsPendingFetch],
        settled_fetch_ids: &[u64],
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let mut pending_subresources = super::frame_state::drain_subresource_hints(
            &mut frame.pending_tick_subresources,
            max_hints,
        );
        super::request_referrer::stamp_referrers(frame, &mut pending_subresources);
        let commands_wait =
            frame.pending_realtime_commands.len() > axp_browser_ipc::MAX_REALTIME_COMMANDS_PER_TICK;
        let next_due_ms = if commands_wait || !frame.pending_tick_subresources.is_empty() {
            Some(0)
        } else {
            next_due_ms
        };
        let caret = frame.blink_caret(advance_ms);
        let next_due_ms = match (next_due_ms, caret.next_due_ms) {
            (Some(page), Some(caret)) => Some(page.min(caret)),
            (page, caret) => page.or(caret),
        };
        let navigation = frame.pending_navigation.take();
        let cancelled_fetch_ids = std::mem::take(&mut frame.pending_cancelled_fetch_ids);
        let cookie_writes = std::mem::take(&mut frame.pending_cookie_writes);
        let mut child_storage_writes = std::mem::take(&mut frame.pending_child_storage_writes);
        let mut outbound_cross_process_messages =
            std::mem::take(&mut frame.pending_cross_process_messages);
        super::history_steps::announce_steps(frame, &mut outbound_cross_process_messages);
        let idb_ops = {
            let n = frame
                .pending_idb_ops
                .len()
                .min(axp_browser_ipc::MAX_IDB_OPS_PER_REPLY);
            frame.pending_idb_ops.drain(..n).collect()
        };
        let realtime_commands = {
            let n = frame
                .pending_realtime_commands
                .len()
                .min(axp_browser_ipc::MAX_REALTIME_COMMANDS_PER_TICK);
            frame.pending_realtime_commands.drain(..n).collect()
        };
        let mutation_seq = frame.mutation_seq;
        let last_script_error = frame.last_script_error.clone();
        let default_origin = normalized_origin(&frame.url);
        self.record_tick_fetch_meta(&default_origin, pending_fetches, settled_fetch_ids);
        self.report_local_storage(frame_id, &mut child_storage_writes);
        Ok(RendererToHost::TickFrameResult {
            frame_id,
            pending_subresources,
            pending_timers,
            pending_raf,
            mutation_seq,
            next_due_ms,
            needs_paint: caret.needs_paint,
            last_script_error,
            navigation,
            cancelled_fetch_ids,
            cookie_writes,
            child_storage_writes,
            outbound_cross_process_messages,
            realtime_commands,
            idb_ops,
        })
    }

    fn record_tick_fetch_meta(
        &mut self,
        default_origin: &str,
        pending_fetches: &[crate::js::JsPendingFetch],
        settled_fetch_ids: &[u64],
    ) {
        if !settled_fetch_ids.is_empty() {
            Arc::make_mut(&mut self.fetch_cache).drop_settled_ids(settled_fetch_ids);
        }
        for pf in pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.to_owned());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
    }

    /// Click the first element matching CSS `selector`, running inline `onclick` and `"click"`.
    pub(super) fn click_selector(
        &mut self,
        frame_id: u64,
        selector: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.pending_navigation = None;
        super::frame_state_scripts::start_page_actor(frame);
        let key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let turn_state = take_turn_state(frame, local_storage);
        let url = frame.url.clone();
        let epoch = frame.document_epoch;
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let actor = frame
            .js_actor
            .get_or_insert_with(|| JsRealmActor::new(epoch));
        actor.start_with_user_activation(crate::js::monotonic_now_ms());
        let (returned, outcome, clicked, err) = actor.click_selector(
            turn_state,
            selector.to_owned(),
            limits,
            Some(url),
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        );
        restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        finish_turn_outcome(frame, &outcome, max_hints);
        let navigation = frame.pending_navigation.take();
        let last_script_error = frame.last_script_error.clone();
        self.request_added_resources(frame_id);
        Ok(RendererToHost::ClickSelectorResult {
            clicked,
            last_script_error,
            navigation,
        })
    }

    /// Query the trimmed `textContent` of the first element matching CSS `selector`.
    pub(super) fn query_selector_text(
        &mut self,
        frame_id: u64,
        selector: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if frame.styles_dirty {
            frame.recompute_styles();
        }
        let doc_epoch = frame.document_epoch;
        let root_epoch = frame.dom.mutation_epoch();
        if let Some(entry) = frame.query_texts.get(selector).filter(|entry| {
            entry.document_epoch == doc_epoch
                && entry.root_epoch == root_epoch
                && entry.url == frame.url
        }) {
            return Ok(RendererToHost::QuerySelectorTextResult {
                found: entry.found,
                text: entry.text.clone(),
            });
        }
        let Ok(list) = parse_selector_cached(selector) else {
            return Ok(RendererToHost::QuerySelectorTextResult {
                found: false,
                text: None,
            });
        };
        let (found, text) = find_selector_text(&frame.dom, Some(&frame.styles), &list);
        if frame.query_texts.len() >= MAX_QUERY_TEXT_CACHE_ENTRIES
            && !frame.query_texts.contains_key(selector)
        {
            frame.query_texts.clear();
        }
        frame.query_texts.insert(
            selector.to_owned(),
            QueryTextCacheEntry {
                document_epoch: doc_epoch,
                root_epoch,
                url: frame.url.clone(),
                found,
                text: text.clone(),
            },
        );
        Ok(RendererToHost::QuerySelectorTextResult { found, text })
    }

    /// Return diagnostic snapshots for the top frame and all child frames hosted in `frame_id`.
    pub fn query_frame_diagnostics(
        &self,
        frame_id: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        let Some(frame) = self.frames.get(&frame_id) else {
            return Ok(RendererToHost::FrameDiagnosticsResult { frames: Vec::new() });
        };
        let mut frames = Vec::with_capacity(1 + frame.child_frames.len());
        let top_ready =
            if !frame.pending_script_urls.is_empty() || !frame.pending_iframes.is_empty() {
                "loading"
            } else if frame.dom.readiness == crate::dom_readiness::DocumentReadiness::Complete {
                "complete"
            } else {
                "interactive"
            };
        let mut open_requests: Vec<String> = frame
            .pending_fetch_urls
            .iter()
            .map(|(method, url, _, _)| format!("{method} {url}"))
            .collect();
        for url in &frame.pending_script_urls {
            open_requests.push(format!("SCRIPT {url}"));
        }
        for url in &frame.pending_image_urls {
            open_requests.push(format!("IMAGE {url}"));
        }
        open_requests.sort();
        let top_console_errors = frame
            .console_errors
            .iter()
            .filter(|(doc_id, _)| doc_id.is_none())
            .map(|(_, msg)| msg.clone())
            .collect();
        let top_rejections = frame
            .unhandled_rejections
            .iter()
            .filter(|(doc_id, _)| doc_id.is_none())
            .map(|(_, msg)| msg.clone())
            .collect();
        frames.push(axp_browser_ipc::WireFrameDiagnostics {
            url: frame.url.clone(),
            ready_state: top_ready.to_owned(),
            first_script_error: frame.first_script_error.clone(),
            last_script_error: frame.last_script_error.clone(),
            unhandled_rejections: top_rejections,
            console_errors: top_console_errors,
            open_requests,
        });
        let mut child_ids: Vec<u32> = frame.child_frames.keys().copied().collect();
        child_ids.sort_unstable();
        for doc_id in child_ids {
            let Some(child) = frame.child_frames.get(&doc_id) else {
                continue;
            };
            let child_console_errors = frame
                .console_errors
                .iter()
                .filter(|(id, _)| *id == Some(doc_id))
                .map(|(_, msg)| msg.clone())
                .collect();
            let child_rejections = frame
                .unhandled_rejections
                .iter()
                .filter(|(id, _)| *id == Some(doc_id))
                .map(|(_, msg)| msg.clone())
                .collect();
            frames.push(axp_browser_ipc::WireFrameDiagnostics {
                url: child.url.clone(),
                ready_state: if child.loaded { "complete" } else { "loading" }.to_owned(),
                first_script_error: None,
                last_script_error: None,
                unhandled_rejections: child_rejections,
                console_errors: child_console_errors,
                open_requests: Vec::new(),
            });
        }
        Ok(RendererToHost::FrameDiagnosticsResult { frames })
    }

    /// Extract visible layout boxes touching the first two `1280x720` screens.
    #[cfg(feature = "site-replay")]
    pub(super) fn query_visible_boxes(
        &mut self,
        frame_id: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.ensure_layout_fresh();
        let boxes =
            super::visible_boxes::collect_visible_boxes(&frame.dom, &frame.styles, &frame.layout);
        Ok(RendererToHost::VisibleBoxesResult { boxes })
    }

    /// Execute all pending scripts in spec order once every external script and static
    /// module import has finished fetching, then dispatch `DOMContentLoaded` and `load`.
    pub(super) fn try_finalize_pending_scripts(
        &mut self,
        frame_id: u64,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if frame.lifecycle_dispatched {
            return Vec::new();
        }
        let waiting_for_fonts = frame.pending_script_urls.is_empty()
            && self.bench_mode
            && (!frame.pending_font_urls.is_empty() || !frame.pending_stylesheet_urls.is_empty());
        if waiting_for_fonts {
            return Vec::new();
        }
        let all_loaded = frame.pending_script_urls.is_empty();
        let entries = if all_loaded {
            frame.lifecycle_dispatched = true;
            std::mem::take(&mut frame.pending_script_order)
        } else {
            take_unblocked_classic_entries(frame)
        };
        if !all_loaded && entries.is_empty() {
            return Vec::new();
        }
        let key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let before_storage = local_storage.clone();
        let fetch_cache = Arc::clone(&self.fetch_cache);

        let run_phases = if all_loaded {
            run_ordered_script_phases
        } else {
            run_unblocked_classic_entries
        };
        run_phases(
            frame,
            &entries,
            limits,
            max_hints,
            &fetch_cache,
            local_storage,
        );
        let mut writes = diff_local_storage(&before_storage, local_storage);
        self.request_added_resources(frame_id);
        writes.extend(self.drain_ready_dynamic_scripts(frame_id, limits));
        writes
    }
}

const MAX_QUERY_TEXT_CACHE_ENTRIES: usize = 64;
/// Answer to one text query, valid while the document stays the same.
#[derive(Debug)]
pub(super) struct QueryTextCacheEntry {
    document_epoch: u64,
    root_epoch: u64,
    url: String,
    found: bool,
    text: Option<String>,
}
