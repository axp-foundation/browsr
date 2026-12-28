//! What a download fetches, and for whom.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use axp_browser_net::{NetworkRequest, RequestReferrer, StreamingResponse, TopLevelNavigation};

/// File that the browser saves.
#[derive(Debug, Default)]
pub struct DownloadRequest {
    /// Address of the file.
    pub url: String,
    /// Name for the file, instead of the one that the server gives.
    pub filename: Option<String>,
    /// Name that a page proposes. The name that the server gives comes first.
    pub proposed_name: Option<String>,
    /// Place that the person chose. A file there is replaced.
    pub destination: Option<PathBuf>,
    /// The person chooses the place while the file arrives.
    pub asks_place: bool,
    /// Profile whose cookies the request sends. `None` means no cookies.
    pub profile_id: Option<String>,
    /// Page that asks.
    pub referrer: Option<RequestReferrer>,
    /// Origin of the page that asks. `None` means that the person asks.
    pub initiator_origin: Option<String>,
    /// Answer that is already here, so the first attempt sends no request.
    pub answer: Option<StreamingResponse>,
    /// The address cannot be fetched again, for example because a page made the file.
    pub is_one_time: bool,
}

impl DownloadRequest {
    /// Ask for the file at `url` as the person does.
    #[must_use]
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Self::default()
        }
    }
}

/// Part of a [`DownloadRequest`] that every attempt needs.
#[derive(Debug, Clone, Default)]
pub(super) struct RequestContext {
    pub(super) referrer: Option<RequestReferrer>,
    pub(super) initiator_origin: Option<String>,
}

impl RequestContext {
    /// Return the request for `url` with the cookies of `profile_id`.
    pub(super) fn request(self, url: &str, profile_id: Option<String>) -> NetworkRequest {
        let mut request = NetworkRequest::get(url);
        // The client puts the site of every redirect in place of the empty one.
        request.cookie_context = profile_id.map(|profile| (profile, String::new()));
        request.top_level = Some(TopLevelNavigation {
            initiator_origin: self.initiator_origin,
        });
        request.referrer = self.referrer;
        request
    }
}

/// Download that a page load turned into. The first reader takes it.
#[derive(Debug, Clone)]
pub struct PendingDownload(Arc<Mutex<Option<DownloadRequest>>>);

impl PendingDownload {
    /// Hold `request` for the first reader.
    #[must_use]
    pub fn new(request: DownloadRequest) -> Self {
        Self(Arc::new(Mutex::new(Some(request))))
    }

    /// Take the request, or return `None` when another reader has it.
    #[must_use]
    pub fn take(&self) -> Option<DownloadRequest> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl PartialEq for PendingDownload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PendingDownload {}
