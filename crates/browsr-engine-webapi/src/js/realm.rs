//! Lazy persistent JavaScript realm scoped to a single frame `document_epoch`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use ecmar::Realm;

use super::realm_turn::{drain_queues, run_turn_no_timers, run_turn_with_watchdog};
use crate::dom::{NodeSlot, SlabDom};
use crate::dom_readiness::DocumentReadiness;
use crate::js::activation::UserEvent;
use crate::js::backend::{
    FarblingSeed, JsLimits, JsRunOutcome, RafMode, StoragePair, WatchdogTimer,
};
use crate::js::dom_bridge::{DomBridgeState, FetchCacheMap, dispatch_dom_content_loaded};
use crate::js::dom_constructors::advance_readiness;
use crate::js::element::ElementHandle;
use crate::js::error::WebApiError;
use crate::js::frame_tree::EngineFrameTree;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMap, ImportMapModuleLoader, ModuleFetchResponse, ScriptItem};
use crate::js::runtime::run_page_script;
use crate::js::runtime::{
    collect_script_items, drain_all_microtasks_watched, execute_script_items,
};
use crate::js::stop_timer::with_turn_stop;
use crate::js::web_apis::{
    dispatch_document_load_event, fire_load_unless_delayed, needs_script_realm,
};

/// Return whether `node` is an external `<script defer>`, which runs once parsing is done.
fn is_deferred_script(node: &NodeSlot) -> bool {
    node.attr("src").is_some() && node.attr("defer").is_some() && node.attr("async").is_none()
}

/// Lazy persistent JavaScript realm bound to a single frame `document_epoch`.
///
/// No [`ecmar::Realm`] is allocated until the first script actually runs.
/// Across turns on the same `document_epoch`, globals persist while [`SlabDom`] and
/// storage maps are swapped in for the turn and always restored before returning.
pub struct FrameJsRealm {
    document_epoch: u64,
    pub(super) realm: Option<Realm>,
    pub(super) bridge_state: Option<Rc<RefCell<DomBridgeState>>>,
    pub(super) module_loader: Option<Rc<ImportMapModuleLoader>>,
    pub(super) module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    pub(super) import_map: Arc<ImportMap>,
    pub(super) pending_child_frames: Option<HashMap<u32, ChildFrameDoc>>,
    pub(super) pending_frame_tree: Option<EngineFrameTree>,
    pub(super) pending_layout_resources: Option<crate::js::doc_layout_runtime::LayoutResources>,
    pub(super) pending_font_faces: Option<(u64, Arc<crate::font_face::FontFaceRegistry>)>,
    pub(super) pending_images: Option<(u64, crate::js::paint_bridge::OpaqueImageCache)>,
    raf_mode: RafMode,
    /// Deterministic `(profile_id, eTLD+1)` noise seed ready for canvas/audio/font farbling consumers.
    farbling_seed: Option<FarblingSeed>,
    /// Committed document URL at realm creation, used to enforce same-origin updates.
    pub(super) origin_url: Option<String>,
    /// URL updated by same-document `history.pushState` / `replaceState` / hash changes within this epoch.
    pub(super) pushed_url: Option<String>,
    /// Deferred IndexedDB seed snapshot applied before the first script runs in this epoch.
    pub(super) pending_idb_seed: Option<Vec<browsr_proto::WireIdbDbSeed>>,
    /// Time of a user activation that came before the realm had a script context.
    pub(super) pending_activation_ms: Option<u64>,
    /// Element that got the focus before the realm had a script context.
    pub(super) pending_focus: Option<crate::js::element::ElementHandle>,
    /// Inbound WebSocket/realtime events queued to deliver on the next `tick_frame_with_raf`.
    /// Queued realtime events awaiting delivery on the next turn.
    pub pending_realtime_events: Vec<crate::js::realtime::RealtimeEvent>,
}

impl fmt::Debug for FrameJsRealm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameJsRealm")
            .field("document_epoch", &self.document_epoch)
            .field("initialized", &self.realm.is_some())
            .field("raf_mode", &self.raf_mode)
            .field("farbling_seed", &self.farbling_seed)
            .finish()
    }
}

#[cfg(debug_assertions)]
impl Drop for FrameJsRealm {
    fn drop(&mut self) {
        if let Some(realm) = self.realm.as_mut() {
            crate::js::iframe_leak_check::check_removed_iframe_leaks(realm);
        }
    }
}

impl FrameJsRealm {
    /// Create a new uninitialized realm for `document_epoch` with zero JS heap allocation.
    #[must_use]
    pub fn new(document_epoch: u64) -> Self {
        Self {
            document_epoch,
            realm: None,
            bridge_state: None,
            module_loader: None,
            module_sources: Arc::new(HashMap::new()),
            import_map: Arc::new(ImportMap::new()),
            pending_child_frames: None,
            pending_frame_tree: None,
            pending_layout_resources: None,
            pending_font_faces: None,
            pending_images: None,
            raf_mode: RafMode::default(),
            farbling_seed: None,
            origin_url: None,
            pushed_url: None,
            pending_idb_seed: None,
            pending_activation_ms: None,
            pending_focus: None,
            pending_realtime_events: Vec::new(),
        }
    }

