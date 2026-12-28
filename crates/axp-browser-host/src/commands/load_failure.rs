//! Page loads that fail, and the way back from them.

use std::sync::Arc;

use axp_browser_ipc::WireNavigation;
use tokio::sync::watch;

use super::navigation::{NavDetailedOutcome, ResolvedTarget};
use crate::adapter::{EngineAdapter, NavigatedState};
use crate::commands::envelope::{BrowserCommandService, NavCommandResult};
use crate::error::HostError;
use crate::server::state::TabRecord;
use crate::server::tab_history::{HistoryTarget, LoadFailure};

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Load `resolved` in `tab`, and remember a load that fails.
    ///
    /// Return `Ok(None)` when `cancel` stops the network fetch. The tab keeps its page in both
    /// cases.
    pub(super) async fn load_target(
        &self,
        tab: &TabRecord,
        resolved: &ResolvedTarget,
        request: Option<&WireNavigation>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        self.place_next_document(tab.tab_id, resolved).await;
        let loaded = self
            .fetch_target(tab, resolved.url(), request, cancel)
            .await;
        if let Err(HostError::PageLoad { kind, .. }) = &loaded {
            let form = request.filter(|request| request.post.is_some());
            let changed = self.state.tab_history.lock().is_ok_and(|mut history| {
                let failure = LoadFailure {
                    kind: *kind,
                    url: resolved.url().to_owned(),
                    load: resolved.history_load(history.index(tab.tab_id)),
                    form: form.cloned().map(Arc::new),
                };
                history.set_failure(tab.tab_id, failure)
            });
            if changed {
                self.state.update_tab_url(tab.tab_id, &tab.url).await;
            }
        }
        let Err(HostError::Attachment(file)) = &loaded else {
            return loaded;
        };
        let id = self.save_attachment(tab, resolved, file).await?;
        Err(HostError::BecameDownload { id })
    }

    async fn fetch_target(
        &self,
        tab: &TabRecord,
        url: &str,
        request: Option<&WireNavigation>,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Option<NavigatedState>, HostError> {
        if let Some(request) = request {
            return self.load_page_request(tab, request, cancel).await;
        }
        if !tab.has_page() {
            return self.open_page(tab, url).await.map(Some);
        }
        let adapter = self.state.adapter();
        let (id, frame, profile) = (tab.tab_id, tab.root_frame_id, tab.profile_id.as_str());
        match cancel {
            Some(cancel) => {
                adapter
                    .navigate_cancellable_in_profile(id, frame, profile, url, cancel)
                    .await
            }
            None => adapter
                .navigate_in_profile(id, frame, profile, url)
                .await
                .map(Some),
        }
    }

    /// Show the page of `tab` again when `target` leads back to it from a load that failed.
    pub(super) async fn leave_failure(
        &self,
        tab: &TabRecord,
        target: &ResolvedTarget,
    ) -> Option<NavDetailedOutcome> {
        let ResolvedTarget::Step(entry) = target else {
            return None;
        };
        let is_back = tab.has_page()
            && self.state.tab_history.lock().is_ok_and(|mut history| {
                history.index(tab.tab_id) == entry.index && history.clear_failure(tab.tab_id)
            });
        if !is_back {
            return None;
        }
        self.state.update_tab_url(tab.tab_id, &tab.url).await;
        let history = self.history_state(tab.tab_id);
        let command = NavCommandResult {
            tab_id: tab.tab_id,
            frame_id: tab.root_frame_id,
            document_epoch: tab.document_epoch,
            url: tab.url.clone(),
            can_go_back: history.can_go_back,
            can_go_forward: history.can_go_forward,
            revision: self.state.revision(),
            dry_run: false,
        };
        Some(self.non_mutating_nav_outcome(tab.clone(), command))
    }

    /// Load the failed address of `tab` again, or its page when nothing failed.
    pub(super) fn resolve_reload(&self, tab: &TabRecord) -> Result<ResolvedTarget, HostError> {
        let failed = self.state.tab_history.lock().ok().and_then(|history| {
            let (failure, form) = history.failure(tab.tab_id)?;
            Some((failure.url.clone(), failure.load, form))
        });
        match failed {
            Some((url, load, form)) => Ok(ResolvedTarget::Retry {
                url: self.prepare_url(tab, &url)?,
                load,
                form,
            }),
            None => self.resolve_document(tab),
        }
    }

    /// Load the page of `tab` again, also when a later load failed.
    pub(super) fn resolve_document(&self, tab: &TabRecord) -> Result<ResolvedTarget, HostError> {
        let url = self
            .document_entry(tab.tab_id)
            .map_or_else(|| tab.url.clone(), |entry| entry.url);
        Ok(self.reload_target(tab, self.prepare_url(tab, &url)?))
    }

    fn document_entry(&self, tab_id: u64) -> Option<HistoryTarget> {
        self.state.tab_history.lock().ok()?.document_entry(tab_id)
    }

    pub(super) fn reload_target(&self, tab: &TabRecord, url: String) -> ResolvedTarget {
        let form = self.document_entry(tab.tab_id).and_then(|e| e.form);
        ResolvedTarget::Reload { url, form }
    }
}
