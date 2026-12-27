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
            Some(SubresourceKind::Document) if !(200..300).contains(&completed.status) => {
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

    fn settle_initial_fetch_turn(
        &mut self,
        frame_id: u64,
        top_site: &str,
        origin: &str,
    ) -> Vec<(String, Option<String>)> {
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.initial_html = None;
        }
        let ls_key = (top_site.to_owned(), origin.to_owned());
        let before_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        if let Ok(axp_browser_ipc::RendererToHost::TickFrameResult {
            pending_subresources,
            navigation,
            ..
        }) = self.tick_frame_with_raf(frame_id, 0, false)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            frame.pending_tick_subresources.extend(pending_subresources);
            if navigation.is_some() {
                frame.pending_navigation = navigation;
            }
        }
        let after_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }

    fn ingest_image_subresource(&mut self, completed: &CompletedSubresource) {
        let key = super::bench_subresources::subresource_url_header(&completed.headers)
            .unwrap_or_else(|| format!("stream:{}", completed.stream_id));
        let decoded_ok = (200..300).contains(&completed.status)
            && self
                .image_cache
                .insert_or_decode(key, &completed.body)
                .is_ok();
        if decoded_ok {
            self.image_cache_epoch = self.image_cache_epoch.saturating_add(1);
            let snap = std::sync::Arc::new(self.image_cache.clone());
            self.image_cache_snapshot =
                Some((self.image_cache_epoch, std::sync::Arc::clone(&snap)));
        }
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
            if decoded_ok {
                frame.layout_dirty = true;
                frame.resource_epoch = frame.resource_epoch.wrapping_add(1);
                frame.shared_images = Some(Arc::new(self.image_cache.clone()));
            } else {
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
            }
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
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            if let Some(ref raw_url) = url_opt {
                self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "error", limits);
            }
            self.maybe_finalize_after_stylesheets(frame_id, stylesheets_done);
            return;
        };
        let css = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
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
                    .as_deref()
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
            super::subresource_ingest_helpers::register_font_faces_from_css(
                frame,
                effective_css,
                &stylesheet_base_url,
            );
            queue_css_image_hints(frame, effective_css, &stylesheet_base_url, max_hints);
            frame.styles_dirty = true;
            frame.layout_dirty = true;
            frame.mutation_seq = frame.mutation_seq.saturating_add(1);
            frame.cursor = frame.cursor.saturating_add(1);
        }
        if let Some(ref raw_url) = url_opt {
            self.dispatch_dynamic_stylesheet_event(frame_id, raw_url, "load", limits);
        }
        self.maybe_finalize_after_stylesheets(frame_id, stylesheets_done);
        let ready_for_layout = self.frames.get(&frame_id).is_some_and(|frame| {
            frame.lifecycle_dispatched
                && frame.pending_script_urls.is_empty()
                && frame.pending_script_order.is_empty()
                && frame.pending_stylesheet_urls.is_empty()
                && frame.pending_font_urls.is_empty()
        });
        if ready_for_layout {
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
        if needs_refresh {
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
        let Ok(raw) = std::str::from_utf8(&completed.body) else {
            return Vec::new();
        };
        let source = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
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
mod tests {
    use axp_browser_ipc::{RendererToHost, WireSubresourceKind};

    use crate::engine::CoreRenderer;
    use crate::subresource::CompletedSubresource;

    fn make_completed(
        stream_id: u64,
        frame_id: u64,
        kind: &str,
        url: &str,
        content_type: &str,
        body: &str,
    ) -> CompletedSubresource {
        CompletedSubresource {
            stream_id,
            status: 200,
            headers: vec![
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("x-axp-kind".to_owned(), kind.to_owned()),
                ("x-axp-url".to_owned(), url.to_owned()),
                ("content-type".to_owned(), content_type.to_owned()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn static_iframe_fetches_child_html_and_relative_script_and_fires_onload() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="status">init</div>
            <iframe id="sub" src="/sub/child.html"></iframe>
            <script>
              window.onChildReady = function(msg) {
                var el = document.getElementById("sub").contentDocument.getElementById("child-out");
                document.getElementById("status").textContent = msg + ":" + el.textContent;
              };
              window.loaded = false;
              document.getElementById("sub").onload = function() {
                window.loaded = true;
                var cur = document.getElementById("status").textContent;
                document.getElementById("status").textContent = cur + ":loaded";
              };
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="child-out">before</div>
            <script src="child.js"></script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let tick = renderer.tick_frame(frame_id, 0).expect("tick after html");
        let pending = match tick {
            RendererToHost::TickFrameResult {
                pending_subresources,
                ..
            } => pending_subresources,
            other => panic!("expected TickFrameResult, got {other:?}"),
        };
        assert!(
            pending.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/sub/child.js"
            }),
            "expected resolved child script URL, got {pending:?}"
        );

        let child_js = r#"
            document.getElementById("child-out").textContent = "after";
            window.parent.onChildReady("ok");
        "#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/sub/child.js",
            "application/javascript",
            child_js,
        ));

        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("ok:after:loaded"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn dynamic_iframe_discovers_document_and_ticks_child_raf() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="container"></div>
            <div id="status">waiting</div>
            <script>
              window.onChildTick = function(val) {
                document.getElementById("status").textContent = "raf:" + val;
              };
              var f = document.createElement("iframe");
              f.id = "dyn";
              f.src = "/sub/child.html";
              document.getElementById("container").appendChild(f);
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html"
        }));

        let child_html = r#"<!doctype html><html><body>
            <div id="c">0</div>
            <script>
              requestAnimationFrame(function() {
                document.getElementById("c").textContent = "1";
                window.parent.onChildTick(document.getElementById("c").textContent);
              });
            </script>
        </body></html>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "/sub/child.html",
            "text/html",
            child_html,
        ));

        let _ = renderer.tick_frame(frame_id, 16).expect("tick child raf");
        let q = renderer
            .query_selector_text(frame_id, "#status")
            .expect("query status");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("raf:1"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    #[test]
    fn importmap_inline_module_discovers_mapped_and_transitive_deps_and_executes() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <script type="importmap">
            {
                "imports": {
                    "pkg": "/libs/pkg/index.js",
                    "pkg/": "/libs/pkg/"
                }
            }
            </script>
        </head><body>
            <div id="out">pending</div>
            <script type="module">
                import { x } from 'pkg';
                import { y } from 'pkg/sub/a.js';
                document.getElementById('out').textContent = x + ':' + y;
            </script>
        </body></html>"#;

        let nav = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/app/index.html",
                Some(html),
                Vec::new(),
            )
            .expect("open importmap page");
        let (frame_id, subresources) = match nav {
            RendererToHost::Navigated {
                frame_id,
                subresources,
                ..
            } => (frame_id, subresources),
            other => panic!("expected Navigated, got {other:?}"),
        };
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/index.js"
            }),
            "expected mapped 'pkg' script hint, got {subresources:?}"
        );
        assert!(
            subresources.iter().any(|h| {
                h.kind == WireSubresourceKind::Script
                    && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/a.js"
            }),
            "expected mapped 'pkg/sub/a.js' script hint, got {subresources:?}"
        );
        assert_eq!(renderer.last_script_error(frame_id), None);

        // Ingest pkg/index.js (leaf module).
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/index.js",
            "application/javascript",
            "export const x = 'hello';",
        ));

        // Ingest pkg/sub/a.js which transitively imports ./b.js.
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/a.js",
            "application/javascript",
            "import { b } from './b.js'; export const y = 'a-' + b;",
        ));

        let RendererToHost::TickFrameResult {
            pending_subresources: pending,
            ..
        } = renderer
            .tick_frame(frame_id, 0)
            .expect("tick for transitive")
        else {
            panic!("expected TickFrameResult");
        };
        assert!(pending.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/b.js"
        }));
        let _ = renderer.ingest_completed_subresource(make_completed(
            3,
            frame_id,
            "script",
            "http://127.0.0.1:8080/libs/pkg/sub/b.js",
            "application/javascript",
            "export const b = 'world';",
        ));
        assert_eq!(renderer.last_script_error(frame_id), None);
        let q = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out");
        match q {
            RendererToHost::QuerySelectorTextResult { found, text } => {
                assert!(found);
                assert_eq!(text.as_deref(), Some("hello:a-world"));
            }
            other => panic!("unexpected query result: {other:?}"),
        }
    }

    fn push_doc_subresource(
        renderer: &mut CoreRenderer,
        stream_id: u64,
        frame_id: u64,
        url: &str,
        html: &str,
        seed_json: Option<String>,
    ) -> RendererToHost {
        let mut headers = vec![
            ("x-axp-kind".to_owned(), "document".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            ("x-axp-url".to_owned(), url.to_owned()),
            ("content-type".to_owned(), "text/html".to_owned()),
        ];
        if let Some(seed) = seed_json {
            headers.push(("x-axp-child-storage".to_owned(), seed));
        }
        let _ = renderer.handle_command_sync(axp_browser_ipc::HostToRenderer::SubresourceHeaders {
            stream_id,
            status: 200,
            headers,
            total_len: Some(html.len() as u64),
        });
        renderer.handle_subresource_chunk(stream_id, 0, html.as_bytes().to_vec(), true)
    }

    #[test]
    fn cross_origin_iframe_local_storage_is_double_keyed_and_emits_child_writes() {
        let mut renderer = CoreRenderer::new();
        let top_html = r#"<!doctype html><html><body>
            <iframe src="https://child.example/frame.html"></iframe>
        </body></html>"#;
        let child_write_html = r#"<!doctype html><html><body>
            <script>localStorage.setItem('cid', 'from-a');</script>
        </body></html>"#;
        let child_read_html = r#"<!doctype html><html><body>
            <script>
                parent.postMessage(String(localStorage.getItem('cid')), '*');
            </script>
        </body></html>"#;
        let top_b_html = r#"<!doctype html><html><body>
            <div id="msg">none</div>
            <script>
                window.addEventListener('message', function(e) {
                    document.getElementById('msg').textContent = String(e.data);
                });
            </script>
            <iframe src="https://child.example/frame.html"></iframe>
        </body></html>"#;

        let RendererToHost::Navigated { frame_id: f_a, .. } = renderer
            .open_url(1, "https://top-a.example/", Some(top_html), Vec::new())
            .expect("open top-a")
        else {
            panic!("expected Navigated");
        };
        let ack_a = push_doc_subresource(
            &mut renderer,
            1,
            f_a,
            "https://child.example/frame.html",
            child_write_html,
            None,
        );
        match ack_a {
            RendererToHost::SubresourceAck {
                child_storage_writes,
                ..
            } => assert_eq!(
                child_storage_writes,
                vec![(
                    "https://child.example".to_owned(),
                    "cid".to_owned(),
                    Some("from-a".to_owned())
                )]
            ),
            other => panic!("expected SubresourceAck, got {other:?}"),
        }

        let RendererToHost::Navigated { frame_id: f_b, .. } = renderer
            .open_url(2, "https://top-b.example/", Some(top_b_html), Vec::new())
            .expect("open top-b")
        else {
            panic!("expected Navigated");
        };
        let _ = push_doc_subresource(
            &mut renderer,
            2,
            f_b,
            "https://child.example/frame.html",
            child_read_html,
            None,
        );
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(f_b, "#msg")
            .expect("query #msg")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("null"));

        let RendererToHost::Navigated { frame_id: f_b2, .. } = renderer
            .open_url(3, "https://top-b.example/", Some(top_b_html), Vec::new())
            .expect("open top-b reload")
        else {
            panic!("expected Navigated");
        };
        let seed_json =
            serde_json::to_string(&vec![("cid", "seeded-from-disk")]).expect("serialize seed");
        let _ = push_doc_subresource(
            &mut renderer,
            3,
            f_b2,
            "https://child.example/frame.html",
            child_read_html,
            Some(seed_json),
        );
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(f_b2, "#msg")
            .expect("query #msg reloaded")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("seeded-from-disk"));
    }

    #[test]
    fn cross_origin_module_loads_with_acao_header() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">init</div>
