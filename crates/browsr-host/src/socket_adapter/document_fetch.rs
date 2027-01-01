//! Fetch of the document that a tab shows.

use std::sync::Arc;

use browsr_net::{
    NetError, NetworkClient, NetworkRequest, NetworkResponse, SingleFlightKey, StreamingResponse,
};
use browsr_proto::LoadErrorKind;
use http::Method;

use super::net_bridge::{MAX_IPC_HTML_BYTES, active_profile, net_err, request_referrer};
use super::url_util::{format_origin, parse_origin, should_fetch_url};
use crate::downloads::{DownloadRequest, PendingDownload};
use crate::error::HostError;

/// What the headers of a document response say about the document.
#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentHeaders {
    /// Values that the page itself needs.
    pub(crate) source: browsr_ipc::WireDocumentSource,
    /// `Cross-Origin-Opener-Policy` header. Empty when the response has none.
    pub(crate) opener_policy: String,
    /// Whether the document answers a form that was sent with `POST`.
    pub(crate) posted: bool,
}

impl DocumentHeaders {
    fn of_response(response: &NetworkResponse) -> Self {
        let opener_policy = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("cross-origin-opener-policy"))
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        Self {
            source: browsr_ipc::WireDocumentSource {
                referrer: response.referrer.clone().unwrap_or_default(),
                referrer_policy: referrer_policy_header(&response.headers),
                window: browsr_ipc::WireWindowContext::default(),
                undecoded: None,
            },
            opener_policy,
            posted: response.posted,
        }
    }
}

#[derive(Debug)]
pub(crate) struct FetchedDocument {
    pub(crate) html: String,
    pub(crate) status: u16,
    pub(crate) final_url: String,
    pub(crate) headers: DocumentHeaders,
}

/// Fetch the document at `url` as if the user typed the address.
#[cfg(test)]
pub(crate) async fn fetch_document_html(
    client: &NetworkClient,
    url: &str,
    fetch_https: bool,
    profile_id: &str,
) -> Result<Option<FetchedDocument>, HostError> {
    let request = browsr_ipc::WireNavigation::get(url);
    fetch_document_request(client, &request, fetch_https, profile_id).await
}

fn content_type(response: &NetworkResponse) -> &str {
    response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, value)| value.as_str())
}

/// Return the text of `body` when it is plain UTF-8 and `content_type` claims no other charset.
fn plain_text<'a>(body: &'a [u8], content_type: &str) -> Option<&'a str> {
    let content_type = content_type.to_ascii_lowercase();
    let is_other = content_type
        .split_once("charset")
        .is_some_and(|(_, charset)| !charset.contains("utf-8") && !charset.contains("utf8"));
    std::str::from_utf8(body).ok().filter(|_| !is_other)
}

/// Return the page `body` for its own process to decode, or `None` when it is plain UTF-8.
pub(super) fn undecoded_page(
    body: &[u8],
    content_type: &str,
) -> Option<browsr_ipc::WireUndecodedPage> {
    plain_text(body, content_type)
        .is_none()
        .then(|| browsr_ipc::WireUndecodedPage {
            bytes: body.to_vec(),
            content_type: content_type.to_owned(),
        })
}

/// Return the `Referrer-Policy` header, or an empty string when it names no known policy.
fn referrer_policy_header(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
        .filter_map(|(_, value)| browsr_proto::parse_referrer_policy(value))
        .next_back()
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Return whether the headers that `get` reads belong to a file to save.
pub(super) fn is_file<'a>(get: impl Fn(&str) -> Option<&'a str>) -> bool {
    browsr_net::should_trigger_download(get("content-disposition"), get("content-type"))
}

/// Return the download that goes on with `answer`.
fn file_request(
    navigation: &browsr_ipc::WireNavigation,
    profile_id: String,
    answer: StreamingResponse,
) -> PendingDownload {
    PendingDownload::new(DownloadRequest {
        profile_id: Some(profile_id),
        referrer: request_referrer(navigation.referrer.as_deref().cloned()),
        initiator_origin: navigation.source_origin.clone(),
        answer: Some(answer),
        is_one_time: navigation.post.is_some(),
        ..DownloadRequest::get(&navigation.url)
    })
}

