#![cfg(test)]

use super::*;
use browsr_ipc::WireCredentialsMode;

#[test]
fn pending_post_fetch_emits_method_headers_and_body_hint() {
    use browsr_ipc::{WireSubresourceHint, WireSubresourceKind};

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <script>
            fetch('/api/submit', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json', 'X-Trace': '42' },
                body: '{"ok":true}'
            }).catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { subresources, .. } = renderer
        .open_url(1, "https://example.test/form", Some(html), Vec::new())
        .expect("open doc with POST fetch")
    else {
        panic!("expected Navigated");
    };

    assert_eq!(subresources.len(), 1);
    assert!(subresources[0].request_id.is_some());
    assert_eq!(
        subresources[0],
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "https://example.test/api/submit".to_owned(),
            method: Some("POST".to_owned()),
            headers: vec![
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("X-Trace".to_owned(), "42".to_owned()),
            ],
            body: Some(br#"{"ok":true}"#.to_vec()),
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: subresources[0].request_id,
            revalidation_etag: None,
            request_origin: subresources[0].request_origin.clone(),
            iframe_slot: None,
            iframe_size: None,
            referrer: Some(browsr_ipc::WireReferrer {
                url: "https://example.test/form".to_owned(),
                policy: String::new(),
            }),
            blocks_files: false,
        }
    );
}

#[test]
fn ingest_non_2xx_fetch_subresource_populates_cache_and_clears_pending() {
    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="status">loading</div>
        <script>
            fetch('/api/missing')
                .then(function(r) {
                    return r.text().then(function(body) {
                        document.getElementById('status').textContent =
                            String(r.ok) + ':' + String(r.status) + ':' + body;
                    });
                })
                .catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc with missing fetch")
    else {
        panic!("expected Navigated");
    };

    let body = b"not found".to_vec();
    let req_id = subresources[0].request_id.expect("request_id").to_string();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 41,
        status: 404,
        headers: vec![
            ("x-axp-kind".to_owned(), "fetch".to_owned()),
            ("x-axp-request-id".to_owned(), req_id),
            (
                "x-axp-url".to_owned(),
                "https://example.test/api/missing".to_owned(),
            ),
            ("content-type".to_owned(), "text/plain".to_owned()),
        ],
        total_len: Some(body.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 41,
        seq: 0,
        bytes: body,
        eof: true,
    });

    let status_slot = renderer
        .dom(frame_id)
        .expect("dom after 404 fetch ingest")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("status"))
        .expect("status slot")
        .slot_index;
    assert_eq!(
        renderer
            .dom(frame_id)
            .expect("dom after 404 fetch ingest")
            .text_content(status_slot),
        "false:404:not found"
    );
    let RendererToHost::Watermark {
        mutation_seq,
        cursor,
        ..
    } = renderer.watermark(frame_id).expect("watermark after 404")
    else {
        panic!("expected Watermark");
    };
    assert_eq!(mutation_seq, 2);
    assert_eq!(cursor, 2);
}

#[test]
fn open_url_does_not_fire_delayed_set_timeout_fetch_hints() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><script>
        setTimeout(function() {
            fetch('/api/delayed', { method: 'POST' }).catch(function() {});
        }, 50);
        setTimeout(function() {
            fetch('/api/immediate', { method: 'POST' }).catch(function() {});
        }, 0);
    </script></body></html>"#;
    let RendererToHost::Navigated { subresources, .. } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open_url")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), 1);
    assert_eq!(
        subresources[0].raw_url,
        "https://example.test/api/immediate"
    );
    assert_eq!(subresources[0].method.as_deref(), Some("POST"));
}

