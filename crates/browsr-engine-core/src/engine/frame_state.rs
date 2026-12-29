//! Per-frame document, layout, and IME trace state for [`super::CoreRenderer`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use browsr_ipc::{WireSubresourceHint, WireSubresourceKind, fnv1a_64_hex};
use url::Url;

use super::bench::PendingScriptEntry;
use super::bench_subresources::{is_modulepreload_rel, is_stylesheet_rel};
use super::frame_state_scripts::elapsed_us;
pub(super) use super::ime::ImeTraceEvent;
use super::subresource_ingest::resolve_url_against_base;
use super::subresource_ingest_helpers::{find_element_slot, is_data_url};
use crate::css::{InteractionState, StyleMap, needs_full_restyle, recompute_styles_incremental};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::frame_tree::EngineFrameTree;
use crate::js::{
    ChildFrameDoc, FarblingSeed, ImportMap, JsLimits, JsPendingFetch, JsRealmActor, JsRunOutcome,
    ModuleFetchResponse, RafMode, TurnState, collect_script_items, needs_script_realm,
};
use crate::layout::{LayoutTree, Viewport, compute_layout, compute_layout_with_fonts};

pub(super) type FetchCacheMap = crate::js::FetchCacheMap;

#[derive(Debug)]
pub(super) struct PendingIframeLoad {
    pub(super) generation: u32,
    pub(super) resolved_url: String,
    pub(super) pending_script_urls: HashSet<String>,
    pub(super) pending_script_order: Vec<PendingScriptEntry>,
    pub(super) import_map: Arc<ImportMap>,
}

/// Queued dynamic `<script src="...">` awaiting its source (or ordered execution).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingDynamicScript {
    pub(super) slot: u32,
    pub(super) generation: u32,
    pub(super) resolved_url: String,
    pub(super) ordered: bool,
    pub(super) is_module: bool,
}

/// Fonts, style sheets, and the animation frame that a document waits for.
#[derive(Debug, Default)]
pub(super) struct StyleWaits {
    /// Ticks since the document waits for a font.
    pub(super) font_ticks: u8,
    /// `<link>` elements `(slot, generation)` whose style sheet was requested.
    pub(super) sheets: Vec<(u32, u32)>,
    /// Milliseconds since the last animation frame of the documents without scripts.
    pub(super) unseen_ms: u64,
}

/// Page in another process that shows a frame of this process.
#[derive(Debug)]
pub(super) struct RemotePage {
    /// Site of the top-level page.
    pub(super) top_site: String,
    /// The page knows that the document of the frame loaded.
    pub(super) is_load_reported: bool,
}

impl RemotePage {
    pub(super) const fn new(top_site: String) -> Self {
        Self {
            top_site,
            is_load_reported: false,
        }
    }
}