<script type="module" src="https://cdn.example.test/app.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let completed = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://cdn.example.test/app.js".to_owned(),
                ),
                ("access-control-allow-origin".to_owned(), "*".to_owned()),
            ],
            body: br#"document.getElementById('out').textContent = 'cors-ok';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(completed);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("cors-ok"));
    }

    #[test]
    fn modulepreload_static_import_waits_for_preloaded_chunk() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<link rel="modulepreload" href="/chunks/dep.js">
<script type="module" src="/app.js"></script>
</head><body><div id="out">pending</div></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // Entry module arrives BEFORE preloaded chunk.
        let app_js = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/app.js".to_owned(),
                ),
            ],
            body: br#"import { val } from "./chunks/dep.js"; document.getElementById('out').textContent = val;"#
                .to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(app_js);
        // Must still be waiting for dep.js — not executed with "module not found".
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/chunks/dep.js"),
            "static import must remain in pending_script_urls until preloaded chunk arrives"
        );
        let dep_js = CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/dep.js".to_owned(),
                ),
            ],
            body: br#"export const val = 'loaded-dep';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(dep_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("loaded-dep"));
    }

    #[test]
    fn document_current_script_src_during_external_classic_script() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/runtime.js?v=1"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let runtime_js = CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/runtime.js?v=1".to_owned(),
                ),
            ],
            body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(runtime_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("/chunks/runtime.js?v=1"));
    }

    #[test]
    fn document_current_script_src_during_untracked_async_script() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/async.js" async></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let async_js = CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/chunks/async.js".to_owned(),
                ),
            ],
            body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
        };
        let _ = renderer.ingest_completed_subresource(async_js);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("/chunks/async.js"));
    }

    #[test]
    fn document_scrolling_element_matches_document_element() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out">none</div><script>
            const ok = document.scrollingElement === document.documentElement;
            const st = document.scrollingElement.scrollTop;
            document.getElementById('out').textContent = ok + ':' + (typeof st);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("true:number"));
    }

    #[test]
    fn document_type_constructor_prototype_exists() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out">none</div><script>
            document.getElementById('out').textContent =
                (typeof DocumentType) + ':' + (DocumentType.prototype instanceof Node);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("function:true"));
    }

    #[test]
    fn document_write_external_script_runs_before_following_script() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="https://cdn.missing.test/lib.js"></script>
