//! Cross-process OOPIF message serialization, delivery, and child frame initialization.

use std::collections::HashMap;
use std::sync::Arc;

use browsr_ipc::{RendererToHost, WireCrossProcessMessage, WireOopifRect};

use crate::css::{MediaEnv, compute_styles_with_state};
use crate::dom::parse_html_chunked;
use crate::error::CoreEngineError;
use crate::js::{
    JsLimits, JsRealmActor, RafMode, SerializedValue, TurnState, collect_script_items,
};
use crate::layout::{Viewport, compute_layout};

use super::agent_pool::CrossAgentMessage;
use super::bench_subresources::{restore_turn_state, take_turn_state};
use super::frame_state::{
    FrameState, apply_turn_side_effects, collect_pending_fetch_keys, diff_local_storage,
    discover_subresource_hints, normalized_origin, schemeful_site, seed_seen_subresources,
};
use super::iframe_paint::iframe_content_box;
use super::input_context::InputContext;
pub(super) use super::oopif_wire::{cross_agent_to_wire, maybe_queue_remote_cross_agent_msg};
use super::renderer::CoreRenderer;
use crate::frame_tree::EngineFrameTree;

/// Parameters for opening a cross-site child `<iframe>` document inside a dedicated site process.
pub(super) struct OpenChildFrameArgs {
    pub(super) tab_id: u64,
    pub(super) child_frame_id: u64,
    pub(super) parent_frame_id: u64,
    pub(super) top_frame_id: u64,
    pub(super) parent_length: u32,
    pub(super) viewport_width: u32,
    pub(super) viewport_height: u32,
    pub(super) referrer: String,
    pub(super) attention: browsr_ipc::WirePageAttention,
    pub(super) url: String,
    pub(super) html: String,
    pub(super) top_url: String,
    pub(super) local_storage_seed: Vec<(String, String)>,
    pub(super) idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
}

/// Collect layout-resolved screen rectangles for all remote OOPIF child iframes in `frame`.
#[must_use]
pub(super) fn collect_oopif_rects(frame: &FrameState) -> Vec<WireOopifRect> {
    let parent_fid = frame.frame_tree.current_doc_frame_id();
    let remote_children = frame.frame_tree.remote_children_of(parent_fid);
    if remote_children.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(remote_children.len());
    for (child_frame_id, iframe_slot) in remote_children {
        let Some(box_) = frame.layout.get(iframe_slot) else {
            continue;
        };
        let content = iframe_content_box(box_, frame.styles.get(&iframe_slot));
        if content.width < 1.0 || content.height < 1.0 {
            continue;
        }
        let x = (content.x - frame.viewport.scroll_x).round() as i32;
        let y = (content.y - frame.viewport.scroll_y).round() as i32;
        let width = content.width.round().max(1.0) as u32;
        let height = content.height.round().max(1.0) as u32;
        out.push(WireOopifRect {
            child_frame_id,
            x,
            y,
            width,
            height,
        });
    }
    out
}

impl CoreRenderer {
    fn is_same_origin_grandchild(&self, child_frame_id: u64, top_frame_id: u64, url: &str) -> bool {
        child_frame_id != top_frame_id
            && self
                .frames
                .get(&top_frame_id)
                .is_some_and(|top| normalized_origin(&top.url) == normalized_origin(url))
    }

