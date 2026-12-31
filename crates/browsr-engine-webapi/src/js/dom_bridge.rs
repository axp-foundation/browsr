//! Bounded global DOM bridge (`console`, `document`, `window`) for `ecmar`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use browsr_proto::WireCredentialsMode;
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::CrossAgentMessage;
use crate::js::backend::{JsFetchResponse, JsLimits};
pub(crate) use crate::js::dom_bridge_doc::{
    build_document_object_for, find_body_slot_fast, find_title_slot_fast,
};
pub(crate) use crate::js::dom_bridge_install::RootWindowRef;
pub use crate::js::dom_bridge_install::install_dom_globals;
pub(crate) use crate::js::dom_constructors::dispatch_dom_content_loaded;
use crate::js::dom_index::FxHashMap;
pub(crate) use crate::js::dom_node_budget::{
    ensure_dom_node_budget, is_node_connected, remaining_dom_node_budget,
};
use crate::js::ecmar_rt::{
    PromoteOutcome, arg_str, cache_weak_wrapper, cache_wrapper, evict_wrappers, get_cached_wrapper,
    get_vm_data, range_error,
};
use crate::js::frame_tree::EngineFrameTree;
use crate::js::realm_document::DETACHED_DOC_ID;

pub(super) const MAX_CONNECT_HOPS: usize = 65_536;
pub(crate) use super::dom_bridge_wrappers::promote_subtree_wrappers;
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::ChildFrameDoc;
use crate::js::web_apis::DomLookupIndex;
use crate::js::window_named_index::WindowNamedIndex;

/// Look up a cached JS element wrapper by `(doc_id, slot, generation)`.
#[must_use]
pub(crate) fn get_cached_element_wrapper(
    vm: &Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
) -> Option<Handle> {
    get_cached_wrapper(vm, (doc_id, slot, generation))
}

/// Insert a JS element wrapper into the VM's GC-traced identity cache.
pub(crate) fn cache_element_wrapper(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    obj: Handle,
) -> EcmaResult<()> {
    cache_wrapper(vm, (doc_id, slot, generation), obj)
}

/// Insert a JS element wrapper into the VM's weak detached cache.
pub(crate) fn cache_detached_element_wrapper(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    obj: Handle,
) -> EcmaResult<()> {
    cache_weak_wrapper(vm, (doc_id, slot, generation), obj)
}

/// Evict removed nodes' cached JS wrappers.
pub(crate) fn evict_element_wrappers(vm: &mut Vm, doc_id: Option<u32>, nodes: &[(u32, u32)]) {
    evict_wrappers(vm, doc_id, nodes);
}

pub use crate::js::http_cache::JsPendingFetch;
use crate::js::http_cache::{FetchCacheMode, FetchCacheStore};

/// Per-renderer fetch response delivery and HTTP cache store.
pub type FetchCacheMap = FetchCacheStore;