<script>window.LIB || document.write('<script src="/local/lib.js"><\/script>');</script>
<script src="/app.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // Simulate missing CDN script (HTTP -1 / 0).
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 0,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://cdn.missing.test/lib.js".to_owned(),
                ),
            ],
            body: Vec::new(),
        });
        // app.js arrives; inline fallback runs document.write and pauses before app.js!
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/app.js".to_owned(),
                ),
            ],
            body: br#"document.getElementById('out').textContent = window.LIB || 'missing';"#
                .to_vec(),
        });
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/local/lib.js"),
            "document.write fallback script must be queued before following scripts run"
        );
        // Now the local fallback arrives and runs before app.js.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/local/lib.js".to_owned(),
                ),
            ],
            body: br#"window.LIB = 'fallback-ok';"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("fallback-ok"));
    }

    #[test]
    fn dynamic_create_element_script_executes_once_and_does_not_pause() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>
window.COUNT = 0;
var s = document.createElement('script');
s.src = '/dyn.js';
document.body.appendChild(s);
</script>
<script src="/after.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        // /after.js arrives and runs without waiting for /dyn.js.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/after.js".to_owned(),
                ),
            ],
            body: br#"window.AFTER_RAN = true; document.getElementById('out').textContent = 'after:' + window.COUNT;"#.to_vec(),
        });
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_script_urls
                .contains("https://app.example.test/dyn.js"),
            "createElement('script') must not pause parser-inserted scripts"
        );
        // /dyn.js arrives and executes exactly once.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/dyn.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
        });
        // Redelivering the same script URL must not execute the same <script> element again.
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/dyn.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("count:1"));
    }

    #[test]
    fn document_write_external_script_executes_once() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>window.COUNT = 0; document.write('<script src="/written.js"><\/script>');</script>