    /// Open a cross-site child `<iframe>` document with exact host-supplied frame tree,
    /// viewport size, and policy-filtered referrer from its first script turn.
    pub(super) fn open_child_frame(
        &mut self,
        args: OpenChildFrameArgs,
    ) -> Result<RendererToHost, CoreEngineError> {
        let OpenChildFrameArgs {
            tab_id,
            child_frame_id,
            parent_frame_id,
            top_frame_id,
            parent_length,
            viewport_width,
            viewport_height,
            referrer,
            attention,
            url,
            html,
            top_url,
            local_storage_seed,
            idb_seed,
        } = args;
        if self.is_same_origin_grandchild(child_frame_id, top_frame_id, &url) {
            return self.open_same_origin_grandchild_in_top(
                tab_id,
                child_frame_id,
                parent_frame_id,
                top_frame_id,
                (viewport_width.max(1), viewport_height.max(1)),
                &referrer,
                url,
                html,
            );
        }
        let (vp_w, vp_h) = (viewport_width.max(1), viewport_height.max(1));
        let viewport = super::viewport::viewport_of_size((vp_w, vp_h));
        let max_hints = self.max_subresource_hints();
        let limits = self.active_js_limits();
        let top_site = schemeful_site(&top_url);
        let ls_key = (top_site.clone(), normalized_origin(&url));
        self.seed_local_storage(&ls_key, local_storage_seed);
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let before_ls = local_storage.clone();
        let mut session_storage = HashMap::new();
        let mut dom = parse_html_chunked(&html);
        dom.readiness = crate::dom_readiness::DocumentReadiness::Loading;
        let manifest = super::bench::collect_ordered_scripts(&dom, &url);
        let mut all_hints = discover_subresource_hints(&dom, max_hints.saturating_mul(4));
        let pending_fetch_urls = collect_pending_fetch_keys(&all_hints);
        let seen_subresource_urls = seed_seen_subresources(&url, &dom, &all_hints);
        let subresources = all_hints.clone();
        let mut frame_tree = EngineFrameTree::new_remote_child(
            child_frame_id,
            parent_frame_id,
            top_frame_id,
            parent_length,
            &url,
            (vp_w, vp_h),
            &referrer,
        );
        frame_tree.set_attention(attention.into());
        let init = run_child_initial_scripts(
            &mut dom,
            local_storage,
            &mut session_storage,
            &mut frame_tree,
            &url,
            limits,
            &self.fetch_cache,
            &mut all_hints,
            idb_seed,
            manifest.has_external,
        );
        let local_storage_writes = diff_local_storage(&before_ls, local_storage);
        let (styles, layout) = compute_child_styles_and_layout(&dom, viewport, vp_w, vp_h);
        self.next_origin_id = self.next_origin_id.saturating_add(1);
        let origin_id = self.next_origin_id;
        let mut frame = build_child_frame_state(
            tab_id,
            child_frame_id,
            origin_id,
            url.clone(),
            dom,
            styles,
            layout,
            viewport,
            manifest,
            pending_fetch_urls,
            seen_subresource_urls,
            all_hints,
            frame_tree,
            session_storage,
            init,
            self.allow_jit,
        );
        frame.remote_page = Some(super::frame_state::RemotePage::new(top_site));
        self.insert_and_finish_child_frame(
            tab_id,
            child_frame_id,
            origin_id,
            url,
            frame,
            subresources,
            local_storage_writes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_and_finish_child_frame(
        &mut self,
        tab_id: u64,
        child_frame_id: u64,
        origin_id: u64,
        url: String,
        mut frame: FrameState,
        subresources: Vec<browsr_ipc::WireSubresourceHint>,
        mut local_storage_writes: Vec<(String, Option<String>)>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let hints = frame.pending_tick_subresources.clone();
        super::subresource_ingest_helpers::seed_pending_stylesheet_urls(&mut frame, &hints);
        super::subresource_ingest_helpers::seed_pending_image_urls(&mut frame, &hints);
        self.frames.insert(child_frame_id, frame);
        self.last_active_frame_id = Some(child_frame_id);
        local_storage_writes.extend(self.try_finalize_pending_scripts(child_frame_id));
        local_storage_writes.extend(self.try_fire_load_event(child_frame_id));
        let outbound = self
            .frames
            .get_mut(&child_frame_id)
            .map(|f| std::mem::take(&mut f.pending_cross_process_messages))
            .unwrap_or_default();
        Ok(RendererToHost::Navigated {
            tab_id,
            frame_id: child_frame_id,
            origin_id,
            document_epoch: 1,
            url,
            subresources,
            local_storage_writes,
            outbound_cross_process_messages: outbound,
            idb_ops: Vec::new(),
        })
    }

    /// Return layout-resolved rectangles for all remote OOPIF child iframes in `frame_id`.
    pub(super) fn query_oopif_rects(
        &mut self,
        frame_id: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        frame.ensure_layout_fresh();
        let rects = collect_oopif_rects(frame);
        Ok(RendererToHost::OopifRects { frame_id, rects })
    }

    /// Return the iframe of another process that takes the mouse at `(x, y)`, if there is one.
    ///
    /// A part of the page can lie over the iframe.
    pub(super) fn query_oopif_at(
        &mut self,
        frame_id: u64,
        x: u32,
        y: u32,
    ) -> Result<RendererToHost, CoreEngineError> {
        self.refresh_frame_layout_with_resources(frame_id)?;
        let mut input = InputContext {
            frame: self
                .frames
                .get_mut(&frame_id)
                .ok_or(CoreEngineError::UnknownFrame(frame_id))?,
            fetch_cache: &self.fetch_cache,
            storage: &mut self.local_storage_by_origin,
            fetch_meta: &mut self.pending_fetch_meta,
            entry: None,
        };
        // The last pointer event can have been in a document that this page does not show.
        let entry = input.frame.child_input.entry.take();
        let slot = input.uncovered_slot_at(x, y);
        input.frame.child_input.entry = entry;
        let frame = &*input.frame;
        let tree = &frame.frame_tree;
        let on_top: Vec<u64> = tree
            .remote_children_of(tree.current_doc_frame_id())
            .into_iter()
            .filter_map(|(id, iframe)| (Some(iframe) == slot).then_some(id))
            .collect();
        let inside = |at: u32, start: i32, size: u32| {
            let offset = i64::from(at) - i64::from(start);
            (0..i64::from(size)).contains(&offset)
        };
        let mut rects = collect_oopif_rects(frame);
        rects.retain(|r| {
            on_top.contains(&r.child_frame_id)
                && inside(x, r.x, r.width)
                && inside(y, r.y, r.height)
        });
        Ok(RendererToHost::OopifRects { frame_id, rects })
    }

    /// Deliver a host-routed [`WireCrossProcessMessage`] into `frame_id`.
    pub(super) fn deliver_cross_process_message(
        &mut self,
        frame_id: u64,
        message: WireCrossProcessMessage,
    ) -> Result<RendererToHost, CoreEngineError> {
        if message.comes_from_other_tab() {
            return self.deliver_window_message(frame_id, message);
        }
        let limits = self.active_js_limits();
        let fetch_cache = Arc::clone(&self.fetch_cache);
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let ls_key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let mut outbound = Vec::new();
        match message {
            WireCrossProcessMessage::PostMessage {
                target_frame_id,
                source_frame_id,
                source_origin,
                target_origin,
                payload_json,
                port_ids,
                port_peers,
            } => {
                let effective_target = if target_frame_id == frame_id {
                    frame.frame_tree.current_doc_frame_id()
                } else {
                    target_frame_id
                };
                let payload = SerializedValue::from_wire_json(&payload_json)
                    .unwrap_or_else(SerializedValue::null);
                self.dispatch_remote_post_message(
                    frame_id,
                    effective_target,
                    source_frame_id,
                    source_origin,
                    target_origin,
                    payload,
                    port_ids,
                    port_peers,
                    limits,
                    &fetch_cache,
                    &mut outbound,
                );
            }
            WireCrossProcessMessage::PortMessage {
                port_id,
                peer_id: _,
                payload_json,
                transferred_port_ids,
                transferred_port_peers,
            } => deliver_remote_port_message(
                frame,
                local_storage,
                port_id,
                &payload_json,
                transferred_port_ids,
                transferred_port_peers,
                limits,
                fetch_cache,
                &mut outbound,
            ),
            WireCrossProcessMessage::FrameLoaded {
                parent_frame_id,
                iframe_slot,
                ..
            } => deliver_remote_frame_loaded(
                frame,
                local_storage,
                frame_id,
                parent_frame_id,
                iframe_slot,
                limits,
                fetch_cache,
                &mut outbound,
            ),
            WireCrossProcessMessage::Navigate { navigation, .. } => {
                frame.pending_navigation = Some(navigation);
            }
            WireCrossProcessMessage::TreeChanged {
                target_frame_id,
                parent_length,
            } => {
                frame
                    .frame_tree
                    .set_remote_parent_length(target_frame_id, parent_length);
            }
            WireCrossProcessMessage::Resize {
                target_frame_id,
                width,
                height,
            } => apply_remote_resize(frame, target_frame_id, width, height),
            WireCrossProcessMessage::Focus { .. }
            | WireCrossProcessMessage::Blur { .. }
            | WireCrossProcessMessage::Close { .. }
            | WireCrossProcessMessage::Window(_) => {}
        }
        self.drain_remote_outbound(frame_id, &mut outbound, limits);
        self.try_fire_load_event(frame_id);
        Ok(RendererToHost::ControlGenAck {
            control_generation: self.live_control_generation,
        })
    }

    pub(super) fn drain_remote_outbound(
        &mut self,
        frame_id: u64,
        outbound: &mut Vec<CrossAgentMessage>,
        limits: JsLimits,
    ) {
        if !outbound.is_empty()
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            super::agent_routing::drain_agent_messages(
                frame,
                outbound,
                limits,
                &self.fetch_cache,
                &mut self.local_storage_by_origin,
                &mut self.pending_fetch_meta,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_remote_post_message(
        &mut self,
        frame_id: u64,
        target_frame_id: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: SerializedValue,
        port_ids: Vec<u64>,
        port_peers: Vec<u64>,
        limits: JsLimits,
        fetch_cache: &Arc<super::frame_state::FetchCacheMap>,
        outbound: &mut Vec<CrossAgentMessage>,
    ) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        let ls_key = frame.storage_key();
        let local_storage = self.local_storage_by_origin.entry(ls_key).or_default();
        let url = frame.url.clone();
        let raf_mode = frame.js_raf_mode;
        let farbling_seed = frame.js_farbling_seed;
        let module_sources = Arc::clone(&frame.module_sources);
        let turn_state = take_turn_state(frame, local_storage);
        if let Some(actor) = frame.js_actor.as_mut() {
            let (returned, outcome, err) = actor.deliver_remote_message(
                turn_state,
                target_frame_id,
                source_frame_id,
                source_origin,
                target_origin,
                payload,
                port_ids,
                port_peers,
                limits,
                Some(url),
                Arc::clone(fetch_cache),
                module_sources,
                raf_mode,
                farbling_seed,
            );
            restore_turn_state(frame, local_storage, returned);
            if let Some(error) = err {
                frame.last_script_error = Some(error.to_string());
            }
            apply_turn_side_effects(frame, &outcome);
            outbound.extend(outcome.outbound_agent_messages);
        } else {
            restore_turn_state(frame, local_storage, turn_state);
        }
    }
}

struct ChildInitialScriptsResult {
    js_actor: Option<JsRealmActor>,
    last_script_error: Option<String>,
    console_logs: Vec<String>,
    console_errors: Vec<(Option<u32>, String)>,
    unhandled_rejections: Vec<(Option<u32>, String)>,
    pending_cookie_writes: Vec<(String, String)>,
    pending_navigation: Option<browsr_ipc::WireNavigation>,
    pending_cross_process_messages: Vec<WireCrossProcessMessage>,
    realtime_commands: Vec<browsr_ipc::WireRealtimeCommand>,
    canvas_frames: HashMap<u32, (u32, u32, Vec<u8>)>,
    child_frames: HashMap<u32, crate::js::ChildFrameDoc>,
}

#[allow(clippy::too_many_arguments)]
fn run_child_initial_scripts(
    dom: &mut crate::dom::SlabDom,
    local_storage: &mut HashMap<String, String>,
    session_storage: &mut HashMap<String, String>,
    frame_tree: &mut EngineFrameTree,
    url: &str,
    limits: JsLimits,
    fetch_cache: &Arc<super::frame_state::FetchCacheMap>,
    all_hints: &mut Vec<browsr_ipc::WireSubresourceHint>,
    idb_seed: Vec<browsr_ipc::WireIdbDbSeed>,
    defer_scripts: bool,
) -> ChildInitialScriptsResult {
    let seed = idb_seed.into_iter().map(Into::into).collect();
    if defer_scripts
        || (collect_script_items(dom).is_empty() && !crate::js::needs_script_realm(dom))
    {
        return ChildInitialScriptsResult {
            js_actor: JsRealmActor::with_idb_seed(1, seed),
            last_script_error: None,
            console_logs: Vec::new(),
            console_errors: Vec::new(),
            unhandled_rejections: Vec::new(),
            pending_cookie_writes: Vec::new(),
            pending_navigation: None,
            pending_cross_process_messages: Vec::new(),
            realtime_commands: Vec::new(),
            canvas_frames: HashMap::new(),
            child_frames: HashMap::new(),
        };
    }
    let mut actor = JsRealmActor::new(1);
    actor.set_idb_seed(seed);
    let turn_state = TurnState {
        dom: std::mem::take(dom),
        local_storage: std::mem::take(local_storage),
        session_storage: std::mem::take(session_storage),
        child_frames: HashMap::new(),
        frame_tree: std::mem::take(frame_tree),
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
        false,
        Arc::clone(fetch_cache),
        Arc::new(HashMap::new()),
        limits.raf_mode,
        None,
    );
    *dom = returned.dom;
    *local_storage = returned.local_storage;
    *session_storage = returned.session_storage;
    *frame_tree = returned.frame_tree;
    super::frame_state::append_pending_fetch_hints(all_hints, &outcome.pending_fetches);
    let (pending_navigation, _, realtime_commands) =
        super::frame_state_scripts::convert_outcome_wire_fields(&outcome);
    let pending_cross_process_messages = outcome
        .outbound_agent_messages
        .iter()
        .map(cross_agent_to_wire)
        .collect();
    ChildInitialScriptsResult {
        js_actor: Some(actor),
        last_script_error: err.map(|e| e.to_string()).or(outcome.uncaught_error),
        console_logs: outcome.console_logs,
        console_errors: outcome.console_errors,
        unhandled_rejections: outcome.unhandled_rejections,
        pending_cookie_writes: outcome.cookie_writes,
        pending_navigation,
        pending_cross_process_messages,
        realtime_commands,
        canvas_frames: outcome.canvas_frames,
        child_frames: returned.child_frames,
    }
}

#[allow(clippy::too_many_arguments)]
fn deliver_remote_port_message(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
    port_id: u64,
    payload_json: &str,
    transferred_port_ids: Vec<u64>,
    transferred_port_peers: Vec<u64>,
    limits: JsLimits,
    fetch_cache: Arc<super::frame_state::FetchCacheMap>,
    outbound: &mut Vec<CrossAgentMessage>,
) {
    let payload =
        SerializedValue::from_wire_json(payload_json).unwrap_or_else(SerializedValue::null);
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let turn_state = take_turn_state(frame, local_storage);
    if let Some(actor) = frame.js_actor.as_mut() {
        let (returned, outcome, err) = actor.deliver_port_message(
            turn_state,
            port_id,
            payload,
            transferred_port_ids,
            transferred_port_peers,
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
        apply_turn_side_effects(frame, &outcome);
        outbound.extend(outcome.outbound_agent_messages);
    } else {
        restore_turn_state(frame, local_storage, turn_state);
    }
}

#[allow(clippy::too_many_arguments)]
fn deliver_remote_frame_loaded(
    frame: &mut FrameState,
    local_storage: &mut HashMap<String, String>,
    frame_id: u64,
    parent_frame_id: u64,
    iframe_slot: u32,
    limits: JsLimits,
    fetch_cache: Arc<super::frame_state::FetchCacheMap>,
    outbound: &mut Vec<CrossAgentMessage>,
) {
    let local_parent = frame.frame_tree.current_doc_frame_id();
    if parent_frame_id != frame_id && parent_frame_id != local_parent {
        return;
    }
    frame.frame_tree.mark_remote_child_loaded(iframe_slot);
    let generation = frame.dom.get(iframe_slot).map_or(0, |n| n.generation);
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let turn_state = take_turn_state(frame, local_storage);
    if let Some(actor) = frame.js_actor.as_mut() {
        let (returned, outcome, err) = actor.fire_iframe_onload(
            turn_state,
            iframe_slot,
            generation,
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
        apply_turn_side_effects(frame, &outcome);
        outbound.extend(outcome.outbound_agent_messages);
    } else {
        restore_turn_state(frame, local_storage, turn_state);
    }
}

fn apply_remote_resize(frame: &mut FrameState, target_frame_id: u64, width: u32, height: u32) {
    let size = (width.max(1), height.max(1));
    if target_frame_id == frame.frame_tree.current_doc_frame_id() {
        frame.resize_viewport(size);
    } else {
        frame.frame_tree.set_viewport_size(target_frame_id, size);
    }
}

fn compute_child_styles_and_layout(
    dom: &crate::dom::SlabDom,
    viewport: Viewport,
    vp_w: u32,
    vp_h: u32,
) -> (crate::css::StyleMap, crate::layout::LayoutTree) {
    let env = MediaEnv {
        viewport_width: vp_w as f32,
        viewport_height: vp_h as f32,
        ..MediaEnv::default()
    };
    let styles =
        compute_styles_with_state(dom, &env, &[], &crate::css::InteractionState::default());
    let layout = compute_layout(dom, &styles, viewport);
    (styles, layout)
}

#[allow(clippy::too_many_arguments)]
fn build_child_frame_state(
    tab_id: u64,
    frame_id: u64,
    origin_id: u64,
    url: String,
    dom: crate::dom::SlabDom,
    styles: crate::css::StyleMap,
    layout: crate::layout::LayoutTree,
    viewport: Viewport,
    manifest: super::bench::ScriptManifest,
    pending_fetch_urls: std::collections::HashSet<(String, String, String, String)>,
    seen_subresource_urls: std::collections::HashSet<String>,
    pending_tick_subresources: Vec<browsr_ipc::WireSubresourceHint>,
    frame_tree: EngineFrameTree,
    session_storage: HashMap<String, String>,
    init: ChildInitialScriptsResult,
    allow_jit: bool,
) -> FrameState {
    FrameState {
        tab_id,
        frame_id,
        origin_id,
        document_epoch: 1,
        url,
        mutation_seq: 1,
        cursor: 1,
        dom,
        styles,
        layout,
        styles_dirty: false,
        layout_dirty: false,
        layout_partial: false,
        iframe_sizes_seq: None,
        viewport,
        page_zoom_milli: browsr_proto::DEFAULT_PAGE_ZOOM_MILLI,
        pipeline: super::pipeline_state::PipelineState::default(),
        ime_events: Vec::new(),
        ime_seq: 0,
        ime_cancelled: false,
        focused_slot: None,
        child_input: super::child_frames::ChildInput::default(),
        keys: super::input_edit::KeyState::default(),
        selecting: super::page_select::Selecting::default(),
        last_pointer_xy: None,
        hovered_slot: None,
        styled_for: crate::css::InteractionState::default(),
        pointer_down_slot: None,
        buttons: Default::default(),
        media: super::media_frames::FrameMedia::default(),
        canvas_frames: init.canvas_frames,
        first_script_error: init.last_script_error.clone(),
        last_script_error: init.last_script_error,
        console_logs: init.console_logs,
        console_errors: init.console_errors,
        unhandled_rejections: init.unhandled_rejections,
        layout_us: 0,
        paint_us: 0,
        script_us: 0,
        last_frame_bytes: 0,
        pending_fetch_urls,
        module_sources: Arc::new(HashMap::new()),
        module_script_urls: manifest.module_urls,
        pending_script_urls: manifest.external_urls,
        failed_script_urls: std::collections::HashSet::new(),
        pending_script_order: manifest.entries,
        script_sources: HashMap::new(),
        stylesheet_sources: HashMap::new(),
        import_map: Arc::new(manifest.import_map),
        lifecycle_dispatched: !manifest.has_external,
        seen_subresource_urls,
        completed_script_slots: std::collections::HashSet::new(),
        executed_script_slots: std::collections::HashSet::new(),
        pending_dynamic_scripts: Vec::new(),
        pending_tick_subresources,
        pending_cancelled_fetch_ids: Vec::new(),
        pending_cookie_writes: init.pending_cookie_writes,
        pending_child_storage_writes: Vec::new(),
        remote_page: None,
        pending_cross_process_messages: init.pending_cross_process_messages,
        pending_idb_ops: Vec::new(),
        pending_realtime_commands: init.realtime_commands,
        pending_realtime_events: Vec::new(),
        pending_cookie_sync: None,
        child_frames: init.child_frames,
        frame_tree,
        agent_pool: super::agent_pool::AgentPool::new(),
        port_table: super::port_table::MessagePortTable::new(),
        pending_iframes: HashMap::new(),
        initial_html: None,
        replay_local_storage: None,
        replay_session_storage: None,
        session_storage,
        js_raf_mode: RafMode::default(),
        js_farbling_seed: None,
        js_epoch: 1,
        js_actor: init.js_actor,
        allow_jit,
        pending_dialogs: Vec::new(),
        pending_navigation: init.pending_navigation,
        queued_agent_messages: Vec::new(),
        queued_fetches: Vec::new(),
        renavigated_iframes: std::collections::HashMap::new(),
        query_texts: HashMap::new(),
        subresource_scan: None,
        cosmetic_selectors: Vec::new(),
        font_faces: crate::font_face::FontFaceRegistry::new(),
        font_faces_epoch: 0,
        resource_epoch: 0,
        shared_images: None,
        shared_layout: None,
        pending_font_urls: std::collections::HashSet::new(),
        pending_stylesheet_urls: std::collections::HashSet::new(),
        pending_image_urls: std::collections::HashSet::new(),
        style_waits: super::frame_state::StyleWaits::default(),
        autofocus_done: false,
        history_scroll: super::history_steps::HistoryScroll::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subresource::CompletedSubresource;

    #[test]
    fn remote_child_same_origin_grandchild_routes_top_post_message_to_real_top() {
        let mut renderer = CoreRenderer::new();
        let mid_html = r#"<!doctype html><body><script>
parent.postMessage('MID up','*');
var f = document.createElement('iframe');
f.src = 'http://localhost:8862/gc.html';
document.body.appendChild(f);
onmessage = function(e) { parent.postMessage('MID got ' + e.data, '*'); };
</script></body>"#;
        let reply = renderer
            .open_child_frame(OpenChildFrameArgs {
                tab_id: 1,
                child_frame_id: 1_000_000,
                parent_frame_id: 1,
                top_frame_id: 1,
                parent_length: 1,
                viewport_width: 300,
                viewport_height: 150,
                referrer: "http://127.0.0.1:8861/".to_owned(),
                attention: browsr_ipc::WirePageAttention::Visible,
                url: "http://localhost:8862/mid.html".to_owned(),
                html: mid_html.to_owned(),
                top_url: "http://127.0.0.1:8861/".to_owned(),
                local_storage_seed: Vec::new(),
                idb_seed: Vec::new(),
            })
            .expect("open mid");
        let RendererToHost::Navigated {
            frame_id: mid_fid, ..
        } = reply
        else {
            panic!("expected Navigated");
        };
        assert_eq!(mid_fid, 1_000_000);
        let _ = renderer
            .tick_frame_with_raf(mid_fid, 10, false)
            .expect("pre-tick mid");

        let gc_html = r#"<!doctype html><body><script>
parent.postMessage('GC to parent','*');
top.postMessage('GC to top','*');
</script></body>"#;
        let _ = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: vec![
                ("x-axp-frame-id".to_owned(), mid_fid.to_string()),
                ("x-axp-kind".to_owned(), "document".to_owned()),
                (
                    "x-axp-url".to_owned(),
                    "http://localhost:8862/gc.html".to_owned(),
                ),
                ("content-type".to_owned(), "text/html".to_owned()),
            ],
            body: gc_html.as_bytes().to_vec(),
        });
        let tick = renderer
            .tick_frame_with_raf(mid_fid, 10, false)
            .expect("tick mid");
        let RendererToHost::TickFrameResult {
            outbound_cross_process_messages,
            last_script_error,
            ..
        } = tick
        else {
            panic!("expected TickFrameResult");
        };
        let payloads: Vec<String> = outbound_cross_process_messages
            .iter()
            .filter_map(|m| match m {
                WireCrossProcessMessage::PostMessage {
                    target_frame_id,
                    payload_json,
                    ..
                } => Some(format!("{target_frame_id}:{payload_json}")),
                _ => None,
            })
            .collect();
        assert!(
            payloads
                .iter()
                .any(|p| p.starts_with("1:") && p.contains("GC to top")),
            "expected GC to top targeting frame 1, got payloads={payloads:?} err={last_script_error:?}"
        );
        assert!(
            payloads
                .iter()
                .any(|p| p.starts_with("1:") && p.contains("MID got GC to parent")),
            "expected MID got GC to parent targeting frame 1, got payloads={payloads:?} err={last_script_error:?}"
        );
    }
}
