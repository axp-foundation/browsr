//! `CoreRenderer` frame management, script evaluation, observation, and capture.

use std::collections::HashMap;
use std::sync::Arc;

use browsr_ipc::{RendererToHost, WireGeolocationResult};
use browsr_proto::PermissionDecision;

use crate::css::StyleMap;
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::fonts::{FontId, bundled_font_id_for_bytes, resolve_bundled_web_font};
use crate::images::DecodedImageCache;
use crate::js::{JsFetchResponse, JsRunOutcome};
use crate::layout::LayoutTree;
use crate::subresource::SubresourceBuffer;

use super::bench::collect_ordered_scripts;
use super::frame_state::{
    FrameState, ImeTraceEvent, append_pending_fetch_hints, apply_script_to_frame,
    build_document_state, collect_pending_fetch_keys, diff_local_storage,
    discover_subresource_hints, drain_subresource_hints, normalized_origin, record_ime_cancel,
    seed_seen_subresources,
};
use super::navigation::{
    NavigationCommit, append_module_url_hints, commit_navigation_frame,
    filter_pending_script_order, resolve_navigation_html,
};

pub(super) type PendingFetchMeta = (crate::js::FetchCacheMode, Vec<(String, String)>, String);

/// Core HTML5/DOM renderer serving host commands over `FramedTransport`.
pub struct CoreRenderer {
    pub(super) frames: HashMap<u64, FrameState>,
    next_frame_id: u64,
    pub(super) next_origin_id: u64,
    pub(super) last_active_frame_id: Option<u64>,
    pub(super) live_control_generation: u64,
    /// Size of the page area in CSS pixels.
    pub(super) page_size: (u32, u32),
    /// How the document that loads now was requested.
    pub(super) document_source: browsr_ipc::WireDocumentSource,
    pub(super) subresources: SubresourceBuffer,
    font_bytes: Option<Vec<u8>>,
    font_bytes_id: Option<FontId>,
    #[cfg(target_os = "linux")]
    font_slab: Option<browsr_ipc::SharedFontSlab>,
    #[cfg(target_os = "linux")]
    font_slab_ids: Vec<FontId>,
    pub(super) image_cache: DecodedImageCache,
    pub(super) image_cache_epoch: u64,
    pub(super) image_cache_snapshot: Option<(u64, Arc<DecodedImageCache>)>,
    pub(super) fetch_cache: Arc<crate::js::FetchCacheMap>,
    pub(super) pending_fetch_meta: HashMap<u64, PendingFetchMeta>,
    pub(super) local_storage_by_origin: HashMap<(String, String), HashMap<String, String>>,
    /// The part of `local_storage_by_origin` that the host already has.
    pub(super) saved_local_storage: HashMap<(String, String), HashMap<String, String>>,
    pub(super) bench_mode: bool,
    pub(super) allow_jit: bool,
    pub(super) autoplay_overrides: HashMap<String, PermissionDecision>,
    pub(super) geolocation_responses: std::collections::VecDeque<(u64, WireGeolocationResult)>,
    pub(super) active_streaming_fetches: HashMap<u64, (u64, u64)>,
    pub(super) sandbox_attestation: Option<browsr_ipc::SandboxAttestation>,
}

impl CoreRenderer {
    /// Create a new socket-free `CoreRenderer`.
    #[must_use]
    pub fn new() -> Self {
        super::dom_hooks::ensure_dom_hooks();
        Self {
            frames: HashMap::new(),
            next_frame_id: 0,
            next_origin_id: 0,
            last_active_frame_id: None,
            live_control_generation: 0,
            page_size: super::viewport::DEFAULT_PAGE_SIZE,
            document_source: browsr_ipc::WireDocumentSource::default(),
            subresources: SubresourceBuffer::default(),
            font_bytes: None,
            font_bytes_id: None,
            #[cfg(target_os = "linux")]
            font_slab: None,
            #[cfg(target_os = "linux")]
            font_slab_ids: Vec::new(),
            // 128 MiB accommodates product-heavy pages (e.g. 35+ decoded images)
            // without LRU-evicting early hero/logo images before painting.
            image_cache: DecodedImageCache::new(128 * 1024 * 1024),
            image_cache_epoch: 0,
            image_cache_snapshot: None,
            fetch_cache: Arc::new(crate::js::FetchCacheMap::default()),
            pending_fetch_meta: HashMap::new(),
            local_storage_by_origin: HashMap::new(),
            saved_local_storage: HashMap::new(),
            bench_mode: false,
            allow_jit: true,
            autoplay_overrides: HashMap::new(),
            geolocation_responses: std::collections::VecDeque::new(),
            active_streaming_fetches: HashMap::new(),
            sandbox_attestation: None,
        }
    }

