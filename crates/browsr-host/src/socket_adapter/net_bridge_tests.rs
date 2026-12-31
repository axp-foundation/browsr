#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use browsr_ipc::{WireCredentialsMode, WireSubresourceHint, WireSubresourceKind};
use browsr_net::CookieJar;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn a_form_page_loads_by_post_even_with_an_error_status() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut seen = Vec::new();
        let mut buf = [0u8; 2048];
        while !seen.ends_with(b"user=me") {
            let n = stream.read(&mut buf).await.expect("read");
            assert!(n > 0, "request ended early");
            seen.extend_from_slice(&buf[..n]);
        }
        let page = "<p>wrong password</p>";
        let reply = format!(
            "HTTP/1.1 422 Unprocessable Content\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
            page.len()
        );
        stream.write_all(reply.as_bytes()).await.expect("write");
        String::from_utf8_lossy(&seen).to_lowercase()
    });
    let client = super::build_network_client_with_options(
        true,
        None,
        false,
        Arc::new(Mutex::new(CookieJar::new())),
    )
    .expect("client");
    let navigation = browsr_ipc::WireNavigation {
        url: format!("http://{addr}/login"),
        replace: false,
        reload: false,
        source_origin: Some(format!("http://{addr}")),
        post: Some(browsr_ipc::WireFormPost {
            content_type: "application/x-www-form-urlencoded".to_owned(),
            body: b"user=me".to_vec(),
        }),
        referrer: None,
    };
    let document = crate::socket_adapter::document_fetch::fetch_document_request(
        &client,
        &navigation,
        false,
        "default",
    )
    .await
    .expect("load")
    .expect("document");
    assert_eq!(document.status, 422);
    assert_eq!(document.html, "<p>wrong password</p>");
    let request = server.await.expect("server");
    assert!(request.starts_with("post /login "), "{request}");
    assert!(
        request.contains(&format!("origin: http://{addr}\r\n")),
        "{request}"
    );
    assert!(request.contains("content-type: application/x-www-form-urlencoded"));
}

#[tokio::test]
async fn a_page_in_another_charset_reaches_its_process_undecoded() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        for (charset, body) in [
            ("", &b"caf\xe9"[..]),
            ("; charset=ISO-8859-1", b"plain"),
            ("; charset=UTF-8", b"plain"),
        ] {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let _ = stream.read(&mut [0u8; 2048]).await.expect("read");
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html{charset}\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.expect("head");
            stream.write_all(body).await.expect("body");
        }
    });
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let client = super::build_network_client_with_options(true, None, false, jar);
    let client = client.expect("client");
    let fetch = async |path: &str| {
        let request = browsr_ipc::WireNavigation::get(format!("{base}/{path}"));
        crate::socket_adapter::document_fetch::fetch_document_request(
            &client, &request, false, "default",
        )
        .await
        .expect("load")
        .expect("document")
    };
    for (path, bytes) in [("a", &b"caf\xe9"[..]), ("b", b"plain")] {
        let document = fetch(path).await;
        let page = document.headers.source.undecoded.expect("raw page");
        assert_eq!((document.html.as_str(), page.bytes.as_slice()), ("", bytes));
        assert!(page.content_type.starts_with("text/html"));
    }
    let document = fetch("c").await;
    assert_eq!(document.html, "plain");
    assert_eq!(document.headers.source.undecoded, None);
    server.await.expect("server");
}

pub(super) async fn fetch_page_subresources(
    client: &super::NetworkClient,
    base_url: &str,
    hints: Vec<WireSubresourceHint>,
    fetch_https: bool,
    profile_id: &str,
) -> (Vec<super::FetchedSubresource>, u64) {
    let mut committed = std::collections::HashSet::new();
    if let Some(o) = super::parse_origin(base_url)
        .as_ref()
        .map(super::format_origin)
    {
        committed.insert(o);
    }
    fetch_page_subresources_with_limit(
        client,
        base_url,
        &committed,
        hints,
        fetch_https,
        profile_id,
        super::MAX_SUBRESOURCE_BYTES,
    )
    .await
}