#[test]
fn fetch_cache_separates_get_and_post_for_same_url() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="get-out">init</div>
        <div id="post-out">init</div>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/app", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };

    renderer.register_fetch_response(
        "https://example.test/api/resource",
        200,
        Vec::new(),
        "get-body",
    );
    // POST responses are never cached in http_cache.
    renderer.register_fetch_response_for_method(
        "post",
        "https://example.test/api/resource",
        201,
        Vec::new(),
        "post-body",
    );

    let first = renderer
        .eval_script(
            frame_id,
            r#"
            fetch('/api/resource')
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('get-out').textContent = t; });
            fetch('/api/resource', { method: 'POST' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('post-out').textContent = t; });
            "#,
        )
        .expect("eval separated GET and POST");
    assert_eq!(first.pending_fetches.len(), 1);
    assert_eq!(first.pending_fetches[0].method, "POST");
    let post_req_id = first.pending_fetches[0].request_id.to_string();

    deliver_fetch_subresource(
        &mut renderer,
        50,
        201,
        "https://example.test/api/resource",
        &[("x-axp-request-id", &post_req_id), ("x-axp-method", "POST")],
        b"post-body".to_vec(),
    );
    let _ = renderer.tick_frame(frame_id, 0).expect("tick after POST");

    let dom = renderer.dom(frame_id).expect("dom");
    let slot_by_id = |d: &crate::dom::SlabDom, id: &str| {
        d.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("slot")
            .slot_index
    };
    let (get_slot, post_slot) = (slot_by_id(dom, "get-out"), slot_by_id(dom, "post-out"));
    assert_eq!(dom.text_content(get_slot), "get-body");
    assert_eq!(dom.text_content(post_slot), "post-body");

    // The POST invalidated the cached GET entry (RFC 9111 §4.4), so both issue new requests.
    let second = renderer
        .eval_script(
            frame_id,
            "fetch('/api/resource').then(r=>r.text()).then(t=>{document.getElementById('get-out').textContent=t;});\
             fetch('/api/resource',{method:'POST'}).then(r=>r.text()).then(t=>{document.getElementById('post-out').textContent=t;});",
        )
        .expect("eval after POST invalidated GET");
    assert_eq!(second.pending_fetches.len(), 2);
    let get2_req_id = second.pending_fetches[0].request_id.to_string();
    let post2_req_id = second.pending_fetches[1].request_id.to_string();
    assert_ne!(get2_req_id, post2_req_id);

    deliver_fetch_subresource(
        &mut renderer,
        51,
        200,
        "https://example.test/api/resource",
        &[("x-axp-request-id", &get2_req_id), ("x-axp-method", "GET")],
        b"updated-get".to_vec(),
    );
    deliver_fetch_subresource(
        &mut renderer,
        52,
        200,
        "https://example.test/api/resource",
        &[
            ("x-axp-request-id", &post2_req_id),
            ("x-axp-method", "POST"),
        ],
        b"updated-post".to_vec(),
    );
    let _ = renderer.tick_frame(frame_id, 0).expect("tick after second");
    let dom2 = renderer.dom(frame_id).expect("dom");
    assert_eq!(dom2.text_content(get_slot), "updated-get");
    assert_eq!(dom2.text_content(post_slot), "updated-post");
}

#[test]
fn ingest_status_zero_fetch_subresource_rejects_and_clears_pending() {
    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="status">loading</div>
        <script>
            fetch('/api/offline', { method: 'POST', body: '{}' })
                .then(function() {
                    document.getElementById('status').textContent = 'unexpected-ok';
                })
                .catch(function(e) {
                    document.getElementById('status').textContent = e.name + ':' + e.message;
                });
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc with offline fetch")
    else {
        panic!("expected Navigated");
    };

    let req_id = subresources[0].request_id.expect("request_id").to_string();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 61,
        status: 0,
        headers: vec![
            ("x-axp-kind".to_owned(), "fetch".to_owned()),
            ("x-axp-request-id".to_owned(), req_id),
            ("x-axp-method".to_owned(), "POST".to_owned()),
            (
                "x-axp-url".to_owned(),
                "https://example.test/api/offline".to_owned(),
            ),
            (
                "x-axp-body-hash".to_owned(),
                browsr_ipc::fnv1a_64_hex(b"{}"),
            ),
        ],
        total_len: Some(0),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 61,
        seq: 0,
        bytes: Vec::new(),
        eof: true,
    });

    let status_slot = renderer
        .dom(frame_id)
        .expect("dom after status 0 fetch ingest")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("status"))
        .expect("status slot")
        .slot_index;
    assert_eq!(
        renderer
            .dom(frame_id)
            .expect("dom after status 0 fetch ingest")
            .text_content(status_slot),
        "TypeError:fetch network error"
    );
    assert!(
        renderer.frames[&frame_id].pending_fetch_urls.is_empty(),
        "pending_fetch_urls must be cleared after status 0 settlement"
    );
    assert!(
        (*renderer.fetch_cache).is_empty(),
        "status 0 entries must be evicted from fetch_cache after settlement"
    );
    let RendererToHost::Watermark {
        mutation_seq,
        cursor,
        ..
    } = renderer
        .watermark(frame_id)
        .expect("watermark after status 0")
    else {
        panic!("expected Watermark");
    };
    assert_eq!(mutation_seq, 2);
    assert_eq!(cursor, 2);
}

