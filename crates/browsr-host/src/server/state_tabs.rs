//! Tab record, snapshot, dispatch-tracking, and state-notification helpers for
//! [`BrowserServerState`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use axp_core::HostStateStore;
use browsr_ipc::WirePageAttention;
use browsr_proto::{DevToolsSnapshot, DiscardBlockers, TabLifecycleState};
use browsr_store::{BrowserStore, StoredTabRecord};
use tokio::sync::Mutex;

use crate::adapter::EngineAdapter;
use crate::commands::{ClosedTabEntry, DEFAULT_WINDOW_ID, MAX_CLOSED_TABS, PresentationMode};
use crate::control::{ControlArbiter, InFlightGuard, InFlightOp, TabInFlightTracker};
use crate::crash_store::CrashStore;
use crate::downloads::DownloadManager;
use crate::error::HostError;
use crate::geolocation::PermissionPromptCoordinator;
use crate::permissions::SitePermissionBroker;
use crate::server::state::{BrowserServerState, TabRecord};
use crate::server::tab_history::TabHistoryStore;
use crate::server::tab_snapshot::TabSnapshot;

/// Generate a fresh random [`browsr_proto::SessionKey`], zeroizing the temporary buffer.
pub(super) fn generate_session_key() -> Result<browsr_proto::SessionKey, HostError> {
    use zeroize::Zeroize;
    let mut key_bytes = [0u8; 32];
    if let Err(err) = getrandom::fill(&mut key_bytes) {
        key_bytes.zeroize();
        return Err(HostError::Entropy(err.to_string()));
    }
    let session_key = browsr_proto::SessionKey::from_bytes(key_bytes);
    key_bytes.zeroize();
    Ok(session_key)
}

/// Root frame identifier of a tab without a renderer page. Engine frames start at `1`.
const NO_PAGE_FRAME_ID: u64 = 0;

impl TabRecord {
    /// Return a tab that has an address but no renderer page.
    pub(crate) fn sleeping(tab_id: u64, window_id: u64, profile_id: String, url: String) -> Self {
        Self {
            tab_id,
            window_id,
            profile_id,
            root_frame_id: NO_PAGE_FRAME_ID,
            origin_id: 0,
            document_epoch: 0,
            url,
            mutation_seq: 0,
            cursor: 0,
            viewport_rev: 0,
            arbiter: ControlArbiter::default(),
            in_flight: Arc::new(StdMutex::new(TabInFlightTracker::default())),
            surface_token: None,
            lifecycle_state: TabLifecycleState::Hibernated,
            discard_blockers: DiscardBlockers::default(),
            pinned: false,
            muted: false,
        }
    }

    /// Return `true` when the renderer holds a page for this tab.
    #[must_use]
    pub fn has_page(&self) -> bool {
        self.lifecycle_state != TabLifecycleState::Hibernated
    }

    fn to_stored(&self) -> StoredTabRecord {
        StoredTabRecord {
            tab_id: self.tab_id,
            url: self.url.clone(),
            profile_id: self.profile_id.clone(),
            mutation_seq: self.mutation_seq,
            pinned: self.pinned,
            muted: self.muted,
        }
    }
}

/// Hydrated tab collections loaded from a durable [`BrowserStore`] on startup.
pub(super) struct HydratedTabs {
    pub(super) tabs: HashMap<u64, TabRecord>,
    pub(super) snapshots: HashMap<u64, TabSnapshot>,
    pub(super) active_tab_by_window: HashMap<u64, u64>,
    pub(super) next_tab_id: u64,
    pub(super) history: TabHistoryStore,
}

