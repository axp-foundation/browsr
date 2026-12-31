#![cfg(test)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use browsr_ipc::{
    FramedTransport, HostToRenderer, MAX_LOCAL_STORAGE_WRITES, MAX_SUBRESOURCE_HINTS,
    RendererToHost, WireResponse, WireSubresourceHint, WireSubresourceKind,
};
use browsr_net::{CookieJar, PartitionedStorage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::SocketPairAdapter;
use crate::adapter::EngineAdapter;

fn unique_storage_path(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "axp-host-webstorage-{tag}-{}-{id}.redb",
        std::process::id()
    ))
}

async fn spawn_ok_http_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (addr, handle)
}

async fn run_fake_child(
    mut child: FramedTransport,
    url: String,
    hint_count: usize,
    accept_subresources: bool,
) -> usize {
    let mut header_count = 0usize;
    while let Ok(req) = child.recv_request().await {
        let reply = match req.command {
            HostToRenderer::OpenUrl { tab_id, .. } => {
                let subresources = (0..hint_count)
                    .map(|i| WireSubresourceHint::get(WireSubresourceKind::Image, format!("/r{i}")))
                    .collect();
                RendererToHost::Navigated {
                    tab_id,
                    frame_id: 1,
                    origin_id: 1,
                    document_epoch: 1,
                    url: url.clone(),
                    subresources,
                    local_storage_writes: Vec::new(),
                    outbound_cross_process_messages: Vec::new(),
                    idb_ops: Vec::new(),
                }
            }
            HostToRenderer::SubresourceHeaders { stream_id, .. } => {
                header_count += 1;
                if accept_subresources {
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 1,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                } else {
                    RendererToHost::SubresourceCancel { stream_id }
                }
            }
            HostToRenderer::SubresourceChunk { stream_id, .. } => {
                if accept_subresources {
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 1,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                } else {
                    RendererToHost::SubresourceCancel { stream_id }
                }
            }
            _ => RendererToHost::Error {
                code: 4,
                message: "unexpected command".to_owned(),
            },
        };
        let resp = WireResponse {
            request_id: req.request_id,
            reply,
        };
        if child.send_response(&resp).await.is_err() {
            break;
        }
    }
    header_count
}

#[tokio::test]
async fn finish_navigation_clamps_subresource_hints_to_max() {
    let (addr, server) = spawn_ok_http_server().await;
    let url = format!("http://{addr}/");
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport);
    let child_task = tokio::spawn(run_fake_child(
        child_transport,
        url.clone(),
        MAX_SUBRESOURCE_HINTS + 10,
        true,
    ));

    let nav = adapter.open_url(1, &url).await.expect("open_url succeeds");
    assert_eq!(nav.frame_id, 1);
    assert_eq!(adapter.subresource_error_count(), 0);

    drop(adapter);
    let pushed_streams = child_task.await.expect("child task joins");
    server.abort();
    assert_eq!(pushed_streams, MAX_SUBRESOURCE_HINTS);
}

#[tokio::test]
async fn finish_navigation_counts_subresource_push_errors() {
    let (addr, server) = spawn_ok_http_server().await;
    let url = format!("http://{addr}/");
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport);
    let child_task = tokio::spawn(run_fake_child(child_transport, url.clone(), 2, false));

    let _ = adapter.open_url(1, &url).await.expect("open_url succeeds");
    assert_eq!(adapter.subresource_error_count(), 2);

    drop(adapter);
    let pushed_streams = child_task.await.expect("child task joins");
    server.abort();
    assert_eq!(pushed_streams, 2);
}

#[tokio::test]
async fn finish_navigation_counts_http_subresource_fetch_failures() {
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
                    "/" | "/r0" => {
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    }
                    "/r1" => {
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

    let url = format!("http://{addr}/");
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport);
    let child_task = tokio::spawn(run_fake_child(child_transport, url.clone(), 3, true));

    let _ = adapter.open_url(1, &url).await.expect("open_url succeeds");
    assert_eq!(adapter.subresource_error_count(), 2);

    drop(adapter);
    let pushed_streams = child_task.await.expect("child task joins");
    server.abort();
    assert_eq!(pushed_streams, 3);
}

