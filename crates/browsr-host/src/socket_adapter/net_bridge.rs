//! Host network bridge routing HTTP/HTTPS navigation and POST requests through `NetworkClient`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use browsr_ipc::{MAX_FRAME_BYTES, WireCredentialsMode, WireSubresourceHint, WireSubresourceKind};
use browsr_net::{
    CookieJar, IpFilterPolicy, NetError, NetworkClient, NetworkClientConfig, NetworkRequest,
    RequestReferrer, SingleFlightKey,
};
use http::Method;

use super::iframe_file::{IframeRequest, NoResponse};
use crate::adapter::ActionResult;
use crate::error::HostError;
pub(crate) use crate::socket_adapter::url_util::{
    FetchedSubresource, OriginTuple, build_subresource_headers, failed_document_subresource,
    failed_fetch_subresource, failed_image_subresource, failed_script_subresource, format_origin,
    host_key_for_url, parse_origin, resolve_subresource_url, should_fetch_url,
};
use crate::socket_adapter::url_util::{
    MAX_FETCH_RESPONSE_HEADERS, extract_raw_cache_headers, fail_subresource_outcome, is_data_url,
    prepare_subresource_request_headers, response_content_type,
};

pub(crate) const MAX_IPC_HTML_BYTES: usize = MAX_FRAME_BYTES - 64 * 1024;
const MAX_POST_RESPONSE_BYTES: usize = 64 * 1024;
/// Decoded byte cap per subresource. Large web apps ship single bundles of several MiB.
pub(crate) const MAX_SUBRESOURCE_BYTES: usize = 12 * 1024 * 1024;
const MIN_FETCH_TIMEOUT_MS: u32 = 1;
const MAX_FETCH_TIMEOUT_MS: u32 = 30_000;
const CORS_SAFELISTED_RESPONSE_HEADERS: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

pub(super) fn active_profile(client: &NetworkClient, fallback: &str) -> String {
    client
        .attached_cookie_profile()
        .unwrap_or_else(|| fallback.to_owned())
}

#[derive(Clone)]
pub(super) struct FetchCtx {
    pub(super) client: NetworkClient,
    pub(super) profile: String,
    pub(super) cookie_origin: String,
    pub(super) page_origin: Option<String>,
    pub(super) committed_origins: std::collections::HashSet<String>,
}

pub(super) fn net_err(message: impl Into<String>) -> HostError {
    HostError::RendererError {
        code: 4,
        message: message.into(),
    }
}

pub(crate) fn build_network_client_with_options(
    allow_loopback: bool,
    proxy_url: Option<&str>,
    browser_headers: bool,
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    let mut config = NetworkClientConfig {
        max_body_bytes: MAX_IPC_HTML_BYTES,
        browser_headers,
        proxy_url: proxy_url.map(str::to_owned),
        ..NetworkClientConfig::default()
    };
    if allow_loopback {
        config.ip_policy = IpFilterPolicy::AllowLoopback;
    }
    NetworkClient::new(config)
        .map(|c| c.with_cookie_jar(jar))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) fn build_loopback_network_client() -> Result<NetworkClient, String> {
    build_network_client_with_options(true, None, false, Arc::new(Mutex::new(CookieJar::new())))
}

#[cfg(test)]
pub(crate) fn build_loopback_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    build_network_client_with_options(true, None, false, jar)
}

pub(crate) fn require_network_client(
    slot: &Result<NetworkClient, String>,
) -> Result<&NetworkClient, HostError> {
    slot.as_ref()
        .map_err(|msg| net_err(format!("network client initialization failed: {msg}")))
}

/// Return the page that asks for a request, as the network client needs it.
pub(super) fn request_referrer(
    referrer: Option<browsr_ipc::WireReferrer>,
) -> Option<RequestReferrer> {
    referrer.map(|page| RequestReferrer {
        url: page.url,
        policy: page.policy,
    })
}