pub(super) async fn fetch_page_subresources_with_limit(
    client: &super::NetworkClient,
    base_url: &str,
    committed_origins: &std::collections::HashSet<String>,
    hints: Vec<WireSubresourceHint>,
    fetch_https: bool,
    profile_id: &str,
    max_body_bytes: usize,
) -> (Vec<super::FetchedSubresource>, u64) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let failures = super::fetch_page_subresources_streaming(
        client,
        base_url,
        committed_origins,
        hints,
        fetch_https,
        profile_id,
        max_body_bytes,
        tx,
    )
    .await;
    let mut indexed = Vec::new();
    while let Ok((idx, item)) = rx.try_recv() {
        indexed.extend(item.map(|item| (idx, item)));
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    (
        indexed.into_iter().map(|(_, item)| item).collect(),
        failures,
    )
}

use super::{
    FetchedSubresource, OriginTuple, build_loopback_network_client,
    build_loopback_network_client_with_jar, build_subresource_headers, execute_host_post,
    fnv1a_64_hex, parse_origin, resolve_subresource_url,
};
use crate::socket_adapter::document_fetch::fetch_document_html;

#[test]
fn build_subresource_headers_emits_fetch_kind() {
    let item = FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/items.json".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 200,
        content_type: Some("application/json".to_owned()),
        headers: vec![("X-Custom".to_owned(), "w15".to_owned())],
        body: br#"{"items":[]}"#.to_vec(),
        method: Some("GET".to_owned()),
        body_hash: None,
        credentials: Some(WireCredentialsMode::SameOrigin),
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let headers = build_subresource_headers(&item, 42);
    assert!(headers.contains(&("x-axp-kind".to_owned(), "fetch".to_owned())));
    assert!(headers.contains(&("x-axp-url".to_owned(), "/api/items.json".to_owned())));
    assert!(headers.contains(&("x-axp-frame-id".to_owned(), "42".to_owned())));
    assert!(headers.contains(&("x-axp-method".to_owned(), "GET".to_owned())));
    assert!(headers.contains(&("x-axp-credentials".to_owned(), "same-origin".to_owned())));
    assert!(headers.contains(&("content-type".to_owned(), "application/json".to_owned())));
    assert!(headers.contains(&("x-custom".to_owned(), "w15".to_owned())));
    assert!(!headers.iter().any(|(k, _)| k == "x-axp-body-hash"));
}

#[test]
fn build_subresource_headers_emits_post_method_for_fetch_hint() {
    let post_item = FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/submit".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 201,
        content_type: Some("application/json".to_owned()),
        headers: Vec::new(),
        body: br#"{"ok":true}"#.to_vec(),
        method: Some("POST".to_owned()),
        body_hash: None,
        credentials: Some(WireCredentialsMode::Include),
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let post_headers = build_subresource_headers(&post_item, 7);
    assert!(post_headers.contains(&("x-axp-method".to_owned(), "POST".to_owned())));
    assert!(post_headers.contains(&("x-axp-credentials".to_owned(), "include".to_owned())));

    let img_item = FetchedSubresource {
        kind: WireSubresourceKind::Image,
        raw_url: "/logo.png".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 200,
        content_type: None,
        headers: Vec::new(),
        body: Vec::new(),
        method: None,
        body_hash: None,
        credentials: None,
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let img_headers = build_subresource_headers(&img_item, 7);
    assert!(!img_headers.iter().any(|(k, _)| k == "x-axp-method"));
    assert!(!img_headers.iter().any(|(k, _)| k == "x-axp-credentials"));
}

#[test]
fn build_subresource_headers_emits_body_hash_only_for_non_empty_body() {
    let expected_hash = fnv1a_64_hex(b"a");
    assert_eq!(expected_hash.as_deref(), Some("af63dc4c8601ec8c"));
    assert_eq!(fnv1a_64_hex(b""), None);

    let post_item = FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/submit".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 200,
        content_type: Some("application/json".to_owned()),
        headers: Vec::new(),
        body: br#"{"ok":true}"#.to_vec(),
        method: Some("POST".to_owned()),
        body_hash: expected_hash,
        credentials: Some(WireCredentialsMode::SameOrigin),
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let post_headers = build_subresource_headers(&post_item, 3);
    assert!(post_headers.contains(&("x-axp-body-hash".to_owned(), "af63dc4c8601ec8c".to_owned(),)));

    let empty_post_item = FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/submit".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 200,
        content_type: None,
        headers: Vec::new(),
        body: Vec::new(),
        method: Some("POST".to_owned()),
        body_hash: fnv1a_64_hex(b""),
        credentials: Some(WireCredentialsMode::SameOrigin),
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let empty_headers = build_subresource_headers(&empty_post_item, 3);
    assert!(!empty_headers.iter().any(|(k, _)| k == "x-axp-body-hash"));

    let get_item = FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/items".to_owned(),
        final_url: None,
        sandboxed: false,
        status: 200,
        content_type: None,
        headers: Vec::new(),
        body: Vec::new(),
        method: Some("GET".to_owned()),
        body_hash: None,
        credentials: Some(WireCredentialsMode::SameOrigin),
        timed_out: false,
        request_id: None,
        cache_headers: Vec::new(),
        iframe_slot: None,
        iframe_size: None,
        file: None,
    };
    let get_headers = build_subresource_headers(&get_item, 3);
    assert!(!get_headers.iter().any(|(k, _)| k == "x-axp-body-hash"));
}