#[tokio::test]
async fn with_profile_id_uses_custom_profile_in_cookie_context() {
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
                let cookie = if path == "/" {
                    "sid=custom; Path=/"
                } else {
                    "asset=yes; Path=/"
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
    let url = format!("http://{addr}/");
    let origin = format!("http://{addr}");
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::with_cookie_jar(host_transport, true, Arc::clone(&jar))
        .with_profile_id("tenant-alpha");
    let child_task = tokio::spawn(run_fake_child(child_transport, url.clone(), 1, true));

    let _ = adapter.open_url(1, &url).await.expect("open_url succeeds");
    assert_eq!(adapter.subresource_error_count(), 0);

    drop(adapter);
    let pushed_streams = child_task.await.expect("child task joins");
    server.abort();
    assert_eq!(pushed_streams, 1);

    let guard = jar.lock().expect("lock cookie jar");
    let custom_names: Vec<&str> = guard
        .cookies_for("tenant-alpha", &origin, &origin)
        .into_iter()
        .map(|c| c.name.as_str())
        .collect();
    assert!(custom_names.contains(&"sid"));
    assert!(custom_names.contains(&"asset"));
    assert!(guard.cookies_for("default", &origin, &origin).is_empty());
}

async fn run_storage_fake_child(
    mut child: FramedTransport,
    mut scripted_writes: std::collections::VecDeque<Vec<(String, Option<String>)>>,
) -> Vec<Vec<(String, String)>> {
    let mut received_seeds = Vec::new();
    while let Ok(req) = child.recv_request().await {
        let reply = match req.command {
            HostToRenderer::OpenUrl {
                tab_id,
                url,
                local_storage_seed,
                ..
            } => {
                received_seeds.push(local_storage_seed);
                RendererToHost::Navigated {
                    tab_id,
                    frame_id: 1,
                    origin_id: 1,
                    document_epoch: 1,
                    url,
                    subresources: Vec::new(),
                    local_storage_writes: scripted_writes.pop_front().unwrap_or_default(),
                    outbound_cross_process_messages: Vec::new(),
                    idb_ops: Vec::new(),
                }
            }
            HostToRenderer::Navigate {
                tab_id,
                frame_id,
                url,
                local_storage_seed,
                ..
            } => {
                received_seeds.push(local_storage_seed);
                RendererToHost::Navigated {
                    tab_id,
                    frame_id,
                    origin_id: 1,
                    document_epoch: 2,
                    url,
                    subresources: Vec::new(),
                    local_storage_writes: scripted_writes.pop_front().unwrap_or_default(),
                    outbound_cross_process_messages: Vec::new(),
                    idb_ops: Vec::new(),
                }
            }
            _ => RendererToHost::Error {
                code: 4,
                message: "unexpected command".to_owned(),
            },
        };
        let resp = WireResponse {
            request_id: req.request_id,
            reply,
        };
        if child.send_response(&resp).await.is_err() {
            break;
        }
    }
    received_seeds
}

#[tokio::test]
async fn local_storage_seed_loads_and_writes_persist_across_restarts() {
    let db_path = unique_storage_path("persist");
    let _ = std::fs::remove_file(&db_path);

    {
        let storage = Arc::new(PartitionedStorage::open(&db_path).expect("open storage"));
        let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter = SocketPairAdapter::for_loopback(host_transport)
            .with_profile_id("prof-a")
            .with_web_storage(storage);
        let writes = std::collections::VecDeque::from([
            vec![
                ("theme".to_owned(), Some("dark".to_owned())),
                ("token".to_owned(), Some("abc".to_owned())),
            ],
            vec![
                ("theme".to_owned(), Some("light".to_owned())),
                ("token".to_owned(), None),
            ],
        ]);
        let child_task = tokio::spawn(run_storage_fake_child(child_transport, writes));

        let nav = adapter
            .open_url(1, "https://App.Example.Test:443/home")
            .await
            .expect("open_url succeeds");
        let _ = adapter
            .navigate(1, nav.frame_id, "https://app.example.test/settings")
            .await
            .expect("navigate succeeds");

        drop(adapter);
        let seeds = child_task.await.expect("child task joins");
        assert_eq!(seeds.len(), 2);
        assert!(seeds[0].is_empty());
        assert_eq!(
            seeds[1],
            vec![
                ("theme".to_owned(), "dark".to_owned()),
                ("token".to_owned(), "abc".to_owned()),
            ]
        );
    }

    let reopened = Arc::new(PartitionedStorage::open(&db_path).expect("reopen storage"));
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport)
        .with_profile_id("prof-a")
        .with_web_storage(Arc::clone(&reopened));
    let child_task = tokio::spawn(run_storage_fake_child(
        child_transport,
        std::collections::VecDeque::new(),
    ));

    let _ = adapter
        .open_url(1, "https://app.example.test/dashboard")
        .await
        .expect("open_url after restart");
    let _ = adapter
        .open_url(2, "https://other.example.test/")
        .await
        .expect("open_url other origin");
    drop(adapter);
    let seeds = child_task.await.expect("child task joins");
    assert_eq!(seeds.len(), 2);
    assert_eq!(seeds[0], vec![("theme".to_owned(), "light".to_owned())]);
    assert!(seeds[1].is_empty());

    let (host_b, child_b) = FramedTransport::pair().expect("transport pair");
    let adapter_b = SocketPairAdapter::for_loopback(host_b)
        .with_profile_id("prof-b")
        .with_web_storage(reopened);
    let child_b_task = tokio::spawn(run_storage_fake_child(
        child_b,
        std::collections::VecDeque::new(),
    ));
    let _ = adapter_b
        .open_url(1, "https://app.example.test/dashboard")
        .await
        .expect("open_url other profile");
    drop(adapter_b);
    let seeds_b = child_b_task.await.expect("child b joins");
    assert_eq!(seeds_b, vec![Vec::<(String, String)>::new()]);

    let _ = std::fs::remove_file(&db_path);
}

