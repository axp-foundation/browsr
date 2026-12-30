//! Renderer process selection for documents opened by [`MultiProcessEngine`].
//!
//! The host fetches a document first and then commits it in the process that owns the
//! final URL. A redirect to another origin therefore never reaches the old origin's process.

use std::collections::HashSet;
use std::sync::Arc;

use browsr_ipc::WireNavigation;
use tokio::sync::watch;

use crate::adapter::{EngineAdapter as _, NavigatedState};
use crate::error::HostError;
use crate::multi_process_adapter::{FrameRoute, MultiProcessEngine, site_key_for_url};
use crate::process_pool::{ProcessSlotId, SiteInstanceKey};
use crate::socket_adapter::FetchedDocument;
use crate::spawn::ChildExitStatus;
use crate::supervisor::SupervisedRenderer;

/// Renderer process that a pending navigation keeps alive until it commits or is dropped.
struct SlotLease {
    slot_id: ProcessSlotId,
    renderer: Arc<SupervisedRenderer>,
    _pin: Arc<()>,
}

/// Root frame whose renderer process ended without a request from the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RendererCrash {
    /// Tab that shows the frame.
    pub tab_id: u64,
    /// Host frame ID.
    pub frame_id: u64,
    /// Exit status of the process, when the OS reported one.
    pub exit_status: Option<ChildExitStatus>,
}

impl MultiProcessEngine {
    /// Open `request` in a new root frame.
    ///
    /// Returns `Ok(None)` when `cancel` becomes `true` during the network fetch.
    pub(crate) async fn open_document(
        &self,
        tab_id: u64,
        profile_id: &str,
        request: &WireNavigation,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let lease = self
            .resolve_or_spawn_slot(site_key_for_url(profile_id, &request.url)?)
            .await?;
        let mut doc = match lease.renderer.fetch_document(request, cancel).await {
            Ok(Some(doc)) => doc,
            other => {
                self.release_lease(lease).await;
                return other.map(|_| None);
            }
        };
        let lease = self
            .lease_for_final_url(lease, profile_id, &doc.url)
            .await?;
        self.apply_window_context(tab_id, &mut doc).await;
        let nav = match lease.renderer.commit_document(tab_id, None, doc).await {
            Ok(nav) => nav,
            Err(err) => {
                self.release_lease(lease).await;
                return Err(err);
            }
        };
        let frame_id = {
            let mut state = self.state.lock().await;
            let frame_id = state.alloc_frame_id();
            state.policy.bind_frame(lease.slot_id, frame_id)?;
            state.frame_slots.insert(frame_id, lease.slot_id);
            state.frame_routes.insert(
                frame_id,
                FrameRoute::new(tab_id, nav.frame_id, Arc::clone(&lease.renderer)),
            );
            frame_id
        };
        Ok(Some(NavigatedState { frame_id, ..nav }))
    }

    /// Tell `doc` which window opened its tab, unless an opener policy cuts the link.
    async fn apply_window_context(&self, tab_id: u64, doc: &mut FetchedDocument) {
        let mut state = self.state.lock().await;
        doc.headers.source.window =
            state
                .windows
                .commit(tab_id, &doc.url, &doc.headers.opener_policy);
    }

    /// Load `request` in `frame_id`, moving it to another process when the origin changes.
    ///
    /// Returns `Ok(None)` when `cancel` becomes `true` during the network fetch. The frame
    /// keeps its current document in that case.
    pub(crate) async fn navigate_document(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        request: &WireNavigation,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let (old_slot, route) = self.route_for_frame(frame_id).await?;
        self.check_frame_profile(old_slot, frame_id, profile_id)
            .await?;

        let fetch_lease = if route.renderer.is_alive().await {
            None
        } else {
            let key = site_key_for_url(profile_id, &request.url)?;
            Some(self.resolve_or_spawn_slot(key).await?)
        };
        let fetcher = fetch_lease
            .as_ref()
            .map_or(&route.renderer, |lease| &lease.renderer);
        let fetched = fetcher.fetch_document(request, cancel).await;
        let mut doc = match fetched {
            Ok(Some(doc)) => doc,
            other => {
                if let Some(lease) = fetch_lease {
                    self.release_lease(lease).await;
                }
                return other.map(|_| None);
            }
        };
        let lease = match fetch_lease {
            Some(lease) => {
                self.lease_for_final_url(lease, profile_id, &doc.url)
                    .await?
            }
            None => {
                self.resolve_or_spawn_slot(site_key_for_url(profile_id, &doc.url)?)
                    .await?
            }
        };

        self.apply_window_context(tab_id, &mut doc).await;
        if Arc::ptr_eq(&lease.renderer, &route.renderer) {
            let nav = lease
                .renderer
                .commit_document(tab_id, Some(route.child_frame_id), doc)
                .await?;
            return Ok(Some(NavigatedState { frame_id, ..nav }));
        }
        let nav = match lease.renderer.commit_document(tab_id, None, doc).await {
            Ok(nav) => nav,
            Err(err) => {
                self.release_lease(lease).await;
                return Err(err);
            }
        };
        {
            let mut state = self.state.lock().await;
            state
                .policy
                .rebind_frame(old_slot, lease.slot_id, frame_id)?;
            state.frame_slots.insert(frame_id, lease.slot_id);
            state.frame_routes.insert(
                frame_id,
                FrameRoute::new(tab_id, nav.frame_id, Arc::clone(&lease.renderer)),
            );
        }
        self.discard_old_document(tab_id, old_slot, &route.renderer)
            .await;
        Ok(Some(NavigatedState { frame_id, ..nav }))
    }