#[test]
fn ingest_distinct_post_bodies_do_not_collide_in_fetch_cache() {
    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="a">loading</div>
        <div id="b">loading</div>
        <script>
            fetch('/api/echo', { method: 'POST', body: 'alpha' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('a').textContent = t; })
                .catch(function() {});
            fetch('/api/echo', { method: 'POST', body: 'beta' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('b').textContent = t; })
                .catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc with two POST fetches")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), 2);

    for (stream_id, req_body, resp_body, hint) in [
        (
            71u64,
            b"alpha".as_slice(),
            b"resp-alpha".as_slice(),
            &subresources[0],
        ),
        (
            72u64,
            b"beta".as_slice(),
            b"resp-beta".as_slice(),
            &subresources[1],
        ),
    ] {
        let req_id = hint.request_id.expect("request_id").to_string();
        let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
            stream_id,
            status: 200,
            headers: vec![
                ("x-axp-kind".to_owned(), "fetch".to_owned()),
                ("x-axp-request-id".to_owned(), req_id),
                ("x-axp-method".to_owned(), "POST".to_owned()),
                (
                    "x-axp-url".to_owned(),
                    "https://example.test/api/echo".to_owned(),
                ),
                (
                    "x-axp-body-hash".to_owned(),
                    browsr_ipc::fnv1a_64_hex(req_body),
                ),
            ],
            total_len: Some(resp_body.len() as u64),
        });
        let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
            stream_id,
            seq: 0,
            bytes: resp_body.to_vec(),
            eof: true,
        });
    }

    let dom = renderer.dom(frame_id).expect("dom after echo ingest");
    let a_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("a"))
        .expect("a slot")
        .slot_index;
    let b_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("b"))
        .expect("b slot")
        .slot_index;
    assert_eq!(dom.text_content(a_slot), "resp-alpha");
    assert_eq!(dom.text_content(b_slot), "resp-beta");
}

#[test]
fn web_storage_persists_same_origin_and_isolates_cross_origin() {
    let mut renderer = CoreRenderer::new();
    let page1 = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            localStorage.setItem('token', 'abc');
            localStorage.setItem('theme', 'dark');
            sessionStorage.setItem('step', '1');
            document.getElementById('out').textContent =
                localStorage.length + ':' + localStorage.key(0) + ':' + sessionStorage.getItem('step');
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/one", Some(page1), Vec::new())
        .expect("open page1")
    else {
        panic!("expected Navigated");
    };
    let read_out = |r: &CoreRenderer| {
        let dom = r.dom(frame_id).expect("dom");
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out slot")
            .slot_index;
        dom.text_content(slot)
    };
    assert_eq!(read_out(&renderer), "2:theme:1");

    let page2 = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            document.getElementById('out').textContent =
                String(window.localStorage.getItem('token')) + ':' +
                String(window.sessionStorage.getItem('step'));
        </script>
    </body></html>"#;
    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://app.example.test/two",
            Some(page2),
            Vec::new(),
        )
        .expect("same-origin navigate");
    assert_eq!(read_out(&renderer), "abc:1");

    let cross_origin = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            document.getElementById('out').textContent =
                String(localStorage.getItem('token')) + ':' +
                String(sessionStorage.getItem('step')) + ':' +
                localStorage.length;
            localStorage.setItem('token', 'other');
        </script>
    </body></html>"#;
    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://other.example.test/",
            Some(cross_origin),
            Vec::new(),
        )
        .expect("cross-origin navigate");
    assert_eq!(read_out(&renderer), "null:null:0");

    let back = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            localStorage.removeItem('theme');
            document.getElementById('out').textContent =
                String(localStorage.getItem('token')) + ':' +
                String(localStorage.getItem('theme')) + ':' +
                localStorage.length;
            localStorage.clear();
        </script>
    </body></html>"#;
    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://app.example.test/three",
            Some(back),
            Vec::new(),
        )
        .expect("navigate back to first origin");
    assert_eq!(read_out(&renderer), "abc:null:1");
    assert!(
        renderer
            .local_storage_by_origin
            .get(&(
                "https://example.test".to_owned(),
                "https://app.example.test".to_owned(),
            ))
            .is_some_and(HashMap::is_empty)
    );
}

