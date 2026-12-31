//! Compact bounded JSON snapshot builders for `HostEvent::StateSnapshot`.

use std::collections::BTreeMap;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::state::BrowserServerState;
use crate::server::tab_snapshot::TabSnapshot;

/// Maximum number of inline viewport reconciliation retries before surfacing an error.
const MAX_RECONCILE_ATTEMPTS: usize = 2;

/// Maximum number of list entries included in a pushed `StateSnapshot` payload.
const MAX_SNAPSHOT_ITEMS: usize = 200;

fn take_tail<T>(mut items: Vec<T>, limit: usize) -> (Vec<T>, usize) {
    let total = items.len();
    if total > limit {
        let start = total - limit;
        items.drain(..start);
    }
    (items, total)
}

fn split_pane_rects(
    tree: Option<&browsr_ui::SplitNode>,
    page_w: u32,
    page_h: u32,
) -> Option<Vec<(u64, browsr_ui::PixelRect)>> {
    tree.map(|t| {
        t.layout_pixel_rects(browsr_ui::PixelRect {
            x: 0,
            y: 0,
            width: page_w,
            height: page_h,
        })
    })
}

fn pane_dims_for_tab(
    rects: Option<&[(u64, browsr_ui::PixelRect)]>,
    tab_id: u64,
    page_w: u32,
    page_h: u32,
) -> (u32, u32) {
    rects
        .and_then(|list| {
            list.iter()
                .find(|&&(id, _)| id == tab_id)
                .map(|&(_, r)| (r.width.max(1), r.height.max(1)))
        })
        .unwrap_or((page_w, page_h))
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Build a compact JSON snapshot for a canonical `state://browser/*` URI.
    ///
    /// Returns `None` for URIs without a snapshot builder or when host state is unavailable.
    pub async fn build_state_snapshot(&self, uri: &str) -> Option<String> {
        let value = match uri {
            "state://browser/tabs" => self.snapshot_tabs_value(),
            "state://browser/bookmarks" => self.snapshot_bookmarks_value()?,
            "state://browser/history" => self.snapshot_history_value()?,
            "state://browser/tab_groups" => self.snapshot_tab_groups_value()?,
            "state://browser/workspaces" => self.snapshot_workspaces_value()?,
            "state://browser/downloads" => self.snapshot_downloads_value(),
            "state://browser/settings" => self.snapshot_settings_value()?,
            "state://browser/profiles" => self.snapshot_profiles_value(),
            "state://browser/sync" => self.snapshot_sync_value()?,
            "state://browser/ui" => self.snapshot_ui_value()?,
            _ => return None,
        };
        serde_json::to_string(&value).ok()
    }

    /// Build one row of the tab list, with the history position of the tab.
    pub(super) fn tab_row_value(&self, tab: &TabSnapshot) -> Value {
        let view = self.active_tab_view(Some(tab.tab_id));
        json!({
            "tab_id": tab.tab_id,
            "profile_id": tab.profile_id,
            "url": tab.url,
            "revision": tab.revision,
            "control_generation": tab.control_generation,
            "can_go_back": view.can_go_back,
            "can_go_forward": view.can_go_forward,
            "load_error": self.load_error_value(tab.tab_id),
        })
    }

    /// Describe the load of `tab_id` that failed last. `null` means that its page shows.
    fn load_error_value(&self, tab_id: u64) -> Value {
        let Ok(history) = self.tab_history.lock() else {
            return Value::Null;
        };
        history.failure(tab_id).map_or(
            Value::Null,
            |(failure, _)| json!({ "kind": failure.kind, "url": failure.url }),
        )
    }

    fn snapshot_tabs_value(&self) -> Value {
        let snaps = self.list_snapshots();
        let active_tab_id = self
            .active_tab_id(1)
            .or_else(|| snaps.first().map(|s| s.tab_id));
        let (bounded, total_count) = take_tail(snaps, MAX_SNAPSHOT_ITEMS);
        let tabs: Vec<Value> = bounded.iter().map(|s| self.tab_row_value(s)).collect();
        json!({
            "active_tab_id": active_tab_id,
            "tabs": tabs,
            "total_count": total_count,
        })
    }

    fn snapshot_bookmarks_value(&self) -> Option<Value> {
        let bookmarks = self.commands().list_bookmarks(None).ok()?;
        let (bounded, total_count) = take_tail(bookmarks, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "bookmarks": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_history_value(&self) -> Option<Value> {
        let entries = self.commands().list_history(None, None).ok()?;
        let (bounded, total_count) = take_tail(entries, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "entries": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_tab_groups_value(&self) -> Option<Value> {
        let groups = self.commands().list_tab_groups().ok()?;
        let (bounded, total_count) = take_tail(groups, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "tab_groups": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_workspaces_value(&self) -> Option<Value> {
        let workspaces = self.commands().list_workspaces().ok()?;
        let (bounded, total_count) = take_tail(workspaces, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "workspaces": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_downloads_value(&self) -> Value {
        let Ok(manager) = self.downloads_mutex().try_lock() else {
            return json!({ "downloads": [], "total_count": 0, "busy": true });
        };
        let mut cx = Context::from_waker(Waker::noop());
        let fut = pin!(manager.list());
        match fut.poll(&mut cx) {
            Poll::Ready(downloads) => {
                let (bounded, total_count) = take_tail(downloads, MAX_SNAPSHOT_ITEMS);
                json!({
                    "downloads": bounded,
                    "total_count": total_count,
                })
            }
            Poll::Pending => json!({ "downloads": [], "total_count": 0, "busy": true }),
        }
    }

    fn snapshot_settings_value(&self) -> Option<Value> {
        let snap = self.commands().get_settings().ok()?;
        Some(crate::commands::settings_schema::settings_payload_value(
            &snap.settings,
            snap.theme_dark,
            snap.javascript_enabled,
            snap.do_not_track,
            &snap.extra,
        ))
    }

    fn snapshot_profiles_value(&self) -> Value {
        let snaps = self.list_snapshots();
        let default_id = self.default_profile_id();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(default_id.to_owned(), 0);
        if let Some(registry) = self.profile_registry_ref() {
            for id in registry.list_ids() {
                counts.entry(id).or_insert(0);
            }
        }
        for snap in &snaps {
            *counts.entry(snap.profile_id.clone()).or_insert(0) += 1;
        }
        let profiles: Vec<Value> = counts
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|(profile_id, active_tab_count)| {
                json!({
                    "profile_id": profile_id,
                    "is_default": profile_id == default_id,
                    "active_tab_count": active_tab_count,
                })
            })
            .collect();
        let total_count = profiles.len();
        json!({
            "profiles": profiles,
            "total_count": total_count,
        })
    }

    fn snapshot_sync_value(&self) -> Option<Value> {
        let status = self.commands().sync_status().ok()?;
        serde_json::to_value(status).ok()
    }

    fn snapshot_ui_value(&self) -> Option<Value> {
        let snaps = self.list_snapshots();
        let active_tab_id = self
            .active_tab_id(self.ui_window_id())
            .or_else(|| snaps.first().map(|s| s.tab_id));
        let active = self.active_tab_view(active_tab_id);
        self.with_ui_state(|ui| ui.snapshot_with_artifacts(&snaps, active, None))
            .ok()
    }

    /// Allocate the next unique tab identifier.
    #[must_use]
    pub fn alloc_tab_id(&self) -> u64 {
        self.next_tab_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Return the current monotonic host state revision number.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.rev.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Allocate the next monotonic state revision number.
    #[must_use]
    pub fn next_rev(&self) -> u64 {
        self.rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Return the authoritative owning window identifier for chrome layout.
    #[must_use]
    pub fn ui_window_id(&self) -> u64 {
        self.with_ui_state(|ui| ui.window_id()).unwrap_or(1)
    }

    /// Return the authoritative visual chrome revision for cache invalidation checks.
    pub fn ui_revision(&self) -> Result<u64, HostError> {
        self.with_ui_state(|ui| ui.revision())
    }

    /// Update the authoritative owning window identifier for chrome layout.
    pub fn set_ui_window_id(&self, window_id: u64) {
        let _ = self.with_ui_state(|ui| ui.set_window_id(window_id));
    }

    /// Return the authoritative HiDPI display scale factor for chrome layout and masking.
    #[must_use]
    pub fn ui_scale(&self) -> f32 {
        self.with_ui_state(|ui| ui.scale()).unwrap_or(1.0)
    }

    /// Update the authoritative HiDPI display scale factor (clamped to `0.5..=4.0`).
    pub fn set_ui_scale(&self, scale: f32) {
        let _ = self.with_ui_state(|ui| ui.set_scale(scale));
    }

    /// Return a clone of the canonical split-pane layout tree for the active workspace, if any.
    #[must_use]
    pub fn ui_split_tree(&self) -> Option<browsr_ui::SplitNode> {
        self.with_ui_state(|ui| ui.split_tree().cloned())
            .ok()
            .flatten()
    }

    /// Update the canonical split-pane layout tree for the active workspace.
    pub fn set_ui_split_tree(&self, tree: Option<browsr_ui::SplitNode>) {
        let _ = self.with_ui_state(|ui| ui.set_split_tree(tree));
    }

    /// Return a clone of the canonical split-pane layout tree for `window_id`, if any.
    #[must_use]
    pub fn ui_split_tree_for_window(&self, window_id: u64) -> Option<browsr_ui::SplitNode> {
        self.with_ui_state(|ui| ui.split_tree_for_window(window_id).cloned())
            .ok()
            .flatten()
    }

    /// Return all window identifiers that currently have an active split tree.
    #[must_use]
    pub fn active_split_window_ids(&self) -> Vec<u64> {
        self.with_ui_state(|ui| ui.split_trees.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Return `true` when `window_id` requires explicit viewport reconciliation after a
    /// failed renderer rollback.
    #[must_use]
    pub fn window_needs_viewport_reconcile(&self, window_id: u64) -> bool {
        self.with_ui_state(|ui| ui.needs_viewport_reconcile(window_id))
            .unwrap_or(false)
    }

    /// Mark `window_id` as requiring explicit viewport reconciliation.
    pub(crate) fn mark_window_viewport_reconcile_needed(&self, window_id: u64) {
        let _ = self.with_ui_state(|ui| ui.mark_viewport_reconcile_needed(window_id));
    }

    /// Force a full viewport resynchronization for every live tab in `window_id`, clearing
    /// the reconciliation flag only when every pane succeeds.
    pub async fn reconcile_window_viewports(&self, window_id: u64) -> Result<(), HostError> {
        self.sync_window_pane_viewports(window_id).await?;
        self.with_ui_state(|ui| ui.clear_viewport_reconcile_needed(window_id))?;
        Ok(())
    }

    /// Compute `(tab_id, frame_id, width, height)` targets for live split leaves in `window_id`
    /// at an explicit logical page size without mutating `HostUiState`.
    pub(crate) async fn split_leaf_targets_for_size(
        &self,
        window_id: u64,
        page_w: u32,
        page_h: u32,
    ) -> Vec<(u64, u64, u32, u32)> {
        let split_tree = self.ui_split_tree_for_window(window_id);
        let Some(pane_rects) = split_pane_rects(split_tree.as_ref(), page_w, page_h) else {
            return Vec::new();
        };
        let mut live_tabs: Vec<(u64, u64)> = self
            .tabs
            .lock()
            .await
            .values()
            .filter(|t| t.window_id == window_id && t.has_page())
            .map(|t| (t.tab_id, t.root_frame_id))
            .collect();
        live_tabs.sort_by_key(|&(tab_id, _)| tab_id);
        live_tabs
            .into_iter()
            .filter_map(|(tab_id, frame_id)| {
                pane_rects
                    .iter()
                    .find(|&&(id, _)| id == tab_id)
                    .map(|&(_, r)| (tab_id, frame_id, r.width.max(1), r.height.max(1)))
            })
            .collect()
    }

    /// Return all window identifiers currently marked for viewport reconciliation.
    #[must_use]
    pub fn dirty_reconcile_window_ids(&self) -> Vec<u64> {
        self.with_ui_state(|ui| ui.viewport_reconcile_windows.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Reconcile `window_id` with bounded retries if it is marked dirty from a prior
    /// rollback failure.
    pub async fn reconcile_window_viewports_if_needed(
        &self,
        window_id: u64,
    ) -> Result<(), HostError> {
        if !self.window_needs_viewport_reconcile(window_id) {
            return Ok(());
        }
        let mut last_err = String::new();
        for _ in 0..MAX_RECONCILE_ATTEMPTS {
            match self.reconcile_window_viewports(window_id).await {
                Ok(()) => return Ok(()),
                Err(err) => last_err = err.to_string(),
            }
        }
        Err(HostError::Ipc(format!(
            "viewport reconciliation failed for window {window_id} after {MAX_RECONCILE_ATTEMPTS} attempts: {last_err}"
        )))
    }

    /// Atomically apply `next_tree` for `window_id`, resizing only live tabs whose logical
    /// viewport actually changed and rolling back previously resized panes on any error.
    pub async fn apply_window_split_tree(
        &self,
        window_id: u64,
        next_tree: Option<browsr_ui::SplitNode>,
    ) -> Result<(), HostError> {
        self.reconcile_window_viewports_if_needed(window_id).await?;
        let (page_w, page_h) = self.with_ui_state(|ui| ui.page_size())?;
        let mut applied: Vec<(u64, u64, (u32, u32))> = Vec::new();
        if page_w > 0 && page_h > 0 {
            let prev_tree = self.ui_split_tree_for_window(window_id);
            let prev_rects = split_pane_rects(prev_tree.as_ref(), page_w, page_h);
            let next_rects = split_pane_rects(next_tree.as_ref(), page_w, page_h);
            let mut live_tabs: Vec<(u64, u64)> = self
                .tabs
                .lock()
                .await
                .values()
                .filter(|t| t.window_id == window_id && t.has_page())
                .map(|t| (t.tab_id, t.root_frame_id))
                .collect();
            live_tabs.sort_by_key(|&(tab_id, _)| tab_id);
            for (tab_id, frame_id) in live_tabs {
                let prev_dim = pane_dims_for_tab(prev_rects.as_deref(), tab_id, page_w, page_h);
                let next_dim = pane_dims_for_tab(next_rects.as_deref(), tab_id, page_w, page_h);
                if prev_dim == next_dim {
                    continue;
                }
                if let Err(err) = self
                    .adapter()
                    .set_frame_viewport(frame_id, next_dim.0, next_dim.1)
                    .await
                {
                    let mut rollback_errs = Vec::new();
                    for (_, applied_frame_id, (pw, ph)) in applied.into_iter().rev() {
                        if let Err(rb_err) = self
                            .adapter()
                            .set_frame_viewport(applied_frame_id, pw, ph)
                            .await
                        {
                            rollback_errs.push(format!("frame {applied_frame_id}: {rb_err}"));
                        }
                    }
                    if !rollback_errs.is_empty() {
                        self.mark_window_viewport_reconcile_needed(window_id);
                        return Err(HostError::Ipc(format!(
                            "{err}; rollback failed: {}",
                            rollback_errs.join(", ")
                        )));
                    }
                    return Err(err);
                }
                applied.push((tab_id, frame_id, prev_dim));
            }
        }
        self.with_ui_state(|ui| ui.set_split_tree_for_window(window_id, next_tree))?;
        for (tab_id, _, _) in applied {
            self.touch_tab(tab_id);
        }
        Ok(())
    }

    /// Synchronize logical CSS viewports for every live tab in `window_id` to match
    /// the active split tree (or full logical `page_size` when split is closed).
    pub async fn sync_window_pane_viewports(&self, window_id: u64) -> Result<(), HostError> {
        self.sync_window_viewports_inner(window_id, false).await
    }

    /// Synchronize logical CSS viewports only for live tabs that are leaves in
    /// `window_id`'s active split tree (leaving non-split tabs untouched).
    pub async fn sync_window_split_leaf_viewports(&self, window_id: u64) -> Result<(), HostError> {
        self.sync_window_viewports_inner(window_id, true).await
    }

    async fn sync_window_viewports_inner(
        &self,
        window_id: u64,
        split_leaves_only: bool,
    ) -> Result<(), HostError> {
        let (page_w, page_h) = self.with_ui_state(|ui| ui.page_size())?;
        if page_w == 0 || page_h == 0 {
            return Ok(());
        }
        let split_tree = self.ui_split_tree_for_window(window_id);
        let pane_rects = split_pane_rects(split_tree.as_ref(), page_w, page_h);
        let mut live_tabs: Vec<(u64, u64)> = self
            .tabs
            .lock()
            .await
            .values()
            .filter(|t| t.window_id == window_id && t.has_page())
            .map(|t| (t.tab_id, t.root_frame_id))
            .collect();
        live_tabs.sort_by_key(|&(tab_id, _)| tab_id);
        for (tab_id, frame_id) in live_tabs {
            let target = if split_leaves_only {
                let Some(rect) = pane_rects
                    .as_deref()
                    .and_then(|rects| rects.iter().find(|&&(id, _)| id == tab_id))
                    .map(|&(_, r)| r)
                else {
                    continue;
                };
                (rect.width.max(1), rect.height.max(1))
            } else {
                pane_dims_for_tab(pane_rects.as_deref(), tab_id, page_w, page_h)
            };
            self.adapter()
                .set_frame_viewport(frame_id, target.0, target.1)
                .await?;
            self.touch_tab(tab_id);
        }
        Ok(())
    }

    /// Update the canonical split-pane layout tree for `window_id`.
    pub fn set_ui_split_tree_for_window(&self, window_id: u64, tree: Option<browsr_ui::SplitNode>) {
        let _ = self.with_ui_state(|ui| ui.set_split_tree_for_window(window_id, tree));
    }

    /// Return the authoritative DevTools dock placement.
    #[must_use]
    pub fn ui_devtools_dock(&self) -> browsr_ui::DevToolsDock {
        self.with_ui_state(|ui| ui.devtools_dock())
            .unwrap_or_default()
    }

    /// Update the authoritative DevTools dock placement.
    pub fn set_ui_devtools_dock(&self, dock: browsr_ui::DevToolsDock) {
        let _ = self.with_ui_state(|ui| ui.set_devtools_dock(dock));
    }

    /// Update the profile list displayed in the profile switcher popover.
    pub fn set_ui_profile_rows(&self, rows: Vec<browsr_ui::ProfileRowInput>) {
        let _ = self.with_ui_state(|ui| ui.set_profile_rows(rows));
    }

    /// Update the profile switcher scroll offset.
    pub fn set_ui_profile_scroll_offset(&self, offset: usize) {
        let _ = self.with_ui_state(|ui| ui.set_profile_scroll_offset(offset));
    }

    /// Synchronize authoritative profile switcher rows from the profile registry.
    pub fn sync_ui_profile_rows(&self) {
        let default_id = self.default_profile_id();
        let mut ids = BTreeMap::new();
        ids.insert(default_id.to_owned(), default_id.to_owned());
        if let Some(registry) = self.profile_registry_ref() {
            for id in registry.list_ids() {
                ids.entry(id.clone()).or_insert(id);
            }
        }
        let rows = ids
            .into_iter()
            .map(|(id, name)| browsr_ui::ProfileRowInput { id, name })
            .collect();
        self.set_ui_profile_rows(rows);
    }
}
