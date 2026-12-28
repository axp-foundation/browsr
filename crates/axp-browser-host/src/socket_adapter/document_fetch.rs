//! Fetch of the document that a tab shows.

use std::sync::Arc;

use axp_browser_net::{NetworkClient, NetworkRequest, NetworkResponse, SingleFlightKey};
use http::Method;

use super::net_bridge::{MAX_IPC_HTML_BYTES, active_profile, net_err, request_referrer};
use super::url_util::{format_origin, parse_origin, should_fetch_url};
use crate::error::HostError;

/// What the headers of a document response say about the document.
#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentHeaders {
    /// Values that the page itself needs.
    pub(crate) source: axp_browser_ipc::WireDocumentSource,
    /// `Cross-Origin-Opener-Policy` header. Empty when the response has none.
    pub(crate) opener_policy: String,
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
            source: axp_browser_ipc::WireDocumentSource {
                referrer: response.referrer.clone().unwrap_or_default(),
                referrer_policy: referrer_policy_header(&response.headers),
                window: axp_browser_ipc::WireWindowContext::default(),
            },
            opener_policy,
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
    let request = axp_browser_ipc::WireNavigation::get(url);
    fetch_document_request(client, &request, fetch_https, profile_id).await
}

/// Return the `Referrer-Policy` header, or an empty string when it names no known policy.
fn referrer_policy_header(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
        .filter_map(|(_, value)| axp_browser_proto::parse_referrer_policy(value))
        .next_back()
        .unwrap_or_default()
        .to_owned()
}

/// Fetch the document of a tab.
pub(crate) async fn fetch_document_request(
    client: &NetworkClient,
    navigation: &axp_browser_ipc::WireNavigation,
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
    request.top_level = Some(axp_browser_net::TopLevelNavigation {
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
    let resp = if navigation.source_origin.is_none() && navigation.post.is_none() {
        let key = SingleFlightKey::new(active_profile, origin_str, url);
        client.send_deduped_get(key, request).await
    } else {
        client.send(request).await.map(Arc::new)
    }
    .map_err(|e| net_err(e.to_string()))?;
    // An error status usually comes with a page that explains it, so that page loads.
    // Without one there is nothing to show, and the navigation fails.
    if resp.status >= 400 && resp.body.trim_ascii().is_empty() && navigation.post.is_none() {
        return Err(net_err(format!(
            "HTTP status {} for {}",
            resp.status, resp.final_url
        )));
    }
    let html = std::str::from_utf8(&resp.body)
        .map_err(|e| net_err(format!("invalid UTF-8 in HTTP response: {e}")))?
        .to_owned();
    Ok(Some(FetchedDocument {
        html,
        status: resp.status,
        final_url: resp.final_url.clone(),
        headers: DocumentHeaders::of_response(&resp),
    }))
}