#[test]
fn resolve_subresource_url_resolves_absolute_protocol_root_and_relative() {
    let base = "http://Example.COM:80/dir/sub/page.html?x=1#top";
    assert_eq!(
        resolve_subresource_url(base, "logo.png").as_deref(),
        Some("http://example.com/dir/sub/logo.png")
    );
    assert_eq!(
        resolve_subresource_url(base, "../img/pic.png?v=2").as_deref(),
        Some("http://example.com/dir/img/pic.png?v=2")
    );
    assert_eq!(
        resolve_subresource_url(base, "/static/a.png").as_deref(),
        Some("http://example.com/static/a.png")
    );
    assert_eq!(
        resolve_subresource_url(base, "//cdn.example.net/x.png").as_deref(),
        Some("http://cdn.example.net/x.png")
    );
    assert_eq!(
        resolve_subresource_url(base, "https://other.test/y.png").as_deref(),
        Some("https://other.test/y.png")
    );
    assert_eq!(
        resolve_subresource_url(base, "data:image/png;base64,AA"),
        None
    );
    assert_eq!(resolve_subresource_url(base, "javascript:void(0)"), None);
    assert_eq!(resolve_subresource_url(base, "   "), None);
    assert_eq!(resolve_subresource_url("about:blank", "a.png"), None);
}

#[test]
fn decode_inline_html_preserves_browsr_urls() {
    for url in [
        "browsr://welcome",
        "browsr://settings",
        "browsr://settings#sync",
    ] {
        let decoded =
            super::super::url_util::decode_inline_html_url(url, super::MAX_IPC_HTML_BYTES)
                .expect("browsr:// URL must decode as empty inline HTML");
        assert_eq!(
            decoded,
            Some((
                "<!doctype html><html><body></body></html>".to_owned(),
                url.to_owned(),
            ))
        );
    }
    assert!(
        super::super::url_util::decode_inline_html_url(
            "file:///etc/passwd",
            super::MAX_IPC_HTML_BYTES
        )
        .expect("non-inline URL returns Ok(None)")
        .is_none()
    );
}

#[test]
fn parse_origin_strips_userinfo_and_normalizes() {
    assert_eq!(
        parse_origin("http://user:pass@Example.COM:80/secret"),
        Some(OriginTuple {
            scheme: "http".to_owned(),
            host: "example.com".to_owned(),
            port: 80,
        })
    );
    assert_eq!(
        parse_origin("https://alice@Example.COM:8443/app"),
        Some(OriginTuple {
            scheme: "https".to_owned(),
            host: "example.com".to_owned(),
            port: 8443,
        })
    );
    assert_eq!(
        parse_origin("http://user:pass@[::1]:80/a"),
        Some(OriginTuple {
            scheme: "http".to_owned(),
            host: "::1".to_owned(),
            port: 80,
        })
    );
    assert_eq!(
        parse_origin("http://a@b@Example.COM/path"),
        Some(OriginTuple {
            scheme: "http".to_owned(),
            host: "example.com".to_owned(),
            port: 80,
        })
    );
    assert_eq!(parse_origin("http://user@"), None);
}