#[derive(Debug)]
pub(super) struct FrameState {
    pub(super) tab_id: u64,
    pub(super) frame_id: u64,
    pub(super) origin_id: u64,
    pub(super) document_epoch: u64,
    pub(super) url: String,
    pub(super) mutation_seq: u64,
    pub(super) cursor: u64,
    pub(super) dom: SlabDom,
    pub(super) styles: StyleMap,
    pub(super) layout: LayoutTree,
    pub(super) styles_dirty: bool,
    pub(super) layout_dirty: bool,
    pub(super) layout_partial: bool,
    /// Mutation sequence of the page when its iframes last got their sizes.
    pub(super) iframe_sizes_seq: Option<u64>,
    pub(super) viewport: Viewport,
    /// Per-frame page zoom factor in thousandths (`1000` = 100%, clamped to `250..=5000`).
    pub(super) page_zoom_milli: u32,
    pub(crate) pipeline: super::pipeline_state::PipelineState,
    pub(super) ime_events: Vec<ImeTraceEvent>,
    pub(super) ime_seq: u64,
    pub(super) ime_cancelled: bool,
    pub(super) focused_slot: Option<(u32, u32)>,
    pub(super) child_input: super::child_frames::ChildInput,
    pub(super) keys: super::input_edit::KeyState,
    pub(super) selecting: super::page_select::Selecting,
    pub(super) last_pointer_xy: Option<(u32, u32)>,
    pub(super) hovered_slot: Option<(u32, u32)>,
    /// Focus and mouse state that `styles` match.
    pub(super) styled_for: InteractionState,
    pub(super) pointer_down_slot: Option<(u32, u32)>,
    pub(super) buttons: super::input_buttons::MouseButtons,
    pub(super) media: super::media_frames::FrameMedia,
    pub(super) canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    pub(super) first_script_error: Option<String>,
    pub(super) last_script_error: Option<String>,
    pub(super) console_logs: Vec<String>,
    pub(super) console_errors: Vec<(Option<u32>, String)>,
    pub(super) unhandled_rejections: Vec<(Option<u32>, String)>,
    pub(super) layout_us: u32,
    pub(super) paint_us: u32,
    pub(super) script_us: u32,
    pub(super) last_frame_bytes: u64,
    pub(super) pending_fetch_urls: HashSet<(String, String, String, String)>,
    pub(super) module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    pub(super) module_script_urls: HashSet<String>,
    pub(super) pending_script_urls: HashSet<String>,
    pub(super) failed_script_urls: HashSet<String>,
    pub(super) pending_script_order: Vec<PendingScriptEntry>,
    pub(super) script_sources: HashMap<String, Arc<str>>,
    pub(super) stylesheet_sources: HashMap<String, Arc<str>>,
    pub(super) import_map: Arc<ImportMap>,
    pub(super) lifecycle_dispatched: bool,
    pub(super) seen_subresource_urls: HashSet<String>,
    pub(super) completed_script_slots: HashSet<(u32, u32)>,
    pub(super) executed_script_slots: HashSet<(u32, u32)>,
    pub(super) pending_dynamic_scripts: Vec<PendingDynamicScript>,
    pub(super) pending_tick_subresources: Vec<WireSubresourceHint>,
    pub(super) pending_cancelled_fetch_ids: Vec<u64>,
    pub(super) pending_cookie_writes: Vec<(String, String)>,
    pub(super) pending_child_storage_writes: Vec<(String, String, Option<String>)>,
    /// The page around this frame when it runs in another process.
    pub(super) remote_page: Option<RemotePage>,
    pub(super) pending_cross_process_messages: Vec<browsr_ipc::WireCrossProcessMessage>,
    pub(super) pending_idb_ops: Vec<browsr_ipc::WireIdbOp>,
    pub(super) pending_realtime_commands: Vec<browsr_ipc::WireRealtimeCommand>,
    pub(super) pending_realtime_events: Vec<browsr_ipc::WireRealtimeEvent>,
    pub(super) pending_cookie_sync: Option<Vec<String>>,
    pub(super) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(super) frame_tree: EngineFrameTree,
    pub(super) agent_pool: super::agent_pool::AgentPool,
    pub(super) port_table: super::port_table::MessagePortTable,
    pub(super) pending_iframes: HashMap<u32, PendingIframeLoad>,
    pub(super) initial_html: Option<String>,
    pub(super) replay_local_storage: Option<HashMap<String, String>>,
    pub(super) replay_session_storage: Option<HashMap<String, String>>,
    pub(super) session_storage: HashMap<String, String>,
    pub(super) js_raf_mode: RafMode,
    pub(super) js_farbling_seed: Option<FarblingSeed>,
    pub(super) js_epoch: u64,
    pub(super) js_actor: Option<JsRealmActor>,
    pub(super) allow_jit: bool,
    pub(super) pending_dialogs: Vec<browsr_ipc::WireDialogEvent>,
    pub(super) pending_navigation: Option<browsr_ipc::WireNavigation>,
    /// Messages to other frames that the next tick delivers.
    pub(super) queued_agent_messages: Vec<super::agent_pool::CrossAgentMessage>,
    /// Requests of event handlers and evaluated scripts that the next tick sends.
    pub(super) queued_fetches: Vec<JsPendingFetch>,
    /// Address that a link, form, or script loads in each iframe, until its answer is here.
    pub(super) renavigated_iframes: HashMap<u32, String>,
    /// Answers to text queries, by selector.
    pub(super) query_texts: HashMap<String, super::bench::QueryTextCacheEntry>,
    /// DOM state at the last scan for new subresources. `None` before the first scan.
    pub(super) subresource_scan: Option<super::bench_subresources::SubresourceScanEpoch>,
    pub(super) cosmetic_selectors: Vec<String>,
    pub(super) font_faces: crate::font_face::FontFaceRegistry,
    pub(super) font_faces_epoch: u64,
    pub(super) resource_epoch: u64,
    pub(super) shared_images: Option<Arc<crate::images::DecodedImageCache>>,
    pub(super) shared_layout: Option<crate::js::SharedLayoutSnapshot>,
    pub(super) pending_font_urls: HashSet<String>,
    pub(super) pending_stylesheet_urls: HashSet<String>,
    pub(super) pending_image_urls: HashSet<String>,
    pub(super) style_waits: StyleWaits,
    /// Whether the `autofocus` attribute has no effect any more.
    pub(super) autofocus_done: bool,
    /// Scroll positions of the history entries of this document.
    pub(super) history_scroll: super::history_steps::HistoryScroll,
}