async fn spawn_ok_server() -> (u16, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ok server");
    let port = listener.local_addr().expect("local addr").port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, task)
}

#[tokio::test]
async fn local_storage_restart_persists_top_origin_and_excludes_child_origin() {
    let db_path = unique_storage_path("restart-origin-iso");
    let _ = std::fs::remove_file(&db_path);
    let (p1, srv1) = spawn_ok_server().await;
    let (p2, srv2) = spawn_ok_server().await;
    let (p3, srv3) = spawn_ok_server().await;

    {
        let storage = Arc::new(PartitionedStorage::open(&db_path).expect("open storage"));
        let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
        let adapter = SocketPairAdapter::for_loopback(host_transport)
            .with_profile_id("prof-iso")
            .with_web_storage(storage);
        let writes = std::collections::VecDeque::from([
            vec![("top_key".to_owned(), Some("top_val".to_owned()))],
            vec![("child_key".to_owned(), Some("child_val".to_owned()))],
            vec![("host_key".to_owned(), Some("host_val".to_owned()))],
        ]);
        let child_task = tokio::spawn(run_storage_fake_child(child_transport, writes));

        let _ = adapter
            .open_url(1, &format!("http://127.0.0.1:{p1}/top.html"))
            .await
            .expect("open top origin");
        let _ = adapter
            .open_url(2, &format!("http://127.0.0.1:{p2}/child.html"))
            .await
            .expect("open child port origin");
        let _ = adapter
            .open_url(3, &format!("http://localhost:{p1}/host.html"))
            .await
            .expect("open localhost origin");

        assert_eq!(adapter.storage_error_count(), 0);
        drop(adapter);
        let seeds = child_task.await.expect("child task joins");
        assert_eq!(seeds.len(), 3);
        assert!(seeds.iter().all(Vec::is_empty));
    }

    let reopened = Arc::new(PartitionedStorage::open(&db_path).expect("reopen storage"));
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport)
        .with_profile_id("prof-iso")
        .with_web_storage(reopened);
    let child_task = tokio::spawn(run_storage_fake_child(
        child_transport,
        std::collections::VecDeque::new(),
    ));

    let _ = adapter
        .open_url(1, &format!("http://127.0.0.1:{p1}/after.html"))
        .await
        .expect("reopen top origin");
    let _ = adapter
        .open_url(2, &format!("http://127.0.0.1:{p2}/after.html"))
        .await
        .expect("reopen child port origin");
    let _ = adapter
        .open_url(3, &format!("http://localhost:{p1}/after.html"))
        .await
        .expect("reopen localhost origin");
    let _ = adapter
        .open_url(4, &format!("http://127.0.0.1:{p3}/after.html"))
        .await
        .expect("reopen fresh port origin");
    assert_eq!(adapter.storage_error_count(), 0);
    drop(adapter);
    let seeds = child_task.await.expect("child task joins");
    assert_eq!(seeds.len(), 4);
    assert_eq!(seeds[0], vec![("top_key".to_owned(), "top_val".to_owned())]);
    assert_eq!(
        seeds[1],
        vec![("child_key".to_owned(), "child_val".to_owned())]
    );
    assert_eq!(
        seeds[2],
        vec![("host_key".to_owned(), "host_val".to_owned())]
    );
    assert!(seeds[3].is_empty());

    srv1.abort();
    srv2.abort();
    srv3.abort();
    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn local_storage_writes_are_clamped_to_max_limit() {
    let db_path = unique_storage_path("clamp");
    let _ = std::fs::remove_file(&db_path);

    let storage = Arc::new(PartitionedStorage::open(&db_path).expect("open storage"));
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport).with_web_storage(storage);
    let overflow_writes: Vec<(String, Option<String>)> = (0..(MAX_LOCAL_STORAGE_WRITES + 16))
        .map(|i| (format!("k{i:04}"), Some(format!("v{i}"))))
        .collect();
    let child_task = tokio::spawn(run_storage_fake_child(
        child_transport,
        std::collections::VecDeque::from([overflow_writes]),
    ));

    let _ = adapter
        .open_url(1, "https://clamp.example.test/write")
        .await
        .expect("open_url write");
    let _ = adapter
        .open_url(2, "https://clamp.example.test/read")
        .await
        .expect("open_url read");
    drop(adapter);

    let seeds = child_task.await.expect("child task joins");
    assert_eq!(seeds.len(), 2);
    assert!(seeds[0].is_empty());
    assert_eq!(seeds[1].len(), MAX_LOCAL_STORAGE_WRITES);
    assert_eq!(seeds[1][0], ("k0000".to_owned(), "v0".to_owned()));
    assert_eq!(
        seeds[1][MAX_LOCAL_STORAGE_WRITES - 1],
        (
            format!("k{:04}", MAX_LOCAL_STORAGE_WRITES - 1),
            format!("v{}", MAX_LOCAL_STORAGE_WRITES - 1)
        )
    );

    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn storage_error_count_increments_on_corrupt_local_storage_json() {
    let db_path = unique_storage_path("corrupt-json");
    let _ = std::fs::remove_file(&db_path);

    let storage = Arc::new(PartitionedStorage::open(&db_path).expect("open storage"));
    storage
        .set(
            "default\0https://example.test",
            "https://corrupt.example.test",
            super::LOCAL_STORAGE_KEY,
            b"{not valid json",
        )
        .expect("seed corrupt json");

    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter =
        SocketPairAdapter::for_loopback(host_transport).with_web_storage(Arc::clone(&storage));
    assert_eq!(adapter.storage_error_count(), 0);

    let child_task = tokio::spawn(run_storage_fake_child(
        child_transport,
        std::collections::VecDeque::from([vec![("recovered".to_owned(), Some("yes".to_owned()))]]),
    ));

    let _ = adapter
        .open_url(1, "https://corrupt.example.test/page")
        .await
        .expect("open_url with corrupt seed");
    assert_eq!(adapter.storage_error_count(), 2);

    let raw_after_nav = storage
        .get(
            "default\0https://example.test",
            "https://corrupt.example.test",
            super::LOCAL_STORAGE_KEY,
        )
        .expect("read raw storage");
    assert_eq!(
        raw_after_nav.as_deref(),
        Some(b"{not valid json".as_slice())
    );

    adapter.persist_local_storage_writes(
        "https://corrupt.example.test/page",
        vec![("extra".to_owned(), Some("value".to_owned()))],
    );
    assert_eq!(adapter.storage_error_count(), 3);
    let raw_after_write = storage
        .get(
            "default\0https://example.test",
            "https://corrupt.example.test",
            super::LOCAL_STORAGE_KEY,
        )
        .expect("read raw storage after persist");
    assert_eq!(
        raw_after_write.as_deref(),
        Some(b"{not valid json".as_slice())
    );

    let _ = adapter
        .open_url(2, "https://corrupt.example.test/next")
        .await
        .expect("open_url still succeeds with empty seed");
    assert_eq!(adapter.storage_error_count(), 4);

    drop(adapter);
    let seeds = child_task.await.expect("child task joins");
    assert_eq!(seeds.len(), 2);
    assert!(seeds[0].is_empty());
    assert!(seeds[1].is_empty());

    let _ = std::fs::remove_file(&db_path);
}

