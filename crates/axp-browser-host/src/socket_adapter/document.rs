//! Two-step document navigation: fetch in the host, then commit in a chosen renderer.

use std::sync::atomic::Ordering;

use axp_browser_ipc::HostToRenderer;
use tokio::sync::watch;

use super::adapter::SocketPairAdapter;
use crate::adapter::NavigatedState;
use crate::error::HostError;

/// Document response held by the host until a renderer commits it.
#[derive(Debug)]
pub(crate) struct FetchedDocument {
    /// Document URL after redirects.
    pub(crate) url: String,
    html: Option<String>,
    http_status: u16,
}

impl SocketPairAdapter {
    /// Fetch the document that `request` names without changing any renderer state.
    ///
    /// Returns `Ok(None)` when `cancel` becomes `true` before the fetch completes.
    pub(crate) async fn fetch_document(
        &self,
        request: &axp_browser_ipc::WireNavigation,
        cancel: Option<watch::Receiver<bool>>,
    ) -> Result<Option<FetchedDocument>, HostError> {
        let (url, html) = tokio::select! {
            biased;
            () = cancelled(cancel) => return Ok(None),
            res = Box::pin(self.fetch_html_for(request)) => res?,
        };
        Ok(Some(FetchedDocument {
            url,
            html,
            http_status: self.last_http_status.load(Ordering::Relaxed),
        }))
    }

    /// Load `doc` into `frame_id`, or into a new root frame when `frame_id` is `None`.
    pub(crate) async fn commit_document(
        &self,
        tab_id: u64,
        frame_id: Option<u64>,
        doc: FetchedDocument,
    ) -> Result<NavigatedState, HostError> {
        let FetchedDocument {
            url,
            html,
            http_status,
        } = doc;
        self.last_http_status.store(http_status, Ordering::Relaxed);
        let local_storage_seed = self.load_local_storage_seed(&url);
        let idb_seed = self.load_idb_seed(&url);
        let command = match frame_id {
            Some(frame_id) => HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url,
                html,
                local_storage_seed,
                idb_seed,
            },
            None => HostToRenderer::OpenUrl {
                tab_id,
                url,
                html,
                local_storage_seed,
                idb_seed,
            },
        };
        let reply = self.call(command).await?;
        if let (Some(frame_id), Some(bridge)) = (frame_id, self.oopif_bridge.as_ref()) {
            bridge.release_root_frame(tab_id, frame_id).await;
        }
        self.finish_navigation(reply).await
    }

    /// Close the documents that an iframe process holds for `tab_id`.
    pub(crate) async fn discard_tab_documents(&self, tab_id: u64) {
        let _ = self.call(HostToRenderer::Close { tab_id }).await;
        self.forget_tab_frames(tab_id).await;
    }
}

/// Resolve once `cancel` holds `true`. Never resolves without a live cancel signal.
async fn cancelled(cancel: Option<watch::Receiver<bool>>) {
    if let Some(mut cancel) = cancel
        && cancel.wait_for(|flag| *flag).await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}
