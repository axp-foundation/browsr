//! Files that an `<iframe>` loads.

use axp_browser_ipc::WireSubresourceKind;
use axp_browser_net::{NetError, NetworkClient, NetworkRequest, StreamingResponse};
use http::Method;

use super::document_fetch::{header, is_file};
use super::net_bridge::{FetchedSubresource, RawSubresourceResponse, failed_document_subresource};
use crate::downloads::{DownloadRequest, PendingDownload};

/// Why a fetch brought nothing that the page shows.
pub(super) enum NoResponse {
    /// The fetch failed.
    Failed {
        /// It took too long.
        timed_out: bool,
    },
    /// The answer is a file. It has a value when the sandbox of the `<iframe>` permits files.
    File(Option<PendingDownload>),
}

impl NoResponse {
    pub(super) fn failed(error: Option<NetError>) -> Self {
        Self::Failed {
            timed_out: error.is_none(),
        }
    }

    /// Return what the page gets for the `<iframe>` that loaded `file`: no document.
    pub(super) fn for_iframe(raw_url: String, file: Option<PendingDownload>) -> FetchedSubresource {
        FetchedSubresource {
            file,
            ..failed_document_subresource(raw_url, 204)
        }
    }
}

/// Request for the document of an `<iframe>`, kept to find out whether the answer is a file.
pub(super) struct IframeRequest {
    request: NetworkRequest,
    origin: Option<String>,
    profile: String,
    blocks_files: bool,
}

impl IframeRequest {
    /// Return `None` when `request` is not for the document of an `<iframe>`.
    pub(super) fn new(
        kind: WireSubresourceKind,
        blocks_files: bool,
        request: &NetworkRequest,
        origin: Option<&str>,
        profile: &str,
    ) -> Option<Self> {
        (kind == WireSubresourceKind::Document).then(|| Self {
            request: request.clone(),
            origin: origin.map(str::to_owned),
            profile: profile.to_owned(),
            blocks_files,
        })
    }

    /// Return `result`, or the file that it is.
    pub(super) async fn check(
        self,
        client: &NetworkClient,
        result: Result<RawSubresourceResponse, Option<NetError>>,
    ) -> Result<RawSubresourceResponse, NoResponse> {
        match result {
            Ok((200, _, headers, body, final_url)) if is_file(|name| header(&headers, name)) => {
                let answer = StreamingResponse::from_bytes(final_url, headers, body);
                Err(self.into_file(answer))
            }
            // A page of that size does not load, but a file does.
            Err(Some(error @ NetError::ResponseTooLarge { .. }))
                if self.request.method == Method::GET =>
            {
                match client.send_stream(&self.request).await {
                    Ok(answer) if answer.status() == 200 && is_file(|name| answer.header(name)) => {
                        Err(self.into_file(answer))
                    }
                    _ => Err(NoResponse::failed(Some(error))),
                }
            }
            result => result.map_err(NoResponse::failed),
        }
    }

    fn into_file(self, answer: StreamingResponse) -> NoResponse {
        if self.blocks_files {
            return NoResponse::File(None);
        }
        NoResponse::File(Some(PendingDownload::new(DownloadRequest {
            profile_id: Some(self.profile),
            referrer: self.request.referrer,
            initiator_origin: self.origin,
            answer: Some(answer),
            is_one_time: self.request.method != Method::GET,
            ..DownloadRequest::get(self.request.url)
        })))
    }
}
