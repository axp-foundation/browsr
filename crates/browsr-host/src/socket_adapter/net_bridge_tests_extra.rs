#![cfg(test)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use browsr_ipc::{RendererToHost, WireCredentialsMode, WireSubresourceHint, WireSubresourceKind};
use browsr_net::CookieJar;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::super::wire_codec::check_subresource_ack;
use super::tests::{fetch_page_subresources, read_full_http_request};
use super::{
    build_loopback_network_client, build_loopback_network_client_with_jar,
    build_subresource_headers, sanitize_fetch_response_headers,
};
use crate::socket_adapter::document_fetch::fetch_document_html;

#[test]
fn check_subresource_ack_extracts_credits_writes_and_rejects_legacy_or_mismatch() {
    let writes = vec![
        ("k1".to_owned(), Some("v1".to_owned())),
        ("k2".to_owned(), None),
    ];
    let (credits, ok_writes, ok_child_writes) = check_subresource_ack(
        RendererToHost::SubresourceAck {
            stream_id: 7,
            credits: 3,
            local_storage_writes: writes.clone(),
            child_storage_writes: Vec::new(),
            idb_ops: Vec::new(),
        },
        7,
    )
    .expect("matching stream_id ack");
    assert_eq!(credits, 3);
    assert_eq!(ok_writes, writes);
    assert!(ok_child_writes.is_empty());

    let mismatch = check_subresource_ack(
        RendererToHost::SubresourceAck {
            stream_id: 8,
            credits: 1,
            local_storage_writes: Vec::new(),
            child_storage_writes: Vec::new(),
            idb_ops: Vec::new(),
        },
        7,
    );
    assert!(mismatch.is_err());

    let legacy = check_subresource_ack(
        RendererToHost::ActionOutcome {
            applied: true,
            mutation_seq: 1,
            detail: None,
            dialogs: Vec::new(),
        },
        7,
    );
    assert!(legacy.is_err());

    let cancelled = check_subresource_ack(RendererToHost::SubresourceCancel { stream_id: 7 }, 7);
    assert!(cancelled.is_err());
}

#[test]
fn sanitize_fetch_response_headers_enforces_cors_expose_headers_and_same_origin() {
    let raw = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Cache-Control".to_owned(), "no-cache".to_owned()),
        ("X-Public-Hdr".to_owned(), "visible".to_owned()),
        ("X-Secret-Hdr".to_owned(), "hidden".to_owned()),
        (
            "Access-Control-Expose-Headers".to_owned(),
            " X-Public-Hdr , Set-Cookie , X-Axp-Url ".to_owned(),
        ),
        ("Set-Cookie".to_owned(), "sid=1".to_owned()),
        ("Set-Cookie2".to_owned(), "sid2=2".to_owned()),
        ("X-Axp-Url".to_owned(), "spoofed".to_owned()),
    ];

    let cross = sanitize_fetch_response_headers(&raw, true, false);
    assert!(cross.contains(&("content-type".to_owned(), "application/json".to_owned())));
    assert!(cross.contains(&("cache-control".to_owned(), "no-cache".to_owned())));
    assert!(cross.contains(&("x-public-hdr".to_owned(), "visible".to_owned())));
    assert!(!cross.iter().any(|(k, _)| k == "x-secret-hdr"));
    assert!(!cross.iter().any(|(k, _)| k == "set-cookie"));
    assert!(!cross.iter().any(|(k, _)| k == "set-cookie2"));
    assert!(!cross.iter().any(|(k, _)| k.starts_with("x-axp-")));

    let same = sanitize_fetch_response_headers(&raw, false, false);
    assert!(same.contains(&("x-public-hdr".to_owned(), "visible".to_owned())));
    assert!(same.contains(&("x-secret-hdr".to_owned(), "hidden".to_owned())));
    assert!(!same.iter().any(|(k, _)| k == "content-type"));
    assert!(!same.iter().any(|(k, _)| k == "set-cookie"));
    assert!(!same.iter().any(|(k, _)| k == "set-cookie2"));
    assert!(!same.iter().any(|(k, _)| k.starts_with("x-axp-")));

    let wildcard_raw = vec![
        ("X-Secret-Hdr".to_owned(), "allowed-by-star".to_owned()),
        ("Access-Control-Expose-Headers".to_owned(), "*".to_owned()),
        ("Set-Cookie".to_owned(), "sid=1".to_owned()),
        ("X-Axp-Kind".to_owned(), "spoof".to_owned()),
    ];
    let wildcard = sanitize_fetch_response_headers(&wildcard_raw, true, false);
    assert!(wildcard.contains(&("x-secret-hdr".to_owned(), "allowed-by-star".to_owned())));
    assert!(!wildcard.iter().any(|(k, _)| k == "set-cookie"));
    assert!(!wildcard.iter().any(|(k, _)| k.starts_with("x-axp-")));
}