/// Mutable DOM and side-effect state shared across JS host callbacks.
#[derive(Debug)]
pub struct DomBridgeState {
    /// Active document DOM tree.
    pub dom: SlabDom,
    pub(crate) limits: JsLimits,
    pub(crate) dom_mutated: bool,
    pub(crate) console_logs: Vec<String>,
    pub(crate) console_errors: Vec<(Option<u32>, String)>,
    pub(crate) unhandled_rejections: Vec<(Option<u32>, String)>,
    /// Text of the last exception that no script caught in this turn.
    pub(crate) uncaught_error: Option<String>,
    pub(crate) scroll_to: Option<(f32, f32)>,
    /// Document base URL used to resolve relative references.
    pub base_url: Option<String>,
    /// Single-entry cache of `(base_url, serialized_origin)` to skip re-parsing on storage hot paths.
    cached_origin: Option<(String, String)>,
    pub(crate) last_url: Option<String>,
    pub(crate) history_entries: Vec<String>,
    pub(crate) next_timer_id: u64,
    pub(crate) next_observer_id: u64,
    pub(crate) event_dispatch_depth: usize,
    /// Elements whose `click()` call is still running.
    pub(crate) running_clicks: Vec<ElementHandle>,
    pub(crate) submitted_forms: Vec<String>,
    pub(crate) fetch_cache: FetchCacheMap,
    pub(crate) pending_fetches: Vec<JsPendingFetch>,
    pub(crate) settled_fetch_ids: Vec<u64>,
    pub(crate) cancelled_fetch_ids: Vec<u64>,
    pub(crate) local_storage_by_origin: HashMap<String, HashMap<String, String>>,
    pub(crate) session_storage_by_origin: HashMap<String, HashMap<String, String>>,
    pub(crate) cookies_by_host: HashMap<(String, String), Vec<super::dom_bridge_doc::DocCookie>>,
    pub(crate) pending_cookie_writes: Vec<(String, String)>,
    pub(crate) outbound_agent_messages: Vec<CrossAgentMessage>,
    pub(crate) removed_frame_ids: Vec<u64>,
    pub(crate) written_script_slots: Vec<(u32, u32)>,
    pub(crate) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(crate) frame_tree: EngineFrameTree,
    pub(crate) dom_indices: FxHashMap<Option<u32>, DomLookupIndex>,
    pub(crate) window_named_indices: FxHashMap<Option<u32>, WindowNamedIndex>,
    pub(crate) element_namespaces: FxHashMap<(Option<u32>, u32, u32), Option<String>>,
    /// Documents created as XML documents (`new Document()`, `createDocument()`, XML `DOMParser`).
    pub(crate) xml_docs: HashSet<Option<u32>>,
    /// Explicit effective domain overrides set via `document.domain = ...`, keyed by `doc_id`.
    pub(crate) effective_domains: FxHashMap<Option<u32>, String>,
    pub(crate) doc_meta: super::dom_extras::DocMetadata,
    pub(crate) active_doc: Option<u32>,
    /// Document of removed frames. Holds the main document while a removed document is active.
    pub(crate) detached_dom: SlabDom,
    /// Serialized origin of the active removed document.
    pub(crate) detached_origin: String,
    /// `true` when the active removed document had a sandboxed opaque origin.
    pub(crate) detached_opaque: bool,
    /// Active `<script>` element `(doc_id, slot, generation)` while executing a classic script.
    pub(crate) current_script: Option<(Option<u32>, u32, u32)>,
    /// Shared image and `@font-face` snapshot for script-driven layout queries.
    pub layout_resources: super::doc_layout_runtime::LayoutResources,
    origin: Instant,
    virtual_elapsed_ms: Option<f64>,
    time_origin_ms: f64,
}

impl DomBridgeState {
    /// Construct a new bridge state for a document.
    pub fn new(
        dom: SlabDom,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: FetchCacheMap,
        mut local_storage: HashMap<String, String>,
        session_storage: HashMap<String, String>,
    ) -> Self {
        let time_origin_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let mut local_storage_by_origin = HashMap::new();
        let mut session_storage_by_origin = HashMap::new();
        let top_origin = super::dom_bridge_doc::origin_from_url_str(base_url.as_deref());
        let frame_tree = EngineFrameTree::new(0, base_url.as_deref().unwrap_or(""));
        let mut cookies_by_host = HashMap::new();
        super::dom_bridge_doc::sync_cookies_from_local_storage_map(
            base_url.as_deref(),
            &mut cookies_by_host,
            &mut local_storage,
        );
        local_storage_by_origin.insert(top_origin.clone(), local_storage);
        session_storage_by_origin.insert(top_origin.clone(), session_storage);
        let cached_origin = base_url.as_ref().map(|u| (u.clone(), top_origin));
        let doc_meta = super::dom_extras::DocMetadata::for_top_dom(&dom, time_origin_ms);
        Self {
            dom,
            limits,
            dom_mutated: false,
            console_logs: Vec::new(),
            console_errors: Vec::new(),
            unhandled_rejections: Vec::new(),
            uncaught_error: None,
            scroll_to: None,
            base_url,
            cached_origin,
            last_url: None,
            history_entries: Vec::new(),
            next_timer_id: 1,
            next_observer_id: 1,
            event_dispatch_depth: 0,
            running_clicks: Vec::new(),
            submitted_forms: Vec::new(),
            fetch_cache,
            pending_fetches: Vec::new(),
            settled_fetch_ids: Vec::new(),
            cancelled_fetch_ids: Vec::new(),
            local_storage_by_origin,
            session_storage_by_origin,
            cookies_by_host,
            pending_cookie_writes: Vec::new(),
            outbound_agent_messages: Vec::new(),
            removed_frame_ids: Vec::new(),
            written_script_slots: Vec::new(),
            child_frames: HashMap::new(),
            frame_tree,
            dom_indices: FxHashMap::default(),
            window_named_indices: FxHashMap::default(),
            element_namespaces: FxHashMap::default(),
            xml_docs: HashSet::new(),
            effective_domains: FxHashMap::default(),
            doc_meta,
            active_doc: None,
            detached_dom: SlabDom::new(),
            detached_origin: String::new(),
            detached_opaque: true,
            current_script: None,
            layout_resources: super::doc_layout_runtime::LayoutResources::default(),
            origin: Instant::now(),
            virtual_elapsed_ms: None,
            time_origin_ms,
        }
    }

