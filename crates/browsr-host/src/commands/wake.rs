//! Loading of sleeping tabs that have an address but no renderer page.

use browsr_ipc::WireNavigation;
use tokio::sync::OwnedMutexGuard;

use crate::adapter::{EngineAdapter, NavigatedState};
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, ExecOptions, TabCommandResult,
};
use crate::commands::form_resend::load_request;
use crate::commands::navigation::NavKind;
use crate::commands::tabs::validate_navigation_url_scheme;
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::server::state::TabRecord;

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Return `tab` with a live page, loading its current address when it sleeps.
    ///
    /// Concurrent callers share one load. A failed load leaves the tab asleep, so a later
    /// call tries again.
    pub(crate) async fn wake_tab(&self, tab: TabRecord) -> Result<TabRecord, HostError> {
        if tab.has_page() {
            return Ok(tab);
        }
        let tab_id = tab.tab_id;
        let (tab, load) = self.begin_load(tab_id).await?;
        if tab.has_page() {
            return Ok(tab);
        }
        let target = self.resolve_document(&tab)?;
        let request = load_request(&tab, &NavKind::Reload, &target)?;
        Box::pin(self.commit_navigation(
            tab,
            &target,
            request.as_ref(),
            &ExecOptions::default(),
            String::new(),
        ))
        .await?;
        drop(load);
        if let Ok(woken) = self.state.get_tab(tab_id).await
            && woken.root_frame_id != 0
        {
            if self
                .state
                .ui_split_tree_for_window(woken.window_id)
                .is_some()
            {
                self.state
                    .sync_window_pane_viewports(woken.window_id)
                    .await?;
            }
            if let Ok(Some(zoom)) = self.state.with_ui_state(|ui| ui.tab_zoom_milli(tab_id))
                && zoom != browsr_proto::DEFAULT_PAGE_ZOOM_MILLI
            {
                let _ = self
                    .state
                    .adapter()
                    .set_page_zoom(woken.root_frame_id, zoom)
                    .await;
            }
        }
        Box::pin(self.drain_load_script_navigations(&ActorContext::System, tab_id)).await;
        self.state.get_tab(tab_id).await
    }

    /// Open a tab for the person and show it before its page loads. Return its identifier.
    ///
    /// The tab sleeps until something loads its address, such as a reload.
    pub async fn open_sleeping_tab(
        &self,
        window_id: u64,
        profile_id: Option<&str>,
        url: &str,
    ) -> Result<u64, HostError> {
        validate_navigation_url_scheme(url, url)?;
        let plan = self
            .state
            .subsystems()
            .prepare_navigation(url, profile_id)?;
        validate_navigation_url_scheme(&plan.sanitized_url, url)?;
        validate_profile_id_or_ephemeral(&plan.target_profile_id)?;
        self.state.subsystems().record_navigation(plan.backend)?;
        let tab_id = self.state.alloc_tab_id();
        let tab = TabRecord::sleeping(
            tab_id,
            window_id,
            plan.target_profile_id,
            plan.sanitized_url,
        );
        let address = tab.url.clone();
        self.state.upsert_tab(tab).await;
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.init_tab(tab_id, address);
        }
        self.state.set_active_tab_for_window(window_id, tab_id);
        Ok(tab_id)
    }

    /// Open a tab for `url` behind the tab that the person looks at.
    pub async fn open_background_tab(
        &self,
        window_id: u64,
        profile_id: Option<&str>,
        url: &str,
    ) -> Result<u64, HostError> {
        let shown = self.state.active_tab_id(window_id);
        let tab_id = self.open_sleeping_tab(window_id, profile_id, url).await?;
        if let Some(shown) = shown {
            self.select_tab(window_id, shown).await?;
        }
        Ok(tab_id)
    }

    /// Show `tab_id` to the person without waiting for its page.
    pub async fn select_tab(&self, window_id: u64, tab_id: u64) -> Result<(), HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        if tab.window_id != window_id {
            return Err(HostError::InvalidParams(format!(
                "tab {tab_id} belongs to window {}, not window {window_id}",
                tab.window_id
            )));
        }
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.set_active_tab(tab_id);
        }
        self.state.set_active_tab_for_window(window_id, tab_id);
        Ok(())
    }

    /// List the open tabs that have a renderer page.
    pub(crate) async fn list_loaded_tabs(&self) -> Vec<TabCommandResult> {
        let mut open = self.list_tabs(None).await;
        let tabs = self.state.tabs.lock().await;
        open.retain(|item| tabs.get(&item.tab_id).is_some_and(TabRecord::has_page));
        open
    }

    /// Return the record of `tab_id`, holding its load gate while it has no page.
    ///
    /// Keep the guard until the page is committed. Other loads of the tab wait for it.
    pub(super) async fn begin_load(
        &self,
        tab_id: u64,
    ) -> Result<(TabRecord, Option<OwnedMutexGuard<()>>), HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        if tab.has_page() {
            return Ok((tab, None));
        }
        let gate = self
            .state
            .tab_history
            .lock()
            .map_err(|_| HostError::Server("tab_history lock poisoned".to_owned()))?
            .load_gate(tab_id);
        let guard = gate.lock_owned().await;
        let tab = self.state.get_tab(tab_id).await?;
        let guard = (!tab.has_page()).then_some(guard);
        Ok((tab, guard))
    }

    /// Open `url` as the first page of the sleeping `tab`.
    pub(super) async fn open_page(
        &self,
        tab: &TabRecord,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let nav = self
            .state
            .adapter()
            .open_url_in_profile(tab.tab_id, &tab.profile_id, url)
            .await?;
        self.keep_first_page(tab.tab_id).await?;
        Ok(nav)
    }

    /// Load `request` in `tab`, which can be asleep.
    ///
    /// Returns `Ok(None)` when `cancel` stops the network fetch.
    pub(super) async fn load_page_request(
        &self,
        tab: &TabRecord,
        request: &WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        let adapter = self.state.adapter();
        if tab.has_page() {
            return adapter
                .navigate_page_request(
                    tab.tab_id,
                    tab.root_frame_id,
                    &tab.profile_id,
                    request,
                    cancel,
                )
                .await;
        }
        let nav = adapter
            .open_page_request(tab.tab_id, &tab.profile_id, request, cancel)
            .await?;
        if nav.is_some() {
            self.keep_first_page(tab.tab_id).await?;
        }
        Ok(nav)
    }

    /// End the first page of `tab_id` when the tab closed during the load.
    async fn keep_first_page(&self, tab_id: u64) -> Result<(), HostError> {
        if let Err(err) = self.state.get_tab(tab_id).await {
            let _ = self.state.adapter().close(tab_id).await;
            return Err(err);
        }
        Ok(())
    }
}