    /// Return each frame whose renderer process ended since the last call.
    ///
    /// A frame is reported once. Navigating the frame starts a new process for it.
    pub async fn take_crashed_frames(&self) -> Vec<RendererCrash> {
        let routes: Vec<(u64, FrameRoute)> = {
            let state = self.state.lock().await;
            state
                .frame_routes
                .iter()
                .filter(|(_, route)| !route.crash_reported)
                .map(|(&frame_id, route)| (frame_id, route.clone()))
                .collect()
        };
        let mut crashes = Vec::new();
        for (frame_id, route) in routes {
            if route.renderer.is_alive().await {
                continue;
            }
            let exit_status = route.renderer.last_exit_status().await;
            let mut state = self.state.lock().await;
            let Some(current) = state.frame_routes.get_mut(&frame_id) else {
                continue;
            };
            if current.crash_reported || !Arc::ptr_eq(&current.renderer, &route.renderer) {
                continue;
            }
            current.crash_reported = true;
            crashes.push(RendererCrash {
                tab_id: route.tab_id,
                frame_id,
                exit_status,
            });
        }
        crashes.sort_by_key(|crash| crash.frame_id);
        crashes
    }

    async fn check_frame_profile(
        &self,
        slot_id: ProcessSlotId,
        frame_id: u64,
        profile_id: &str,
    ) -> Result<(), HostError> {
        let state = self.state.lock().await;
        match state.policy.site_instance(slot_id) {
            Some(key) if key.profile_id != profile_id => {
                Err(HostError::SiteIsolationViolation(format!(
                    "frame {frame_id} belongs to profile `{}` and cannot navigate in profile `{profile_id}`",
                    key.profile_id
                )))
            }
            _ => Ok(()),
        }
    }

    /// Replace `lease` when a redirect left the origin it was created for.
    async fn lease_for_final_url(
        &self,
        lease: SlotLease,
        profile_id: &str,
        final_url: &str,
    ) -> Result<SlotLease, HostError> {
        let key = site_key_for_url(profile_id, final_url)?;
        let same_site = {
            let state = self.state.lock().await;
            state.policy.site_instance(lease.slot_id) == Some(&key)
        };
        if same_site {
            return Ok(lease);
        }
        let next = self.resolve_or_spawn_slot(key).await;
        self.release_lease(lease).await;
        next
    }

    async fn resolve_or_spawn_slot(&self, key: SiteInstanceKey) -> Result<SlotLease, HostError> {
        let (slot_id, pin, existing, control_gen) = {
            let mut state = self.state.lock().await;
            let slot_id = state.pool.allocate_or_reuse(key.clone())?;
            if state.policy.site_instance(slot_id) != Some(&key) {
                state.policy.bind_process(slot_id, key.clone());
            }
            let pin = Arc::clone(state.pins.entry(slot_id).or_default());
            let existing = state.processes.get(&slot_id).cloned();
            (slot_id, pin, existing, state.live_control_generation)
        };
        let dead_prev = match existing {
            Some(renderer) if renderer.is_alive().await => {
                return Ok(SlotLease {
                    slot_id,
                    renderer,
                    _pin: pin,
                });
            }
            other => other,
        };
        let spawned = match Box::pin(self.spawn_renderer(&key, control_gen)).await {
            Ok(renderer) => Arc::new(renderer),
            Err(err) => {
                drop(pin);
                self.reclaim_unused_slot(slot_id).await;
                return Err(err);
            }
        };
        let (renderer, duplicate) = {
            let mut state = self.state.lock().await;
            match state.processes.get(&slot_id) {
                Some(current)
                    if !dead_prev
                        .as_ref()
                        .is_some_and(|dead| Arc::ptr_eq(current, dead)) =>
                {
                    (Arc::clone(current), Some(spawned))
                }
                _ => {
                    state.processes.insert(slot_id, Arc::clone(&spawned));
                    (spawned, None)
                }
            }
        };
        if let Some(extra) = duplicate {
            let _ = extra.terminate_child().await;
        }
        self.sync_page_size(&renderer).await;
        Ok(SlotLease {
            slot_id,
            renderer,
            _pin: pin,
        })
    }