    /// Write an exception that no script caught to the console of `doc_id`.
    pub(crate) fn record_uncaught(&mut self, doc_id: Option<u32>, text: &str) {
        let line = format!("[error] Uncaught {text}");
        if self.console_errors.len() < self.limits.max_console_logs {
            self.console_errors.push((doc_id, line.clone()));
        }
        if self.console_logs.len() < self.limits.max_console_logs {
            self.console_logs.push(line);
        }
        self.uncaught_error = Some(text.to_owned());
    }

    pub(crate) fn record_unhandled_rejections(&mut self, doc_id: Option<u32>, reasons: &[String]) {
        for reason in reasons {
            if self.unhandled_rejections.len() < self.limits.max_console_logs {
                self.unhandled_rejections.push((doc_id, reason.clone()));
            }
        }
    }

    pub(crate) fn top_document_origin(&self) -> String {
        super::dom_bridge_doc::origin_from_url_str(self.base_url.as_deref())
    }

    pub(crate) fn sync_top_storage_in(
        &mut self,
        mut local: HashMap<String, String>,
        session: HashMap<String, String>,
    ) {
        super::dom_bridge_doc::sync_cookies_from_local_storage_map(
            self.base_url.as_deref(),
            &mut self.cookies_by_host,
            &mut local,
        );
        let origin = self.top_document_origin();
        self.local_storage_by_origin.insert(origin.clone(), local);
        self.session_storage_by_origin.insert(origin, session);
    }

    pub(crate) fn sync_top_storage_out(
        &mut self,
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        let origin = self.top_document_origin();
        let l = self
            .local_storage_by_origin
            .remove(&origin)
            .unwrap_or_default();
        let s = self
            .session_storage_by_origin
            .remove(&origin)
            .unwrap_or_default();
        (l, s)
    }

    /// Return elapsed time in milliseconds, preferring the deterministic virtual clock when set.
    pub(crate) fn elapsed_ms(&self) -> f64 {
        if let Some(ms) = self.virtual_elapsed_ms {
            return ms;
        }
        self.origin.elapsed().as_secs_f64() * 1000.0
    }

    /// Enable, set, or clear the deterministic virtual elapsed clock in milliseconds.
    #[allow(dead_code)]
    pub(crate) fn set_virtual_elapsed_ms(&mut self, ms: Option<f64>) {
        self.virtual_elapsed_ms = ms.filter(|v| v.is_finite()).map(|v| v.max(0.0));
    }

    /// Advance the deterministic virtual elapsed clock by `delta_ms` when active.
    #[allow(dead_code)]
    pub(crate) fn advance_virtual_ms(&mut self, delta_ms: f64) {
        if let Some(cur) = self.virtual_elapsed_ms.as_mut()
            && delta_ms.is_finite()
        {
            *cur += delta_ms.max(0.0);
        }
    }
    pub(crate) fn time_origin_ms(&self) -> f64 {
        self.time_origin_ms
    }

    /// Borrow the [`SlabDom`] for `doc_id` without swapping `active_doc`.
    pub(crate) fn dom_for(&self, doc_id: Option<u32>) -> Option<&SlabDom> {
        if self.active_doc == doc_id {
            Some(&self.dom)
        } else {
            let id = doc_id.or(self.active_doc)?;
            if id == DETACHED_DOC_ID {
                return Some(&self.detached_dom);
            }
            self.child_frames.get(&id).map(|c| &c.dom)
        }
    }

    /// Mutably borrow `(dom, dom_mutated, limits, has_child_frames)` for `doc_id` without swapping.
    pub(crate) fn target_dom_mut_parts(
        &mut self,
        doc_id: Option<u32>,
    ) -> Option<(&mut SlabDom, &mut bool, &JsLimits, bool)> {
        let has_frames = self.has_iframes();
        let dom = if self.active_doc == doc_id {
            &mut self.dom
        } else {
            let id = doc_id.or(self.active_doc)?;
            if id == DETACHED_DOC_ID {
                &mut self.detached_dom
            } else {
                &mut self.child_frames.get_mut(&id)?.dom
            }
        };
        Some((dom, &mut self.dom_mutated, &self.limits, has_frames))
    }