impl FrameState {
    /// Hand the frame tree to a script turn, with the current scroll position of the page.
    pub(super) fn take_frame_tree(&mut self) -> EngineFrameTree {
        self.frame_tree.page_scroll = (self.viewport.scroll_x, self.viewport.scroll_y);
        self.frame_tree.page_zoom_milli = self.page_zoom_milli;
        std::mem::take(&mut self.frame_tree)
    }

    pub(super) fn reset_js_realm(&mut self) {
        self.js_epoch = self.document_epoch;
        if let Some(actor) = self.js_actor.as_mut() {
            actor.reset_epoch(self.document_epoch);
        }
        self.media = super::media_frames::FrameMedia::default();
        self.canvas_frames.clear();
        self.pending_navigation = None;
        self.queued_agent_messages.clear();
        self.history_scroll = super::history_steps::HistoryScroll::default();
        self.queued_fetches.clear();
        self.renavigated_iframes.clear();
        self.subresource_scan = None;
        self.completed_script_slots.clear();
        self.executed_script_slots.clear();
        self.pending_dynamic_scripts.clear();
        self.pending_cancelled_fetch_ids.clear();
        self.pending_cookie_writes.clear();
        self.pending_cross_process_messages.clear();
        self.pending_idb_ops.clear();
        self.pending_realtime_commands.clear();
        self.pending_realtime_events.clear();
        self.pending_cookie_sync = None;
        self.child_input = super::child_frames::ChildInput::default();
        self.last_pointer_xy = None;
    }

    /// Bring the styles up to date with the document and with the focus and mouse of the user.
    pub(crate) fn recompute_styles(&mut self) {
        let start = std::time::Instant::now();
        self.sync_user_state();
        let state = self.dom.interaction_state();
        let env = self.media_env();
        let (mut full, mut roots) = self.dom.take_style_dirty();
        full |= needs_full_restyle(&self.dom, &env, &[], &self.styled_for, &state, &mut roots);
        let _paint = crate::css::PaintStylesGuard::enter();
        let _ = recompute_styles_incremental(
            &self.dom,
            &mut self.styles,
            &roots,
            full,
            &env,
            &self.cosmetic_selectors,
            &state,
        );
        self.styled_for = state;
        self.styles_dirty = false;
        self.pipeline.timings.style_us = elapsed_us(start);
    }

    pub(super) fn shared_images_snapshot(
        &self,
    ) -> Option<(u64, Arc<crate::images::DecodedImageCache>)> {
        self.shared_images
            .as_ref()
            .map(|cache| (self.resource_epoch, Arc::clone(cache)))
    }

    pub(super) fn layout_resources(&self) -> crate::js::LayoutResources {
        crate::js::LayoutResources {
            images: self.shared_images.clone(),
            font_faces: (!self.font_faces.faces().is_empty())
                .then(|| Arc::new(self.font_faces.clone())),
            resource_epoch: self.resource_epoch,
        }
    }

    pub(super) fn try_reuse_shared_layout(&mut self) -> bool {
        self.sync_user_state();
        let Some(snap) = self.shared_layout.as_ref() else {
            return false;
        };
        // The styles of a script know no element filter.
        if !self.cosmetic_selectors.is_empty()
            || !snap.matches(&self.dom, self.resource_epoch, self.viewport)
        {
            return false;
        }
        self.layout = (*snap.layout).clone();
        self.styles = (*snap.styles).clone();
        self.styled_for = snap.user;
        self.styles_dirty = false;
        self.layout_dirty = false;
        self.layout_partial = false;
        // The layout that scripts keep still needs its own list of changes.
        let _ = self.dom.take_style_dirty();
        true
    }

    pub(crate) fn ensure_layout_fresh(&mut self) {
        self.refresh_layout();
        if super::history_steps::restore_scroll(self) {
            self.refresh_layout();
        }
    }