#[test]
fn sanitize_fetch_response_headers_credentialed_wildcard_is_literal() {
    let raw = vec![
        ("Cache-Control".to_owned(), "no-store".to_owned()),
        ("X-Secret-Hdr".to_owned(), "hidden-when-cred".to_owned()),
        ("X-Public-Hdr".to_owned(), "named".to_owned()),
        (
            "Access-Control-Expose-Headers".to_owned(),
            "*, X-Public-Hdr".to_owned(),
        ),
        ("Set-Cookie".to_owned(), "sid=1".to_owned()),
    ];

    let uncred = sanitize_fetch_response_headers(&raw, true, false);
    assert!(uncred.contains(&("x-secret-hdr".to_owned(), "hidden-when-cred".to_owned())));
    assert!(uncred.contains(&("x-public-hdr".to_owned(), "named".to_owned())));
    assert!(!uncred.iter().any(|(k, _)| k == "set-cookie"));

    let cred = sanitize_fetch_response_headers(&raw, true, true);
    assert!(cred.contains(&("cache-control".to_owned(), "no-store".to_owned())));
    assert!(cred.contains(&("x-public-hdr".to_owned(), "named".to_owned())));
    assert!(!cred.iter().any(|(k, _)| k == "x-secret-hdr"));
    assert!(!cred.iter().any(|(k, _)| k == "set-cookie"));
}

#[tokio::test]
async fn fetch_page_subresources_credentialed_cross_origin_requires_allow_credentials() {
    let missing_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind missing-acac listener");
    let missing_addr = missing_listener.local_addr().expect("missing addr");
    let ok_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ok-acac listener");
    let ok_addr = ok_listener.local_addr().expect("ok addr");

    let base_origin = "http://127.0.0.1:1".to_owned();
    let base_origin_missing = base_origin.clone();
    let missing_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = missing_listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: {base_origin_missing}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    let base_origin_ok = base_origin.clone();
    let ok_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = ok_listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: {base_origin_ok}\r\nAccess-Control-Allow-Credentials: TRUE\r\nAccess-Control-Expose-Headers: *\r\nX-Secret-Hdr: hidden\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("{base_origin}/index.html");
    let hints = vec![
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{missing_addr}/no-acac"),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::Include,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
            referrer: None,
            blocks_files: false,
        },
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{ok_addr}/with-acac"),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::Include,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
            referrer: None,
            blocks_files: false,
        },
    ];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    missing_srv.abort();
    ok_srv.abort();

    assert_eq!(failures, 1);
    assert_eq!(fetched.len(), 2);

    assert_eq!(fetched[0].status, 0);
    assert!(!fetched[0].timed_out);
    assert!(fetched[0].body.is_empty());

    assert_eq!(fetched[1].status, 200);
    assert!(!fetched[1].timed_out);
    let ok_hdrs = build_subresource_headers(&fetched[1], 1);
    assert!(!ok_hdrs.iter().any(|(k, _)| k == "x-secret-hdr"));
}