pub(crate) async fn execute_host_post(
    client: &NetworkClient,
    url: &str,
    payload_json: &str,
    mutation_seq: u64,
    initiator_origin: Option<String>,
    profile_id: &str,
) -> Result<ActionResult, HostError> {
    let payload: serde_json::Value = serde_json::from_str(payload_json)
        .map_err(|err| net_err(format!("invalid JSON payload from renderer: {err}")))?;
    let body = serde_json::to_vec(&payload)
        .map_err(|err| net_err(format!("failed to serialize JSON payload: {err}")))?;
    let active_profile = active_profile(client, profile_id);
    let origin_str = initiator_origin
        .clone()
        .or_else(|| parse_origin(url).as_ref().map(format_origin))
        .unwrap_or_else(|| "default".to_owned());
    let request = NetworkRequest {
        method: Method::POST,
        url: url.to_owned(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Some(body),
        max_body_bytes: Some(MAX_POST_RESPONSE_BYTES),
        cookie_context: Some((active_profile, origin_str)),
        cors_request_origin: initiator_origin,
        top_level: None,
        referrer: None,
    };
    let resp = client
        .send(request)
        .await
        .map_err(|e| net_err(e.to_string()))?;
    let resp_body = String::from_utf8(resp.body)
        .map_err(|e| net_err(format!("invalid UTF-8 in HTTP response: {e}")))?;
    Ok(ActionResult {
        applied: (200..300).contains(&resp.status),
        mutation_seq,
        detail: Some(format!("http {}: {resp_body}", resp.status)),
        dialogs: Vec::new(),
    })
}

pub(crate) fn check_same_origin_post(
    frame_id: u64,
    frame_origin: Option<&OriginTuple>,
    target_url: &str,
) -> Result<String, HostError> {
    let target = parse_origin(target_url).ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "invalid origin in renderer HTTP POST target `{target_url}`"
        ))
    })?;
    let origin = frame_origin.ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "frame {frame_id} has no committed origin for HTTP POST"
        ))
    })?;
    let src = format_origin(origin);
    if origin != &target {
        let dst = format_origin(&target);
        return Err(HostError::SiteIsolationViolation(format!(
            "cross-origin HTTP POST blocked: frame origin {src} vs target {dst}"
        )));
    }
    Ok(src)
}

fn fnv1a_64_hex(bytes: &[u8]) -> Option<String> {
    (!bytes.is_empty()).then(|| browsr_ipc::fnv1a_64_hex(bytes))
}

pub(super) fn fetch_body_hash(kind: WireSubresourceKind, body: Option<&[u8]>) -> Option<String> {
    (kind == WireSubresourceKind::Fetch)
        .then_some(body)
        .flatten()
        .and_then(fnv1a_64_hex)
}

fn is_forbidden_fetch_header(lower: &str) -> bool {
    lower.starts_with("x-axp-") || lower == "set-cookie" || lower == "set-cookie2"
}

fn header_csv_tokens<'a>(
    headers: &'a [(String, String)],
    target_name: &'a str,
) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(name, _)| name.eq_ignore_ascii_case(target_name))
        .flat_map(|(_, value)| value.split(',').map(str::trim).filter(|t| !t.is_empty()))
}

fn preflight_request_headers(headers: &[(String, String)]) -> Vec<String> {
    let mut names: Vec<String> = headers
        .iter()
        .filter(|(k, v)| match k.trim().to_ascii_lowercase().as_str() {
            "accept" | "accept-language" | "content-language" => false,
            "content-type" => !matches!(
                v.split(';')
                    .next()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            ),
            _ => true,
        })
        .map(|(k, _)| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn cors_origin_allowed(
    headers: &[(String, String)],
    page_origin: Option<&str>,
    include_credentials: bool,
) -> bool {
    let mut values = headers.iter().filter_map(|(k, v)| {
        k.eq_ignore_ascii_case("access-control-allow-origin")
            .then_some(v.trim())
    });
    let (Some(acao), None) = (values.next(), values.next()) else {
        return false;
    };
    let exact = page_origin.is_some_and(|origin| acao.eq_ignore_ascii_case(origin));
    if include_credentials {
        let acac = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("access-control-allow-credentials")
                && v.trim().eq_ignore_ascii_case("true")
        });
        exact && acao != "*" && acac
    } else {
        acao == "*" || exact
    }
}