/// Hydrate open tab records and derived indexes from `store`, if configured.
///
/// The renderer pages of the previous run are gone. Every saved tab therefore starts
/// hibernated and loads its address on first use.
pub(super) fn hydrate_durable_tabs(store: Option<&BrowserStore>, initial_rev: u64) -> HydratedTabs {
    let mut tabs = HashMap::new();
    let mut snapshots = HashMap::new();
    let mut active_tab_by_window = HashMap::new();
    let mut history = TabHistoryStore::default();
    let mut min_tab_id: Option<u64> = None;
    let mut max_tab_id: u64 = 0;
    let snap_rev = initial_rev.max(1);

    if let Some(store) = store {
        for stored in store.list_tabs().unwrap_or_default() {
            let tab_id = stored.tab_id;
            let record = TabRecord {
                mutation_seq: stored.mutation_seq,
                pinned: stored.pinned,
                muted: stored.muted,
                ..TabRecord::sleeping(tab_id, DEFAULT_WINDOW_ID, stored.profile_id, stored.url)
            };
            history.init_tab(tab_id, record.url.clone());
            snapshots.insert(tab_id, TabSnapshot::from_record(&record, snap_rev));
            tabs.insert(tab_id, record);
            min_tab_id = Some(min_tab_id.map_or(tab_id, |m| m.min(tab_id)));
            max_tab_id = max_tab_id.max(tab_id);
        }
    }

    let saved_active = store
        .and_then(|store| store.active_tab().ok().flatten())
        .filter(|tab_id| tabs.contains_key(tab_id));
    if let Some(active_id) = saved_active.or(min_tab_id) {
        history.set_active_tab(active_id);
        active_tab_by_window.insert(DEFAULT_WINDOW_ID, active_id);
    }

    HydratedTabs {
        tabs,
        snapshots,
        active_tab_by_window,
        next_tab_id: max_tab_id.saturating_add(1).max(1),
        history,
    }
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Insert or update a tab record and emit `summary` and `rev` notifications.
    pub async fn upsert_tab(&self, record: TabRecord) {
        let tab_id = record.tab_id;
        let window_id = record.window_id;
        let stored = record.to_stored();
        let revision = self.next_rev();
        let snapshot = TabSnapshot::from_record(&record, revision);
        {
            let mut tabs = self.tabs.lock().await;
            tabs.insert(tab_id, record);
        }
        if let Ok(mut active) = self.active_tab_by_window.lock() {
            active.entry(window_id).or_insert(tab_id);
        }
        if let Some(store) = &self.durable_store {
            let _ = store.save_tab(&stored);
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        let _ = self.with_ui_state(|ui| {
            ui.bump_view_epoch();
        });
        self.notify_tab_changed(tab_id, revision);
    }

    /// Record `tab_id` as the active tab for `window_id`, bump revision, and notify listeners.
    pub fn set_active_tab_for_window(&self, window_id: u64, tab_id: u64) -> u64 {
        if let Ok(mut active) = self.active_tab_by_window.lock() {
            active.insert(window_id, tab_id);
        }
        if let Some(store) = &self.durable_store {
            let _ = store.save_active_tab(tab_id);
        }
        let _ = self.with_ui_state(|ui| {
            ui.bump_view_epoch();
            let zoom = ui
                .tab_zoom_milli(tab_id)
                .unwrap_or(browsr_proto::DEFAULT_PAGE_ZOOM_MILLI);
            ui.set_zoom_milli(zoom);
        });
        let revision = self.next_rev();
        self.notify_tab_changed(tab_id, revision);
        self.notify_state_changed(super::state_provider::UI_URI, revision);
        revision
    }

    /// Return what the user sees of the page of `tab_id`.
    pub(crate) fn page_attention(&self, tab_id: u64) -> WirePageAttention {
        let window = self
            .with_ui_state(|ui| ui.page_window())
            .unwrap_or_default();
        if !window.visible {
            return WirePageAttention::Hidden;
        }
        let is_active = window
            .window_id
            .and_then(|id| self.active_tab_id(id))
            .is_none_or(|active| active == tab_id);
        if is_active {
            return if window.focused {
                WirePageAttention::Focused
            } else {
                WirePageAttention::Visible
            };
        }
        let is_in_split = window
            .window_id
            .and_then(|id| self.ui_split_tree_for_window(id))
            .is_some_and(|tree| tree.contains_tab(tab_id));
        if is_in_split {
            WirePageAttention::Visible
        } else {
            WirePageAttention::Hidden
        }
    }

    /// Mutate an existing tab record under the tab lock, refresh its snapshot, and emit events.
    pub async fn mutate_tab<F, R>(&self, tab_id: u64, f: F) -> Result<R, HostError>
    where
        F: FnOnce(&mut TabRecord) -> R,
    {
        let revision = self.next_rev();
        let (result, snapshot, changed_flags) = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.get_mut(&tab_id).ok_or(HostError::UnknownTab(tab_id))?;
            let flags = (tab.pinned, tab.muted);
            let result = f(tab);
            let snapshot = TabSnapshot::from_record(tab, revision);
            let changed = (flags != (tab.pinned, tab.muted)).then(|| tab.to_stored());
            (result, snapshot, changed)
        };
        if let (Some(store), Some(stored)) = (&self.durable_store, changed_flags) {
            let _ = store.save_tab(&stored);
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
        Ok(result)
    }

    /// Return a cloned `TabRecord` for `tab_id`.
    pub async fn get_tab(&self, tab_id: u64) -> Result<TabRecord, HostError> {
        self.tabs
            .lock()
            .await
            .get(&tab_id)
            .cloned()
            .ok_or(HostError::UnknownTab(tab_id))
    }

    /// Check agent dispatch under the `tabs` lock and register `op` in `in_flight` before any IPC
    /// `.await`.
    pub async fn try_begin_agent_dispatch(
        &self,
        tab_id: u64,
        expected_gen: Option<u64>,
        mut op: InFlightOp,
    ) -> Result<(TabRecord, u64, InFlightGuard), HostError> {
        let tabs = self.tabs.lock().await;
        let tab = tabs.get(&tab_id).ok_or(HostError::UnknownTab(tab_id))?;
        tab.arbiter.check_agent_dispatch(expected_gen)?;
        let control_gen = tab.arbiter.control_generation();
        op.control_generation = control_gen;
        op.document_epoch = tab.document_epoch;
        let dispatch_id = tab
            .in_flight
            .lock()
            .map_err(|_| HostError::Server("in_flight lock poisoned".to_owned()))?
            .register(op);
        let guard = InFlightGuard::new(Arc::clone(&tab.in_flight), dispatch_id);
        Ok((tab.clone(), control_gen, guard))
    }

    /// Update the watermark fields (`mutation_seq`, `cursor`) of an existing tab.
    pub async fn update_tab_watermark(
        &self,
        tab_id: u64,
        document_epoch: u64,
        mutation_seq: u64,
        cursor: Option<u64>,
    ) {
        let revision = self.next_rev();
        let snapshot = {
            let mut tabs = self.tabs.lock().await;
            let Some(tab) = tabs.get_mut(&tab_id) else {
                return;
            };
            tab.document_epoch = document_epoch;
            tab.mutation_seq = tab.mutation_seq.max(mutation_seq);
            if let Some(new_cursor) = cursor {
                tab.cursor = new_cursor;
            }
            TabSnapshot::from_record(tab, revision)
        };
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
    }

    /// Return the engine that holds the pages.
    #[must_use]
    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    /// Return a handle to the engine that a separate task can keep.
    pub(crate) fn adapter_handle(&self) -> Arc<A> {
        Arc::clone(&self.adapter)
    }

    /// End the page of the removed tab `tab_id` without waiting for it.
    pub(crate) fn end_page(&self, tab_id: u64) {
        let adapter = Arc::clone(&self.adapter);
        tokio::spawn(async move {
            if let Err(err) = adapter.close(tab_id).await {
                eprintln!("browsr: end page of tab {tab_id} failed: {err}");
            }
        });
    }

    /// Return a handle that wakes tabs without access to this state.
    pub(crate) fn tab_waker(&self) -> Option<super::tab_history::TabWaker> {
        self.tab_history.lock().ok().map(|history| history.waker())
    }

    /// Make the live loop run `tab_id` now, after input or an action reached its page.
    pub(crate) fn touch_tab(&self, tab_id: u64) {
        if let Ok(mut history) = self.tab_history.lock() {
            history.touch_tab(tab_id);
        }
    }

    /// Return the tabs that [`Self::touch_tab`] named since the last call.
    pub(crate) fn take_touched_tabs(&self) -> std::collections::HashSet<u64> {
        self.tab_history
            .lock()
            .map(|mut history| history.take_touched_tabs())
            .unwrap_or_default()
    }

    /// Remove a tab record, push it to the closed-tab ring, and emit removal events.
    pub async fn remove_tab(&self, tab_id: u64) -> bool {
        let (removed, next_in_window) = {
            let mut tabs = self.tabs.lock().await;
            let removed = tabs.remove(&tab_id);
            let next_in_window = removed.as_ref().and_then(|tab| {
                let window_id = tab.window_id;
                tabs.values()
                    .filter(|t| t.window_id == window_id)
                    .min_by_key(|t| (!t.has_page(), t.tab_id))
                    .map(|t| (window_id, t.tab_id))
            });
            (removed, next_in_window)
        };
        let Some(removed_tab) = removed else {
            return false;
        };
        let closed_entry = ClosedTabEntry {
            window_id: removed_tab.window_id,
            profile_id: removed_tab.profile_id,
            url: removed_tab.url,
            pinned: removed_tab.pinned,
            muted: removed_tab.muted,
            closed_at_millis: self.persistent_store().now_millis(),
        };
        if let Ok(mut closed) = self.closed_tabs.lock() {
            if closed.len() >= MAX_CLOSED_TABS {
                closed.pop_front();
            }
            closed.push_back(closed_entry);
        }
        if let Ok(mut active) = self.active_tab_by_window.lock()
            && active.get(&removed_tab.window_id).copied() == Some(tab_id)
        {
            if let Some((_, next_tab_id)) = next_in_window {
                active.insert(removed_tab.window_id, next_tab_id);
            } else {
                active.remove(&removed_tab.window_id);
            }
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.remove(&tab_id);
        }
        let active_for_ui = self.active_tab_id(self.ui_window_id());
        let _ = self.with_ui_state(|ui| {
            ui.bump_view_epoch();
            ui.remove_tab_zoom_milli(tab_id);
            ui.clear_split_for_tab(removed_tab.window_id, tab_id);
            let next_zoom = active_for_ui
                .and_then(|aid| ui.tab_zoom_milli(aid))
                .unwrap_or(browsr_proto::DEFAULT_PAGE_ZOOM_MILLI);
            ui.set_zoom_milli(next_zoom);
        });
        if let Ok(mut history) = self.tab_history.lock() {
            history.remove_tab(tab_id);
        }
        if let Some(store) = &self.durable_store {
            let _ = store.remove_tab(tab_id);
        }
        if let Ok(mut activation) = self.activation.lock() {
            activation.remove_frame(removed_tab.root_frame_id);
        }
        if let Ok(mut cache) = self.observation_cache.lock() {
            cache.invalidate_frame(removed_tab.root_frame_id);
        }
        self.devtools_snapshots.remove(tab_id);
        self.forget_window(tab_id).await;
        self.detach_tab_site_isolation(tab_id, removed_tab.root_frame_id);
        let revision = self.next_rev();
        if let Some(store) = self.clone_state_store() {
            for leaf in super::state_provider::TAB_LEAVES {
                store.notify_removed(
                    format!("{}{tab_id}/{leaf}", super::state_provider::TABS_URI_PREFIX),
                    revision,
                );
            }
        }
        self.notify_state_changed(super::state_provider::TABS_LIST_URI, revision);
        self.notify_state_changed(super::state_provider::UI_URI, revision);
        true
    }

    /// Emit a state-change SSE notification for `uri` on the attached `HostStateStore`
    /// Return whether a window gets the host events.
    pub(crate) fn has_window_events(&self) -> bool {
        self.host_event_tx.is_some()
    }

    /// and publish a non-blocking [`browsr_proto::HostEvent::StateChanged`] sideband event.
    pub fn notify_state_changed(&self, uri: &str, revision: u64) {
        self.domain_revs.record(uri, revision);
        self.persistent_store().record_revision(revision);
        if let Some(store) = self.clone_state_store() {
            store.notify_changed(uri.to_owned(), "application/json", revision);
        }
        if let Some(tx) = &self.host_event_tx {
            let _ = tx.try_send(browsr_proto::HostEvent::StateChanged {
                uri: uri.to_owned(),
                revision,
            });
        }
    }

    /// Return a lock-friendly snapshot of open tabs as `(tab_id, title, url)` tuples
    /// alongside the authoritative active tab ID for the primary window.
    #[must_use]
    pub fn desktop_tabs_snapshot(&self) -> (Vec<(u64, String, String)>, Option<u64>) {
        let tabs = self
            .list_snapshots()
            .into_iter()
            .map(|snap| (snap.tab_id, snap.url.clone(), snap.url))
            .collect();
        let active_tab_id = self.active_tab_id(DEFAULT_WINDOW_ID);
        (tabs, active_tab_id)
    }

    /// Subscribe to live host state-change events emitted via `Self::notify_state_changed`.
    #[must_use]
    pub fn subscribe_state_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<crate::server::domain_revs::HostStateEvent> {
        self.domain_revs.subscribe()
    }

    /// Return a sorted list of snapshots for all currently open tabs.
    #[must_use]
    pub fn list_snapshots(&self) -> Vec<TabSnapshot> {
        let Ok(snaps) = self.snapshots.lock() else {
            return Vec::new();
        };
        let mut items: Vec<TabSnapshot> = snaps.values().cloned().collect();
        items.sort_by_key(|snap| snap.tab_id);
        items
    }

    /// Return a snapshot for a single tab, if present.
    #[must_use]
    pub fn get_snapshot(&self, tab_id: u64) -> Option<TabSnapshot> {
        self.snapshots.lock().ok()?.get(&tab_id).cloned()
    }

    /// Update a tab's committed navigation state, bumping `viewport_rev` and publishing a snapshot.
    pub async fn update_tab_navigation(
        &self,
        tab_id: u64,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        url: &str,
    ) -> u64 {
        self.change_tab(tab_id, |tab| {
            tab.root_frame_id = frame_id;
            tab.origin_id = origin_id;
            tab.document_epoch = document_epoch;
            tab.url = url.to_owned();
            tab.cursor = 0;
            tab.viewport_rev = tab.viewport_rev.saturating_add(1);
            if !tab.has_page() {
                tab.lifecycle_state = TabLifecycleState::Active;
            }
        })
        .await
        .unwrap_or(0)
    }

    /// Set the address that the page of `tab_id` shows now. Return whether it is a new one.
    pub(crate) async fn update_tab_url(&self, tab_id: u64, url: &str) -> bool {
        if self
            .get_tab(tab_id)
            .await
            .map_or(true, |tab| tab.url == url)
        {
            // The entry can still be another one, which changes the Back and Forward buttons.
            self.notify_tab_changed(tab_id, self.next_rev());
            return false;
        }
        self.change_tab(tab_id, |tab| url.clone_into(&mut tab.url))
            .await
            .is_some()
    }

    /// Change the record of `tab_id` and publish it. Return the new `viewport_rev`.
    async fn change_tab(&self, tab_id: u64, change: impl FnOnce(&mut TabRecord)) -> Option<u64> {
        let revision = self.next_rev();
        let (viewport_rev, snapshot, stored) = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.get_mut(&tab_id)?;
            change(tab);
            (
                tab.viewport_rev,
                TabSnapshot::from_record(tab, revision),
                tab.to_stored(),
            )
        };
        if let Some(store) = &self.durable_store {
            let _ = store.save_tab(&stored);
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
        Some(viewport_rev)
    }

    fn clone_state_store(&self) -> Option<HostStateStore> {
        self.state_store.lock().ok()?.clone()
    }

    fn notify_tab_changed(&self, tab_id: u64, revision: u64) {
        if let Some(store) = self.clone_state_store() {
            for leaf in super::state_provider::TAB_LEAVES {
                let uri = format!("{}{tab_id}/{leaf}", super::state_provider::TABS_URI_PREFIX);
                store.notify_changed(uri, "application/json", revision);
            }
        }
        for uri in [
            super::state_provider::TABS_LIST_URI,
            super::state_provider::PRESENCE_URI,
        ] {
            self.notify_state_changed(uri, revision);
        }
    }

    /// Return the current host [`PresentationMode`].
    #[must_use]
    pub fn presentation_mode(&self) -> PresentationMode {
        self.presentation_mode
            .lock()
            .map(|guard| *guard)
            .unwrap_or(PresentationMode::HeadlessVirtual)
    }

    /// Clone the authoritative async-guarded [`DownloadManager`] handle.
    #[must_use]
    pub fn download_manager(&self) -> Arc<Mutex<DownloadManager>> {
        Arc::clone(&self.downloads)
    }

    /// Borrow the authoritative [`SitePermissionBroker`].
    #[must_use]
    pub fn permission_broker(&self) -> &StdMutex<SitePermissionBroker> {
        &self.permissions
    }

    /// Borrow the human-plane [`PermissionPromptCoordinator`].
    #[must_use]
    pub fn permission_prompts(&self) -> &Arc<PermissionPromptCoordinator> {
        &self.permission_prompts
    }

    /// Borrow the authoritative [`PermissionPromptCoordinator`].
    #[must_use]
    pub fn prompt_coordinator(&self) -> &Arc<PermissionPromptCoordinator> {
        &self.permission_prompts
    }

    /// Store a [`DevToolsSnapshot`] for `tab_id` and notify `console`/`network` state URIs.
    pub fn record_devtools_snapshot(&self, tab_id: u64, snapshot: DevToolsSnapshot) {
        let revision = self.revision();
        self.devtools_snapshots.record(tab_id, snapshot, revision);
        for leaf in ["console", "network"] {
            let uri = format!("{}{tab_id}/{leaf}", super::state_provider::TABS_URI_PREFIX);
            self.notify_state_changed(&uri, revision);
        }
    }

    /// Query the adapter for live DevTools telemetry on `frame_id` and cache it for `tab_id`.
    ///
    /// Ignores adapter errors so callers remain functional when an adapter does not support
    /// DevTools snapshots.
    pub async fn refresh_devtools_snapshot(&self, tab_id: u64, frame_id: u64) {
        if let Ok(snapshot) = self.adapter().query_devtools(frame_id).await {
            self.record_devtools_snapshot(tab_id, snapshot);
        }
    }

    /// Return the cached [`DevToolsSnapshot`] and capture revision for `tab_id`, if present.
    #[must_use]
    pub fn get_devtools_snapshot(&self, tab_id: u64) -> Option<(DevToolsSnapshot, u64)> {
        let entry = self.devtools_snapshots.get(tab_id)?;
        Some((entry.snapshot, entry.updated_at_revision))
    }

    /// Borrow the bounded local [`CrashStore`].
    #[must_use]
    pub fn crash_store(&self) -> &Arc<CrashStore> {
        &self.crash_store
    }

    /// Return the last recorded monotonic state revision for `uri`, or `0`.
    #[must_use]
    pub fn uri_revision(&self, uri: &str) -> u64 {
        self.domain_revs.get(uri)
    }
}