    pub(crate) fn with_dom_index_if_ready<R>(
        &mut self,
        doc_id: Option<u32>,
        f: impl FnOnce(&SlabDom, &DomLookupIndex) -> R,
    ) -> Option<R> {
        let doc_gen = doc_id.and_then(|id| self.child_frames.get(&id).map(|c| c.generation));
        let index = self.dom_indices.entry(doc_id).or_default();
        index
            .prepare_query(&mut self.dom, doc_gen)
            .then(|| f(&self.dom, index))
    }

    /// Return the active document's own URL (`about:srcdoc`, `about:blank`, child URL, or root URL).
    pub(crate) fn active_document_url(&self) -> Option<&str> {
        if let Some(doc_id) = self.active_doc
            && let Some(child) = self.child_frames.get(&doc_id)
            && !child.url.is_empty()
        {
            return Some(child.url.as_str());
        }
        self.base_url.as_deref()
    }

    /// Return the base URL used for relative URL resolution and origin inheritance for `doc_id`.
    pub(crate) fn document_base_url_for(&self, doc_id: Option<u32>) -> Option<&str> {
        if let Some(id) = doc_id
            && let Some(child) = self.child_frames.get(&id)
        {
            if !child.url.is_empty() && child.url != "about:blank" && child.url != "about:srcdoc" {
                return Some(child.url.as_str());
            }
            if let Some(ref inherited) = child.inherited_origin_url
                && !inherited.is_empty()
            {
                return Some(inherited.as_str());
            }
        }
        self.base_url.as_deref()
    }

    /// Return the serialized origin of the currently executing document.
    pub(crate) fn active_document_origin(&self) -> String {
        self.document_origin_for(self.active_doc)
    }

    /// Populate `cached_origin` for the active document and return `true` when populated.
    pub(crate) fn ensure_cached_origin(&mut self) -> bool {
        let Some(url_hit) = self
            .document_base_url_for(self.active_doc)
            .map(|url| self.cached_origin.as_ref().is_some_and(|(cu, _)| cu == url))
        else {
            return false;
        };
        if !url_hit {
            let Some(url_owned) = self
                .document_base_url_for(self.active_doc)
                .map(str::to_owned)
            else {
                return false;
            };
            let parsed = super::dom_bridge_doc::origin_from_url_str(Some(&url_owned));
            self.cached_origin = Some((url_owned, parsed));
        }
        true
    }

    /// Look up the active document's storage map without re-parsing the URL or allocating on hit.
    pub(crate) fn storage_map_ref(&mut self, is_local: bool) -> Option<&HashMap<String, String>> {
        let has_cached = self.ensure_cached_origin();
        let origin = if has_cached {
            self.cached_origin
                .as_ref()
                .map_or("null", |(_, o)| o.as_str())
        } else {
            "null"
        };
        if is_local {
            self.local_storage_by_origin.get(origin)
        } else {
            self.session_storage_by_origin.get(origin)
        }
    }

    /// Mutate the active document's storage map using the cached origin without re-parsing the URL.
    pub(crate) fn with_storage_map_mut<R>(
        &mut self,
        is_local: bool,
        f: impl FnOnce(&mut HashMap<String, String>) -> R,
    ) -> R {
        let has_cached = self.ensure_cached_origin();
        let origin = if has_cached {
            self.cached_origin
                .as_ref()
                .map_or("null", |(_, o)| o.as_str())
        } else {
            "null"
        };
        let by_origin = if is_local {
            &mut self.local_storage_by_origin
        } else {
            &mut self.session_storage_by_origin
        };
        if let Some(map) = by_origin.get_mut(origin) {
            return f(map);
        }
        let map = by_origin.entry(origin.to_owned()).or_default();
        f(map)
    }