async fn serve_staggered_subresources(
    listener: TcpListener,
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let active_c = Arc::clone(&active);
        let max_c = Arc::clone(&max_active);
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let idx: usize = path
                .strip_prefix("/s")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
            max_c.fetch_max(cur, Ordering::SeqCst);
            let delay_ms = 60u64.saturating_sub((idx as u64).saturating_mul(10));
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            active_c.fetch_sub(1, Ordering::SeqCst);
            let body = format!("body-{idx}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

#[tokio::test]
async fn fetch_page_subresources_runs_in_parallel_and_preserves_order() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn(serve_staggered_subresources(
        listener,
        Arc::clone(&active),
        Arc::clone(&max_active),
    ));

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let hints: Vec<WireSubresourceHint> = (0..8)
        .map(|i| WireSubresourceHint::get(WireSubresourceKind::Image, format!("/s{i}")))
        .collect();

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    server.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 8);
    for (i, item) in fetched.iter().enumerate() {
        assert_eq!(item.raw_url, format!("/s{i}"));
        assert_eq!(item.body, format!("body-{i}").into_bytes());
    }
    let peak = max_active.load(Ordering::SeqCst);
    assert!(peak >= 2, "expected parallel fetches, observed peak={peak}");
    assert!(
        peak <= 6,
        "expected per-host concurrency cap of 6, observed peak={peak}"
    );
}

#[tokio::test]
async fn fetch_page_subresources_counts_non_2xx_and_unresolvable_failures() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = match path {
                    "/ok" => {
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    }
                    "/missing" => {
                        "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 7\r\nConnection: close\r\n\r\nmissing"
                    }
                    _ => {
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom"
                    }
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let hints = vec![
        WireSubresourceHint::get(WireSubresourceKind::Stylesheet, "/ok"),
        WireSubresourceHint::get(WireSubresourceKind::Image, "/missing"),
        WireSubresourceHint::get(WireSubresourceKind::Script, "/boom"),
        WireSubresourceHint::get(WireSubresourceKind::Image, "data:image/png;base64,AA"),
        WireSubresourceHint::get(WireSubresourceKind::Stylesheet, "  DATA:text/css,body{}"),
        WireSubresourceHint::get(WireSubresourceKind::Script, "javascript:void(0)"),
    ];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;

    assert_eq!(fetched.len(), 4);
    assert_eq!(fetched[0].raw_url, "/ok");
    assert_eq!(fetched[0].status, 200);
    assert_eq!(fetched[1].raw_url, "/missing");
    assert_eq!(fetched[1].status, 404);
    assert_eq!(fetched[2].raw_url, "/boom");
    assert_eq!(fetched[2].status, 500);
    assert_eq!(fetched[3].raw_url, "javascript:void(0)");
    assert_eq!(fetched[3].status, 0);
    assert_eq!(failures, 3);

    let data_only = vec![
        WireSubresourceHint::get(WireSubresourceKind::Image, "data:image/png;base64,AA"),
        WireSubresourceHint::get(WireSubresourceKind::Image, "  DATA:image/svg+xml,<svg/>"),
    ];
    let (data_fetched, data_failures) =
        fetch_page_subresources(&client, &base_url, data_only, false, "default").await;
    server.abort();

    assert!(data_fetched.is_empty());
    assert_eq!(data_failures, 0);
}