#[tokio::test]
async fn fetch_page_subresources_enforces_fetch_timeout_ms() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind delayed listener");
    let addr = listener.local_addr().expect("delayed addr");
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/index.html");
    let hints = vec![WireSubresourceHint {
        kind: WireSubresourceKind::Fetch,
        raw_url: "/slow".to_owned(),
        method: Some("GET".to_owned()),
        headers: Vec::new(),
        body: None,
        credentials: WireCredentialsMode::SameOrigin,
        timeout_ms: Some(25),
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

    assert_eq!(failures, 1);
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
    assert_eq!(fetched[0].raw_url, "/slow");
    assert_eq!(fetched[0].status, 0);
    assert!(fetched[0].timed_out);
    assert!(fetched[0].body.is_empty());

    let hdrs = build_subresource_headers(&fetched[0], 9);
    assert!(hdrs.contains(&("x-axp-timeout".to_owned(), "1".to_owned())));
}

#[tokio::test]
async fn fetch_page_subresources_filters_cross_origin_fetch_headers_by_cors_expose() {
    let same_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind same-origin listener");
    let same_addr = same_listener.local_addr().expect("same addr");
    let cross_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind cross-origin listener");
    let cross_addr = cross_listener.local_addr().expect("cross addr");

    let same_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = same_listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Public-Hdr: pub\r\nX-Secret-Hdr: sec\r\nSet-Cookie: s=1\r\nX-Axp-Spoof: bad\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    let cross_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = cross_listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: X-Public-Hdr\r\nX-Public-Hdr: pub\r\nX-Secret-Hdr: sec\r\nSet-Cookie: c=1\r\nX-Axp-Spoof: bad\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{same_addr}/index.html");
    let cross_url = format!("http://{cross_addr}/api");
    let hints = vec![
        WireSubresourceHint::get(WireSubresourceKind::Fetch, "/same"),
        WireSubresourceHint::get(WireSubresourceKind::Fetch, cross_url),
    ];

    let (fetched, failures) =
        fetch_page_subresources(&client, &base_url, hints, false, "default").await;
    same_srv.abort();
    cross_srv.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 2);

    let same_hdrs = build_subresource_headers(&fetched[0], 1);
    assert!(same_hdrs.contains(&("x-public-hdr".to_owned(), "pub".to_owned())));
    assert!(same_hdrs.contains(&("x-secret-hdr".to_owned(), "sec".to_owned())));
    assert!(!same_hdrs.iter().any(|(k, _)| k == "set-cookie"));
    assert!(!same_hdrs.iter().any(|(k, _)| k == "x-axp-spoof"));

    let cross_hdrs = build_subresource_headers(&fetched[1], 1);
    assert!(cross_hdrs.contains(&("x-public-hdr".to_owned(), "pub".to_owned())));
    assert!(!cross_hdrs.iter().any(|(k, _)| k == "x-secret-hdr"));
    assert!(!cross_hdrs.iter().any(|(k, _)| k == "set-cookie"));
    assert!(!cross_hdrs.iter().any(|(k, _)| k == "x-axp-spoof"));
}

#[tokio::test]
async fn fetch_page_subresources_same_origin_omit_sends_no_cookie_header() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let raw = read_full_http_request(&mut stream).await;
                let req = String::from_utf8_lossy(&raw);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = if path == "/set" {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=secret; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
                } else {
                    let cookie = req
                        .lines()
                        .skip(1)
                        .find_map(|line| {
                            line.split_once(':').and_then(|(k, v)| {
                                k.trim()
                                    .eq_ignore_ascii_case("cookie")
                                    .then(|| v.trim().to_owned())
                            })
                        })
                        .unwrap_or_else(|| "none".to_owned());
                    let body = format!("ck:{cookie}");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let client = build_loopback_network_client_with_jar(Arc::clone(&jar)).expect("loopback client");
    let origin = format!("http://{addr}");
    let doc = fetch_document_html(&client, &format!("{origin}/set"), false, "default")
        .await
        .expect("fetch set-cookie page");
    assert_eq!(
        doc.as_ref().map(|d| (d.status, d.html.as_str())),
        Some((200, "ok"))
    );

    let echo = |credentials| {
        let mut hint = WireSubresourceHint::get(WireSubresourceKind::Fetch, "/echo".to_owned());
        hint.credentials = credentials;
        hint
    };
    let hints = vec![
        echo(WireCredentialsMode::Omit),
        echo(WireCredentialsMode::SameOrigin),
    ];
    let (fetched, failures) = fetch_page_subresources(
        &client,
        &format!("{origin}/index.html"),
        hints,
        false,
        "default",
    )
    .await;
    server.abort();

    assert_eq!(failures, 0);
    assert_eq!(fetched.len(), 2);
    assert_eq!(fetched[0].status, 200);
    assert_eq!(fetched[0].body, b"ck:none");
    let omit_hdrs = build_subresource_headers(&fetched[0], 1);
    assert!(omit_hdrs.contains(&("x-axp-credentials".to_owned(), "omit".to_owned())));

    assert_eq!(fetched[1].status, 200);
    assert!(String::from_utf8_lossy(&fetched[1].body).contains("sid=secret"));
    let same_hdrs = build_subresource_headers(&fetched[1], 1);
    assert!(same_hdrs.contains(&("x-axp-credentials".to_owned(), "same-origin".to_owned())));
}