#[tokio::test]
async fn push_subresource_enforces_renderer_credit_flow_control() {
    let (host_transport, mut child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport);
    let child_task = tokio::spawn(async move {
        while let Ok(req) = child_transport.recv_request().await {
            let reply = match req.command {
                HostToRenderer::SubresourceHeaders { stream_id, .. } => {
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 0,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                _ => RendererToHost::Error {
                    code: 4,
                    message: "unexpected command".to_owned(),
                },
            };
            if child_transport
                .send_response(&WireResponse {
                    request_id: req.request_id,
                    reply,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let err = adapter
        .push_subresource(1, "/asset.bin", "application/octet-stream", b"abc")
        .await
        .expect_err("zero credits must fail");
    assert!(matches!(
        err,
        crate::error::HostError::Ipc(ref msg)
            if msg == "renderer granted zero subresource credits"
    ));

    drop(adapter);
    let _ = child_task.await;
}

#[tokio::test]
async fn subresource_ack_local_storage_writes_persist_to_web_storage() {
    let (addr, server) = spawn_ok_http_server().await;
    let url = format!("http://{addr}/");
    let db_path = unique_storage_path("subresource-ack");
    let _ = std::fs::remove_file(&db_path);

    let storage = Arc::new(PartitionedStorage::open(&db_path).expect("open storage"));
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter = SocketPairAdapter::for_loopback(host_transport).with_web_storage(storage);

    let child_task = spawn_subresource_ack_child(child_transport);

    let _ = adapter.open_url(1, &url).await.expect("first open_url");
    let _ = adapter.open_url(2, &url).await.expect("second open_url");
    assert_eq!(adapter.subresource_error_count(), 0);
    assert_eq!(adapter.storage_error_count(), 0);

    drop(adapter);
    let seeds = child_task.await.expect("child task joins");
    server.abort();
    let _ = std::fs::remove_file(&db_path);

    assert_eq!(seeds.len(), 2);
    assert!(seeds[0].is_empty());
    assert_eq!(
        seeds[1],
        vec![
            ("from_fetch".to_owned(), "ok".to_owned()),
            ("initial".to_owned(), "2".to_owned()),
        ]
    );
}

fn spawn_subresource_ack_child(
    mut child: FramedTransport,
) -> tokio::task::JoinHandle<Vec<Vec<(String, String)>>> {
    tokio::spawn(async move {
        let mut received_seeds = Vec::new();
        let mut nav_count = 0usize;
        while let Ok(req) = child.recv_request().await {
            let reply = match req.command {
                HostToRenderer::OpenUrl {
                    tab_id,
                    url,
                    local_storage_seed,
                    ..
                } => {
                    received_seeds.push(local_storage_seed);
                    nav_count += 1;
                    let (subresources, local_storage_writes) = if nav_count == 1 {
                        (
                            vec![WireSubresourceHint::get(
                                WireSubresourceKind::Fetch,
                                "/api/data",
                            )],
                            vec![("initial".to_owned(), Some("1".to_owned()))],
                        )
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    RendererToHost::Navigated {
                        tab_id,
                        frame_id: 1,
                        origin_id: 1,
                        document_epoch: nav_count as u64,
                        url,
                        subresources,
                        local_storage_writes,
                        outbound_cross_process_messages: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                HostToRenderer::SubresourceHeaders { stream_id, .. } => {
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 1,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                HostToRenderer::SubresourceChunk { stream_id, eof, .. } => {
                    let writes = if eof {
                        vec![
                            ("from_fetch".to_owned(), Some("ok".to_owned())),
                            ("initial".to_owned(), Some("2".to_owned())),
                        ]
                    } else {
                        Vec::new()
                    };
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 1,
                        local_storage_writes: writes,
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                _ => RendererToHost::Error {
                    code: 4,
                    message: "unexpected command".to_owned(),
                },
            };
            if child
                .send_response(&WireResponse {
                    request_id: req.request_id,
                    reply,
                })
                .await
                .is_err()
            {
                break;
            }
        }
        received_seeds
    })
}

#[tokio::test]
async fn allow_loopback_with_cookie_jar_keeps_https_enabled_and_records_status() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind challenge listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let body = "<!DOCTYPE html><html><title>Just a moment...</title></html>";
            let resp = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let (host_transport, child_transport) = FramedTransport::pair().expect("transport pair");
    let adapter =
        SocketPairAdapter::with_cookie_jar_and_options(host_transport, true, jar, None, false);
    assert!(
        adapter.fetch_https,
        "allow_loopback must not disable https://"
    );
    assert_eq!(adapter.last_http_status(), None);

    let url = format!("http://{addr}/challenge");
    let child_task = tokio::spawn(run_fake_child(child_transport, url.clone(), 0, true));
    let _ = adapter
        .open_url(1, &url)
        .await
        .expect("403 HTML passthrough");
    assert_eq!(adapter.last_http_status(), Some(403));

    drop(adapter);
    let _ = child_task.await;
    server.abort();
}

type PushedStatuses = Arc<Mutex<Vec<(u16, Option<String>)>>>;

async fn spawn_origin_test_server() -> (u16, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let port = listener.local_addr().expect("local addr").port();
    let api_requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let api_requests_srv = Arc::clone(&api_requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let api_requests_srv = Arc::clone(&api_requests_srv);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = match path {
                    "/top" => {
                        let body = "<!doctype html><html><body>top</body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=top123; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    "/child" => {
                        let body = "<!doctype html><html><body>child</body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    _ => {
                        api_requests_srv.lock().expect("lock").push(req);
                        let body = "secret";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: http://localhost:{port}\r\nAccess-Control-Allow-Credentials: true\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                };
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (port, api_requests, server)
}

fn spawn_recording_child(
    mut child_transport: FramedTransport,
    pushed_statuses: PushedStatuses,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok(req) = child_transport.recv_request().await {
            let reply = match req.command {
                HostToRenderer::OpenUrl { tab_id, url, .. } => RendererToHost::Navigated {
                    tab_id,
                    frame_id: 1,
                    origin_id: 1,
                    document_epoch: 1,
                    url,
                    subresources: Vec::new(),
                    local_storage_writes: Vec::new(),
                    outbound_cross_process_messages: Vec::new(),
                    idb_ops: Vec::new(),
                },
                HostToRenderer::SubresourceHeaders {
                    stream_id,
                    status,
                    headers,
                    ..
                } => {
                    let req_id = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("x-axp-request-id"))
                        .map(|(_, v)| v.clone());
                    pushed_statuses.lock().expect("lock").push((status, req_id));
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 4,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                HostToRenderer::SubresourceChunk { stream_id, .. } => {
                    RendererToHost::SubresourceAck {
                        stream_id,
                        credits: 4,
                        local_storage_writes: Vec::new(),
                        child_storage_writes: Vec::new(),
                        idb_ops: Vec::new(),
                    }
                }
                _ => RendererToHost::Error {
                    code: 4,
                    message: "unexpected".to_owned(),
                },
            };
            if child_transport
                .send_response(&WireResponse {
                    request_id: req.request_id,
                    reply,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

fn make_origin_hint(
    kind: WireSubresourceKind,
    raw_url: String,
    request_id: Option<u64>,
    credentials: browsr_ipc::WireCredentialsMode,
    request_origin: Option<String>,
) -> WireSubresourceHint {
    WireSubresourceHint {
        kind,
        raw_url,
        request_id,
        method: Some("GET".to_owned()),
        body: None,
        headers: Vec::new(),
        credentials,
        timeout_ms: None,
        revalidation_etag: None,
        request_origin,
        iframe_slot: None,
        iframe_size: None,
        referrer: None,
        blocks_files: false,
    }
}

#[tokio::test]
async fn forged_request_origin_over_ipc_is_rejected_and_cookie_origin_stays_top_level() {
    let (port, api_requests, server) = spawn_origin_test_server().await;
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let (host_transport, child_transport) = FramedTransport::pair().expect("pair");
    let adapter =
        SocketPairAdapter::with_cookie_jar_and_options(host_transport, true, jar, None, false);
    let pushed_statuses: PushedStatuses = Arc::new(Mutex::new(Vec::new()));
    let child_task = spawn_recording_child(child_transport, Arc::clone(&pushed_statuses));

    let top_url = format!("http://127.0.0.1:{port}/top");
    let child_url = format!("http://localhost:{port}/child");
    let api_url = format!("http://127.0.0.1:{port}/api");
    let nav = adapter.open_url(1, &top_url).await.expect("open top");
    assert_eq!(nav.frame_id, 1);

    // 1. Forged request_origin over IPC must be rejected with status 0 and 0 network hits.
    let forged_hint = make_origin_hint(
        WireSubresourceKind::Fetch,
        api_url.clone(),
        Some(101),
        browsr_ipc::WireCredentialsMode::Include,
        Some("https://evil.example".to_owned()),
    );
    let _ = adapter
        .fetch_and_push_subresources_batch(1, vec![forged_hint])
        .await
        .expect("forged batch");
    assert!(api_requests.lock().expect("lock").is_empty());
    assert!(
        pushed_statuses
            .lock()
            .expect("lock")
            .iter()
            .any(|(st, id)| *st == 0 && id.as_deref() == Some("101"))
    );

    // 2. Commit a cross-origin iframe document on http://localhost:{port}, then fetch from it.
    let iframe_doc_hint = make_origin_hint(
        WireSubresourceKind::Document,
        child_url,
        None,
        browsr_ipc::WireCredentialsMode::SameOrigin,
        None,
    );
    let _ = adapter
        .fetch_and_push_subresources_batch(1, vec![iframe_doc_hint])
        .await
        .expect("iframe doc batch");

    let child_fetch_hint = make_origin_hint(
        WireSubresourceKind::Fetch,
        api_url,
        Some(102),
        browsr_ipc::WireCredentialsMode::Include,
        Some(format!("http://localhost:{port}")),
    );
    let _ = adapter
        .fetch_and_push_subresources_batch(1, vec![child_fetch_hint])
        .await
        .expect("committed child fetch batch");

    let reqs = api_requests.lock().expect("lock").clone();
    assert_eq!(reqs.len(), 1, "committed child origin must be allowed");
    let lower = reqs[0].to_ascii_lowercase();
    assert!(lower.contains(&format!("origin: http://localhost:{port}")));
    assert!(lower.contains("cookie: sid=top123"));

    drop(adapter);
    let _ = child_task.await;
    server.abort();
}