#[tokio::test]
async fn net_bridge_uses_ephemeral_profile_id_in_cookie_context() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let cookie = match path {
                    "/page" => "doc=1; Path=/",
                    "/asset.css" => "sub=2; Path=/",
                    _ => "post=3; Path=/",
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: {cookie}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let client = build_loopback_network_client_with_jar(Arc::clone(&jar)).expect("loopback client");
    let origin = format!("http://{addr}");
    let page_url = format!("{origin}/page");
    let post_url = format!("{origin}/submit");

    let doc = fetch_document_html(&client, &page_url, false, "ephemeral-prof")
        .await
        .expect("fetch document");
    assert_eq!(
        doc.as_ref().map(|d| (d.status, d.html.as_str())),
        Some((200, "ok"))
    );

    let hints = vec![WireSubresourceHint::get(
        WireSubresourceKind::Stylesheet,
        "/asset.css",
    )];
    let (fetched, failures) =
        fetch_page_subresources(&client, &page_url, hints, false, "ephemeral-prof").await;
    assert_eq!(fetched.len(), 1);
    assert_eq!(failures, 0);

    let action = execute_host_post(
        &client,
        &post_url,
        r#"{"ok":true}"#,
        1,
        Some(origin.clone()),
        "ephemeral-prof",
    )
    .await
    .expect("execute post");
    assert!(action.applied);
    server.abort();

    let guard = jar.lock().expect("lock cookie jar");
    let custom_names: Vec<&str> = guard
        .cookies_for("ephemeral-prof", &origin, &origin)
        .into_iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(custom_names.contains(&"doc"));
    assert!(custom_names.contains(&"sub"));
    assert!(custom_names.contains(&"post"));
    assert!(guard.cookies_for("default", &origin, &origin).is_empty());
}

pub(super) async fn read_full_http_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut header_end = None;
    let mut content_len = 0usize;
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos + 4;
            header_end = Some(end);
            let head = String::from_utf8_lossy(&raw[..pos]);
            for line in head.lines().skip(1) {
                if let Some((name, val)) = line.split_once(':')
                    && name.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = val.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_len
        {
            break;
        }
    }
    raw
}

#[tokio::test]
async fn fetch_page_subresources_delivers_fetch_post_method_headers_and_body() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    let captured_c = Arc::clone(&captured);
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let req = read_full_http_request(&mut stream).await;
            *captured_c.lock().expect("lock captured") = req;
            let body = r#"{"created":true}"#;
            let resp = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let payload = br#"{"name":"widget"}"#.to_vec();
    let hints = vec![WireSubresourceHint {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/api/items".to_owned(),
        method: Some("POST".to_owned()),
        headers: vec![
            ("x-axp-test".to_owned(), "w11".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ],
        body: Some(payload),
        credentials: WireCredentialsMode::SameOrigin,
        timeout_ms: None,
        request_id: None,
        revalidation_etag: None,
        request_origin: None,
        iframe_slot: None,
        iframe_size: None,
        referrer: None,
        blocks_files: false,
    }];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    server.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[0].raw_url, "/api/items");
    assert_eq!(fetched[0].status, 201);
    assert_eq!(fetched[0].method.as_deref(), Some("POST"));
    assert_eq!(fetched[0].body_hash, fnv1a_64_hex(br#"{"name":"widget"}"#));
    assert_eq!(fetched[0].body, br#"{"created":true}"#);

    let raw_req = captured.lock().expect("lock captured").clone();
    let req_text = String::from_utf8(raw_req).expect("utf-8 request");
    let (head, body) = req_text
        .split_once("\r\n\r\n")
        .expect("http header/body separator");
    let mut lines = head.lines();
    let req_line = lines.next().expect("request line");
    assert!(
        req_line.starts_with("POST /api/items "),
        "unexpected request line: {req_line}"
    );
    let has_custom_header = lines.any(|line| {
        line.split_once(':')
            .is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("x-axp-test") && v.trim() == "w11")
    });
    assert!(has_custom_header, "missing x-axp-test: w11 in:\n{head}");
    assert_eq!(body, r#"{"name":"widget"}"#);
}

#[tokio::test]
async fn fetch_page_subresources_preserves_non_2xx_status_for_fetch_kind() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let body = r#"{"error":"not found"}"#;
            let resp = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let hints = vec![WireSubresourceHint::get(
        WireSubresourceKind::Fetch,
        "/api/missing",
    )];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    server.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[0].raw_url, "/api/missing");
    assert_eq!(fetched[0].status, 404);
    assert_eq!(fetched[0].method.as_deref(), Some("GET"));
    assert_eq!(fetched[0].content_type.as_deref(), Some("application/json"));
    assert_eq!(fetched[0].body, br#"{"error":"not found"}"#);
}

#[tokio::test]
async fn iframe_documents_keep_the_page_of_an_error_status() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let body = "<p>gone</p>";
            let resp = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let hints = vec![WireSubresourceHint::get(
        WireSubresourceKind::Document,
        "/missing",
    )];
    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    server.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].status, 200, "the engine commits the document");
    assert_eq!(fetched[0].body, b"<p>gone</p>");
}