    /// Give a new process the page size, also when the size changes in the meantime.
    async fn sync_page_size(&self, renderer: &SupervisedRenderer) {
        let mut sent = None;
        loop {
            let current = self.state.lock().await.page_size;
            let Some((width, height)) = current.filter(|_| current != sent) else {
                return;
            };
            // The next command to a dead process reports its error.
            let _ = renderer.set_page_size(width, height).await;
            sent = current;
        }
    }

    async fn spawn_renderer(
        &self,
        key: &SiteInstanceKey,
        control_gen: u64,
    ) -> Result<SupervisedRenderer, HostError> {
        let ctx = self.profiles.get_or_open(&key.profile_id)?;
        let renderer = SupervisedRenderer::start_with_storage(
            self.config.clone(),
            Arc::clone(&ctx.cookie_jar),
            key.profile_id.as_str(),
            ctx.web_storage.clone(),
        )
        .await?;
        if control_gen > 0 {
            renderer.push_control_generation(control_gen).await?;
        }
        Ok(renderer)
    }

    async fn release_lease(&self, lease: SlotLease) {
        let slot_id = lease.slot_id;
        drop(lease);
        self.reclaim_unused_slot(slot_id).await;
    }

    /// Close `tab_id` in the process it left and end that process when nothing else uses it.
    async fn discard_old_document(
        &self,
        tab_id: u64,
        old_slot: ProcessSlotId,
        old_renderer: &SupervisedRenderer,
    ) {
        let _ = old_renderer.close(tab_id).await;
        self.reclaim_unused_slot(old_slot).await;
    }

    /// End the process of `slot_id` unless a frame or a pending navigation still uses it.
    pub(crate) async fn reclaim_unused_slot(&self, slot_id: ProcessSlotId) {
        self.reclaim_unused_slots(HashSet::from([slot_id])).await;
    }

    /// End the processes of all `slots` that no frame or pending navigation uses.
    pub(crate) async fn reclaim_unused_slots(&self, slots: HashSet<ProcessSlotId>) {
        let idle: Vec<Arc<SupervisedRenderer>> = {
            let mut state = self.state.lock().await;
            slots
                .into_iter()
                .filter_map(|slot_id| state.take_unused_slot(slot_id))
                .collect()
        };
        for renderer in idle {
            let _ = renderer.terminate_child().await;
        }
    }

    /// Poll live child processes and emit a [`crate::RendererCrashEvent`]
    /// once per affected tab when a slot exits unexpectedly.
    pub(crate) async fn poll_crashed_tabs(
        &self,
        crash_tx: &tokio::sync::mpsc::Sender<crate::RendererCrashEvent>,
    ) {
        let slots: Vec<(ProcessSlotId, Arc<SupervisedRenderer>)> = {
            let state = self.state.lock().await;
            state
                .processes
                .iter()
                .map(|(&id, r)| (id, Arc::clone(r)))
                .collect()
        };
        for (slot_id, renderer) in slots {
            if renderer.is_alive().await {
                continue;
            }
            let crashed_tabs: Vec<u64> = {
                let mut state = self.state.lock().await;
                let inner = &mut *state;
                let mut tabs = Vec::new();
                for (frame_id, &mapped_slot) in &inner.frame_slots {
                    if mapped_slot == slot_id
                        && let Some(route) = inner.frame_routes.get_mut(frame_id)
                        && !route.crash_reported
                    {
                        route.crash_reported = true;
                        tabs.push(route.tab_id);
                    }
                }
                tabs
            };
            if crashed_tabs.is_empty() {
                continue;
            }
            let exit_status = renderer.last_exit_status().await;
            let crash_count = renderer.crash_count().await;
            let can_auto_restart = renderer.can_auto_restart().await;
            for tab_id in crashed_tabs {
                let _ = crash_tx.try_send(crate::RendererCrashEvent {
                    tab_id,
                    exit_code: exit_status.and_then(|s| s.exit_code),
                    signal: exit_status.and_then(|s| s.signal),
                    crash_count,
                    can_auto_restart,
                    message: "renderer process ended unexpectedly",
                });
            }
        }
    }
}