/// Open the address of `request` again when it is a file. A page of that size does not load.
async fn open_large_file(
    client: &NetworkClient,
    navigation: &browsr_ipc::WireNavigation,
    request: NetworkRequest,
) -> Option<PendingDownload> {
    let answer = client.send_stream(&request).await.ok()?;
    if answer.status() != 200 || !is_file(|name| answer.header(name)) {
        return None;
    }
    let (profile, _) = request.cookie_context?;
    Some(file_request(navigation, profile, answer))
}

/// Fetch the document of a tab.
///
/// A file to save comes back as [`HostError::Attachment`].
pub(crate) async fn fetch_document_request(
    client: &NetworkClient,
    navigation: &browsr_ipc::WireNavigation,
    fetch_https: bool,
    profile_id: &str,
) -> Result<Option<FetchedDocument>, HostError> {
    let url = navigation.url.as_str();
    if let Some((html, final_url)) =
        super::url_util::decode_inline_html_url(url, MAX_IPC_HTML_BYTES).map_err(net_err)?
    {
        return Ok(Some(FetchedDocument {
            html,
            status: 200,
            final_url,
            headers: DocumentHeaders::default(),
        }));
    }
    if !should_fetch_url(url, fetch_https) {
        return Ok(None);
    }
    let mut request = NetworkRequest::get(url);
    request.max_body_bytes = Some(MAX_IPC_HTML_BYTES);
    let active_profile = active_profile(client, profile_id);
    let origin_str = parse_origin(url)
        .as_ref()
        .map_or_else(|| "default".to_owned(), format_origin);
    request.cookie_context = Some((active_profile.clone(), origin_str.clone()));
    request.top_level = Some(browsr_net::TopLevelNavigation {
        initiator_origin: navigation.source_origin.clone(),
    });
    request.referrer = request_referrer(navigation.referrer.as_deref().cloned());
    if let Some(post) = &navigation.post {
        request.method = Method::POST;
        request
            .headers
            .push(("content-type".to_owned(), post.content_type.clone()));
        request.body = Some(post.body.clone());
    }
    let again = navigation.post.is_none().then(|| request.clone());
    let resp = if navigation.source_origin.is_none() && navigation.post.is_none() {
        let key = SingleFlightKey::new(active_profile.clone(), origin_str, url);
        client.send_deduped_get(key, request).await
    } else {
        client.send(request).await.map(Arc::new)
    };
    let resp = match resp {
        Ok(resp) => resp,
        Err(err) => {
            if let (NetError::ResponseTooLarge { .. }, Some(request)) = (&err, again)
                && let Some(file) = open_large_file(client, navigation, request).await
            {
                return Err(HostError::Attachment(file));
            }
            return Err(HostError::PageLoad {
                kind: err.load_error_kind(),
                message: err.to_string(),
            });
        }
    };
    if resp.status == 200 && is_file(|name| header(&resp.headers, name)) {
        let answer = StreamingResponse::from_bytes(
            resp.final_url.clone(),
            resp.headers.clone(),
            resp.body.clone(),
        );
        let file = file_request(navigation, active_profile, answer);
        return Err(HostError::Attachment(file));
    }
    let bad_answer = |message| HostError::PageLoad {
        kind: LoadErrorKind::BadAnswer,
        message,
    };
    // An error status usually comes with a page that explains it, so that page loads.
    // Without one there is nothing to show, and the navigation fails.
    if resp.status >= 400 && resp.body.trim_ascii().is_empty() && navigation.post.is_none() {
        return Err(bad_answer(format!(
            "HTTP status {} for {}",
            resp.status, resp.final_url
        )));
    }
    let mut headers = DocumentHeaders::of_response(&resp);
    let ct = content_type(&resp);
    let (html, undecoded) = match plain_text(&resp.body, ct) {
        Some(text) => (text.to_owned(), None),
        None => (
            String::new(),
            Some(browsr_ipc::WireUndecodedPage {
                bytes: resp.body.clone(),
                content_type: ct.to_owned(),
            }),
        ),
    };
    headers.source.undecoded = undecoded;
    Ok(Some(FetchedDocument {
        html,
        status: resp.status,
        final_url: resp.final_url.clone(),
        headers,
    }))
}