fn preflight_allowed(
    headers: &[(String, String)],
    method: &str,
    requested_headers: &[String],
    include_credentials: bool,
) -> bool {
    let method_ok = matches!(method, "GET" | "HEAD" | "POST")
        || header_csv_tokens(headers, "access-control-allow-methods")
            .any(|t| (t == "*" && !include_credentials) || t.eq_ignore_ascii_case(method));
    if !method_ok {
        return false;
    }
    if requested_headers.is_empty() {
        return true;
    }
    let allowed: Vec<String> = header_csv_tokens(headers, "access-control-allow-headers")
        .map(str::to_ascii_lowercase)
        .collect();
    (!include_credentials && allowed.iter().any(|t| t == "*"))
        || requested_headers
            .iter()
            .all(|req| allowed.iter().any(|a| a == req))
}

pub(crate) fn sanitize_fetch_response_headers(
    headers: &[(String, String)],
    is_cross_origin: bool,
    with_credentials: bool,
) -> Vec<(String, String)> {
    let (mut allow_all, mut exposed) = (false, Vec::new());
    if is_cross_origin {
        for token in header_csv_tokens(headers, "access-control-expose-headers") {
            if token == "*" && !with_credentials {
                allow_all = true;
            } else {
                exposed.push(token.to_ascii_lowercase());
            }
        }
    }
    let mut out = Vec::new();
    for (name, value) in headers {
        if out.len() >= MAX_FETCH_RESPONSE_HEADERS {
            break;
        }
        let lower = name.to_ascii_lowercase();
        if is_forbidden_fetch_header(&lower) || (!is_cross_origin && lower == "content-type") {
            continue;
        }
        let allowed = !is_cross_origin
            || allow_all
            || CORS_SAFELISTED_RESPONSE_HEADERS.contains(&lower.as_str())
            || exposed.iter().any(|h| h == &lower);
        if allowed {
            out.push((lower, value.clone()));
        }
    }
    out
}

pub(super) fn normalized_fetch_method(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|m| !m.is_empty())
        .map_or_else(|| "GET".to_owned(), str::to_ascii_uppercase)
}

pub(super) type RawSubresourceResponse =
    (u16, Option<String>, Vec<(String, String)>, Vec<u8>, String);

async fn send_subresource_request(
    ctx: &FetchCtx,
    request: NetworkRequest,
    resolved: &str,
    use_dedup: bool,
    timeout_ms: Option<u32>,
) -> Result<RawSubresourceResponse, Option<NetError>> {
    let fut = async {
        if use_dedup {
            let key =
                SingleFlightKey::new(ctx.profile.clone(), ctx.cookie_origin.clone(), resolved);
            ctx.client.send_deduped_get(key, request).await.map(|r| {
                let ct = response_content_type(&r.headers).map(str::to_owned);
                (
                    r.status,
                    ct,
                    r.headers.clone(),
                    r.body.clone(),
                    r.final_url.clone(),
                )
            })
        } else {
            ctx.client.send(request).await.map(|r| {
                let ct = response_content_type(&r.headers).map(str::to_owned);
                (r.status, ct, r.headers, r.body, r.final_url)
            })
        }
    };
    let result = match timeout_ms {
        Some(ms) => {
            let dur = Duration::from_millis(u64::from(
                ms.clamp(MIN_FETCH_TIMEOUT_MS, MAX_FETCH_TIMEOUT_MS),
            ));
            let Ok(res) = tokio::time::timeout(dur, fut).await else {
                return Err(None);
            };
            res
        }
        None => fut.await,
    };
    result.map_err(Some)
}