<script src="/tail.js"></script>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/tail.js".to_owned(),
                ),
            ],
            body: br#"document.getElementById('out').textContent = 'count:' + window.COUNT;"#
                .to_vec(),
        });
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "script".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/written.js".to_owned(),
                ),
            ],
            body: br#"window.COUNT += 1;"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("count:1"));
    }

    #[test]
    fn print_media_stylesheet_does_not_hide_screen_content() {
        let mut renderer = CoreRenderer::new();
        renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" media="print" href="/print.css">
</head><body>
<div id="sidebar" class="extra-services">Access Paper PDF</div>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/print.css".to_owned(),
                ),
            ],
            body: br#".extra-services { display: none; }"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "body")
            .expect("query body")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert!(
            text.as_deref().unwrap_or("").contains("Access Paper PDF"),
            "print-only stylesheet must not hide screen text, got: {text:?}"
        );
    }

    #[test]
    fn stylesheet_link_dispatches_load_and_error_events() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <link id="ok-css" rel="stylesheet" href="/a.css">
            <link id="bad-css" rel="stylesheet" href="/missing.css">
        </head><body><div id="out"></div><script>
            var log = [];
            document.getElementById("ok-css").addEventListener("load", function() {
                log.push("load:/a.css");
                document.getElementById("out").textContent = log.join("|");
            });
            document.getElementById("bad-css").addEventListener("error", function() {
                log.push("error:/missing.css");
                document.getElementById("out").textContent = log.join("|");
            });
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/a.css".to_owned(),
                ),
            ],
            body: br#"body { color: black; }"#.to_vec(),
        });
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 404,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/missing.css".to_owned(),
                ),
            ],
            body: Vec::new(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("load:/a.css|error:/missing.css"));
    }

    #[test]
    fn window_origin_link_rel_and_dynamic_stylesheet_hint_and_load() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head></head><body><div id="out"></div><script>
            var originOk = (globalThis.origin === window.origin) && (window.origin === location.origin) && (window.origin === "https://www.typescriptlang.org");
            var link = document.createElement("link");
            link.rel = "stylesheet";
            link.href = "/dyn.css";
            var relOk = link.rel === "stylesheet" && link.getAttribute("rel") === "stylesheet";
            link.addEventListener("load", function() {
                document.getElementById("out").textContent = originOk + "|" + relOk + "|loaded";
            });
            document.head.appendChild(link);
            document.getElementById("out").textContent = originOk + "|" + relOk + "|pending";
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://www.typescriptlang.org/play",
                Some(html),
                Vec::new(),
            )
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = renderer.tick_frame(frame_id, 50).expect("tick frame")
        else {
            panic!("expected TickFrameResult");
        };
        assert!(
            pending_subresources.iter().any(|h| {
                h.kind == axp_browser_ipc::WireSubresourceKind::Stylesheet
                    && h.raw_url == "https://www.typescriptlang.org/dyn.css"
            }),
            "expected dynamic stylesheet hint, got: {pending_subresources:?}"
        );
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://www.typescriptlang.org/dyn.css".to_owned(),
                ),
            ],
            body: br#"body { color: green; }"#.to_vec(),
        });
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("true|true|loaded"));
    }

    #[test]
    fn stylesheet_load_event_and_query_selector_text_see_waiting_stylesheet() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><head>
            <link id="s" rel="stylesheet" href="https://example.test/late.css">
        </head><body>
            <div id="box">visible</div>
            <div id="hidden">secret</div>
            <div id="out">pending</div>
            <script>
              document.getElementById("s").addEventListener("load", function() {
                var box = document.getElementById("box");
                var cs = getComputedStyle(box);
                var rect = box.getBoundingClientRect();
                document.getElementById("out").textContent = [
                  cs.color,
                  cs.width,
                  Math.round(rect.width),
                  box.offsetWidth
                ].join("|");
              });
            </script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "stylesheet",
            "https://example.test/late.css",
            "text/css",
            "#box { color: rgb(0, 128, 0); width: 240px; } #hidden { display: none; }",
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("rgb(0, 128, 0)|240px|240|240"));
        let RendererToHost::QuerySelectorTextResult {
            found: body_found,
            text: body_text,
        } = renderer
            .query_selector_text(frame_id, "body")
            .expect("query body")
        else {
            panic!("unexpected body query result");
        };
        assert!(body_found);
        let body_text = body_text.unwrap_or_default();
        assert!(
            !body_text.contains("secret"),
            "expected display:none from waiting stylesheet to hide #hidden, got: {body_text:?}"
        );
    }

    #[test]
    fn cross_origin_json_script_blocked_by_orb_fires_error_without_syntax_error() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="out">pending</div>
            <script defer id="orb-target" src="https://api.other.test/data.json"></script>
            <script>
              document.getElementById("orb-target").addEventListener("error", function() {
                document.getElementById("out").textContent = "blocked-error";
              });
              document.getElementById("orb-target").addEventListener("load", function() {
                document.getElementById("out").textContent = "unexpected-load";
              });
            </script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://api.other.test/data.json",
            "application/json; charset=utf-8",
            r#"{"key": "value"}"#,
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("blocked-error"));
        assert!(
            renderer
                .last_script_error(frame_id)
                .is_none_or(|e| !e.contains("SyntaxError")),
            "ORB-blocked JSON script must not raise SyntaxError, got: {:?}",
            renderer.last_script_error(frame_id)
        );
    }

    #[test]
    fn script_inserted_after_many_images_is_still_requested() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><script>
            for (var i = 0; i < 1100; i++) {
                var img = document.createElement("img");
                img.src = "/img-" + i + ".png";
                document.body.appendChild(img);
            }
            var chunk = document.createElement("script");
            chunk.src = "/route-chunk.js";
            document.body.appendChild(chunk);
        </script></body></html>"#;
        let RendererToHost::Navigated {
            frame_id,
            mut subresources,
            ..
        } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        for _ in 0..3 {
            let RendererToHost::TickFrameResult {
                pending_subresources,
                ..
            } = renderer.tick_frame(frame_id, 0).expect("tick")
            else {
                panic!("expected TickFrameResult");
            };
            subresources.extend(pending_subresources);
        }
        assert!(
            subresources
                .iter()
                .any(|h| h.raw_url.ends_with("/route-chunk.js")),
            "route chunk was dropped from {} hints",
            subresources.len()
        );
    }

    #[test]
    fn script_parsed_after_many_images_is_still_requested() {
        let mut renderer = CoreRenderer::new();
        let mut html = "<!doctype html><html><body>".to_owned();
        for i in 0..1100 {
            html.push_str(&format!("<img src=\"/img-{i}.png\">"));
        }
        html.push_str("<script src=\"/app.js\"></script></body></html>");
        let RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } = renderer
            .open_url(1, "https://app.example.test/", Some(&html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        assert_eq!(subresources.len(), axp_browser_ipc::MAX_SUBRESOURCE_HINTS);
        let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = renderer.tick_frame(frame_id, 0).expect("tick")
        else {
            panic!("expected TickFrameResult");
        };
        assert_eq!(
            pending_subresources
                .iter()
                .filter(|h| h.raw_url.ends_with("/app.js"))
                .count(),
            1
        );
    }

    #[test]
    fn inline_scripts_wait_only_for_blocking_scripts_above_them() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out"></div>
            <script>function log(s) { document.getElementById("out").textContent += s + ";"; }
                log("first");</script>
            <script async src="/tracker.js"></script>
            <script>log("after-async");</script>
            <script defer src="/late.js"></script>
            <script src="/blocking.js"></script>
            <script>log("after-blocking");</script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let out = |renderer: &mut CoreRenderer| {
            let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
                .query_selector_text(frame_id, "#out")
                .expect("query out")
            else {
                panic!("unexpected query result");
            };
            text.unwrap_or_default()
        };
        assert_eq!(out(&mut renderer), "first;after-async;");
        for (stream, name) in [(1, "late"), (2, "blocking")] {
            let _ = renderer.ingest_completed_subresource(make_completed(
                stream,
                frame_id,
                "script",
                &format!("https://app.example.test/{name}.js"),
                "text/javascript",
                &format!("log('{name}');"),
            ));
        }
        assert_eq!(
            out(&mut renderer),
            "first;after-async;blocking;after-blocking;"
        );
        let _ = renderer.ingest_completed_subresource(make_completed(
            3,
            frame_id,
            "script",
            "https://app.example.test/tracker.js",
            "text/javascript",
            "log('tracker');",
        ));
        assert_eq!(
            out(&mut renderer),
            "first;after-async;blocking;after-blocking;tracker;late;"
        );
    }

    #[test]
    fn live_pages_get_web_scale_script_budgets() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out"></div><script>
            var total = 0, fired = 0;
            for (var i = 0; i < 300000; i++) total += 1;
            function depth(n) { return n === 0 ? 0 : 1 + depth(n - 1); }
            var d = depth(500);
            for (var t = 0; t < 200; t++) setTimeout(function() { fired++; }, 0);
            setTimeout(function() {
                document.getElementById("out").textContent = total + "|" + d + "|" + fired;
            }, 5);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        for _ in 0..4 {
            renderer.tick_frame(frame_id, 10).expect("tick");
        }
        let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert_eq!(text.as_deref(), Some("300000|500|200"));
    }

    #[test]
    fn same_origin_and_js_mime_scripts_execute_normally() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="out">init</div>
            <script src="https://app.example.test/same.js"></script>
            <script src="https://cdn.other.test/cross.js"></script>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://app.example.test/same.js",
            "application/json",
            r#"document.getElementById("out").textContent = "same";"#,
        ));
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "https://cdn.other.test/cross.js",
            "text/javascript; charset=utf-8",
            r#"document.getElementById("out").textContent += "|cross";"#,
        ));
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("same|cross"));
    }

    #[test]
    fn stylesheet_and_font_ingestion_preserves_intrinsic_image_and_font_layout() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" href="/site.css">