    /// Replace the pre-fetched external ES module sources available to this realm.
    pub fn set_module_sources(&mut self, sources: Arc<HashMap<String, ModuleFetchResponse>>) {
        self.module_sources = sources;
    }

    /// Replace the document [`ImportMap`] available to this realm's module loader.
    pub fn set_import_map(&mut self, import_map: Arc<ImportMap>) {
        self.import_map = import_map;
    }

    /// Update the image and `@font-face` snapshot used by script-driven layout queries.
    pub fn set_layout_resources(
        &mut self,
        resources: crate::js::doc_layout_runtime::LayoutResources,
    ) {
        if let Some(bridge) = self.bridge_state.as_ref()
            && let Ok(mut st) = bridge.try_borrow_mut()
        {
            st.layout_resources = resources;
            return;
        }
        self.pending_layout_resources = Some(resources);
    }

    /// Export a fresh top-document layout snapshot if script layout recomputed during this turn.
    pub(super) fn take_shared_layout(
        &mut self,
        dom: &crate::dom::SlabDom,
    ) -> Option<crate::js::doc_layout_runtime::SharedLayoutSnapshot> {
        let realm = self.realm.as_mut()?;
        crate::js::doc_layout_runtime::take_top_doc_shared_layout(realm.vm_mut(), dom)
    }