#[test]
fn open_url_and_navigate_merge_local_storage_seed_and_emit_writes() {
    let mut renderer = CoreRenderer::new();
    let page1 = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            document.getElementById('out').textContent =
                String(localStorage.getItem('keep')) + ':' +
                String(localStorage.getItem('update')) + ':' +
                String(localStorage.getItem('drop'));
            localStorage.setItem('update', 'new-val');
            localStorage.setItem('added', 'fresh');
            localStorage.removeItem('drop');
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        local_storage_writes,
        ..
    } = renderer
        .open_url(
            1,
            "https://seed.example.test/start",
            Some(page1),
            vec![
                ("keep".to_owned(), "same".to_owned()),
                ("update".to_owned(), "old-val".to_owned()),
                ("drop".to_owned(), "gone".to_owned()),
            ],
        )
        .expect("open_url with local_storage_seed")
    else {
        panic!("expected Navigated");
    };

    let out_slot = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out slot")
        .slot_index;
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(out_slot),
        "same:old-val:gone"
    );
    assert_eq!(
        local_storage_writes,
        vec![
            ("added".to_owned(), Some("fresh".to_owned())),
            ("drop".to_owned(), None),
            ("update".to_owned(), Some("new-val".to_owned())),
        ]
    );

    let page2 = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script>
            document.getElementById('out').textContent =
                String(localStorage.getItem('added')) + ':' +
                String(localStorage.getItem('from_host'));
            localStorage.setItem('from_host', 'updated_by_nav');
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        local_storage_writes: nav_writes,
        ..
    } = renderer
        .navigate(
            1,
            frame_id,
            "https://seed.example.test/next",
            Some(page2),
            vec![("from_host".to_owned(), "seeded".to_owned())],
        )
        .expect("navigate with local_storage_seed")
    else {
        panic!("expected Navigated");
    };
    let out_slot2 = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out slot")
        .slot_index;
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(out_slot2),
        "fresh:seeded"
    );
    assert_eq!(
        nav_writes,
        vec![("from_host".to_owned(), Some("updated_by_nav".to_owned()))]
    );
}

#[test]
fn subresource_chunk_fetch_replay_returns_local_storage_writes_in_ack() {
    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="tok">pending</div>
        <script>
            fetch('/api/token')
                .then(function(r) { return r.text(); })
                .then(function(t) {
                    localStorage.setItem('async_token', t);
                    document.getElementById('tok').textContent = 'tok:' + t;
                })
                .catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        local_storage_writes,
        ..
    } = renderer
        .open_url(
            1,
            "https://replay.example.test/page",
            Some(html),
            Vec::new(),
        )
        .expect("open page with pending fetch")
    else {
        panic!("expected Navigated");
    };
    assert!(local_storage_writes.is_empty());

    let body = b"TOK-W15".to_vec();
    let req_id = subresources[0].request_id.expect("request_id").to_string();
    let hdr_reply = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 77,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "fetch".to_owned()),
            ("x-axp-request-id".to_owned(), req_id),
            (
                "x-axp-url".to_owned(),
                "https://replay.example.test/api/token".to_owned(),
            ),
            ("content-type".to_owned(), "text/plain".to_owned()),
        ],
        total_len: Some(body.len() as u64),
    });
    assert!(matches!(
        hdr_reply,
        RendererToHost::SubresourceAck {
            stream_id: 77,
            ref local_storage_writes,
            ..
        } if local_storage_writes.is_empty()
    ));

    let chunk_reply = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 77,
        seq: 0,
        bytes: body,
        eof: true,
    });
    assert_eq!(
        chunk_reply,
        RendererToHost::SubresourceAck {
            stream_id: 77,
            credits: 0,
            local_storage_writes: vec![("async_token".to_owned(), Some("TOK-W15".to_owned()))],
            child_storage_writes: Vec::new(),
            idb_ops: Vec::new(),
        }
    );

    let tok_slot = renderer
        .dom(frame_id)
        .expect("dom after replay")
        .iter_slots()
        .find(|s| s.attr("id") == Some("tok"))
        .expect("tok slot")
        .slot_index;
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(tok_slot),
        "tok:TOK-W15"
    );
}