    /// Return `true` when `doc_a` and `doc_b` are same-origin per the HTML standard.
    ///
    /// Sandboxed documents have unique opaque origins and are never same-origin with another
    /// document. Unsandboxed `about:blank` / `about:srcdoc` documents inherit their creator's
    /// origin by identity even when the creator itself has an opaque origin.
    pub(crate) fn is_same_origin_docs(&self, doc_a: Option<u32>, doc_b: Option<u32>) -> bool {
        if doc_a == doc_b {
            return true;
        }
        if self.is_opaque_doc(doc_a) || self.is_opaque_doc(doc_b) {
            return false;
        }
        let oa = self.document_origin_for(doc_a);
        let ob = self.document_origin_for(doc_b);
        if oa != "null" && ob != "null" {
            return oa == ob;
        }
        let is_inherited = |doc: Option<u32>| {
            doc.is_none()
                || doc
                    .and_then(|id| self.child_frames.get(&id))
                    .is_none_or(|c| {
                        c.url.is_empty()
                            || c.url.eq_ignore_ascii_case("about:blank")
                            || c.url.eq_ignore_ascii_case("about:srcdoc")
                            || c.url
                                .get(..5)
                                .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
                    })
        };
        oa == "null" && ob == "null" && is_inherited(doc_a) && is_inherited(doc_b)
    }

    /// Return `true` when the currently active document has a sandboxed opaque origin.
    pub(crate) fn active_doc_is_opaque(&self) -> bool {
        self.is_opaque_doc(self.active_doc)
    }

    /// Return `true` when a document in this agent has an `<iframe>` with a browsing context.
    ///
    /// Cross-origin iframes have a frame tree node and no `child_frames` entry.
    pub(crate) fn has_iframes(&self) -> bool {
        !self.child_frames.is_empty() || self.frame_tree.has_attached_children()
    }

    /// Return `true` when `doc_id` has a sandboxed opaque origin.
    ///
    /// A sandboxed iframe can be the primary document (`None`) of its own agent. The frame tree
    /// then holds the flag, because `child_frames` lists only non-primary documents.
    pub(crate) fn is_opaque_doc(&self, doc_id: Option<u32>) -> bool {
        match doc_id {
            Some(DETACHED_DOC_ID) => {
                self.active_doc != Some(DETACHED_DOC_ID) || self.detached_opaque
            }
            Some(id) => self.child_frames.get(&id).is_some_and(|c| c.opaque_origin),
            None => self
                .frame_tree
                .frame_id_for_doc(None)
                .and_then(|fid| self.frame_tree.node(fid))
                .is_some_and(|node| node.parent.is_some() && node.opaque_origin),
        }
    }

    /// Check the RFC 9111 GET HTTP cache for this request; on miss, allocate a unique
    /// `request_id` and push an un-deduplicated [`JsPendingFetch`] for host fulfillment.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lookup_or_record_fetch(
        &mut self,
        raw_url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        credentials: WireCredentialsMode,
        timeout_ms: Option<u32>,
        cache_mode: FetchCacheMode,
    ) -> Result<JsFetchResponse, u64> {
        let base_url = self.document_base_url_for(self.active_doc);
        let req_origin = self.active_document_origin();
        match self.fetch_cache.resolve_or_build_pending(
            base_url,
            &req_origin,
            raw_url,
            method,
            headers,
            body,
            credentials,
            timeout_ms,
            cache_mode,
        ) {
            Ok(resp) => Ok(resp),
            Err(pending) => {
                let id = pending.request_id;
                self.pending_fetches.push(*pending);
                Err(id)
            }
        }
    }

    /// Consume a delivered response by its unique `request_id` and mark it for eviction.
    pub(crate) fn take_fetch_response_by_id(&mut self, request_id: u64) -> Option<JsFetchResponse> {
        let resp = self.fetch_cache.take_by_id(request_id)?;
        self.settled_fetch_ids.push(request_id);
        Some(resp)
    }
}

/// Shared handle to [`DomBridgeState`] stored in `Vm` host state.
#[derive(Clone)]
pub(crate) struct BridgeData {
    inner: Rc<RefCell<DomBridgeState>>,
}

impl BridgeData {
    /// Wrap a shared `DomBridgeState` handle.
    pub fn new(inner: Rc<RefCell<DomBridgeState>>) -> Self {
        Self { inner }
    }
}

/// Borrow [`DomBridgeState`] mutably for a short synchronous operation.
///
/// The document of the current realm is the active document while `f` runs.
pub fn with_bridge<R>(vm: &Vm, f: impl FnOnce(&mut DomBridgeState) -> R) -> EcmaResult<R> {
    with_bridge_in_realm(vm, vm.current_realm(), f)
}