async fn run_cors_preflight(
    ctx: &FetchCtx,
    effective_origin: Option<&str>,
    resolved: &str,
    method_str: &str,
    hint: &WireSubresourceHint,
    max_body_bytes: usize,
) -> Result<(), bool> {
    let acrh = preflight_request_headers(&hint.headers);
    if matches!(method_str, "GET" | "HEAD" | "POST") && acrh.is_empty() {
        return Ok(());
    }
    let origin = effective_origin.unwrap_or("null").to_owned();
    let mut headers = vec![
        ("origin".to_owned(), origin),
        (
            "access-control-request-method".to_owned(),
            method_str.to_owned(),
        ),
    ];
    if !acrh.is_empty() {
        headers.push(("access-control-request-headers".to_owned(), acrh.join(",")));
    }
    let request = NetworkRequest {
        method: Method::OPTIONS,
        url: resolved.to_owned(),
        headers,
        body: None,
        max_body_bytes: Some(max_body_bytes),
        cookie_context: None,
        cors_request_origin: effective_origin.map(str::to_owned),
        top_level: None,
        referrer: request_referrer(hint.referrer.clone()),
    };
    let (status, _, resp_headers, _, _) =
        send_subresource_request(ctx, request, resolved, false, hint.timeout_ms)
            .await
            .map_err(|err| err.is_none())?;
    let include_cred = hint.credentials == WireCredentialsMode::Include;
    let ok = (200..300).contains(&status)
        && cors_origin_allowed(&resp_headers, effective_origin, include_cred)
        && preflight_allowed(&resp_headers, method_str, &acrh, include_cred);
    ok.then_some(()).ok_or(false)
}

