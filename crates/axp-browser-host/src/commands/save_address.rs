//! Files that a page or its person saves.

use std::path::PathBuf;
use std::sync::Arc;

use axp_browser_ipc::WirePageFilePart;
use axp_browser_net::{RequestReferrer, StreamingResponse};
use tokio::sync::{MutexGuard, mpsc};

use super::downloads::{DownloadSummary, validate_download_target_url};
use super::navigation::{ResolvedTarget, checked_page_request};
use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::downloads::{DownloadManager, DownloadRequest, PendingDownload};
use crate::error::HostError;
use crate::server::state::TabRecord;
use crate::window_message::PageDownload;

/// Most characters of an address in the list of downloads.
const MAX_SHOWN_DATA_URL_CHARS: usize = 64;

/// Address that the person or an agent saves from a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveAddress {
    /// Address of a link or an image in the page.
    pub url: String,
    /// Name for the file.
    pub filename: Option<String>,
    /// Place that the person chose. A file there is replaced.
    pub destination: Option<PathBuf>,
    /// The person chooses the place in the window. Without a window nobody asks.
    pub asks_place: bool,
}

fn is_page_file(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "blob" | "data"))
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Save an address of the page of `tab_id` with the cookies of its profile.
    ///
    /// Also saves a `blob:` or `data:` address, which only the page has.
    pub async fn save_address(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        save: SaveAddress,
        opts: &ExecOptions,
    ) -> Result<DownloadSummary, HostError> {
        self.check_expected_revision(opts)?;
        let tab = self.state.get_tab(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        if !is_page_file(&save.url) {
            validate_download_target_url(&save.url)?;
        }
        if opts.dry_run {
            return Ok(DownloadSummary::dry_run_preview(
                &save.url,
                save.filename.as_deref(),
            ));
        }
        let request = DownloadRequest {
            filename: save.filename,
            destination: save.destination,
            asks_place: save.asks_place && self.state.has_window_events(),
            profile_id: Some(tab.profile_id.clone()),
            referrer: Some(RequestReferrer {
                url: tab.url.clone(),
                policy: String::new(),
            }),
            ..DownloadRequest::get(save.url)
        };
        let id = self.start_from_page(&tab, None, request).await?;
        self.get_download(id).await
    }

    /// Save the file that a page of `tab` asked for.
    pub(crate) async fn save_for_page(
        &self,
        tab: &TabRecord,
        download: PageDownload,
    ) -> Result<u64, HostError> {
        if let Some(file) = download.file {
            return self.run_pending(&file).await;
        }
        let page_url = download.source_url.as_deref().unwrap_or(&tab.url);
        let navigation = download.navigation;
        let checked = checked_page_request(&navigation, page_url, &navigation.url);
        if !is_page_file(&checked.url) {
            validate_download_target_url(&checked.url)?;
        }
        let request = DownloadRequest {
            proposed_name: download.name,
            asks_place: self.asks_for_each_place()?,
            profile_id: Some(tab.profile_id.clone()),
            referrer: checked.referrer.map(|page| RequestReferrer {
                url: page.url,
                policy: page.policy,
            }),
            initiator_origin: checked.source_origin,
            ..DownloadRequest::get(checked.url)
        };
        self.start_from_page(tab, download.child_frame, request)
            .await
    }

    /// Start `request`, and read its bytes from the page when only the page has them.
    async fn start_from_page(
        &self,
        tab: &TabRecord,
        child_frame: Option<u64>,
        mut request: DownloadRequest,
    ) -> Result<u64, HostError> {
        if is_page_file(&request.url) {
            let (adapter, url) = (self.state.adapter_handle(), request.url.clone());
            let answer = open_page_file(adapter, tab.root_frame_id, child_frame, url).await?;
            if request.url.len() > MAX_SHOWN_DATA_URL_CHARS && request.url.starts_with("data:") {
                request.url = request.url.chars().take(MAX_SHOWN_DATA_URL_CHARS).collect();
            }
            request.answer = Some(answer);
            request.is_one_time = true;
        }
        self.run_download(request).await
    }

    /// Return whether the person wants to choose the place of each file, and can.
    fn asks_for_each_place(&self) -> Result<bool, HostError> {
        let settings = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        Ok(settings.ask_download_location && self.state.has_window_events())
    }

    /// Return the downloads with the config of the person.
    pub(super) async fn configured_downloads(
        &self,
    ) -> Result<MutexGuard<'_, DownloadManager>, HostError> {
        let mut manager = self.state.downloads_mutex().lock().await;
        let settings = self
            .state
            .settings_mutex()
            .lock()
            .map_err(|_| HostError::Server("settings mutex poisoned".to_owned()))?;
        manager.apply_config(
            settings.download_dir.as_deref(),
            settings.max_concurrent_downloads,
        );
        drop(settings);
        Ok(manager)
    }

    /// Start `request` and tell everyone who watches the downloads.
    pub(super) async fn run_download(&self, request: DownloadRequest) -> Result<u64, HostError> {
        let manager = self.configured_downloads().await?;
        let id = manager.start(request).await?;
        drop(manager);
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/downloads", rev);
        Ok(id)
    }

    async fn run_pending(&self, file: &PendingDownload) -> Result<u64, HostError> {
        let mut request = file
            .take()
            .ok_or_else(|| HostError::Server("another load saves this file already".to_owned()))?;
        request.asks_place = self.asks_for_each_place()?;
        self.run_download(request).await
    }

    /// Save the file that the load of `target` in `tab` led to. The tab keeps its page.
    pub(super) async fn save_attachment(
        &self,
        tab: &TabRecord,
        target: &ResolvedTarget,
        file: &PendingDownload,
    ) -> Result<u64, HostError> {
        let id = self.run_pending(file).await?;
        if !tab.has_page() && tab.url == target.url() {
            self.leave_empty_tab(tab).await;
        }
        Ok(id)
    }

    /// Close `tab`, which opened only for a file. The last tab of a window becomes an empty page.
    async fn leave_empty_tab(&self, tab: &TabRecord) {
        let is_last = {
            let tabs = self.state.tabs.lock().await;
            tabs.values()
                .filter(|other| other.window_id == tab.window_id)
                .count()
                <= 1
        };
        if is_last {
            self.state.update_tab_url(tab.tab_id, "about:blank").await;
            return;
        }
        let opener = self
            .state
            .with_window_links(|links| links.opener_tab(tab.tab_id));
        let was_active = self.state.active_tab_id(tab.window_id) == Some(tab.tab_id);
        let closed = self
            .remove_tab(&ActorContext::System, tab.tab_id, &ExecOptions::default())
            .await;
        if closed.is_err() {
            return;
        }
        if let Some(opener) = opener.filter(|_| was_active) {
            let _ = self.select_tab(tab.window_id, opener).await;
        }
        self.state.end_page(tab.tab_id);
    }
}