    /// Register a pre-fetched HTTP `GET` response for in-page `fetch(url)` calls.
    pub fn register_fetch_response(
        &mut self,
        url: impl Into<String>,
        status: u16,
        headers: Vec<(String, String)>,
        body: impl Into<String>,
    ) {
        self.register_fetch_response_for_method("GET", url, status, headers, body);
    }

    /// Register a pre-fetched HTTP response for in-page `fetch(url, { method })` calls.
    pub fn register_fetch_response_for_method(
        &mut self,
        method: impl Into<String>,
        url: impl Into<String>,
        status: u16,
        mut headers: Vec<(String, String)>,
        body: impl Into<String>,
    ) {
        let method = method.into().to_ascii_uppercase();
        let url = url.into();
        let body_bytes = body.into().into_bytes();
        let has_freshness = headers.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case("cache-control") || k.eq_ignore_ascii_case("expires")
        });
        if method == "GET" && !has_freshness {
            headers.push(("Cache-Control".to_owned(), "max-age=3600".to_owned()));
        }
        let resp = JsFetchResponse {
            status,
            url: url.clone(),
            headers,
            body_bytes: Arc::new(body_bytes),
            timed_out: false,
        };
        let store = Arc::make_mut(&mut self.fetch_cache);
        if method == "GET" {
            let req_origin = crate::js::http_cache::origin_key_from_url(Some(&url));
            store.insert_prefetched(url.clone(), resp.clone());
            let _ = store.apply_http_response(
                &req_origin,
                &method,
                &url,
                browsr_proto::WireCredentialsMode::SameOrigin.as_header_str(),
                crate::js::FetchCacheMode::Default,
                Vec::new(),
                &[],
                resp,
            );
        }
    }

    /// Attach raw TrueType/OpenType font bytes used by software rasterization during capture.
    pub fn set_font_bytes(&mut self, bytes: Vec<u8>) {
        self.font_bytes = Some(bytes);
        self.font_bytes_id = Some(FontId::next());
    }

    /// Attach a sealed Linux [`browsr_ipc::SharedFontSlab`] used during capture.
    #[cfg(target_os = "linux")]
    pub fn set_font_slab(&mut self, slab: browsr_ipc::SharedFontSlab) {
        self.font_slab_ids = (0..slab.entries().len()).map(|_| FontId::next()).collect();
        self.font_slab = Some(slab);
    }

    /// Enable or disable JIT compilation and `WebAssembly` for all realms created by this renderer.
    pub fn set_allow_jit(&mut self, allow_jit: bool) {
        self.allow_jit = allow_jit;
        for frame in self.frames.values_mut() {
            frame.allow_jit = allow_jit;
        }
    }

    /// Resolve active font `(FontId, bytes)` for an optional CSS font family list, weight,
    /// and italic style.
    ///
    /// On Linux, splits comma-separated `family` candidates using web font aliases
    /// (`Arial`/`Helvetica`/`sans-serif` -> `"Liberation Sans"`,
    /// `Times New Roman`/`Times`/`Georgia`/`serif` -> `"Liberation Serif"`,
    /// `Courier New`/`Courier` -> `"Liberation Mono"`,
    /// `monospace` -> `"DejaVu Sans Mono"` then `"Liberation Mono"`,
    /// `system-ui` -> `"DejaVu Sans"` then `"Liberation Sans"`) and returns the first match in
    /// the attached `SharedFontSlab`. Explicit `"Orlo"` / `"Orlo Sans"` / `"Orlo Mono"` requests
    /// are honored directly. When `family` is `None`, queries `"Liberation Serif"` before falling
    /// back to slot `0`, explicit `font_bytes`, or [`resolve_bundled_web_font`].
    #[must_use]
    pub fn active_identified_font_for_style(
        &self,
        family: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Option<(FontId, &[u8])> {
        #[cfg(target_os = "linux")]
        if let Some(slab) = self.font_slab.as_ref() {
            let found = if let Some(family_list) = family {
                find_font_in_slab(slab, family_list, weight, italic)
            } else {
                let normalized_weight = if weight >= 600 { 700 } else { 400 };
                slab.find_font("Liberation Serif", weight, italic)
                    .or_else(|| slab.find_font("Liberation Serif", normalized_weight, italic))
            }
            .or_else(|| {
                let normalized_weight = if weight >= 600 { 700 } else { 400 };
                slab.find_font("Liberation Serif", normalized_weight, italic)
                    .or_else(|| slab.font_bytes(0))
            });
            if let Some(bytes) = found {
                let ptr = bytes.as_ptr();
                let len = bytes.len();
                let slot_id = (0..self.font_slab_ids.len()).find_map(|i| {
                    let s = slab.font_bytes(i)?;
                    (s.len() == len && std::ptr::eq(s.as_ptr(), ptr))
                        .then_some(self.font_slab_ids[i])
                });
                if let Some(id) = slot_id {
                    return Some((id, bytes));
                }
            }
        }
        if let (Some(bytes), Some(id)) = (self.font_bytes.as_deref(), self.font_bytes_id) {
            return Some((id, bytes));
        }
        let bytes = resolve_bundled_web_font(family, weight, italic);
        let id = bundled_font_id_for_bytes(bytes)?;
        Some((id, bytes))
    }

    /// Resolve active font bytes for an optional CSS font family list, weight, and italic style.
    #[must_use]
    pub fn active_font_for_style(
        &self,
        family: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Option<&[u8]> {
        self.active_identified_font_for_style(family, weight, italic)
            .map(|(_, bytes)| bytes)
    }

    /// Resolve active font bytes for an optional CSS font family.
    ///
    /// Delegates to [`Self::active_font_for_style`] with normal weight (`400`) and
    /// non-italic style (`false`).
    #[must_use]
    pub fn active_font_for_family(&self, family: Option<&str>) -> Option<&[u8]> {
        self.active_font_for_style(family, 400, false)
    }

    /// Return a reference to the renderer's decoded image cache.
    #[must_use]
    pub fn image_cache(&self) -> &DecodedImageCache {
        &self.image_cache
    }

    /// Return the current live control generation enforced by the renderer.
    #[must_use]
    pub fn live_control_generation(&self) -> u64 {
        self.live_control_generation
    }

    /// Return the number of currently active frames retained by the renderer.
    #[must_use]
    pub fn active_frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Return the autoplay permission override recorded for `origin`, if any.
    #[must_use]
    pub fn autoplay_override(&self, origin: &str) -> Option<PermissionDecision> {
        self.autoplay_overrides.get(origin).copied()
    }

    /// Take a host geolocation response stored for `request_id`, if any.
    pub fn take_geolocation_response(&mut self, request_id: u64) -> Option<WireGeolocationResult> {
        let pos = self
            .geolocation_responses
            .iter()
            .position(|(id, _)| *id == request_id)?;
        self.geolocation_responses.remove(pos).map(|(_, res)| res)
    }

    /// Return a reference to the active `SlabDom` for `frame_id`.
    #[must_use]
    pub fn dom(&self, frame_id: u64) -> Option<&SlabDom> {
        self.frames.get(&frame_id).map(|f| &f.dom)
    }

    /// Return a reference to the computed `StyleMap` for `frame_id`.
    #[must_use]
    pub fn styles(&self, frame_id: u64) -> Option<&StyleMap> {
        self.frames.get(&frame_id).map(|f| &f.styles)
    }

    /// Return a reference to the computed `LayoutTree` for `frame_id`.
    #[must_use]
    pub fn layout(&self, frame_id: u64) -> Option<&LayoutTree> {
        self.frames.get(&frame_id).map(|f| &f.layout)
    }

    /// Return recorded IME trace events for `frame_id`.
    #[must_use]
    pub fn ime_events(&self, frame_id: u64) -> Option<&[ImeTraceEvent]> {
        self.frames.get(&frame_id).map(|f| f.ime_events.as_slice())
    }

    /// Return whether the most recent IME composition on `frame_id` was cancelled.
    #[must_use]
    pub fn ime_cancelled(&self, frame_id: u64) -> Option<bool> {
        self.frames.get(&frame_id).map(|f| f.ime_cancelled)
    }

    /// Record a cancelled IME composition on `frame_id`.
    pub fn cancel_ime(&mut self, frame_id: u64) -> Result<(), CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        record_ime_cancel(frame);
        Ok(())
    }

    /// Return the most recent inline script error recorded during navigation for `frame_id`.
    #[must_use]
    pub fn last_script_error(&self, frame_id: u64) -> Option<&str> {
        self.frames
            .get(&frame_id)
            .and_then(|f| f.last_script_error.as_deref())
    }

    /// Evaluate a JavaScript snippet against `frame_id` and refresh styles and layout on mutation.
    pub fn eval_script(
        &mut self,
        frame_id: u64,
        source: &str,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        apply_script_to_frame(frame, source, &self.fetch_cache, local_storage)
    }

    /// Execute content scripts inside a fresh isolated JS world sharing `frame_id`'s DOM.
    ///
    /// Page JS globals remain invisible to content scripts, and content-script globals
    /// remain invisible to page JS. Styles and layout refresh automatically on DOM mutation.
    pub fn run_isolated_content_scripts(
        &mut self,
        frame_id: u64,
        scripts: &[String],
    ) -> Result<crate::js::IsolatedWorldOutcome, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        super::frame_state::apply_isolated_scripts_to_frame(frame, scripts)
    }

    #[cfg(test)]
    pub(crate) fn open_url(
        &mut self,
        tab_id: u64,
        url: &str,
        html: Option<&str>,
        local_storage_seed: Vec<(String, String)>,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.open_url_with_idb(tab_id, url, html, local_storage_seed, Vec::new())
    }

    pub(super) fn open_url_with_idb(
        &mut self,
        tab_id: u64,
        url: &str,
        html: Option<&str>,
        local_storage_seed: Vec<(String, String)>,
        idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let mut session_storage = HashMap::new();
        let mut prep = self.prepare_navigation(
            url,
            html,
            1,
            local_storage_seed,
            idb_seed,
            &mut session_storage,
            HashMap::new(),
            None,
            self.page_size,
        )?;
        self.next_frame_id = self.next_frame_id.saturating_add(1);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let frame_id = self.next_frame_id;
        let origin_id = self.next_origin_id;
        let idb_ops = std::mem::take(&mut prep.built.pending_idb_ops);
        let subresources = std::mem::take(&mut prep.subresources);
        let mut local_storage_writes = std::mem::take(&mut prep.local_storage_writes);
        let focus_change = std::mem::take(&mut prep.built.focus_change);
        let mut frame = build_initial_frame_state(
            (tab_id, frame_id, origin_id),
            url,
            prep,
            session_storage,
            self.page_size,
            self.allow_jit,
        );
        super::renderer_init::finish_initial_frame_state(&mut frame, &focus_change);
        let max_hints = self.max_subresource_hints();
        super::frame_state::enqueue_static_srcdoc_iframes(&mut frame, max_hints);
        super::subresource_fonts::register_inline_style_font_faces(&mut frame);
        let mut subresources = subresources;
        if subresources.len() < max_hints && !frame.pending_tick_subresources.is_empty() {
            let extra = max_hints - subresources.len();
            let drained = super::frame_state::drain_subresource_hints(
                &mut frame.pending_tick_subresources,
                extra,
            );
            subresources.extend(drained);
        }
        super::subresource_ingest_helpers::seed_pending_stylesheet_urls(&mut frame, &subresources);
        super::subresource_ingest_helpers::seed_pending_image_urls(&mut frame, &subresources);
        let overflow_sheets = frame.pending_tick_subresources.clone();
        super::subresource_ingest_helpers::seed_pending_stylesheet_urls(
            &mut frame,
            &overflow_sheets,
        );
        super::subresource_ingest_helpers::seed_pending_image_urls(&mut frame, &overflow_sheets);
        super::request_referrer::stamp_referrers(&frame, &mut subresources);
        let no_pending_scripts = frame.pending_script_urls.is_empty();
        self.frames.insert(frame_id, frame);
        self.last_active_frame_id = Some(frame_id);
        local_storage_writes.extend(self.try_finalize_pending_scripts(frame_id));
        if no_pending_scripts {
            local_storage_writes.extend(self.try_finalize_pending_iframes(frame_id));
        }
        local_storage_writes.extend(self.try_fire_load_event(frame_id));
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_owned(),
            subresources,
            local_storage_writes,
            outbound_cross_process_messages: Vec::new(),
            idb_ops,
        })
    }

    #[cfg(test)]
    pub(super) fn navigate(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
        html: Option<&str>,
        local_storage_seed: Vec<(String, String)>,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.navigate_with_idb(tab_id, frame_id, url, html, local_storage_seed, Vec::new())
    }

    pub(super) fn navigate_with_idb(
        &mut self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
        html: Option<&str>,
        local_storage_seed: Vec<(String, String)>,
        idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let (old_root_name, next_epoch, same_origin, same_site) =
            self.navigation_scope(frame_id, url)?;
        let mut session_storage = if same_origin {
            self.frames
                .get_mut(&frame_id)
                .map(|f| std::mem::take(&mut f.session_storage))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let before_session_storage = session_storage.clone();
        let preserved_name = same_site.then_some(old_root_name.as_str());
        let nav_viewport = self.frames.get(&frame_id).map_or(self.page_size, |f| {
            FrameState::css_size_for_zoom(f.assigned_viewport, f.page_zoom_milli)
        });
        let mut prep = self.prepare_navigation(
            url,
            html,
            next_epoch,
            local_storage_seed,
            idb_seed,
            &mut session_storage,
            before_session_storage,
            preserved_name,
            nav_viewport,
        )?;
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let origin_id = self.next_origin_id;
        let max_hints = self.max_subresource_hints();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let idb_ops = std::mem::take(&mut prep.built.pending_idb_ops);
        commit_navigation_frame(
            frame,
            NavigationCommit {
                tab_id,
                origin_id,
                url,
                built: prep.built,
                pending_fetch_urls: prep.pending_fetch_urls,
                pending_script_urls: prep.manifest.external_urls,
                pending_script_order: prep.pending_script_order,
                module_script_urls: prep.manifest.module_urls,
                import_map: Arc::new(prep.manifest.import_map),
                lifecycle_dispatched: !prep.manifest.has_external,
                seen_subresource_urls: prep.seen_subresource_urls,
                overflow_subresources: prep.overflow_subresources,
                initial_html: prep.initial_html,
                replay_local_storage: prep.replay_local_storage,
                replay_session_storage: prep.replay_session_storage,
                session_storage,
            },
        );
        let root_fid = frame.frame_tree.root_frame_id();
        if !same_site {
            frame.frame_tree.set_name(root_fid, "");
        }
        super::frame_state::enqueue_static_srcdoc_iframes(frame, max_hints);
        super::subresource_fonts::register_inline_style_font_faces(frame);
        if prep.subresources.len() < max_hints && !frame.pending_tick_subresources.is_empty() {
            let extra = max_hints - prep.subresources.len();
            let drained = super::frame_state::drain_subresource_hints(
                &mut frame.pending_tick_subresources,
                extra,
            );
            prep.subresources.extend(drained);
        }
        super::subresource_ingest_helpers::seed_pending_stylesheet_urls(frame, &prep.subresources);
        super::subresource_ingest_helpers::seed_pending_image_urls(frame, &prep.subresources);
        let overflow_sheets = frame.pending_tick_subresources.clone();
        super::subresource_ingest_helpers::seed_pending_stylesheet_urls(frame, &overflow_sheets);
        super::subresource_ingest_helpers::seed_pending_image_urls(frame, &overflow_sheets);
        super::request_referrer::stamp_referrers(frame, &mut prep.subresources);
        let no_pending_scripts = frame.pending_script_urls.is_empty();
        let (doc_epoch, frame_url) = (frame.document_epoch, frame.url.clone());
        self.last_active_frame_id = Some(frame_id);
        prep.local_storage_writes
            .extend(self.try_finalize_pending_scripts(frame_id));
        if no_pending_scripts {
            prep.local_storage_writes
                .extend(self.try_finalize_pending_iframes(frame_id));
        }
        prep.local_storage_writes
            .extend(self.try_fire_load_event(frame_id));
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: doc_epoch,
            url: frame_url,
            subresources: prep.subresources,
            local_storage_writes: prep.local_storage_writes,
            outbound_cross_process_messages: Vec::new(),
            idb_ops,
        })
    }

    /// Drop everything that the previous document fetched.
    fn clear_document_caches(&mut self) {
        self.subresources.clear();
        self.image_cache.evict_all();
        self.image_cache_epoch = self.image_cache_epoch.saturating_add(1);
        self.image_cache_snapshot = None;
        Arc::make_mut(&mut self.fetch_cache).clear();
        self.pending_fetch_meta.clear();
    }

    fn navigation_scope(
        &self,
        frame_id: u64,
        url: &str,
    ) -> Result<(String, u64, bool, bool), CoreEngineError> {
        let f = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let root_fid = f.frame_tree.root_frame_id();
        let old_root_name = f
            .frame_tree
            .node(root_fid)
            .map(|n| n.name.clone())
            .unwrap_or_default();
        let old_origin = normalized_origin(&f.url);
        let same_origin = old_origin != "null" && old_origin == normalized_origin(url);
        let old_site = super::frame_state::schemeful_site(&f.url);
        let new_site = super::frame_state::schemeful_site(url);
        let same_site = old_site != "null" && old_site == new_site;
        let next_epoch = f.document_epoch.saturating_add(1);
        Ok((old_root_name, next_epoch, same_origin, same_site))
    }
    #[allow(clippy::too_many_arguments)]
    fn prepare_navigation(
        &mut self,
        url: &str,
        html: Option<&str>,
        epoch: u64,
        local_storage_seed: Vec<(String, String)>,
        idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
        session_storage: &mut HashMap<String, String>,
        before_session_storage: HashMap<String, String>,
        preserved_root_name: Option<&str>,
        nav_viewport: (u32, u32),
    ) -> Result<PreparedNavigation, CoreEngineError> {
        let raw_html = html.ok_or_else(|| CoreEngineError::InvalidUrl {
            url: url.to_owned(),
            reason: "renderer requires pre-fetched HTML from host".to_owned(),
        })?;
        let html = resolve_navigation_html(url, raw_html)?;
        let html = html.as_ref();
        self.clear_document_caches();
        let source = std::mem::take(&mut self.document_source);
        let limits = self.active_js_limits();
        let max_hints = self.max_subresource_hints();
        let key = (
            super::frame_state::schemeful_site(url),
            normalized_origin(url),
        );
        self.seed_local_storage(&key, local_storage_seed);
        let local_storage = self.local_storage_by_origin.entry(key).or_default();
        let before_local_storage = local_storage.clone();
        let mut parsed_dom = crate::dom::parse_html_chunked(html);
        parsed_dom.readiness = crate::dom_readiness::DocumentReadiness::Loading;
        let mut manifest = collect_ordered_scripts(&parsed_dom, url);
        let defer_scripts = manifest.has_external;
        let skip_initial_modules = !defer_scripts && manifest.has_module_deps;
        let mut built = build_document_state(
            url,
            parsed_dom,
            epoch,
            limits,
            defer_scripts,
            skip_initial_modules,
            local_storage,
            session_storage,
            preserved_root_name,
            idb_seed,
            nav_viewport,
            source,
        );
        for missing_url in &built.missing_module_urls {
            if manifest.module_urls.len() >= super::bench::MAX_MODULE_GRAPH_SCRIPTS {
                break;
            }
            manifest.module_urls.insert(missing_url.clone());
        }
        let pending_script_order =
            filter_pending_script_order(manifest.entries, defer_scripts, skip_initial_modules);
        let mut local_storage_writes = diff_local_storage(&before_local_storage, local_storage);
        for (idx, (doc_url, raw)) in built.pending_cookie_writes.iter().enumerate() {
            local_storage_writes.push((
                format!("\0axp_cookie_w:{idx}"),
                Some(format!("{doc_url}\t{raw}")),
            ));
        }
        let mut all_subresources =
            self.collect_navigation_subresources(url, &mut built, &manifest.module_urls);
        let seen_subresource_urls = seed_seen_subresources(url, &built.dom, &all_subresources);
        let pending_fetch_urls = collect_pending_fetch_keys(&all_subresources);
        let subresources = drain_subresource_hints(&mut all_subresources, max_hints);
        let overflow_subresources = all_subresources;
        let has_pending = !pending_fetch_urls.is_empty();
        Ok(PreparedNavigation {
            built,
            manifest: PreparedScriptManifest {
                external_urls: manifest.external_urls,
                module_urls: manifest.module_urls,
                import_map: manifest.import_map,
                has_external: manifest.has_external,
            },
            pending_script_order,
            subresources,
            overflow_subresources,
            local_storage_writes,
            seen_subresource_urls,
            pending_fetch_urls,
            initial_html: has_pending.then(|| html.to_owned()),
            replay_local_storage: has_pending.then_some(before_local_storage),
            replay_session_storage: has_pending.then_some(before_session_storage),
        })
    }

    fn collect_navigation_subresources(
        &mut self,
        url: &str,
        built: &mut super::frame_state::BuiltDocumentState,
        module_urls: &std::collections::HashSet<String>,
    ) -> Vec<browsr_ipc::WireSubresourceHint> {
        let mut all_subresources = discover_subresource_hints(&built.dom, usize::MAX);
        for import_url in crate::css::collect_doc_import_hints(
            &mut built.dom,
            url,
            &crate::css::MediaEnv::default(),
        ) {
            all_subresources.push(browsr_ipc::WireSubresourceHint::get(
                browsr_ipc::WireSubresourceKind::Stylesheet,
                import_url,
            ));
        }
        super::iframe_paint::apply_layout_iframe_sizes(
            &mut all_subresources,
            &built.layout,
            &built.styles,
        );
        append_module_url_hints(&mut all_subresources, url, module_urls, usize::MAX);
        append_pending_fetch_hints(&mut all_subresources, &built.pending_fetches);
        let default_origin = normalized_origin(url);
        for pf in &built.pending_fetches {
            let req_origin = pf
                .request_origin
                .clone()
                .unwrap_or_else(|| default_origin.clone());
            self.pending_fetch_meta.insert(
                pf.request_id,
                (pf.cache_mode, pf.headers.clone(), req_origin),
            );
        }
        all_subresources
    }
}