/// Borrow [`DomBridgeState`] mutably with the document of `realm` active.
pub(crate) fn with_bridge_in_realm<R>(
    vm: &Vm,
    realm: ecmar::RealmId,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    let data = get_vm_data::<BridgeData>(vm)
        .ok_or_else(|| EcmaError::TypeError("DOM bridge not initialized".into()))?;
    let mut guard = data
        .inner
        .try_borrow_mut()
        .map_err(|_| EcmaError::TypeError("DOM bridge re-entrancy error".into()))?;
    crate::js::realm_document::activate_realm_document(vm, realm, &mut guard);
    Ok(f(&mut guard))
}

/// Enforce the configured maximum string byte length.
pub(crate) fn check_string_limit(value: &str, max_bytes: usize, label: &str) -> EcmaResult<()> {
    if value.len() > max_bytes {
        return Err(range_error(&format!(
            "{label} exceeded maximum length of {max_bytes} bytes"
        )));
    }
    Ok(())
}

/// Convert argument `idx` to a string (empty when omitted).
#[must_use]
pub(crate) fn read_str_arg(vm: &mut Vm, args: &[JsValue], idx: usize) -> String {
    arg_str(vm, args, idx)
}

pub(super) fn alloc_dom_node(
    vm: &mut Vm,
    doc_id: Option<u32>,
    kind: NodeKind,
    limit_msg: &'static str,
) -> EcmaResult<JsValue> {
    if !ensure_dom_node_budget(vm, doc_id, 1)? {
        return Err(range_error(limit_msg));
    }
    let handle = with_bridge(vm, |state| {
        let Some((dom, mutated, _, _)) = state.target_dom_mut_parts(doc_id) else {
            return Err(EcmaError::TypeError("detached iframe document".into()));
        };
        let slot = dom.alloc_slot(kind, Vec::new());
        let generation = dom.get(slot).map_or(0, |node| node.generation);
        *mutated = true;
        Ok(ElementHandle {
            slot,
            generation,
            doc_id,
        })
    })??;
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}

/// Promote or merge tree-group lifetimes for nodes inserted into `parent`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_inserted_wrapper_lifetimes(
    vm: &mut Vm,
    parent: &ElementHandle,
    moved: &[ElementHandle],
    parent_connected: bool,
    is_single_leaf: bool,
    merge_ctx: Option<crate::js::ecmar_rt::MergeDetachedCtx>,
    source_fragment: Option<(u32, u32)>,
) {
    if parent_connected {
        if is_single_leaf && let Some(h) = moved.first() {
            let key = (h.doc_id, h.slot, h.generation);
            if let PromoteOutcome::Detach(wrapper) =
                crate::js::ecmar_rt::promote_cached_wrapper_in_place(vm, key)
            {
                crate::js::ecmar_rt::detach_wrapper_from_tree_group(vm, wrapper);
                crate::js::ecmar_rt::remove_tree_group_entry(vm, h.doc_id, h.slot, h.generation);
            }
            return;
        }
        let slots: Vec<u32> = moved.iter().map(|h| h.slot).collect();
        promote_subtree_wrappers(vm, parent.doc_id, &slots, source_fragment);
        return;
    }
    if let Some(ctx) = merge_ctx {
        crate::js::ecmar_rt::merge_detached_tree_groups_with_ctx(
            vm,
            parent.doc_id,
            moved,
            is_single_leaf,
            ctx,
        );
    } else {
        crate::js::ecmar_rt::merge_detached_tree_groups(
            vm,
            parent.doc_id,
            parent.slot,
            moved,
            is_single_leaf,
        );
    }
}