    fn refresh_layout(&mut self) {
        if self.try_reuse_shared_layout() {
            return;
        }
        if self.styles_dirty {
            self.recompute_styles();
        }
        if self.layout_dirty {
            let start = std::time::Instant::now();
            self.layout =
                compute_layout_with_fonts(&self.dom, &self.styles, self.viewport, &self.font_faces);
            self.layout_us = elapsed_us(start);
            self.pipeline.timings.layout_us = self.layout_us;
            self.pipeline.timings.layout_runs = self.pipeline.timings.layout_runs.saturating_add(1);
            self.pipeline.sync_from_layout(&self.layout, &self.styles);
            self.layout_dirty = false;
            self.layout_partial = true;
        }
    }
}

pub(super) fn normalized_origin(url: &str) -> String {
    Url::parse(url)
        .map(|parsed| parsed.origin().ascii_serialization())
        .unwrap_or_else(|_| "null".to_owned())
}

pub(super) use super::navigation::{diff_local_storage, merge_local_storage_seed, schemeful_site};

pub(super) fn collect_pending_fetch_keys(
    subresources: &[WireSubresourceHint],
) -> HashSet<(String, String, String, String)> {
    subresources
        .iter()
        .filter(|hint| hint.kind == WireSubresourceKind::Fetch)
        .map(|hint| {
            let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
            let body_hash = hint.body.as_deref().map_or_else(String::new, fnv1a_64_hex);
            let credentials = hint.credentials.as_header_str().to_owned();
            (method, hint.raw_url.clone(), body_hash, credentials)
        })
        .collect()
}

pub(super) struct BuiltDocumentState {
    pub(super) dom: SlabDom,
    pub(super) viewport: Viewport,
    pub(super) styles: StyleMap,
    pub(super) layout: LayoutTree,
    pub(super) last_script_error: Option<String>,
    pub(super) console_logs: Vec<String>,
    pub(super) console_errors: Vec<(Option<u32>, String)>,
    pub(super) unhandled_rejections: Vec<(Option<u32>, String)>,
    pub(super) layout_us: u32,
    pub(super) script_us: u32,
    pub(super) pending_fetches: Vec<JsPendingFetch>,
    pub(super) missing_module_urls: Vec<String>,
    pub(super) canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    pub(super) pending_navigation: Option<browsr_ipc::WireNavigation>,
    pub(super) queued_agent_messages: Vec<super::agent_pool::CrossAgentMessage>,
    pub(super) focus_change: crate::js::focus_forms::FocusChange,
    pub(super) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(super) frame_tree: EngineFrameTree,
    pub(super) js_actor: Option<JsRealmActor>,
    pub(super) pending_cookie_writes: Vec<(String, String)>,
    pub(super) pending_idb_ops: Vec<browsr_ipc::WireIdbOp>,
    pub(super) pending_realtime_commands: Vec<browsr_ipc::WireRealtimeCommand>,
}