pub(super) struct PreparedScriptManifest {
    pub(super) external_urls: std::collections::HashSet<String>,
    pub(super) module_urls: std::collections::HashSet<String>,
    pub(super) import_map: crate::js::ImportMap,
    pub(super) has_external: bool,
}

pub(super) struct PreparedNavigation {
    pub(super) built: super::frame_state::BuiltDocumentState,
    pub(super) manifest: PreparedScriptManifest,
    pub(super) pending_script_order: Vec<super::bench::PendingScriptEntry>,
    pub(super) subresources: Vec<browsr_ipc::WireSubresourceHint>,
    pub(super) overflow_subresources: Vec<browsr_ipc::WireSubresourceHint>,
    pub(super) local_storage_writes: Vec<(String, Option<String>)>,
    pub(super) seen_subresource_urls: std::collections::HashSet<String>,
    pub(super) pending_fetch_urls: std::collections::HashSet<(String, String, String, String)>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
}

use super::renderer_init::build_initial_frame_state;

#[cfg(target_os = "linux")]
use super::frame_font::find_font_in_slab;
#[cfg(test)]
use super::frame_font::primary_document_font_style;

#[cfg(test)]
fn primary_document_font_family(dom: &SlabDom) -> Option<String> {
    primary_document_font_style(dom).family
}

#[cfg(test)]
#[cfg(test)]
#[path = "renderer_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "renderer_tests_extra.rs"]
mod tests_extra;
