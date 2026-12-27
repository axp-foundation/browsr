//! Loading of sleeping tabs that have an address but no renderer page.

use tokio::sync::OwnedMutexGuard;

use crate::adapter::{EngineAdapter, NavigatedState};
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, ExecOptions, TabCommandResult,
};
use crate::commands::navigation::NavKind;
use crate::error::HostError;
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
        let target = self.resolve_nav_target(&tab, &NavKind::Reload)?;
        Box::pin(self.commit_navigation(
            tab,
            &target,
            None,
            &ExecOptions::default(),
            String::new(),
        ))
        .await?;
        drop(load);
        Box::pin(self.drain_load_script_navigations(&ActorContext::System, tab_id)).await;
        self.state.get_tab(tab_id).await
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
        if let Err(err) = self.state.get_tab(tab.tab_id).await {
            // The tab closed during the load, so nothing owns the new page.
            let _ = self.state.adapter().close(tab.tab_id).await;
            return Err(err);
        }
        Ok(nav)
    }
}