#[tokio::test]
async fn fetch_page_subresources_returns_status_zero_sentinel_on_fetch_transport_failure() {
    // Bound without `listen`, so connections are refused and no other test can take the port.
    let reserved = tokio::net::TcpSocket::new_v4().expect("loopback socket");
    reserved
        .bind("127.0.0.1:0".parse().expect("loopback addr"))
        .expect("reserve loopback port");
    let closed_addr = reserved.local_addr().expect("reserved addr");

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{closed_addr}/index.html");
    let hints = vec![
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            method: Some("post".to_owned()),
            headers: Vec::new(),
            body: Some(br#"{"a":1}"#.to_vec()),
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
            referrer: None,
            blocks_files: false,
        },
        WireSubresourceHint::get(WireSubresourceKind::Image, "/logo.png"),
        WireSubresourceHint::get(WireSubresourceKind::Fetch, "javascript:void(0)"),
    ];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;

    assert_eq!(failures, 3);
    assert_eq!(fetched.len(), 3);

    assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[0].raw_url, "/api/submit");
    assert_eq!(fetched[0].status, 0);
    assert!(fetched[0].content_type.is_none());
    assert!(fetched[0].body.is_empty());
    assert_eq!(fetched[0].method.as_deref(), Some("POST"));
    assert_eq!(fetched[0].body_hash, fnv1a_64_hex(br#"{"a":1}"#));

    assert_eq!(fetched[1].kind, WireSubresourceKind::Image);
    assert_eq!(fetched[1].raw_url, "/logo.png");
    assert_eq!(fetched[1].status, 0);

    assert_eq!(fetched[2].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[2].raw_url, "javascript:void(0)");
    assert_eq!(fetched[2].status, 0);
    assert!(fetched[2].content_type.is_none());
    assert!(fetched[2].body.is_empty());
    assert_eq!(fetched[2].method.as_deref(), Some("GET"));
    assert!(fetched[2].body_hash.is_none());
}

#[tokio::test]
async fn fetch_page_subresources_emits_status_zero_sentinel_when_https_disallowed() {
    let client = build_loopback_network_client().expect("loopback client");
    let base_url = "http://127.0.0.1:1/index.html";
    let hints = vec![
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "https://example.com/api".to_owned(),
            method: Some("post".to_owned()),
            headers: Vec::new(),
            body: Some(b"a".to_vec()),
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
            referrer: None,
            blocks_files: false,
        },
        WireSubresourceHint::get(WireSubresourceKind::Fetch, "https://example.com/get"),
        WireSubresourceHint::get(WireSubresourceKind::Image, "https://example.com/img.png"),
    ];

    let (fetched, failures) =
        fetch_page_subresources(&client, base_url, hints, false, "default").await;

    assert_eq!(failures, 3);
    assert_eq!(fetched.len(), 3);

    assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[0].raw_url, "https://example.com/api");
    assert_eq!(fetched[0].status, 0);
    assert!(fetched[0].content_type.is_none());
    assert!(fetched[0].body.is_empty());
    assert_eq!(fetched[0].method.as_deref(), Some("POST"));
    assert_eq!(fetched[0].body_hash.as_deref(), Some("af63dc4c8601ec8c"));

    assert_eq!(fetched[1].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[1].raw_url, "https://example.com/get");
    assert_eq!(fetched[1].status, 0);
    assert!(fetched[1].content_type.is_none());
    assert!(fetched[1].body.is_empty());
    assert_eq!(fetched[1].method.as_deref(), Some("GET"));
    assert!(fetched[1].body_hash.is_none());
}