    /// Return whether an [`ecmar::Realm`] has been allocated for this epoch.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.realm.is_some()
    }

    /// Return the `document_epoch` currently associated with this realm.
    #[must_use]
    pub fn document_epoch(&self) -> u64 {
        self.document_epoch
    }

    /// Configure the `requestAnimationFrame` draining mode for subsequent turns.
    pub fn set_raf_mode(&mut self, mode: RafMode) {
        self.raf_mode = mode;
    }

    /// Return the active `requestAnimationFrame` draining mode.
    #[must_use]
    pub fn raf_mode(&self) -> RafMode {
        self.raf_mode
    }

    /// Attach a deterministic farbling seed for this realm.
    pub fn set_farbling_seed(&mut self, seed: FarblingSeed) {
        self.farbling_seed = Some(seed);
    }

    /// Return the configured farbling seed, if any.
    #[must_use]
    pub fn farbling_seed(&self) -> Option<FarblingSeed> {
        self.farbling_seed
    }

    /// Drop any live JS realm and bridge state and bind this realm to `new_epoch`.
    pub fn reset_for_epoch(&mut self, new_epoch: u64) {
        self.realm = None;
        self.bridge_state = None;
        self.module_loader = None;
        self.module_sources = Arc::new(HashMap::new());
        self.import_map = Arc::new(ImportMap::new());
        self.pending_child_frames = None;
        self.pending_frame_tree = None;
        self.pending_font_faces = None;
        self.pending_images = None;
        self.origin_url = None;
        self.pushed_url = None;
        self.document_epoch = new_epoch;
    }

    /// Execute all inline and pre-fetched module scripts inside `dom` and keep the realm alive.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_document_scripts(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        max_timer_delay_ms: Option<u64>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, WebApiError> {
        let (outcome, err) = self.eval_document_scripts_partial(
            dom,
            limits,
            base_url,
            max_timer_delay_ms,
            false,
            storage,
            fetch_cache,
        );
        match err {
            Some(error) => Err(error),
            None => Ok(outcome),
        }
    }

    /// Execute document scripts in this persistent realm, returning partial side effects on error.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_document_scripts_partial(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        max_timer_delay_ms: Option<u64>,
        skip_modules: bool,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<WebApiError>) {
        let mut items = collect_script_items(dom);
        if skip_modules {
            items.retain(|item| {
                !matches!(
                    item,
                    ScriptItem::Module(_) | ScriptItem::ExternalModule { .. }
                )
            });
        }
        if items.is_empty() && !needs_script_realm(dom) {
            return (JsRunOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        dom.readiness = DocumentReadiness::Loading;

        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }

        let (Some(shared), Some(realm), Some(loader)) = (
            self.bridge_state.as_ref(),
            self.realm.as_mut(),
            self.module_loader.as_ref(),
        ) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(WebApiError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let mut scripts_executed = 0usize;
        let turn_res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            let _ = crate::js::dom_constructors::begin_document_load(vm, None);
            shared
                .borrow_mut()
                .doc_meta
                .ready_states
                .insert(None, "loading");
            let exec_res = execute_script_items(
                &items,
                loader,
                base_url,
                shared,
                vm,
                &watchdog,
                &mut scripts_executed,
            )
            .and_then(|()| {
                watchdog.check()?;
                dispatch_dom_content_loaded(vm, None)
                    .map_err(|js_err| WebApiError::Script(js_err.to_string()))?;
                drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
                watchdog.check()?;
                fire_load_unless_delayed(vm)
                    .map_err(|js_err| WebApiError::Script(js_err.to_string()))?;
                drain_queues(
                    shared,
                    vm,
                    effective_raf_mode,
                    max_timer_delay_ms,
                    &watchdog,
                )
            });
            shared
                .borrow_mut()
                .doc_meta
                .ready_states
                .insert(None, "complete");
            exec_res
        });

        match self.take_turn_outcome(dom, &mut storage, scripts_executed, false) {
            Ok(outcome) => (outcome, turn_res.err()),
            Err(err) => (JsRunOutcome::default(), Some(turn_res.err().unwrap_or(err))),
        }
    }

    /// Dispatch `<body onload="...">` (if present) and `window` `load` listeners in this realm.
    pub fn dispatch_load_event(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, WebApiError> {
        if self.realm.is_none() {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;
        self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(WebApiError::Script(
                "JS realm failed to initialize".to_owned(),
            ));
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let turn_res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            dispatch_document_load_event(vm)
                .map_err(|js_err| WebApiError::Script(js_err.to_string()))
                .and_then(|()| drain_queues(shared, vm, effective_raf_mode, None, &watchdog))
        });
        let outcome = self.take_turn_outcome(dom, &mut storage, 0, false)?;
        turn_res?;
        Ok(outcome)
    }

    /// Deliver `event` to `target` inside this persistent realm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_user_event(
        &mut self,
        dom: &mut SlabDom,
        target: ElementHandle,
        event: &UserEvent,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, WebApiError> {
        let needs_realm = self.realm.is_none();
        if needs_realm && target.doc_id.is_none() && !event.needs_realm(dom, target.slot) {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;

        if needs_realm {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)?;
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;
        }

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(WebApiError::Script(
                "JS realm failed to initialize".to_owned(),
            ));
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let turn_res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            crate::js::activation::deliver(vm, target, event)
                .map_err(|js_err| WebApiError::Script(js_err.to_string()))
                .and_then(|prevented| {
                    drain_queues(shared, vm, effective_raf_mode, Some(0), &watchdog)?;
                    Ok(prevented)
                })
        });

        let default_prevented = turn_res.as_ref().copied().unwrap_or(false);
        let outcome = self.take_turn_outcome(dom, &mut storage, 0, default_prevented)?;
        turn_res?;
        Ok(outcome)
    }

    /// Evaluate `script` against `dom` inside this persistent realm.
    pub fn eval_script(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, WebApiError> {
        let (outcome, result) =
            self.eval_script_with_value(dom, script, limits, base_url, storage, fetch_cache);
        result?;
        Ok(outcome)
    }

    /// Evaluate `script` against `dom` inside this persistent realm, returning partial
    /// turn side effects alongside the stringified completion value or script error.
    pub(crate) fn eval_script_with_value(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Result<String, WebApiError>) {
        self.eval_script_with_value_opts(dom, script, limits, base_url, storage, fetch_cache, true)
    }

    /// Evaluate `script` against `dom`, optionally skipping timer/rAF draining (for external `<script>`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script_with_value_opts(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
        drain_timers_and_raf: bool,
    ) -> (JsRunOutcome, Result<String, WebApiError>) {
        self.eval_script_with_value_opts_and_current(
            dom,
            script,
            limits,
            base_url,
            storage,
            fetch_cache,
            drain_timers_and_raf,
            None,
        )
    }

    /// Evaluate `script` against `dom` with `document.currentScript` bound to `current_script`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script_with_value_opts_and_current(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
        drain_timers_and_raf: bool,
        current_script: Option<(u32, u32)>,
    ) -> (JsRunOutcome, Result<String, WebApiError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Err(err));
        }

        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Err(err));
        }

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Err(WebApiError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let prev_script = shared.try_borrow_mut().ok().and_then(|mut guard| {
            let prev = guard.current_script;
            guard.current_script =
                current_script.map(|(slot, generation)| (None, slot, generation));
            prev
        });
        let runs_after_parsing = current_script
            .and_then(|(slot, _)| {
                shared
                    .try_borrow()
                    .ok()?
                    .dom
                    .get(slot)
                    .map(is_deferred_script)
            })
            .unwrap_or(false);
        let turn_res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            if let Some((slot, generation)) = current_script {
                crate::js::dom_extras::mark_inline_script_executed(vm, None, slot, generation);
            }
            if runs_after_parsing {
                advance_readiness(vm, None, DocumentReadiness::Interactive)
                    .map_err(|e| WebApiError::Script(e.to_string()))?;
            }
            if current_script.is_some() {
                run_page_script(vm, script)?;
                run_turn_no_timers(shared, vm, "", &watchdog)
            } else if drain_timers_and_raf {
                run_turn_with_watchdog(shared, vm, script, effective_raf_mode, &watchdog)
            } else {
                run_turn_no_timers(shared, vm, script, &watchdog)
            }
        });
        if let Ok(mut guard) = shared.try_borrow_mut() {
            guard.current_script = prev_script;
        }
        let outcome =
            match self.take_turn_outcome(dom, &mut storage, usize::from(turn_res.is_ok()), false) {
                Ok(outcome) => outcome,
                Err(err) => {
                    let final_err = match turn_res {
                        Ok(_) => err,
                        Err(turn_err) => turn_err,
                    };
                    return (JsRunOutcome::default(), Err(final_err));
                }
            };
        (outcome, turn_res)
    }
}