#[tokio::test]
async fn fetch_page_subresources_rejects_cross_origin_wildcard_acao_with_include() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind wildcard listener");
    let addr = listener.local_addr().expect("wildcard addr");
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_full_http_request(&mut stream).await;
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecret";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let hints = vec![WireSubresourceHint {
        kind: WireSubresourceKind::Fetch,
        raw_url: format!("http://{addr}/cred-star"),
        method: Some("GET".to_owned()),
        headers: Vec::new(),
        body: None,
        credentials: WireCredentialsMode::Include,
        timeout_ms: None,
        request_id: None,
        revalidation_etag: None,
        request_origin: None,
        iframe_slot: None,
        iframe_size: None,
        referrer: None,
        blocks_files: false,
    }];
    let (fetched, failures) = fetch_page_subresources(
        &client,
        "http://127.0.0.1:1/index.html",
        hints,
        false,
        "default",
    )
    .await;
    server.abort();

    assert_eq!(failures, 1);
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].status, 0);
    assert!(fetched[0].body.is_empty());
}

#[tokio::test]
async fn fetch_page_subresources_rejects_cross_origin_acao_mismatch_and_missing() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mismatch listener");
    let addr = listener.local_addr().expect("mismatch addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let raw = read_full_http_request(&mut stream).await;
                let req = String::from_utf8_lossy(&raw);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = if path == "/mismatch" {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: http://other.example\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let hints = vec![
        WireSubresourceHint::get(
            WireSubresourceKind::Fetch,
            format!("http://{addr}/mismatch"),
        ),
        WireSubresourceHint::get(WireSubresourceKind::Fetch, format!("http://{addr}/missing")),
    ];
    let (fetched, failures) = fetch_page_subresources(
        &client,
        "http://127.0.0.1:1/index.html",
        hints,
        false,
        "default",
    )
    .await;
    server.abort();

    assert_eq!(failures, 2);
    assert_eq!(fetched.len(), 2);
    assert_eq!(fetched[0].status, 0);
    assert!(fetched[0].body.is_empty());
    assert_eq!(fetched[1].status, 0);
    assert!(fetched[1].body.is_empty());
}

