//! Completed subresource ingestion (images, stylesheets, scripts, and `fetch()` replies)
//! for [`CoreRenderer`].

use std::sync::Arc;

use crate::js::JsFetchResponse;
use crate::subresource::CompletedSubresource;

use super::bench::is_tracked_script_url;
use super::frame_state::{
    SubresourceKind, classify_subresource, diff_local_storage, normalized_origin,
    parse_fetch_subresource_meta, replay_document_scripts, target_frame_id,
    wrap_stylesheet_media_query,
};
pub(super) use super::iframe_ingest::collect_iframe_missing_scripts;
use super::iframe_ingest::{mark_iframe_script_completed, register_ingested_script_source};
use super::renderer::CoreRenderer;
use super::subresource_ingest_helpers::{
    should_block_script_response, take_unstarted_matching_script_slots,
};

type SubresourceWrites = (
    Vec<(String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
);

impl CoreRenderer {
    pub(crate) fn ingest_completed_subresource(
        &mut self,
        completed: CompletedSubresource,
    ) -> SubresourceWrites {
        let frame_id_opt = target_frame_id(&completed.headers, self.last_active_frame_id);
        let has_cookie_sync = completed
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-axp-cookie-sync") && v.trim() == "1");
        if has_cookie_sync
            && let Some(fid) = frame_id_opt
            && let Some(frame) = self.frames.get_mut(&fid)
        {
            let lines: Vec<String> = completed
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("x-axp-cookie"))
                .map(|(_, v)| v.clone())
                .collect();
            frame.pending_cookie_sync = Some(lines);
        }
        if let Some(frame) = frame_id_opt.and_then(|fid| self.frames.get_mut(&fid)) {
            frame.agent_pool.apply_cookie_headers(&completed.headers);
        }
        let kind = classify_subresource(&completed.headers);
        let mut writes = match kind {
            Some(SubresourceKind::Fetch) => self.ingest_fetch_subresource(&completed),
            Some(SubresourceKind::Script) => self.ingest_script_subresource(&completed),
            Some(SubresourceKind::Image) => {
                self.ingest_image_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Font) => {
                self.ingest_font_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Stylesheet) => {
                self.ingest_stylesheet_subresource(&completed);
                Vec::new()
            }
            Some(SubresourceKind::Document)
                if completed.status == 204 || !(200..300).contains(&completed.status) =>
            {
                self.ingest_failed_document(&completed)
            }
            Some(SubresourceKind::Document) => self.ingest_document_subresource(&completed),
            None => Vec::new(),
        };
        if let Some(fid) = frame_id_opt {
            writes.extend(self.try_fire_load_event(fid));
        }
        let mut child_writes = Vec::new();
        if let Some(fid) = frame_id_opt
            && let Some(frame) = self.frames.get_mut(&fid)
        {
            for (idx, (doc_url, raw)) in std::mem::take(&mut frame.pending_cookie_writes)
                .into_iter()
                .enumerate()
            {
                writes.push((
                    format!("\0axp_cookie_w:{idx}"),
                    Some(format!("{doc_url}\t{raw}")),
                ));
            }
            child_writes = std::mem::take(&mut frame.pending_child_storage_writes);
        }
        (writes, child_writes)
    }

    fn ingest_fetch_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let Some(meta) = parse_fetch_subresource_meta(&completed.headers) else {
            return Vec::new();
        };
        let body_bytes = Arc::new(completed.body.clone());
        let response_headers: Vec<(String, String)> = completed
            .headers
            .iter()
            .filter(|(name, _)| !name.to_ascii_lowercase().starts_with("x-axp-"))
            .cloned()
            .collect();
        let frame_id_opt = target_frame_id(&completed.headers, self.last_active_frame_id);
        let fallback_origin = frame_id_opt
            .and_then(|fid| self.frames.get(&fid))
            .map(|f| normalized_origin(&f.url))
            .unwrap_or_default();
        let (cache_mode, req_headers, req_origin) = meta
            .request_id
            .and_then(|id| self.pending_fetch_meta.remove(&id))
            .unwrap_or((
                crate::js::FetchCacheMode::Default,
                Vec::new(),
                fallback_origin,
            ));
        let raw_resp = JsFetchResponse {
            status: completed.status,
            url: meta.url.clone(),
            headers: response_headers,
            body_bytes,
            timed_out: meta.timed_out,
        };
        let effective_resp = Arc::make_mut(&mut self.fetch_cache).apply_http_response(
            &req_origin,
            &meta.method,
            &meta.url,
            &meta.credentials,
            cache_mode,
            req_headers,
            &meta.cache_headers,
            raw_resp,
        );
        if let Some(req_id) = meta.request_id {
            Arc::make_mut(&mut self.fetch_cache).insert_by_id(req_id, effective_resp);
        } else if meta.method.eq_ignore_ascii_case("GET") && effective_resp.status != 0 {
            Arc::make_mut(&mut self.fetch_cache)
                .insert_prefetched(meta.url.clone(), effective_resp);
        }
        let Some(frame_id) = frame_id_opt else {
            return Vec::new();
        };
        let (initial_done, top_site, origin) = {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return Vec::new();
            };
            let was_pending = frame.pending_fetch_urls.remove(&(
                meta.method,
                meta.url,
                meta.body_hash,
                meta.credentials,
            ));
            let done = was_pending && frame.pending_fetch_urls.is_empty();
            let (top_site, origin) = frame.storage_key();
            (done, top_site, origin)
        };
        if initial_done {
            if meta.request_id.is_some() {
                return self.settle_initial_fetch_turn(frame_id, &top_site, &origin);
            }
            if let Some(frame) = self.frames.get_mut(&frame_id)
                && let Some(html) = frame.initial_html.take()
            {
                let local_storage = self
                    .local_storage_by_origin
                    .entry((top_site, origin))
                    .or_default();
                let before_local_storage = local_storage.clone();
                replay_document_scripts(frame, &html, &self.fetch_cache, local_storage);
                return diff_local_storage(&before_local_storage, local_storage);
            }
        }
        Vec::new()
    }

    fn ingest_image_subresource(&mut self, completed: &CompletedSubresource) {
        let key = super::bench_subresources::subresource_url_header(&completed.headers)
            .unwrap_or_else(|| format!("stream:{}", completed.stream_id));
        let decoded_ok = (200..300).contains(&completed.status)
            && self
                .image_cache
                .insert_or_decode(key, &completed.body)
                .is_ok();
        let image_snap = decoded_ok.then(|| {
            self.image_cache_epoch = self.image_cache_epoch.saturating_add(1);
            let snap = std::sync::Arc::new(self.image_cache.clone());
            self.image_cache_snapshot = Some((self.image_cache_epoch, Arc::clone(&snap)));
            snap
        });
        let ev = if decoded_ok { "load" } else { "error" };
        let limits = self.active_js_limits();
        if let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id)
            && let Some(raw_url) =
                super::bench_subresources::subresource_url_header(&completed.headers)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            let resolved = resolve_url_against_base(&frame.url, &raw_url);
            let base_url = frame.url.clone();
            frame.pending_image_urls.retain(|candidate| {
                candidate != &raw_url && resolve_url_against_base(&base_url, candidate) != resolved
            });
            if let Some(snap) = image_snap {
                frame.layout_dirty = true;
                frame.resource_epoch = frame.resource_epoch.wrapping_add(1);
                frame.shared_images = Some(snap);
            }
            let ls_key = frame.storage_key();
            let origin = ls_key.1.clone();
            let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
            super::bench_subresources_dynamic::dispatch_dynamic_image_event_on_frame(
                frame,
                &raw_url,
                ev,
                limits,
                &self.fetch_cache,
                local_storage,
                &origin,
                &mut self.pending_fetch_meta,
            );
            super::bench_subresources_dynamic::dispatch_dynamic_image_event_on_agents(
                frame,
                &raw_url,
                ev,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
    }

    fn settle_pending_stylesheet_url(&mut self, frame_id: u64, url_opt: Option<&str>) -> bool {
        let Some(raw_url) = url_opt else {
            return false;
        };
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return false;
        };
        let resolved = resolve_url_against_base(&frame.url, raw_url);
        let base_url = frame.url.clone();
        let had_pending = !frame.pending_stylesheet_urls.is_empty();
        frame.pending_stylesheet_urls.retain(|candidate| {
            candidate != raw_url && resolve_url_against_base(&base_url, candidate) != resolved
        });
        had_pending && frame.pending_stylesheet_urls.is_empty()
    }

    fn maybe_finalize_after_stylesheets(&mut self, frame_id: u64, stylesheets_done: bool) {
        if !stylesheets_done {
            return;
        }
        let fonts_empty = self
            .frames
            .get(&frame_id)
            .is_some_and(|frame| frame.pending_font_urls.is_empty());
        if fonts_empty {
            let _ = self.try_finalize_pending_scripts(frame_id);
        }
    }

    fn ingest_stylesheet_subresource(&mut self, completed: &CompletedSubresource) {
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return;
        };
        let url_opt = super::bench_subresources::subresource_url_header(&completed.headers);
        let stylesheets_done = self.settle_pending_stylesheet_url(frame_id, url_opt.as_deref());
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        if !(200..300).contains(&completed.status) {
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "error", limits);
            }
            self.maybe_finalize_after_stylesheets(frame_id, stylesheets_done);
            return;
        }
        let css = &*crate::page_text::decode_style(&completed.body, &completed.headers);
        if !css.trim().is_empty() {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return;
            };
            let stylesheet_base_url = url_opt
                .as_deref()
                .map(|raw_url| resolve_url_against_base(&frame.url, raw_url))
                .unwrap_or_else(|| frame.url.clone());
            let (matched_child, matches_top) = if let Some(raw_url) = url_opt.as_deref() {
                frame
                    .stylesheet_sources
                    .insert(stylesheet_base_url.clone(), Arc::from(css));
                let matched_child =
                    super::subresource_ingest_helpers::ingest_stylesheet_into_child_frames(
                        frame,
                        raw_url,
                        &stylesheet_base_url,
                        css,
                        max_hints,
                    );
                let is_top_pending_import = frame
                    .dom
                    .css_imports
                    .get::<crate::css::CssImportStore>()
                    .is_some_and(|s| s.is_pending_import(&stylesheet_base_url));
                let matches_top = is_top_pending_import
                    || super::subresource_ingest_helpers::has_matching_stylesheet_link(
                        &frame.dom, &frame.url, raw_url,
                    );
                (matched_child, matches_top)
            } else {
                (false, true)
            };
            let wrapped_css = url_opt.as_deref().and_then(|raw_url| {
                wrap_stylesheet_media_query(&frame.dom, &frame.url, raw_url, css)
            });
            let effective_css = wrapped_css.as_deref().unwrap_or(css);
            if !matched_child || matches_top {
                super::subresource_ingest_helpers::ingest_stylesheet_body_and_imports(
                    frame,
                    url_opt.as_deref(),
                    &stylesheet_base_url,
                    effective_css,
                    max_hints,
                );
            }
            super::subresource_fonts::register_font_faces_from_css(
                frame,
                effective_css,
                &stylesheet_base_url,
            );
            queue_css_image_hints(frame, effective_css, &stylesheet_base_url, max_hints, false);
            frame.styles_dirty = true;
            frame.layout_dirty = true;
            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
            frame.cursor = frame.cursor.saturating_add(1);
        }
        if let Some(ref raw_url) = url_opt {
            self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "load", limits);
        }
        self.maybe_finalize_after_stylesheets(frame_id, stylesheets_done);
        if self
            .frames
            .get(&frame_id)
            .is_some_and(super::subresource_ingest_helpers::is_frame_ready_for_layout)
        {
            let _ = self.refresh_frame_layout_with_resources(frame_id);
        }
    }

    fn dispatch_dynamic_stylesheet_event(
        &mut self,
        frame_id: u64,
        raw_url: &str,
        event_type: &str,
        limits: crate::js::JsLimits,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let ls_key = frame.storage_key();
        let origin = ls_key.1.clone();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        super::bench_subresources_dynamic::dispatch_dynamic_stylesheet_event_on_frame(
            frame,
            raw_url,
            event_type,
            limits,
            &self.fetch_cache,
            local_storage,
            &origin,
            &mut self.pending_fetch_meta,
        );
    }

    fn ingest_font_subresource(&mut self, completed: &CompletedSubresource) {
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return;
        };
        let Some(url_opt) = super::bench_subresources::subresource_url_header(&completed.headers)
        else {
            return;
        };
        let mut needs_refresh = false;
        let fonts_done;
        {
            let Some(frame) = self.frames.get_mut(&frame_id) else {
                return;
            };
            let resolved = resolve_url_against_base(&frame.url, &url_opt);
            let base_url = frame.url.clone();
            let match_fn = |candidate: &str| {
                candidate == url_opt || resolve_url_against_base(&base_url, candidate) == resolved
            };
            let had_pending = !frame.pending_font_urls.is_empty();
            frame
                .pending_font_urls
                .retain(|candidate| !match_fn(candidate));
            fonts_done = had_pending && frame.pending_font_urls.is_empty();
            if !(200..300).contains(&completed.status) {
                let _ = frame.font_faces.mark_error_by_url(match_fn);
            } else {
                match crate::font_decode::decode_web_font(&completed.body) {
                    Ok(sfnt) => {
                        let updated = frame.font_faces.mark_loaded_by_url(match_fn, &sfnt);
                        if updated > 0 {
                            frame.resource_epoch = frame.resource_epoch.wrapping_add(1);
                            frame.font_faces_epoch = frame.font_faces_epoch.saturating_add(1);
                            frame.styles_dirty = true;
                            frame.layout_dirty = true;
                            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
                            frame.cursor = frame.cursor.saturating_add(1);
                            needs_refresh = true;
                        }
                    }
                    Err(_) => {
                        let _ = frame.font_faces.mark_error_by_url(match_fn);
                    }
                }
            }
        }
        if needs_refresh
            && self
                .frames
                .get(&frame_id)
                .is_some_and(super::subresource_ingest_helpers::is_frame_ready_for_layout)
        {
            let _ = self.refresh_frame_layout_with_resources(frame_id);
        }
        if fonts_done {
            let _ = self.try_finalize_pending_scripts(frame_id);
            let _ = self.try_finalize_pending_iframes(frame_id);
        }
    }

    fn ingest_failed_script_subresource(
        &mut self,
        frame_id: u64,
        url_opt: Option<&str>,
        limits: crate::js::JsLimits,
        max_hints: usize,
    ) -> Vec<(String, Option<String>)> {
        let mut is_tracked = false;
        if let Some(raw_url) = url_opt {
            let mut failed_resolved = None;
            if let Some(frame) = self.frames.get_mut(&frame_id) {
                let resolved = resolve_url_against_base(&frame.url, raw_url);
                is_tracked = is_tracked_script_url(frame, raw_url)
                    || frame.pending_script_urls.contains(&resolved);
                frame.pending_script_urls.remove(&resolved);
                frame.pending_script_urls.remove(raw_url);
                frame.failed_script_urls.insert(resolved.clone());
                frame.failed_script_urls.insert(raw_url.to_owned());
                frame
                    .pending_dynamic_scripts
                    .retain(|p| p.resolved_url != resolved && p.resolved_url != raw_url);
                let _ = mark_iframe_script_completed(frame, &resolved, raw_url, "", max_hints);
                let _ = super::bench_subresources_dynamic::ingest_agent_script_subresource(
                    frame,
                    raw_url,
                    "error",
                    None,
                    limits,
                    &self.fetch_cache,
                    &mut self.local_storage_by_origin,
                    &mut self.pending_fetch_meta,
                );
                failed_resolved = Some(resolved);
            }
            if let Some(resolved) = failed_resolved {
                let err_msg =
                    format!("TypeError: Failed to fetch dynamically imported module: {resolved}");
                self.finish_module_load_on_frame(
                    frame_id,
                    &resolved,
                    Err(err_msg),
                    None,
                    limits,
                    max_hints,
                );
            }
        }
        let mut writes = Vec::new();
        if is_tracked {
            writes = self.try_finalize_pending_scripts(frame_id);
            writes.extend(self.try_finalize_pending_iframes(frame_id));
        }
        if let Some(raw_url) = url_opt {
            self.dispatch_dynamic_script_event(frame_id, raw_url, "error", limits);
        }
        writes
    }

    fn is_script_blocked_for_frame(
        &self,
        frame_id: u64,
        url_opt: Option<&str>,
        headers: &[(String, String)],
        source: &str,
    ) -> Option<bool> {
        let frame = self.frames.get(&frame_id)?;
        let is_module = match url_opt {
            Some(raw_url) => {
                let resolved = resolve_url_against_base(&frame.url, raw_url);
                super::frame_state::is_module_script_url(&frame.dom, &frame.url, raw_url)
                    || super::frame_state::is_module_script_url(&frame.dom, &frame.url, &resolved)
                    || frame.module_script_urls.contains(&resolved)
                    || (frame.pending_script_urls.contains(&resolved)
                        && !is_tracked_script_url(frame, raw_url))
            }
            None => false,
        };
        Some(should_block_script_response(
            &frame.url, url_opt, headers, source, is_module,
        ))
    }

    fn ingest_script_subresource(
        &mut self,
        completed: &CompletedSubresource,
    ) -> Vec<(String, Option<String>)> {
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let Some(frame_id) = target_frame_id(&completed.headers, self.last_active_frame_id) else {
            return Vec::new();
        };
        let url_opt = super::bench_subresources::subresource_url_header(&completed.headers);
        if !(200..300).contains(&completed.status) {
            return self.ingest_failed_script_subresource(
                frame_id,
                url_opt.as_deref(),
                limits,
                max_hints,
            );
        }
        let source = &*crate::page_text::decode_script(&completed.body, &completed.headers);
        let Some(blocked) = self.is_script_blocked_for_frame(
            frame_id,
            url_opt.as_deref(),
            &completed.headers,
            source,
        ) else {
            return Vec::new();
        };
        if blocked {
            return self.ingest_failed_script_subresource(
                frame_id,
                url_opt.as_deref(),
                limits,
                max_hints,
            );
        }
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        let allow_origin = completed.headers.iter().find_map(|(name, value)| {
            name.eq_ignore_ascii_case("access-control-allow-origin")
                .then(|| value.trim().to_owned())
        });
        let (is_dom_module_script, is_module_url, is_tracked) = match url_opt.as_deref() {
            Some(raw_url) => register_ingested_script_source(
                frame,
                raw_url,
                source,
                allow_origin.clone(),
                max_hints,
            ),
            None => (false, false, false),
        };
        if let Some(ref raw_url) = url_opt {
            let resolved = resolve_url_against_base(&frame.url, raw_url);
            let shared_src = frame
                .module_sources
                .get(&resolved)
                .map(|m| Arc::clone(&m.source))
                .unwrap_or_else(|| Arc::from(source));
            self.finish_module_load_on_frame(
                frame_id,
                &resolved,
                Ok(shared_src),
                allow_origin.clone(),
                limits,
                max_hints,
            );
        }
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return Vec::new();
        };
        if is_tracked || (is_module_url && !is_dom_module_script) {
            let mut writes = self.try_finalize_pending_scripts(frame_id);
            writes.extend(self.try_finalize_pending_iframes(frame_id));
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_script_event(frame_id, raw_url, "load", limits);
            }
            return writes;
        }
        if let Some(ref raw_url) = url_opt
            && super::bench_subresources_dynamic::ingest_agent_script_subresource(
                frame,
                raw_url,
                "load",
                Some(source),
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            )
        {
            return Vec::new();
        }
        self.execute_ingested_script(
            frame_id,
            url_opt.as_deref(),
            source,
            is_dom_module_script,
            limits,
        )
    }

    pub(super) fn drain_ready_dynamic_scripts(
        &mut self,
        frame_id: u64,
        limits: crate::js::JsLimits,
    ) -> Vec<(String, Option<String>)> {
        super::subresource_ingest_helpers::drain_ready_dynamic_scripts(self, frame_id, limits)
    }

    fn execute_ingested_script(
        &mut self,
        frame_id: u64,
        url_opt: Option<&str>,
        source: &str,
        is_dom_module_script: bool,
        limits: crate::js::JsLimits,
    ) -> Vec<(String, Option<String>)> {
        let has_queued_for_url = match (self.frames.get(&frame_id), url_opt) {
            (Some(frame), Some(raw_url)) => {
                let resolved = resolve_url_against_base(&frame.url, raw_url);
                frame
                    .pending_dynamic_scripts
                    .iter()
                    .any(|p| p.resolved_url == resolved || p.resolved_url == raw_url)
            }
            _ => false,
        };
        if has_queued_for_url {
            return self.drain_ready_dynamic_scripts(frame_id, limits);
        }
        let (has_any_slot, new_slots) = match (self.frames.get_mut(&frame_id), url_opt) {
            (Some(frame), Some(raw_url)) => take_unstarted_matching_script_slots(frame, raw_url),
            _ => (false, Vec::new()),
        };
        if !has_any_slot {
            return super::subresource_ingest_helpers::eval_one_dynamic_script(
                self,
                frame_id,
                url_opt,
                None,
                source,
                is_dom_module_script,
                limits,
            );
        }
        let mut writes = Vec::new();
        for slot in new_slots {
            writes.extend(super::subresource_ingest_helpers::eval_one_dynamic_script(
                self,
                frame_id,
                url_opt,
                Some(slot),
                source,
                is_dom_module_script,
                limits,
            ));
        }
        writes
    }

    fn finish_module_load_on_frame(
        &mut self,
        frame_id: u64,
        resolved_url: &str,
        result: Result<Arc<str>, String>,
        allow_origin: Option<String>,
        limits: crate::js::JsLimits,
        max_hints: usize,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        if frame.js_actor.is_none() {
            return;
        }
        let ls_key = frame.storage_key();
        let url = frame.url.clone();
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let turn_state = super::bench_subresources::take_turn_state(frame, local_storage);
        let Some(actor) = frame.js_actor.as_mut() else {
            return;
        };
        let (returned, outcome, err) = actor.finish_module_load(
            turn_state,
            resolved_url.to_owned(),
            result,
            allow_origin,
            limits,
            Some(url),
            Arc::clone(&self.fetch_cache),
            module_sources,
            raf_mode,
            farbling_seed,
        );
        super::bench_subresources::restore_turn_state(frame, local_storage, returned);
        if let Some(error) = err {
            frame.last_script_error = Some(error.to_string());
        }
        super::frame_state::apply_turn_side_effects(frame, &outcome);
        super::frame_state::queue_turn_messages(frame, &outcome);
        super::bench_subresources::record_turn_subresource_hints(frame, &outcome, max_hints);
    }

    pub(super) fn dispatch_dynamic_script_event(
        &mut self,
        frame_id: u64,
        raw_url: &str,
        event_type: &str,
        limits: crate::js::JsLimits,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let ls_key = frame.storage_key();
        let origin = ls_key.1.clone();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        super::bench_subresources_dynamic::dispatch_dynamic_script_event_on_frame(
            frame,
            raw_url,
            event_type,
            limits,
            &self.fetch_cache,
            local_storage,
            &origin,
            &mut self.pending_fetch_meta,
        );
    }
}

pub(super) use super::subresource_hints::queue_css_image_hints;
pub(super) use super::subresource_ingest_helpers::resolve_url_against_base;
pub(super) use crate::js::http_cache::strip_url_fragment;

#[cfg(test)]
#[cfg(test)]
#[path = "subresource_ingest_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "subresource_ingest_tests_extra.rs"]
mod tests_extra;