</head><body style="margin:0;padding:0;font-family:'WideFace', sans-serif;font-size:16px;">
<img id="hero" src="/hero.png">
<p id="label">Measurement sample</p>
</body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(1, "https://app.example.test/", Some(html), Vec::new())
            .expect("open page")
        else {
            panic!("expected Navigated");
        };

        let mut png_bytes = Vec::new();
        image::DynamicImage::new_rgba8(120, 48)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .expect("encode 120x48 png");
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "image".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("content-type".to_owned(), "image/png".to_owned()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/hero.png".to_owned(),
                ),
            ],
            body: png_bytes,
        });

        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 2,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/site.css".to_owned(),
                ),
            ],
            body: br#"@font-face { font-family: 'WideFace'; src: url('/wide.ttf'); font-weight: 400; } p { margin: 0; }"#
                .to_vec(),
        });

        let wide_font_bytes =
            crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 700, false).to_vec();
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 3,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "font".to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                (
                    "x-axp-url".to_owned(),
                    "https://app.example.test/wide.ttf".to_owned(),
                ),
            ],
            body: wide_font_bytes,
        });

        let _ = renderer
            .capture(frame_id, 400, 300)
            .expect("capture after stylesheet and font ingestion");
        let dom = renderer.dom(frame_id).expect("dom");
        let layout = renderer.layout(frame_id).expect("layout");
        let img_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("hero"))
            .expect("hero img")
            .slot_index;
        let bounds = layout.bounds(img_slot).expect("hero bounds");
        assert_eq!(
            (bounds[2], bounds[3]),
            (120.0, 48.0),
            "intrinsic <img> dimensions must survive stylesheet and font ingestion"
        );
    }

    #[test]
    fn same_origin_iframe_document_open_and_cross_frame_object_methods() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body>
            <div id="log"></div>
            <script>
              window.runs = 0;
              window.sameDoc = false;
              window.controller = {
                step: function(fn) { fn(); },
                done: function() {
                  var el = document.createElement("div");
                  el.id = "done";
                  el.textContent = [window.runs, window.sameDoc, document === window.document].join("|");
                  document.body.appendChild(el);
                }
              };
              window.recordOpen = function(ok) { window.sameDoc = ok; };
            </script>
            <iframe src="https://example.test/child.html"></iframe>
        </body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://example.test/parent.html",
                Some(html),
                Vec::new(),
            )
            .expect("open parent")
        else {
            panic!("expected Navigated");
        };
        let child_html = r#"<script>
            parent.runs = parent.runs + 1;
            parent.controller.step(function() {
                parent.recordOpen(document.open() === document);
            });
            setTimeout(function() { parent.controller.done(); }, 0);
            document.close();
        </script>"#;
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "document",
            "https://example.test/child.html",
            "text/html",
            child_html,
        ));
        let _ = renderer.tick_frame(frame_id, 16).expect("tick 1");
        let _ = renderer.tick_frame(frame_id, 16).expect("tick 2");
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#done")
            .expect("query #done")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        assert!(found, "#done must be appended to parent document");
        assert_eq!(text.as_deref(), Some("1|true|true"));
    }

    #[test]
    fn script_runs_html_matches_spec_zero_wrong() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><meta charset=utf-8><body><pre id=rn></pre><pre id=log></pre><div id=a></div><div id=b></div>