pub(super) use super::dom_bridge_query::{
    document_get_element_by_id, document_query_selector, wrap_opt_element,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::js::dom_node_budget::reclaim_dead_detached_dom_nodes;

    #[test]
    fn elapsed_ms_uses_deterministic_virtual_clock_when_active() {
        let dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut state = DomBridgeState::new(
            dom,
            JsLimits::default(),
            None,
            FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        );
        state.set_virtual_elapsed_ms(Some(0.0));
        assert!((state.elapsed_ms() - 0.0).abs() <= f64::EPSILON);

        state.advance_virtual_ms(16.0);
        assert!((state.elapsed_ms() - 16.0).abs() <= f64::EPSILON);

        state.advance_virtual_ms(34.5);
        assert!((state.elapsed_ms() - 50.5).abs() <= f64::EPSILON);

        // Negative or non-finite deltas never move the virtual clock backwards.
        state.advance_virtual_ms(-10.0);
        state.advance_virtual_ms(f64::NAN);
        assert!((state.elapsed_ms() - 50.5).abs() <= f64::EPSILON);

        state.set_virtual_elapsed_ms(None);
        assert!(state.elapsed_ms() >= 0.0);
    }

    fn read_rss_kb() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let resident_pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(resident_pages.saturating_mul(4))
    }

    #[test]
    fn create_and_drop_million_elements_reclaims_live_nodes() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits {
            max_loop_iterations: 20_000_000,
            max_created_elements: 4_096,
            hard_turn_ceiling_ms: 120_000,
            ..JsLimits::default()
        };
        let rss_before = read_rss_kb();
        let outcome = realm
            .eval_script(
                &mut dom,
                "for (let i = 0; i < 1000000; i++) { document.createElement('i'); }",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("creating and dropping 1,000,000 elements must succeed");
        let rss_after = read_rss_kb();
        eprintln!(
            "1M createElement: live_nodes={}, rss_before_kb={:?}, rss_after_kb={:?}",
            dom.len(),
            rss_before,
            rss_after
        );
        assert!(outcome.console_errors.is_empty());
        assert!(
            dom.len() < 50_000,
            "expected live node count < 50_000, got {}",
            dom.len()
        );
    }

    #[test]
    fn holding_more_than_max_live_elements_throws_range_error() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits {
            max_created_elements: 500,
            ..JsLimits::default()
        };
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                window._kept = [];
                window._err = '';
                try {
                    for (let i = 0; i < 600; i++) {
                        window._kept.push(document.createElement('div'));
                    }
                } catch (e) {
                    window._err = String(e);
                }
                console.log(window._err);
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("script should catch RangeError");
        assert!(
            outcome
                .console_logs
                .iter()
                .any(|m| m.contains("createElement limit exceeded")),
            "expected createElement limit exceeded, got {:?}",
            outcome.console_logs
        );
    }

    #[test]
    fn expando_on_connected_element_survives_gc() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                let d = document.createElement('div');
                d.x = 42;
                document.body.appendChild(d);
                d = null;
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("append element with expando");
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        let outcome = realm
            .eval_script(
                &mut dom,
                "console.log(document.body.lastChild.x);",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("read expando after GC");
        assert_eq!(outcome.console_logs, vec!["42"]);
    }

    #[test]
    fn expando_on_child_of_live_detached_parent_survives_gc() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                window._p = document.createElement('div');
                let c = document.createElement('span');
                c.x = 7;
                window._p.appendChild(c);
                c = null;
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("attach child with expando to detached parent");
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        let outcome = realm
            .eval_script(
                &mut dom,
                "console.log(window._p.firstChild.x);",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("read child expando after GC");
        assert_eq!(outcome.console_logs, vec!["7"]);
    }

    #[test]
    fn expando_on_detached_shadow_query_child_survives_gc() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                window._host = document.createElement('div');
                window._shadow = window._host.attachShadow({ mode: 'open' });
                window._shadow.innerHTML = '<div id="wrap"><span id="inner"></span></div>';
                let el = window._shadow.querySelector('#inner');
                el.component = function () { return 42; };
                el = null;
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("attach expando to queried detached shadow child");
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        let outcome = realm
            .eval_script(
                &mut dom,
                "console.log(window._shadow.querySelector('#inner').component());",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("read shadow child expando after GC");
        assert_eq!(outcome.console_logs, vec!["42"]);
    }

    #[test]
    fn expando_on_demoted_removed_subtree_child_survives_gc() {
        use crate::js::realm::FrameJsRealm;

        let mut dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let limits = JsLimits::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                const p = document.createElement('div');
                const c = document.createElement('span');
                c.component = function () { return 99; };
                p.appendChild(c);
                document.body.appendChild(p);
                window._removed = document.body.removeChild(p);
                "#,
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("remove connected subtree with child expando");
        if let Some(r) = realm.realm.as_mut() {
            let _ = r.collect_garbage();
            reclaim_dead_detached_dom_nodes(r.vm_mut());
        }
        let outcome = realm
            .eval_script(
                &mut dom,
                "console.log(window._removed.firstChild.component());",
                limits,
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("read removed subtree child expando after GC");
        assert_eq!(outcome.console_logs, vec!["99"]);
    }
}