fn preflight_test_response(method: &str, path: &str, req: &str) -> &'static str {
    let has_hdr = |key: &str, val: Option<&str>| {
        req.lines().any(|l| {
            l.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case(key)
                    && val.is_none_or(|want| v.trim().eq_ignore_ascii_case(want))
            })
        })
    };
    match (method, path) {
        ("OPTIONS", "/allow")
            if has_hdr("access-control-request-method", Some("DELETE"))
                && has_hdr("access-control-request-headers", Some("x-custom-action"))
                && !has_hdr("cookie", None) =>
        {
            "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: DELETE\r\nAccess-Control-Allow-Headers: x-custom-action\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
        ("OPTIONS", "/allow") => {
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
        ("DELETE", "/allow") => {
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 7\r\nConnection: close\r\n\r\ndeleted"
        }
        ("OPTIONS", "/deny") => {
            "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
        _ => "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    }
}

#[tokio::test]
async fn fetch_page_subresources_runs_options_preflight_for_cross_origin_delete_with_custom_header()
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind preflight listener");
    let addr = listener.local_addr().expect("preflight addr");
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_c = Arc::clone(&seen);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let seen_req = Arc::clone(&seen_c);
            tokio::spawn(async move {
                let raw = read_full_http_request(&mut stream).await;
                let req = String::from_utf8_lossy(&raw);
                let req_line = req.lines().next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("/");
                seen_req
                    .lock()
                    .expect("lock seen")
                    .push(format!("{method} {path}"));
                let resp = preflight_test_response(method, path, &req);
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let hints = vec![
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{addr}/allow"),
            method: Some("DELETE".to_owned()),
            headers: vec![("X-Custom-Action".to_owned(), "1".to_owned())],
            body: None,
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
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{addr}/deny"),
            method: Some("DELETE".to_owned()),
            headers: vec![("X-Custom-Action".to_owned(), "1".to_owned())],
            body: None,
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
    ];
    let (fetched, failures) = fetch_page_subresources(
        &client,
        "http://127.0.0.1:1/index.html",
        hints,
        false,
        "default",
    )
    .await;
    server.abort();

    assert_eq!(failures, 1);
    assert_eq!(fetched.len(), 2);
    assert_eq!(fetched[0].status, 200);
    assert_eq!(fetched[0].method.as_deref(), Some("DELETE"));
    assert_eq!(fetched[0].body, b"deleted");

    assert_eq!(fetched[1].status, 0);
    assert!(fetched[1].body.is_empty());

    let log = seen.lock().expect("lock seen").clone();
    let opt_allow = log.iter().position(|e| e == "OPTIONS /allow");
    let del_allow = log.iter().position(|e| e == "DELETE /allow");
    assert!(opt_allow.is_some() && del_allow.is_some() && opt_allow < del_allow);
    assert!(log.iter().any(|e| e == "OPTIONS /deny"));
    assert!(!log.iter().any(|e| e == "DELETE /deny"));
}

#[tokio::test]
async fn fetch_document_html_returns_the_page_of_an_error_status() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind challenge listener");
    let addr = listener.local_addr().expect("challenge addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let raw = read_full_http_request(&mut stream).await;
                let req = String::from_utf8_lossy(&raw);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, headers, body) = match path {
                    "/403-html" => (
                        "403 Forbidden",
                        "Content-Type: text/html; charset=utf-8\r\n",
                        "<!DOCTYPE html><html><title>Just a moment...</title></html>",
                    ),
                    "/429-html" => (
                        "429 Too Many Requests",
                        "Content-Type: application/xhtml+xml\r\n",
                        "<html><body><div class=\"cf-turnstile\"></div></body></html>",
                    ),
                    "/503-html" => (
                        "503 Service Unavailable",
                        "Content-Type: text/html\r\n",
                        "<html><body>Checking via challenges.cloudflare.com</body></html>",
                    ),
                    "/403-cf-mitigated" => (
                        "403 Forbidden",
                        "Cf-Mitigated: challenge\r\n",
                        "Just a moment while we check your browser",
                    ),
                    "/404-html" => (
                        "404 Not Found",
                        "Content-Type: text/html\r\n",
                        "<!DOCTYPE html><html><body>Not found</body></html>",
                    ),
                    "/403-plain" => (
                        "403 Forbidden",
                        "Content-Type: text/plain\r\n",
                        "<html><body>forbidden</body></html>",
                    ),
                    "/403-empty" => ("403 Forbidden", "Content-Type: text/html\r\n", ""),
                    "/403-forbidden-only" => {
                        ("403 Forbidden", "Content-Type: text/html\r\n", "forbidden")
                    }
                    _ => ("404 Not Found", "Content-Type: text/plain\r\n", "missing"),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    for (path, expected_status, expected_substr) in [
        ("/403-html", 403, "Just a moment..."),
        ("/429-html", 429, "cf-turnstile"),
        ("/503-html", 503, "challenges.cloudflare.com"),
        ("/403-cf-mitigated", 403, "Just a moment"),
        ("/404-html", 404, "Not found"),
        ("/403-plain", 403, "forbidden"),
        ("/403-forbidden-only", 403, "forbidden"),
    ] {
        let url = format!("http://{addr}{path}");
        let doc = fetch_document_html(&client, &url, false, "default")
            .await
            .unwrap_or_else(|e| panic!("expected pass-through for {path}, got error: {e}"))
            .expect("expected Some(doc)");
        assert_eq!(doc.status, expected_status, "wrong status for {path}");
        assert!(
            doc.html.contains(expected_substr),
            "response for {path} missing `{expected_substr}`: {}",
            doc.html
        );
    }

    let empty = format!("http://{addr}/403-empty");
    let result = fetch_document_html(&client, &empty, false, "default").await;
    assert!(result.is_err(), "nothing to show: {result:?}");

    server.abort();
}

#[tokio::test]
async fn fetch_document_html_returns_redirected_final_url() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind redirect listener");
    let addr = listener.local_addr().expect("redirect addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let raw = read_full_http_request(&mut stream).await;
                let req = String::from_utf8_lossy(&raw);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = match path {
                    "/start" => format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/brands/target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    "/brands/target" => {
                        let body = "<!DOCTYPE html><html><body>Redirected</body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned(),
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let start_url = format!("http://{addr}/start");
    let expected_final = format!("http://{addr}/brands/target");
    let doc = fetch_document_html(&client, &start_url, false, "default")
        .await
        .expect("redirect fetch succeeds")
        .expect("expected Some(doc)");
    assert_eq!(doc.status, 200);
    assert_eq!(doc.final_url, expected_final);
    assert!(doc.html.contains("Redirected"));

    server.abort();
}

#[tokio::test]
async fn forged_null_origin_fetch_rejected_without_committed_sandbox() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind forged listener");
    let addr = listener.local_addr().expect("forged addr");
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            hits_srv.fetch_add(1, Ordering::Relaxed);
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let resp = "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let client = build_loopback_network_client().expect("loopback client");
    let base_url = format!("http://{addr}/page.html");
    let committed = std::collections::HashSet::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let hint = WireSubresourceHint {
        kind: WireSubresourceKind::Fetch,
        raw_url: format!("http://{addr}/secret"),
        method: Some("GET".to_owned()),
        headers: Vec::new(),
        body: None,
        credentials: WireCredentialsMode::SameOrigin,
        request_id: Some(77),
        timeout_ms: None,
        revalidation_etag: None,
        request_origin: Some("null".to_owned()),
        iframe_slot: None,
        iframe_size: None,
        referrer: None,
        blocks_files: false,
    };

    let _failures = super::fetch_page_subresources_streaming(
        &client,
        &base_url,
        &committed,
        vec![hint],
        false,
        "default",
        1024 * 1024,
        tx,
    )
    .await;

    let (_, fetched) = rx.recv().await.expect("expected fetched outcome");
    let fetched = fetched.expect("expected fetched item");
    assert_eq!(fetched.status, 0, "forged null-origin fetch must fail");
    assert_eq!(
        hits.load(Ordering::Relaxed),
        0,
        "server must not receive forged null-origin fetch"
    );
    server.abort();
}

#[test]
fn extract_script_cors_headers_forwards_single_acao_and_drops_duplicates() {
    let single = vec![
        (
            "Content-Type".to_owned(),
            "application/javascript".to_owned(),
        ),
        ("Access-Control-Allow-Origin".to_owned(), " * ".to_owned()),
        ("Set-Cookie".to_owned(), "sid=secret".to_owned()),
    ];
    assert_eq!(
        super::extract_script_cors_headers(&single),
        vec![("access-control-allow-origin".to_owned(), "*".to_owned())]
    );

    let dup = vec![
        ("Access-Control-Allow-Origin".to_owned(), "*".to_owned()),
        (
            "access-control-allow-origin".to_owned(),
            "https://example.test".to_owned(),
        ),
    ];
    assert!(super::extract_script_cors_headers(&dup).is_empty());

    let none = vec![(
        "Content-Type".to_owned(),
        "application/javascript".to_owned(),
    )];
    assert!(super::extract_script_cors_headers(&none).is_empty());
}