<script id=s0 src=count.js></script>
<div id=w1><script id=s1 src=count.js></script></div>
<div id=w2><script id=s2>window.__i=(window.__i||0)+1</script></div>
<script>
var bad=0,L=[];function eq(n,g,w){if(g!==w){bad++;L.push(n+': got '+g+', want '+w)}}
var a=document.getElementById('a'),b=document.getElementById('b');
eq('parsed external',window.__c,2);eq('parsed inline',window.__i,1);
b.appendChild(document.getElementById('s1'));b.appendChild(document.getElementById('w1'));a.prepend(document.getElementById('s2'));a.append(document.getElementById('w2'));
var f=document.createDocumentFragment();f.append(document.getElementById('s0'));b.append(f);
var cl=document.getElementById('s1').cloneNode(true);cl.id='clone';b.append(cl);
var h=document.createElement('div');h.innerHTML='<script src=count.js><\/script><script>window.__i=100<\/script>';b.append(h);
eq('inline after moves',window.__i,1);
var dyn=document.createElement('script');dyn.id='dyn';dyn.src='count.js';b.append(dyn);
var empty=document.createElement('script');b.append(empty);empty.textContent='window.__e=(window.__e||0)+1';eq('empty script then text',window.__e,1);
a.append(empty);eq('moved after run',window.__e,1);
var late=document.createElement('script');b.append(late);late.src='count.js';
setTimeout(function(){a.append(dyn);a.append(late);},600);
setTimeout(function(){eq('external total',window.__c,4);L.push('ran: '+(window.__who||[]).join());
document.getElementById('log').textContent=L.join('\n');document.getElementById('rn').textContent=bad},1600);
</script>"#;
        let count_js = r#"window.__c=(window.__c||0)+1;(window.__who=window.__who||[]).push(document.currentScript&&document.currentScript.id);"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://example.test/script-runs.html",
                Some(html),
                Vec::new(),
            )
            .expect("open script-runs.html")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://example.test/count.js",
            "application/javascript",
            count_js,
        ));
        let _ = renderer.tick_frame(frame_id, 0).expect("tick 0");
        let _ = renderer.tick_frame(frame_id, 700).expect("tick 700");
        let _ = renderer.tick_frame(frame_id, 1000).expect("tick 1000");
        let RendererToHost::QuerySelectorTextResult { text: rn, .. } = renderer
            .query_selector_text(frame_id, "#rn")
            .expect("query #rn")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        let RendererToHost::QuerySelectorTextResult { text: log, .. } = renderer
            .query_selector_text(frame_id, "#log")
            .expect("query #log")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        assert_eq!(rn.as_deref(), Some("0"), "log={log:?}");
        assert_eq!(log.as_deref(), Some("ran: s0,s1,dyn,"));
    }

    #[test]
    fn script_same_address_html_matches_spec_zero_wrong() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><meta charset=utf-8><body><pre id=rn></pre><pre id=log></pre>