/// Read the file at `url` from its page. The parts after the first one arrive while they are saved.
async fn open_page_file<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
    frame_id: u64,
    child_frame: Option<u64>,
    url: String,
) -> Result<StreamingResponse, HostError> {
    let (parts, received) = mpsc::channel(1);
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    let address = url.clone();
    // A task of its own, because a request that stops halfway breaks the connection.
    tokio::spawn(async move {
        let read = |offset| adapter.read_page_file(frame_id, child_frame, url.clone(), offset);
        let first = read(0).await;
        let mut next = first.as_ref().ok().and_then(Option::as_ref).cloned();
        if first_tx.send(first).is_err() {
            next = None;
        }
        let mut offset = 0_u64;
        while let Some(WirePageFilePart { total, bytes, .. }) = next.take() {
            offset = offset.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            let is_wanted = bytes.is_empty() || parts.send(Ok(bytes.into())).await.is_ok();
            if !is_wanted || offset >= total {
                break;
            }
            next = match read(offset).await {
                Ok(Some(part)) if !part.bytes.is_empty() => Some(part),
                other => {
                    let reason = match other {
                        Err(err) => err.to_string(),
                        Ok(_) => "the page has the file no longer".to_owned(),
                    };
                    let _ = parts.send(Err(reason)).await;
                    None
                }
            };
        }
        // A read at the end lets the file go.
        let _ = read(u64::MAX).await;
    });
    let first = first_rx
        .await
        .map_err(|_| HostError::Server("the page did not answer".to_owned()))??;
    let first = first.ok_or_else(|| {
        HostError::InvalidInput("the page has no file at this address".to_owned())
    })?;
    let headers = vec![("content-type".to_owned(), first.content_type)];
    Ok(StreamingResponse::from_parts(
        address,
        headers,
        first.total,
        received,
    ))
}