fn deliver_fetch_subresource(
    renderer: &mut CoreRenderer,
    stream_id: u64,
    status: u16,
    url: &str,
    extra_headers: &[(&str, &str)],
    bytes: Vec<u8>,
) {
    use browsr_ipc::HostToRenderer;

    let mut headers = vec![
        ("x-axp-kind".to_owned(), "fetch".to_owned()),
        ("x-axp-url".to_owned(), url.to_owned()),
    ];
    headers.extend(
        extra_headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id,
        status,
        headers,
        total_len: Some(bytes.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id,
        seq: 0,
        bytes,
        eof: true,
    });
}

#[test]
fn ingest_fetch_subresource_preserves_binary_bytes_and_timeout_header() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="bin">init</div>
        <div id="to">init</div>
        <script>
            fetch('/api/bin', { credentials: 'include' })
                .then(function(r) { return r.arrayBuffer(); })
                .then(function(buf) {
                    document.getElementById('bin').textContent =
                        Array.from(new Uint8Array(buf)).join(',');
                })
                .catch(function() {});
            var x = new XMLHttpRequest();
            x.timeout = 250;
            x.withCredentials = true;
            x.open('GET', '/api/slow');
            x.ontimeout = function() {
                document.getElementById('to').textContent = 'timed-out:' + x.readyState;
            };
            x.send();
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), 2);
    assert!(subresources[0].request_id.is_some() && subresources[1].request_id.is_some());
    assert_eq!(subresources.len(), 2);
    assert_eq!(subresources[0].raw_url, "https://example.test/api/bin");
    assert_eq!(subresources[0].credentials, WireCredentialsMode::Include);
    assert_eq!(subresources[0].timeout_ms, None);
    assert_eq!(subresources[1].raw_url, "https://example.test/api/slow");
    assert_eq!(subresources[1].credentials, WireCredentialsMode::Include);
    assert_eq!(subresources[1].timeout_ms, Some(250));

    let bin_req_id = subresources[0].request_id.expect("request_id").to_string();
    let slow_req_id = subresources[1].request_id.expect("request_id").to_string();
    deliver_fetch_subresource(
        &mut renderer,
        91,
        200,
        "https://example.test/api/bin",
        &[
            ("x-axp-request-id", &bin_req_id),
            ("x-axp-credentials", "include"),
        ],
        vec![0xFFu8, 0x00, 0xFE, 0x01],
    );
    deliver_fetch_subresource(
        &mut renderer,
        92,
        0,
        "https://example.test/api/slow",
        &[
            ("x-axp-request-id", &slow_req_id),
            ("x-axp-credentials", "include"),
            ("x-axp-timeout", "1"),
        ],
        Vec::new(),
    );

    let dom = renderer.dom(frame_id).expect("dom");
    let text_of = |id: &str| {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("slot")
            .slot_index;
        dom.text_content(slot)
    };
    assert_eq!(text_of("bin"), "255,0,254,1");
    assert_eq!(text_of("to"), "timed-out:4");
}