<script>window.O=[];var L=[],bad=0;function eq(n,g,w){if(g!==w){bad++;L.push(n+': got '+g+', want '+w)}else L.push('ok '+n)}</script>
<script id=p1 src="mark.js"></script><script>O.push('i1')</script>
<script id=p2 src="mark.js"></script><script>O.push('i2')</script>
<script id=p3 src="mark.js?x=3"></script><script>O.push('i3');eq('parser order',O.join(),'p1,i1,p2,i2,p3,i3')</script>
<script>
var N=0;function add(id,src){var s=document.createElement('script');s.id=id;s.async=false;s.onload=function(){O.push('load:'+id)};s.src=src;document.body.append(s);return s}
O=[];var d1=add('d1','mark.js?d'),d2=add('d2','mark.js?d'),d3=add('d3','mark.js?e');
setTimeout(function(){eq('dynamic, same address',O.join(),'d1,load:d1,d2,load:d2,d3,load:d3');O=[];
var w=document.createElement('div');document.body.append(w);w.append(d1);w.append(document.getElementById('p1'));w.append(document.getElementById('p3'));
var l=document.createElement('script');l.id='late';document.body.append(l);l.src='mark.js?late';
var t=document.createElement('script');document.body.append(t);t.append('O.push("text")');eq('text added later runs at once',O.join(),'text');
setTimeout(function(){eq('moved scripts stay silent, late src runs',O.join(),'text,late');
document.getElementById('log').textContent=L.join('\n');document.getElementById('rn').textContent=bad},700)},900);
</script>"#;
        let mark_js = r#"O.push(document.currentScript?document.currentScript.id:"none");"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://example.test/script-same-address.html",
                Some(html),
                Vec::new(),
            )
            .expect("open script-same-address.html")
        else {
            panic!("expected Navigated");
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "script",
            "https://example.test/mark.js",
            "application/javascript",
            mark_js,
        ));
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "https://example.test/mark.js?x=3",
            "application/javascript",
            mark_js,
        ));
        let RendererToHost::TickFrameResult {
            pending_subresources: dyn_hints,
            ..
        } = renderer.tick_frame(frame_id, 0).expect("tick 0")
        else {
            panic!("expected TickFrameResult");
        };
        let dyn_script_urls: Vec<String> = dyn_hints
            .into_iter()
            .filter(|h| matches!(h.kind, axp_browser_ipc::WireSubresourceKind::Script))
            .map(|h| h.raw_url)
            .collect();
        assert_eq!(
            dyn_script_urls,
            vec!["mark.js?d".to_owned(), "mark.js?e".to_owned()],
            "duplicate mark.js?d should emit a single network download"
        );
        // Deliver out of order: mark.js?e arrives before mark.js?d.
        let _ = renderer.ingest_completed_subresource(make_completed(
            3,
            frame_id,
            "script",
            "https://example.test/mark.js?e",
            "application/javascript",
            mark_js,
        ));
        let _ = renderer.ingest_completed_subresource(make_completed(
            4,
            frame_id,
            "script",
            "https://example.test/mark.js?d",
            "application/javascript",
            mark_js,
        ));
        let _ = renderer.tick_frame(frame_id, 950).expect("tick 950");
        let _ = renderer.ingest_completed_subresource(make_completed(
            5,
            frame_id,
            "script",
            "https://example.test/mark.js?late",
            "application/javascript",
            mark_js,
        ));
        let _ = renderer.tick_frame(frame_id, 750).expect("tick 750");
        let RendererToHost::QuerySelectorTextResult { text: rn, .. } = renderer
            .query_selector_text(frame_id, "#rn")
            .expect("query #rn")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        let RendererToHost::QuerySelectorTextResult { text: log, .. } = renderer
            .query_selector_text(frame_id, "#log")
            .expect("query #log")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        assert_eq!(rn.as_deref(), Some("0"), "log={log:?}");
    }

    #[test]
    fn inline_script_text_after_insertion_runs_once_via_text_content_and_append_child() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><html><body><div id="out"></div><script>
            window.n = 0;
            var s1 = document.createElement('script');
            document.body.appendChild(s1);
            s1.textContent = 'window.n += 1;';
            s1.textContent = 'window.n += 10;';
            document.body.appendChild(s1);

            var s2 = document.createElement('script');
            document.body.appendChild(s2);
            s2.appendChild(document.createTextNode('window.n += 100;'));
            s2.appendChild(document.createTextNode('window.n += 1000;'));
            document.body.appendChild(s2);

            document.getElementById('out').textContent = String(window.n);
        </script></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://example.test/late-text.html",
                Some(html),
                Vec::new(),
            )
            .expect("open late-text.html")
        else {
            panic!("expected Navigated");
        };
        let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        assert_eq!(text.as_deref(), Some("101"));
    }

    fn ingest_font_test_resource(
        renderer: &mut CoreRenderer,
        frame_id: u64,
        stream_id: u64,
        kind: &str,
        url: &str,
        status: u16,
        body: Vec<u8>,
    ) {
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id,
            status,
            headers: vec![
                ("x-axp-kind".to_owned(), kind.to_owned()),
                ("x-axp-frame-id".to_owned(), frame_id.to_string()),
                ("x-axp-url".to_owned(), url.to_owned()),
            ],
            body,
        });
    }

    fn assert_pending_font_settled(renderer: &CoreRenderer, frame_id: u64, status: u16) {
        let frame = renderer.frames.get(&frame_id).expect("frame");
        assert!(
            frame.pending_font_urls.is_empty(),
            "status={status}: font URL must be removed from pending_font_urls"
        );
        assert!(
            frame.lifecycle_dispatched,
            "status={status}: lifecycle (DOMContentLoaded/load) must dispatch"
        );
        let expected_state = if status == 200 {
            crate::font_face::FontFaceLoadState::Loaded
        } else {
            crate::font_face::FontFaceLoadState::Error
        };
        assert!(
            frame
                .font_faces
                .faces()
                .iter()
                .any(|f| f.load_state == expected_state),
            "status={status}: expected font face state {expected_state:?}"
        );
    }

    #[test]
    fn pending_font_urls_do_not_deadlock_scripts_or_onload_on_200_and_404() {
        for status in [200u16, 404u16] {
            let mut renderer = CoreRenderer::new();
            let _ = renderer.set_bench_mode(true);
            let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" href="/fonts/ahem.css">
<script src="/resources/helper.js"></script>
<script>
window.addEventListener("load", function() {
  var el = document.getElementById("out");
  el.textContent = (window.__helper || "missing") + ":loaded";
});
</script>
</head><body><div id="out">pending</div></body></html>"#;
            let RendererToHost::Navigated { frame_id, .. } = renderer
                .open_url(
                    1,
                    "https://app.example.test/test.html",
                    Some(html),
                    Vec::new(),
                )
                .expect("open page")
            else {
                panic!("expected Navigated");
            };

            ingest_font_test_resource(
                &mut renderer,
                frame_id,
                1,
                "stylesheet",
                "https://app.example.test/fonts/ahem.css",
                200,
                br#"@font-face { font-family: 'Ahem'; src: url('/fonts/Ahem.ttf'); }"#.to_vec(),
            );
            assert!(
                !renderer
                    .frames
                    .get(&frame_id)
                    .expect("frame")
                    .pending_font_urls
                    .is_empty(),
                "status={status}: stylesheet should enqueue pending font URL"
            );

            ingest_font_test_resource(
                &mut renderer,
                frame_id,
                2,
                "script",
                "https://app.example.test/resources/helper.js",
                200,
                b"window.__helper = 'ok';".to_vec(),
            );
            assert!(
                !renderer
                    .frames
                    .get(&frame_id)
                    .expect("frame")
                    .lifecycle_dispatched,
                "status={status}: scripts must wait for pending font before dispatching lifecycle"
            );

            let body = if status == 200 {
                crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 400, false).to_vec()
            } else {
                b"Not Found".to_vec()
            };
            ingest_font_test_resource(
                &mut renderer,
                frame_id,
                3,
                "font",
                "https://app.example.test/fonts/Ahem.ttf",
                status,
                body,
            );
            assert_pending_font_settled(&renderer, frame_id, status);
            let RendererToHost::QuerySelectorTextResult { found, text } = renderer
                .query_selector_text(frame_id, "#out")
                .expect("query #out")
            else {
                panic!("expected QuerySelectorTextResult");
            };
            assert!(found);
            assert_eq!(text.as_deref(), Some("ok:loaded"), "status={status}");
        }
    }

    #[test]
    fn stylesheet_after_script_waits_for_font_before_finalizing_scripts() {
        let mut renderer = CoreRenderer::new();
        let _ = renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<script src="/resources/helper.js"></script>
<link rel="stylesheet" href="/fonts/ahem.css">
<script>
document.fonts.ready.then(function() {
  var el = document.getElementById("out");
  el.textContent = (window.__helper || "missing") + ":" + (document.fonts.check("10px Ahem") ? "ahem" : "fallback");
});
</script>
</head><body><div id="out">pending</div></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://app.example.test/test.html",
                Some(html),
                Vec::new(),
            )
            .expect("open page")
        else {
            panic!("expected Navigated");
        };

        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            1,
            "script",
            "https://app.example.test/resources/helper.js",
            200,
            b"window.__helper = 'ok';".to_vec(),
        );
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .lifecycle_dispatched,
            "scripts must wait for pending stylesheet before finalizing"
        );

        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            2,
            "stylesheet",
            "https://app.example.test/fonts/ahem.css",
            200,
            br#"@font-face { font-family: 'Ahem'; src: url('/fonts/Ahem.ttf'); }"#.to_vec(),
        );
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .lifecycle_dispatched,
            "scripts must keep waiting for Ahem.ttf queued by ahem.css"
        );

        let font_bytes =
            crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 400, false).to_vec();
        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            3,
            "font",
            "https://app.example.test/fonts/Ahem.ttf",
            200,
            font_bytes,
        );
        assert!(
            renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .lifecycle_dispatched,
            "lifecycle must dispatch once Ahem.ttf finishes loading"
        );
    }

    #[test]
    fn external_link_stylesheet_keeps_document_order_before_style_tag() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<link rel=\"stylesheet\" href=\"./support/table-tentative.css\">",
            "<style>main td { padding: 20px; }</style>",
            "</head><body><main><table><tr><td id=\"c\">x</td></tr></table></main></body></html>",
        );
        let mut renderer = CoreRenderer::new();
        let nav = renderer
            .open_url(
                1,
                "https://app.example.test/t/page.html",
                Some(html),
                Vec::new(),
            )
            .expect("open html");
        let frame_id = match nav {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "stylesheet",
            "https://app.example.test/t/support/table-tentative.css",
            "text/css",
            "main td { padding: 0; }",
        ));
        let frame = renderer.frames.get(&frame_id).expect("frame");
        let styles = crate::css::compute_styles(&frame.dom);
        let td_slot = (0..frame.dom.len() as u32)
            .find(|&idx| frame.dom.get(idx).and_then(|s| s.attr("id")) == Some("c"))
            .expect("td slot");
        let td_style = styles.get(&td_slot).expect("td style");
        assert_eq!(td_style.padding.top, 20.0);
        assert_eq!(td_style.padding.left, 20.0);
    }

    #[test]
    fn duplicate_link_inside_template_does_not_hijack_stylesheet_anchor() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<link rel=\"stylesheet\" href=\"main.css\">",
            "</head><body>",
            "<div id=\"target\">ok</div>",
            "<template id=\"PlaceholderHTML\">",
            "<link rel=\"stylesheet\" href=\"main.css\">",
            "</template>",
            "</body></html>",
        );
        let mut renderer = CoreRenderer::new();
        let nav = renderer
            .open_url(
                1,
                "https://app.example.test/page.html",
                Some(html),
                Vec::new(),
            )
            .expect("open html");
        let frame_id = match nav {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "stylesheet",
            "https://app.example.test/main.css",
            "text/css",
            "#target { padding: 33px; }",
        ));
        let frame = renderer.frames.get(&frame_id).expect("frame");
        let head_slot = frame
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("head")))
            .expect("head slot")
            .slot_index;
        let injected_style = frame
            .dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
            .expect("injected style slot");
        assert_eq!(injected_style.parent, head_slot);
        assert!(
            !super::super::subresource_ingest_helpers::is_inside_template(
                &frame.dom,
                injected_style.slot_index
            )
        );
        let styles = crate::css::compute_styles(&frame.dom);
        let target_slot = frame
            .dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("target"))
            .expect("target slot")
            .slot_index;
        assert_eq!(
            styles.get(&target_slot).expect("target style").padding.top,
            33.0
        );
    }

    #[test]
    fn stylesheet_before_initial_script_finalization_does_not_seed_transition_baseline() {
        let html = concat!(
            "<!doctype html><html><head>",
            "<link rel=\"stylesheet\" href=\"app.css\">",
            "<script src=\"init.js\" defer></script>",
            "</head><body>",
            "<input id=\"cb\" type=\"checkbox\">",
            "<div class=\"sb\">sidebar</div>",
            "</body></html>",
        );
        let mut renderer = CoreRenderer::new();
        let nav = renderer
            .open_url(1, "https://app.example.test/book/", Some(html), Vec::new())
            .expect("open html");
        let frame_id = match nav {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        };
        let _ = renderer.ingest_completed_subresource(make_completed(
            1,
            frame_id,
            "stylesheet",
            "https://app.example.test/book/app.css",
            "text/css",
            ".sb { transition: transform 0.5s linear; transform: none; } #cb:not(:checked) ~ .sb { transform: translateX(-308px); }",
        ));
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .lifecycle_dispatched,
            "initial script must still be pending after stylesheet arrives"
        );
        let _ = renderer.ingest_completed_subresource(make_completed(
            2,
            frame_id,
            "script",
            "https://app.example.test/book/init.js",
            "application/javascript",
            "document.getElementById('cb').checked = true;",
        ));
        let frame = renderer.frames.get(&frame_id).expect("frame");
        assert!(frame.lifecycle_dispatched, "initial script must finalize");
        let sb_slot = frame
            .dom
            .iter_slots()
            .find(|s| s.attr("class") == Some("sb"))
            .expect("sb slot")
            .slot_index;
        let sb_style = frame.styles.get(&sb_slot).expect("sb style");
        assert!(
            sb_style.transform.is_identity(),
            "expected no bogus transition transform, got {:?}",
            sb_style.transform
        );
    }
}