pub(super) fn take_frame_turn(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
) -> TurnState {
    frame.sync_user_state();
    TurnState {
        dom: std::mem::take(&mut frame.dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(&mut frame.session_storage),
        child_frames: std::mem::take(&mut frame.child_frames),
        frame_tree: frame.take_frame_tree(),
        layout_resources: frame.layout_resources(),
        shared_layout: None,
        font_faces: None,
        images: frame.shared_images_snapshot(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_document_state(
    url: &str,
    mut dom: SlabDom,
    document_epoch: u64,
    limits: JsLimits,
    defer_scripts: bool,
    skip_modules: bool,
    local_storage: &mut HashMap<String, String>,
    session_storage: &mut HashMap<String, String>,
    preserved_root_name: Option<&str>,
    pending_idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
    page_size: (u32, u32),
    source: browsr_ipc::WireDocumentSource,
) -> BuiltDocumentState {
    let mut viewport = super::viewport::viewport_of_size(page_size);
    let has_scripts =
        !defer_scripts && (!collect_script_items(&dom).is_empty() || needs_script_realm(&dom));
    let script_start = std::time::Instant::now();
    let mut initial_tree = EngineFrameTree::new(0, url);
    initial_tree.set_viewport_size(0, page_size);
    initial_tree.set_document_source(0, source);
    if let Some(name) = preserved_root_name
        && !name.is_empty()
    {
        initial_tree.set_name(0, name);
    }
    let (outcome, last_script_error, mut child_frames, mut frame_tree, js_actor) = if has_scripts {
        let mut actor = JsRealmActor::new(document_epoch);
        actor.set_idb_seed(pending_idb_seed);
        let turn_state = TurnState {
            dom: std::mem::take(&mut dom),
            local_storage: std::mem::take(local_storage),
            session_storage: std::mem::take(session_storage),
            child_frames: HashMap::new(),
            frame_tree: initial_tree,
            layout_resources: crate::js::LayoutResources::default(),
            shared_layout: None,
            font_faces: None,
            images: None,
        };
        let (returned, outcome, err) = actor.eval_document_scripts(
            turn_state,
            limits,
            Some(url.to_owned()),
            Some(0),
            skip_modules,
            Arc::new(FetchCacheMap::default()),
            Arc::new(HashMap::new()),
            limits.raf_mode,
            None,
        );
        dom = returned.dom;
        *local_storage = returned.local_storage;
        *session_storage = returned.session_storage;
        (
            outcome.clone(),
            err.map(|e| e.to_string()).or(outcome.uncaught_error),
            returned.child_frames,
            returned.frame_tree,
            Some(actor),
        )
    } else {
        (
            JsRunOutcome::default(),
            None,
            HashMap::new(),
            initial_tree,
            JsRealmActor::with_idb_seed(document_epoch, pending_idb_seed),
        )
    };
    let script_us = if has_scripts {
        elapsed_us(script_start)
    } else {
        0
    };
    if let Some((x, y)) = outcome.scroll_to {
        viewport.scroll_x = x.max(0.0);
        viewport.scroll_y = y.max(0.0);
    }
    super::iframe_paint::populate_static_srcdoc_children(
        &dom,
        url,
        &mut child_frames,
        &mut frame_tree,
    );
    let styles = super::viewport::first_page_styles(&dom, viewport);
    // The layout that scripts keep still needs its own list of changes.
    let _ = dom.take_style_dirty();
    let layout_start = std::time::Instant::now();
    let layout = compute_layout(&dom, &styles, viewport);
    let layout_us = elapsed_us(layout_start);
    BuiltDocumentState {
        dom,
        viewport,
        styles,
        layout,
        last_script_error,
        console_logs: outcome.console_logs,
        console_errors: outcome.console_errors,
        unhandled_rejections: outcome.unhandled_rejections,
        layout_us,
        script_us,
        pending_fetches: outcome.pending_fetches,
        missing_module_urls: outcome.missing_module_urls,
        canvas_frames: outcome.canvas_frames,
        pending_navigation: outcome.pending_navigation,
        queued_agent_messages: outcome.outbound_agent_messages,
        focus_change: outcome.focus_change,
        child_frames,
        frame_tree,
        js_actor,
        pending_cookie_writes: outcome.cookie_writes,
        pending_idb_ops: outcome.idb_ops,
        pending_realtime_commands: outcome.realtime_commands,
    }
}

pub(super) use super::ime::{record_ime_cancel, record_ime_sequence};

pub(super) fn discover_subresource_hints(
    dom: &SlabDom,
    max_hints: usize,
) -> Vec<WireSubresourceHint> {
    let mut hints: Vec<WireSubresourceHint> = Vec::new();
    let mut queued = HashSet::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 200_000 {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            continue;
        }
        if matches!(
            slot.kind,
            crate::dom::NodeKind::Element { .. } | crate::dom::NodeKind::Document
        ) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
        for (kind, raw_url) in collect_slot_subresource_hints(dom, slot) {
            let trimmed = raw_url.trim();
            if trimmed.is_empty() || is_data_url(trimmed) {
                continue;
            }
            let is_document = kind == WireSubresourceKind::Document;
            if !is_document && !queued.insert((std::mem::discriminant(&kind), trimmed.to_owned())) {
                continue;
            }
            let mut hint = WireSubresourceHint::get(kind, trimmed.to_owned());
            hint.referrer = super::request_referrer::element_referrer(dom, slot.slot_index);
            if is_document {
                hint.iframe_slot = Some(slot.slot_index);
                hint.iframe_size = Some(super::iframe_paint::iframe_attr_viewport_size(
                    dom,
                    slot.slot_index,
                ));
                hint.blocks_files = crate::js::sandbox_blocks_files(slot.attr("sandbox"));
                if crate::js::parse_iframe_sandbox_flags(slot.attr("sandbox")).0 {
                    hint.request_origin = Some("null".to_owned());
                }
            }
            hints.push(hint);
            if hints.len() >= max_hints {
                return hints;
            }
        }
    }
    hints
}

pub(super) fn enqueue_static_srcdoc_iframes(frame: &mut FrameState, max_hints: usize) {
    let base_url = frame.url.clone();
    let targets: Vec<(u32, u32, bool)> = frame
        .child_frames
        .iter()
        .filter(|(slot, c)| {
            !c.loaded
                && !c.keeps_document
                && c.url == "about:srcdoc"
                && !frame.pending_iframes.contains_key(slot)
        })
        .map(|(&slot, c)| (slot, c.generation, c.allow_scripts))
        .collect();
    for (slot_index, generation, allow_scripts) in targets {
        if let Some(len) = frame
            .dom
            .get_checked(slot_index, generation)
            .and_then(|s| s.attr("srcdoc").map(str::len))
        {
            frame
                .seen_subresource_urls
                .insert(format!("srcdoc:{slot_index}:{generation}:{len}"));
        }
        let (pending_script_urls, pending_script_order, import_map) = if allow_scripts {
            let manifest = frame
                .child_frames
                .get(&slot_index)
                .map(|c| super::bench::collect_ordered_scripts(&c.dom, &base_url));
            if let Some(manifest) = manifest {
                let im = Arc::new(manifest.import_map);
                let missing = super::subresource_ingest::collect_iframe_missing_scripts(
                    frame,
                    &im,
                    &manifest.entries,
                    &base_url,
                    max_hints,
                );
                (missing, manifest.entries, im)
            } else {
                (HashSet::new(), Vec::new(), Arc::new(ImportMap::default()))
            }
        } else {
            (HashSet::new(), Vec::new(), Arc::new(ImportMap::default()))
        };
        frame.pending_iframes.insert(
            slot_index,
            PendingIframeLoad {
                generation,
                resolved_url: "about:srcdoc".to_owned(),
                pending_script_urls,
                pending_script_order,
                import_map,
            },
        );
    }
}

pub(super) fn seed_seen_subresources(
    base_url: &str,
    dom: &SlabDom,
    hints: &[WireSubresourceHint],
) -> HashSet<String> {
    let mut seen: HashSet<String> = hints
        .iter()
        .map(|h| resolve_url_against_base(base_url, &h.raw_url))
        .collect();
    let urls_of = |kind: WireSubresourceKind| -> HashSet<String> {
        let same_kind = hints.iter().filter(|hint| hint.kind == kind);
        same_kind
            .map(|hint| resolve_url_against_base(base_url, &hint.raw_url))
            .collect()
    };
    let images = urls_of(WireSubresourceKind::Image);
    let sheets = urls_of(WireSubresourceKind::Stylesheet);
    for slot in dom.iter_slots() {
        let (kind, attribute, hinted) = match slot.tag() {
            Some(tag) if tag.eq_ignore_ascii_case("script") => ("script", "src", None),
            Some(tag) if tag.eq_ignore_ascii_case("img") => ("img", "src", Some(&images)),
            Some(tag) if tag.eq_ignore_ascii_case("link") => ("stylesheet", "href", Some(&sheets)),
            _ => continue,
        };
        let Some(url) = slot
            .attr(attribute)
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            continue;
        };
        let resolved = resolve_url_against_base(base_url, url);
        // An image or a style sheet past the limit has no hint yet. A later turn requests it.
        if hinted.is_some_and(|urls| !urls.contains(&resolved)) {
            continue;
        }
        let (index, generation) = (slot.slot_index, slot.generation);
        seen.insert(format!("{kind}:{index}:{generation}:{resolved}"));
    }
    seen
}

fn collect_slot_subresource_hints(
    dom: &SlabDom,
    slot: &NodeSlot,
) -> Vec<(WireSubresourceKind, String)> {
    let Some(tag) = slot.tag() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some((kind, url)) = slot_primary_hint(dom, slot, tag) {
        out.push((kind, url));
    }
    if let Some(inline_style) = slot.attr("style") {
        for url in extract_css_image_urls(inline_style) {
            out.push((WireSubresourceKind::Image, url));
        }
    }
    if tag.eq_ignore_ascii_case("style") {
        let mut css = String::new();
        for &child_idx in &slot.children {
            if let Some(child) = dom.get(child_idx)
                && let NodeKind::Text(ref t) = child.kind
            {
                css.push_str(t);
            }
        }
        for url in extract_css_image_urls(&css) {
            out.push((WireSubresourceKind::Image, url));
        }
    }
    out
}

fn slot_primary_hint(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
) -> Option<(WireSubresourceKind, String)> {
    if tag.eq_ignore_ascii_case("img") {
        let srcset_url = slot
            .attr("srcset")
            .and_then(|ss| select_srcset_url(ss, slot.attr("sizes"), 1280.0, 1.0));
        return srcset_url
            .or_else(|| slot.attr("src").map(str::to_owned))
            .map(|u| (WireSubresourceKind::Image, u));
    }
    if tag.eq_ignore_ascii_case("source") {
        let in_picture = dom
            .get(slot.parent)
            .and_then(NodeSlot::tag)
            .is_some_and(|t| t.eq_ignore_ascii_case("picture"));
        if in_picture {
            return slot
                .attr("srcset")
                .and_then(|ss| select_srcset_url(ss, slot.attr("sizes"), 1280.0, 1.0))
                .map(|u| (WireSubresourceKind::Image, u));
        }
        return None;
    }
    if tag.eq_ignore_ascii_case("video") {
        return slot
            .attr("poster")
            .map(|u| (WireSubresourceKind::Image, u.to_owned()));
    }
    if tag.eq_ignore_ascii_case("link") {
        let rel = slot.attr("rel");
        let kind = if is_stylesheet_rel(rel) {
            Some(WireSubresourceKind::Stylesheet)
        } else if is_modulepreload_rel(rel) {
            Some(WireSubresourceKind::Script)
        } else {
            None
        };
        return kind.and_then(|k| slot.attr("href").map(|u| (k, u.to_owned())));
    }
    if tag.eq_ignore_ascii_case("script") && slot.attr("nomodule").is_none() {
        return slot
            .attr("src")
            .map(|u| (WireSubresourceKind::Script, u.to_owned()));
    }
    if tag.eq_ignore_ascii_case("iframe") {
        return slot
            .attr("src")
            .filter(|u| !u.trim().eq_ignore_ascii_case("about:blank"))
            .map(|u| (WireSubresourceKind::Document, u.to_owned()));
    }
    None
}

/// Extract image URLs referenced by CSS `background(-image)`, `list-style(-image)`,
/// `mask(-image)`, and `border-image(-source)` declarations.
pub(super) fn extract_css_image_urls(css: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for segment in css.split([';', '{', '}']) {
        let Some((raw_prop, raw_val)) = segment.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let is_image_prop = matches!(
            prop.as_str(),
            "background-image"
                | "background"
                | "list-style-image"
                | "list-style"
                | "mask-image"
                | "mask"
                | "-webkit-mask-image"
                | "border-image-source"
                | "border-image"
        );
        if is_image_prop {
            urls.extend(crate::css::extract_css_url_refs(raw_val));
        }
    }
    urls
}

pub(super) fn append_external_stylesheet(dom: &mut SlabDom, css: &str) -> u32 {
    let parent = find_element_slot(dom, "head")
        .or_else(|| find_element_slot(dom, "html"))
        .unwrap_or_else(|| dom.document_slot());
    let style_slot = dom.alloc_slot(
        NodeKind::Element {
            tag: "style".to_owned(),
        },
        Vec::new(),
    );
    let text_slot = dom.alloc_slot(NodeKind::Text(css.to_owned()), Vec::new());
    dom.append_child(style_slot, text_slot);
    dom.append_child(parent, style_slot);
    style_slot
}

pub(super) use super::frame_font::primary_document_font_style;
use super::srcset::select_srcset_url;
pub(super) use super::subresource_hints::wrap_stylesheet_media_query;

pub(super) use super::fetch_hints::{append_pending_fetch_hints, drain_subresource_hints};
pub(super) use super::frame_state_scripts::{
    SubresourceKind, apply_isolated_scripts_to_frame, apply_script_to_frame,
    apply_script_to_frame_with_current, apply_turn_side_effects, classify_subresource,
    dispatch_dom_event_to_frame, is_module_script_url, parse_fetch_subresource_meta,
    queue_turn_messages, replay_document_scripts, target_frame_id,
};