fn resolve_effective_subresource_origin<'a>(
    ctx: &'a FetchCtx,
    claimed_origin: Option<&'a str>,
    is_doc_sandboxed: bool,
) -> Result<Option<&'a str>, ()> {
    if is_doc_sandboxed {
        return Ok(ctx.page_origin.as_deref());
    }
    match claimed_origin.filter(|o| !o.is_empty()) {
        Some(claimed) if ctx.committed_origins.contains(claimed) => Ok(Some(claimed)),
        Some(_) => Err(()),
        None => Ok(ctx.page_origin.as_deref()),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_subresource_network_request(
    ctx: &FetchCtx,
    method: Method,
    resolved: &str,
    hint: &mut WireSubresourceHint,
    max_body_bytes: usize,
    is_fetch: bool,
    is_cross_origin: bool,
    is_doc_sandboxed: bool,
    effective_origin: Option<&str>,
) -> NetworkRequest {
    if hint.kind == WireSubresourceKind::Document && method != Method::GET {
        let origin = effective_origin.filter(|_| !is_doc_sandboxed);
        hint.headers
            .push(("origin".to_owned(), origin.unwrap_or("null").to_owned()));
    }
    let include_credentials = hint.credentials == WireCredentialsMode::Include;
    let send_cookies = !is_doc_sandboxed
        && (!is_fetch
            || include_credentials
            || (hint.credentials == WireCredentialsMode::SameOrigin && !is_cross_origin));
    NetworkRequest {
        method,
        url: resolved.to_owned(),
        headers: prepare_subresource_request_headers(
            std::mem::take(&mut hint.headers),
            hint.revalidation_etag.take(),
            is_fetch,
            is_cross_origin,
            effective_origin,
        ),
        body: hint.body.take(),
        max_body_bytes: Some(max_body_bytes),
        cookie_context: send_cookies.then(|| (ctx.profile.clone(), ctx.cookie_origin.clone())),
        cors_request_origin: effective_origin.map(str::to_owned),
        top_level: None,
        referrer: request_referrer(hint.referrer.take()),
    }
}

/// Remove the referrer when it names a page that the host did not load in this tab.
///
/// A renderer can lie about the page that asks.
fn drop_unknown_referrer(ctx: &FetchCtx, hint: &mut WireSubresourceHint) {
    hint.referrer = hint.referrer.take().filter(|page| {
        parse_origin(&page.url).is_some_and(|origin| {
            let origin = format_origin(&origin);
            ctx.page_origin.as_ref() == Some(&origin) || ctx.committed_origins.contains(&origin)
        })
    });
}

/// Fetch the resource of `hint`. The answer names the `<iframe>` that asked, errors included.
pub(super) async fn fetch_single_subresource(
    ctx: FetchCtx,
    hint: WireSubresourceHint,
    resolved: String,
    max_body_bytes: usize,
) -> Option<FetchedSubresource> {
    let (iframe_slot, iframe_size) = (hint.iframe_slot, hint.iframe_size);
    let fetched = fetch_resource(ctx, hint, resolved, max_body_bytes).await?;
    Some(FetchedSubresource {
        iframe_slot,
        iframe_size,
        ..fetched
    })
}

async fn fetch_resource(
    ctx: FetchCtx,
    mut hint: WireSubresourceHint,
    resolved: String,
    max_body_bytes: usize,
) -> Option<FetchedSubresource> {
    let (kind, request_id, credentials) = (hint.kind, hint.request_id, hint.credentials);
    let raw_url = std::mem::take(&mut hint.raw_url);
    let is_fetch = kind == WireSubresourceKind::Fetch;
    let method_str = normalized_fetch_method(hint.method.as_deref());
    let body_hash = fetch_body_hash(kind, hint.body.as_deref());
    let fail = |to| {
        fail_subresource_outcome(
            kind,
            request_id,
            &raw_url,
            &method_str,
            body_hash.as_ref(),
            credentials,
            to,
        )
    };
    let Ok(method) = Method::from_bytes(method_str.as_bytes()) else {
        return fail(false);
    };
    let req_origin = hint.request_origin.take();
    let is_doc_sandboxed =
        kind == WireSubresourceKind::Document && req_origin.as_deref() == Some("null");
    drop_unknown_referrer(&ctx, &mut hint);
    let Ok(effective_origin) =
        resolve_effective_subresource_origin(&ctx, req_origin.as_deref(), is_doc_sandboxed)
    else {
        return fail(false);
    };
    let target_origin = parse_origin(&resolved).map(|o| format_origin(&o));
    let is_cross_origin =
        effective_origin == Some("null") || target_origin.as_deref() != effective_origin;
    let include_credentials = credentials == WireCredentialsMode::Include;
    if let Err(to) = maybe_preflight(
        is_fetch && is_cross_origin,
        &ctx,
        effective_origin,
        &resolved,
        &method_str,
        &hint,
        max_body_bytes,
    )
    .await
    {
        return fail(to);
    }
    let (status, content_type, headers, body, final_url) = match send_fetched_subresource(
        &ctx,
        method,
        &resolved,
        &mut hint,
        max_body_bytes,
        is_fetch,
        is_cross_origin,
        is_doc_sandboxed,
        effective_origin,
    )
    .await
    {
        Ok(resp) => resp,
        Err(NoResponse::Failed { timed_out }) => return fail(timed_out),
        Err(NoResponse::File(file)) => return Some(NoResponse::for_iframe(raw_url, file)),
    };
    if is_fetch
        && is_cross_origin
        && !cors_origin_allowed(&headers, effective_origin, include_credentials)
    {
        return fail(false);
    }
    let status = if kind == WireSubresourceKind::Document && status >= 400 {
        // An iframe shows the page that comes with an error status.
        200
    } else {
        status
    };
    if !is_fetch && !(200..300).contains(&status) {
        return non_ok_subresource_outcome(kind, raw_url, status);
    }
    Some(finish_fetched_subresource(
        request_id,
        kind,
        raw_url,
        (!final_url.is_empty()).then_some(final_url),
        is_doc_sandboxed,
        status,
        content_type,
        headers,
        body,
        method_str,
        body_hash,
        credentials,
        is_cross_origin,
        include_credentials,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn send_fetched_subresource(
    ctx: &FetchCtx,
    method: Method,
    resolved: &str,
    hint: &mut WireSubresourceHint,
    max_body_bytes: usize,
    is_fetch: bool,
    is_cross_origin: bool,
    is_doc_sandboxed: bool,
    effective_origin: Option<&str>,
) -> Result<RawSubresourceResponse, NoResponse> {
    let use_dedup =
        !is_fetch && method == Method::GET && hint.headers.is_empty() && hint.body.is_none();
    let timeout_ms = hint.timeout_ms;
    let request = build_subresource_network_request(
        ctx,
        method,
        resolved,
        hint,
        max_body_bytes,
        is_fetch,
        is_cross_origin,
        is_doc_sandboxed,
        effective_origin,
    );
    let iframe = IframeRequest::new(
        hint.kind,
        hint.blocks_files,
        &request,
        effective_origin,
        &ctx.profile,
    );
    let result = send_subresource_request(ctx, request, resolved, use_dedup, timeout_ms).await;
    match iframe {
        Some(iframe) => iframe.check(&ctx.client, result).await,
        None => result.map_err(NoResponse::failed),
    }
}

async fn maybe_preflight(
    needed: bool,
    ctx: &FetchCtx,
    effective_origin: Option<&str>,
    resolved: &str,
    method_str: &str,
    hint: &WireSubresourceHint,
    max_body_bytes: usize,
) -> Result<(), bool> {
    if !needed {
        return Ok(());
    }
    run_cors_preflight(
        ctx,
        effective_origin,
        resolved,
        method_str,
        hint,
        max_body_bytes,
    )
    .await
}

fn non_ok_subresource_outcome(
    kind: WireSubresourceKind,
    raw_url: String,
    status: u16,
) -> Option<FetchedSubresource> {
    match kind {
        WireSubresourceKind::Script => Some(failed_script_subresource(raw_url, status)),
        WireSubresourceKind::Image => Some(failed_image_subresource(raw_url, status)),
        WireSubresourceKind::Document => Some(failed_document_subresource(raw_url, status)),
        _ => None,
    }
}

fn extract_script_cors_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut values = headers.iter().filter_map(|(k, v)| {
        k.eq_ignore_ascii_case("access-control-allow-origin")
            .then_some(v.trim())
    });
    match (values.next(), values.next()) {
        (Some(acao), None) if !acao.is_empty() => {
            vec![("access-control-allow-origin".to_owned(), acao.to_owned())]
        }
        _ => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_fetched_subresource(
    request_id: Option<u64>,
    kind: WireSubresourceKind,
    raw_url: String,
    final_url: Option<String>,
    sandboxed: bool,
    status: u16,
    content_type: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    method_str: String,
    body_hash: Option<String>,
    credentials: WireCredentialsMode,
    is_cross_origin: bool,
    include_credentials: bool,
) -> FetchedSubresource {
    let is_fetch = kind == WireSubresourceKind::Fetch;
    let (resp_headers, cache_headers) = if is_fetch {
        (
            sanitize_fetch_response_headers(&headers, is_cross_origin, include_credentials),
            extract_raw_cache_headers(&headers),
        )
    } else if kind == WireSubresourceKind::Script {
        (extract_script_cors_headers(&headers), Vec::new())
    } else {
        (Vec::new(), Vec::new())
    };
    FetchedSubresource {
        request_id,
        kind,
        raw_url,
        final_url,
        sandboxed,
        status,
        content_type,
        headers: resp_headers,
        cache_headers,
        body,
        method: is_fetch.then_some(method_str),
        body_hash,
        credentials: is_fetch.then_some(credentials),
        timed_out: false,
        iframe_slot: None,
        iframe_size: None,
        file: None,
    }
}

pub(crate) async fn fetch_single_hint(
    client: &NetworkClient,
    base_url: &str,
    committed_origins: &std::collections::HashSet<String>,
    hint: WireSubresourceHint,
    fetch_https: bool,
    profile_id: &str,
    max_body_bytes: usize,
) -> Option<FetchedSubresource> {
    if is_data_url(&hint.raw_url) {
        return failed_non_fetchable_hint(&hint);
    }
    let Some(resolved) = resolve_subresource_url(base_url, &hint.raw_url) else {
        return failed_non_fetchable_hint(&hint);
    };
    if !should_fetch_url(&resolved, fetch_https) {
        return failed_non_fetchable_hint(&hint);
    }
    let page_origin = parse_origin(base_url).as_ref().map(format_origin);
    let mut allowed_origins = committed_origins.clone();
    if let Some(ref po) = page_origin {
        allowed_origins.insert(po.clone());
    }
    let ctx = FetchCtx {
        client: client.clone(),
        profile: active_profile(client, profile_id),
        cookie_origin: page_origin.clone().unwrap_or_else(|| "default".to_owned()),
        page_origin,
        committed_origins: allowed_origins,
    };
    fetch_single_subresource(ctx, hint, resolved, max_body_bytes).await
}

use super::net_bridge_streaming::failed_non_fetchable_hint;
pub(crate) use super::net_bridge_streaming::fetch_page_subresources_streaming;

#[cfg(test)]
#[path = "net_bridge_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "net_bridge_tests_extra.rs"]
mod tests_extra;