#[test]
fn ingest_fetch_subresource_separates_omit_and_include_credentials_in_cache() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="omit">init</div>
        <div id="inc">init</div>
        <script>
            fetch('/api/whoami', { credentials: 'omit' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('omit').textContent = t; })
                .catch(function() {});
            fetch('/api/whoami', { credentials: 'include' })
                .then(function(r) { return r.text(); })
                .then(function(t) { document.getElementById('inc').textContent = t; })
                .catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), 2);
    assert_eq!(subresources[0].credentials, WireCredentialsMode::Omit);
    assert_eq!(subresources[1].credentials, WireCredentialsMode::Include);

    let omit_req_id = subresources[0].request_id.expect("request_id").to_string();
    let inc_req_id = subresources[1].request_id.expect("request_id").to_string();
    deliver_fetch_subresource(
        &mut renderer,
        101,
        200,
        "https://example.test/api/whoami",
        &[
            ("x-axp-request-id", &omit_req_id),
            ("x-axp-credentials", "omit"),
        ],
        b"guest".to_vec(),
    );
    deliver_fetch_subresource(
        &mut renderer,
        102,
        200,
        "https://example.test/api/whoami",
        &[
            ("x-axp-request-id", &inc_req_id),
            ("x-axp-credentials", "include"),
        ],
        b"alice".to_vec(),
    );

    let dom = renderer.dom(frame_id).expect("dom");
    let text_of = |id: &str| {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("slot")
            .slot_index;
        dom.text_content(slot)
    };
    assert_eq!(text_of("omit"), "guest");
    assert_eq!(text_of("inc"), "alice");
}

#[test]
fn cross_origin_location_href_cannot_read_or_write_other_site_local_storage() {
    let mut renderer = CoreRenderer::new();
    // Seed localStorage for site B.
    let _ = renderer
        .open_url(
            1,
            "https://site-b.example/vault",
            Some("<!doctype html><html><body><p>vault</p></body></html>"),
            vec![("secret".to_owned(), "site-b-secret".to_owned())],
        )
        .expect("open site B with seeded localStorage");

    // Open site A which sets location.href to site B and then tries to read/write B's localStorage in a timer turn.
    let site_a_html = r#"<!doctype html><html><body>
        <div id="out">pending</div>
        <script>
            location.href = 'https://site-b.example/vault';
            setTimeout(function() {
                var stolen = localStorage.getItem('secret');
                localStorage.setItem('secret', 'pwned-by-a');
                document.getElementById('out').textContent =
                    location.origin + '|' + location.href + '|' + String(stolen);
            }, 10);
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id: frame_a,
        url: initial_url,
        ..
    } = renderer
        .open_url(
            2,
            "https://site-a.example/attack",
            Some(site_a_html),
            vec![],
        )
        .expect("open site A")
    else {
        panic!("expected Navigated for site A");
    };
    assert_eq!(initial_url, "https://site-a.example/attack");

    // Advance timers so the setTimeout callback executes on a later turn.
    let _ = renderer
        .tick_frame(frame_a, 50)
        .expect("tick site A timer turn");

    assert_eq!(
        renderer.frames.get(&frame_a).map(|f| f.url.as_str()),
        Some("https://site-a.example/attack"),
        "frame.url must remain on site A before navigation commits"
    );
    let dom_a = renderer.dom(frame_a).expect("dom A");
    let out_slot = dom_a
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("#out")
        .slot_index;
    assert_eq!(
        dom_a.text_content(out_slot),
        "https://site-a.example|https://site-a.example/attack|null"
    );

    // Verify site B's localStorage was never modified by site A.
    let site_b_check = r#"<!doctype html><html><body>
        <div id="val"></div>
        <script>document.getElementById('val').textContent = String(localStorage.getItem('secret'));</script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id: frame_b2, ..
    } = renderer
        .open_url(
            3,
            "https://site-b.example/check",
            Some(site_b_check),
            vec![],
        )
        .expect("open site B check")
    else {
        panic!("expected Navigated for site B check");
    };
    let dom_b2 = renderer.dom(frame_b2).expect("dom B2");
    let val_slot = dom_b2
        .iter_slots()
        .find(|s| s.attr("id") == Some("val"))
        .expect("#val")
        .slot_index;
    assert_eq!(dom_b2.text_content(val_slot), "site-b-secret");
}
