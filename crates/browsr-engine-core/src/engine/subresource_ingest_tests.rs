#![cfg(test)]

use browsr_ipc::{RendererToHost, WireSubresourceKind};

use crate::engine::CoreRenderer;
use crate::subresource::CompletedSubresource;

pub(super) fn make_completed(
    stream_id: u64,
    frame_id: u64,
    kind: &str,
    url: &str,
    content_type: &str,
    body: &str,
) -> CompletedSubresource {
    CompletedSubresource {
        stream_id,
        status: 200,
        headers: vec![
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            ("x-axp-kind".to_owned(), kind.to_owned()),
            ("x-axp-url".to_owned(), url.to_owned()),
            ("content-type".to_owned(), content_type.to_owned()),
        ],
        body: body.as_bytes().to_vec(),
    }
}

#[test]
fn static_iframe_fetches_child_html_and_relative_script_and_fires_onload() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="status">init</div>
        <iframe id="sub" src="/sub/child.html"></iframe>
        <script>
          window.onChildReady = function(msg) {
            var el = document.getElementById("sub").contentDocument.getElementById("child-out");
            document.getElementById("status").textContent = msg + ":" + el.textContent;
          };
          window.loaded = false;
          document.getElementById("sub").onload = function() {
            window.loaded = true;
            var cur = document.getElementById("status").textContent;
            document.getElementById("status").textContent = cur + ":loaded";
          };
        </script>
    </body></html>"#;

    let nav = renderer
        .open_url(
            1,
            "http://127.0.0.1:8080/index.html",
            Some(html),
            Vec::new(),
        )
        .expect("open parent");
    let (frame_id, subresources) = match nav {
        RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } => (frame_id, subresources),
        other => panic!("expected Navigated, got {other:?}"),
    };
    assert!(
        subresources
            .iter()
            .any(|h| { h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html" })
    );

    let child_html = r#"<!doctype html><html><body>
        <div id="child-out">before</div>
        <script src="child.js"></script>
    </body></html>"#;
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "document",
        "/sub/child.html",
        "text/html",
        child_html,
    ));

    let tick = renderer.tick_frame(frame_id, 0).expect("tick after html");
    let pending = match tick {
        RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } => pending_subresources,
        other => panic!("expected TickFrameResult, got {other:?}"),
    };
    assert!(
        pending.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/sub/child.js"
        }),
        "expected resolved child script URL, got {pending:?}"
    );

    let child_js = r#"
        document.getElementById("child-out").textContent = "after";
        window.parent.onChildReady("ok");
    "#;
    let _ = renderer.ingest_completed_subresource(make_completed(
        2,
        frame_id,
        "script",
        "http://127.0.0.1:8080/sub/child.js",
        "application/javascript",
        child_js,
    ));

    let q = renderer
        .query_selector_text(frame_id, "#status")
        .expect("query status");
    match q {
        RendererToHost::QuerySelectorTextResult { found, text } => {
            assert!(found);
            assert_eq!(text.as_deref(), Some("ok:after:loaded"));
        }
        other => panic!("unexpected query result: {other:?}"),
    }
}

#[test]
fn dynamic_iframe_discovers_document_and_ticks_child_raf() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="container"></div>
        <div id="status">waiting</div>
        <script>
          window.onChildTick = function(val) {
            document.getElementById("status").textContent = "raf:" + val;
          };
          var f = document.createElement("iframe");
          f.id = "dyn";
          f.src = "/sub/child.html";
          document.getElementById("container").appendChild(f);
        </script>
    </body></html>"#;

    let nav = renderer
        .open_url(
            1,
            "http://127.0.0.1:8080/index.html",
            Some(html),
            Vec::new(),
        )
        .expect("open parent");
    let (frame_id, subresources) = match nav {
        RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } => (frame_id, subresources),
        other => panic!("expected Navigated, got {other:?}"),
    };
    assert!(
        subresources
            .iter()
            .any(|h| { h.kind == WireSubresourceKind::Document && h.raw_url == "/sub/child.html" })
    );

    let child_html = r#"<!doctype html><html><body>
        <div id="c">0</div>
        <script>
          requestAnimationFrame(function() {
            document.getElementById("c").textContent = "1";
            window.parent.onChildTick(document.getElementById("c").textContent);
          });
        </script>
    </body></html>"#;
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "document",
        "/sub/child.html",
        "text/html",
        child_html,
    ));

    let _ = renderer.tick_frame(frame_id, 16).expect("tick child raf");
    let q = renderer
        .query_selector_text(frame_id, "#status")
        .expect("query status");
    match q {
        RendererToHost::QuerySelectorTextResult { found, text } => {
            assert!(found);
            assert_eq!(text.as_deref(), Some("raf:1"));
        }
        other => panic!("unexpected query result: {other:?}"),
    }
}

#[test]
fn importmap_inline_module_discovers_mapped_and_transitive_deps_and_executes() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head>
        <script type="importmap">
        {
            "imports": {
                "pkg": "/libs/pkg/index.js",
                "pkg/": "/libs/pkg/"
            }
        }
        </script>
    </head><body>
        <div id="out">pending</div>
        <script type="module">
            import { x } from 'pkg';
            import { y } from 'pkg/sub/a.js';
            document.getElementById('out').textContent = x + ':' + y;
        </script>
    </body></html>"#;

    let nav = renderer
        .open_url(
            1,
            "http://127.0.0.1:8080/app/index.html",
            Some(html),
            Vec::new(),
        )
        .expect("open importmap page");
    let (frame_id, subresources) = match nav {
        RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } => (frame_id, subresources),
        other => panic!("expected Navigated, got {other:?}"),
    };
    assert!(
        subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/libs/pkg/index.js"
        }),
        "expected mapped 'pkg' script hint, got {subresources:?}"
    );
    assert!(
        subresources.iter().any(|h| {
            h.kind == WireSubresourceKind::Script
                && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/a.js"
        }),
        "expected mapped 'pkg/sub/a.js' script hint, got {subresources:?}"
    );
    assert_eq!(renderer.last_script_error(frame_id), None);

    // Ingest pkg/index.js (leaf module).
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "script",
        "http://127.0.0.1:8080/libs/pkg/index.js",
        "application/javascript",
        "export const x = 'hello';",
    ));

    // Ingest pkg/sub/a.js which transitively imports ./b.js.
    let _ = renderer.ingest_completed_subresource(make_completed(
        2,
        frame_id,
        "script",
        "http://127.0.0.1:8080/libs/pkg/sub/a.js",
        "application/javascript",
        "import { b } from './b.js'; export const y = 'a-' + b;",
    ));

    let RendererToHost::TickFrameResult {
        pending_subresources: pending,
        ..
    } = renderer
        .tick_frame(frame_id, 0)
        .expect("tick for transitive")
    else {
        panic!("expected TickFrameResult");
    };
    assert!(pending.iter().any(|h| {
        h.kind == WireSubresourceKind::Script
            && h.raw_url == "http://127.0.0.1:8080/libs/pkg/sub/b.js"
    }));
    let _ = renderer.ingest_completed_subresource(make_completed(
        3,
        frame_id,
        "script",
        "http://127.0.0.1:8080/libs/pkg/sub/b.js",
        "application/javascript",
        "export const b = 'world';",
    ));
    assert_eq!(renderer.last_script_error(frame_id), None);
    let q = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out");
    match q {
        RendererToHost::QuerySelectorTextResult { found, text } => {
            assert!(found);
            assert_eq!(text.as_deref(), Some("hello:a-world"));
        }
        other => panic!("unexpected query result: {other:?}"),
    }
}

fn push_doc_subresource(
    renderer: &mut CoreRenderer,
    stream_id: u64,
    frame_id: u64,
    url: &str,
    html: &str,
    seed_json: Option<String>,
) -> RendererToHost {
    let mut headers = vec![
        ("x-axp-kind".to_owned(), "document".to_owned()),
        ("x-axp-frame-id".to_owned(), frame_id.to_string()),
        ("x-axp-url".to_owned(), url.to_owned()),
        ("content-type".to_owned(), "text/html".to_owned()),
    ];
    if let Some(seed) = seed_json {
        headers.push(("x-axp-child-storage".to_owned(), seed));
    }
    let _ = renderer.handle_command_sync(browsr_ipc::HostToRenderer::SubresourceHeaders {
        stream_id,
        status: 200,
        headers,
        total_len: Some(html.len() as u64),
    });
    renderer.handle_subresource_chunk(stream_id, 0, html.as_bytes().to_vec(), true)
}

#[test]
fn cross_origin_iframe_local_storage_is_double_keyed_and_emits_child_writes() {
    let mut renderer = CoreRenderer::new();
    let top_html = r#"<!doctype html><html><body>
        <iframe src="https://child.example/frame.html"></iframe>
    </body></html>"#;
    let child_write_html = r#"<!doctype html><html><body>
        <script>localStorage.setItem('cid', 'from-a');</script>
    </body></html>"#;
    let child_read_html = r#"<!doctype html><html><body>
        <script>
            parent.postMessage(String(localStorage.getItem('cid')), '*');
        </script>
    </body></html>"#;
    let top_b_html = r#"<!doctype html><html><body>
        <div id="msg">none</div>
        <script>
            window.addEventListener('message', function(e) {
                document.getElementById('msg').textContent = String(e.data);
            });
        </script>
        <iframe src="https://child.example/frame.html"></iframe>
    </body></html>"#;

    let RendererToHost::Navigated { frame_id: f_a, .. } = renderer
        .open_url(1, "https://top-a.example/", Some(top_html), Vec::new())
        .expect("open top-a")
    else {
        panic!("expected Navigated");
    };
    let ack_a = push_doc_subresource(
        &mut renderer,
        1,
        f_a,
        "https://child.example/frame.html",
        child_write_html,
        None,
    );
    match ack_a {
        RendererToHost::SubresourceAck {
            child_storage_writes,
            ..
        } => assert_eq!(
            child_storage_writes,
            vec![(
                "https://child.example".to_owned(),
                "cid".to_owned(),
                Some("from-a".to_owned())
            )]
        ),
        other => panic!("expected SubresourceAck, got {other:?}"),
    }

    let RendererToHost::Navigated { frame_id: f_b, .. } = renderer
        .open_url(2, "https://top-b.example/", Some(top_b_html), Vec::new())
        .expect("open top-b")
    else {
        panic!("expected Navigated");
    };
    let _ = push_doc_subresource(
        &mut renderer,
        2,
        f_b,
        "https://child.example/frame.html",
        child_read_html,
        None,
    );
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(f_b, "#msg")
        .expect("query #msg")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("null"));

    let RendererToHost::Navigated { frame_id: f_b2, .. } = renderer
        .open_url(3, "https://top-b.example/", Some(top_b_html), Vec::new())
        .expect("open top-b reload")
    else {
        panic!("expected Navigated");
    };
    let seed_json =
        serde_json::to_string(&vec![("cid", "seeded-from-disk")]).expect("serialize seed");
    let _ = push_doc_subresource(
        &mut renderer,
        3,
        f_b2,
        "https://child.example/frame.html",
        child_read_html,
        Some(seed_json),
    );
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(f_b2, "#msg")
        .expect("query #msg reloaded")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("seeded-from-disk"));
}

#[test]
fn cross_origin_module_loads_with_acao_header() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><body>
<div id="out">init</div>
<script type="module" src="https://cdn.example.test/app.js"></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let completed = CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://cdn.example.test/app.js".to_owned(),
            ),
            ("access-control-allow-origin".to_owned(), "*".to_owned()),
        ],
        body: br#"document.getElementById('out').textContent = 'cors-ok';"#.to_vec(),
    };
    let _ = renderer.ingest_completed_subresource(completed);
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("cors-ok"));
}

#[test]
fn modulepreload_static_import_waits_for_preloaded_chunk() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><head>
<link rel="modulepreload" href="/chunks/dep.js">
<script type="module" src="/app.js"></script>
</head><body><div id="out">pending</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    // Entry module arrives BEFORE preloaded chunk.
    let app_js = CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/app.js".to_owned(),
            ),
        ],
        body: br#"import { val } from "./chunks/dep.js"; document.getElementById('out').textContent = val;"#
            .to_vec(),
    };
    let _ = renderer.ingest_completed_subresource(app_js);
    // Must still be waiting for dep.js — not executed with "module not found".
    assert!(
        renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .pending_script_urls
            .contains("https://app.example.test/chunks/dep.js"),
        "static import must remain in pending_script_urls until preloaded chunk arrives"
    );
    let dep_js = CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/chunks/dep.js".to_owned(),
            ),
        ],
        body: br#"export const val = 'loaded-dep';"#.to_vec(),
    };
    let _ = renderer.ingest_completed_subresource(dep_js);
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("loaded-dep"));
}

#[test]
fn document_current_script_src_during_external_classic_script() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/runtime.js?v=1"></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let runtime_js = CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/chunks/runtime.js?v=1".to_owned(),
            ),
        ],
        body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
    };
    let _ = renderer.ingest_completed_subresource(runtime_js);
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("/chunks/runtime.js?v=1"));
}

#[test]
fn document_current_script_src_during_untracked_async_script() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="/chunks/async.js" async></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let async_js = CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/chunks/async.js".to_owned(),
            ),
        ],
        body: br#"var cs = document.currentScript; document.getElementById('out').textContent = cs ? cs.getAttribute('src') : 'null';"#.to_vec(),
    };
    let _ = renderer.ingest_completed_subresource(async_js);
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("/chunks/async.js"));
}

#[test]
fn document_scrolling_element_matches_document_element() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out">none</div><script>
        const ok = document.scrollingElement === document.documentElement;
        const st = document.scrollingElement.scrollTop;
        document.getElementById('out').textContent = ok + ':' + (typeof st);
    </script></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("true:number"));
}

#[test]
fn document_type_constructor_prototype_exists() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out">none</div><script>
        document.getElementById('out').textContent =
            (typeof DocumentType) + ':' + (DocumentType.prototype instanceof Node);
    </script></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("function:true"));
}

#[test]
fn document_write_external_script_runs_before_following_script() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><body>
<div id="out">none</div>
<script src="https://cdn.missing.test/lib.js"></script>
<script>window.LIB || document.write('<script src="/local/lib.js"><\/script>');</script>
<script src="/app.js"></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    // Simulate missing CDN script (HTTP -1 / 0).
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 0,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://cdn.missing.test/lib.js".to_owned(),
            ),
        ],
        body: Vec::new(),
    });
    // app.js arrives; inline fallback runs document.write and pauses before app.js!
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/app.js".to_owned(),
            ),
        ],
        body: br#"document.getElementById('out').textContent = window.LIB || 'missing';"#.to_vec(),
    });
    assert!(
        renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .pending_script_urls
            .contains("https://app.example.test/local/lib.js"),
        "document.write fallback script must be queued before following scripts run"
    );
    // Now the local fallback arrives and runs before app.js.
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 3,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/local/lib.js".to_owned(),
            ),
        ],
        body: br#"window.LIB = 'fallback-ok';"#.to_vec(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("fallback-ok"));
}

#[test]
fn dynamic_create_element_script_executes_once_and_does_not_pause() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>
window.COUNT = 0;
var s = document.createElement('script');
s.src = '/dyn.js';
document.body.appendChild(s);
</script>
<script src="/after.js"></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    // /after.js arrives and runs without waiting for /dyn.js.
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/after.js".to_owned(),
            ),
        ],
        body: br#"window.AFTER_RAN = true; document.getElementById('out').textContent = 'after:' + window.COUNT;"#.to_vec(),
    });
    assert!(
        !renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .pending_script_urls
            .contains("https://app.example.test/dyn.js"),
        "createElement('script') must not pause parser-inserted scripts"
    );
    // /dyn.js arrives and executes exactly once.
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/dyn.js".to_owned(),
            ),
        ],
        body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
    });
    // Redelivering the same script URL must not execute the same <script> element again.
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 3,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/dyn.js".to_owned(),
            ),
        ],
        body: br#"window.COUNT += 1; document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("count:1"));
}

#[test]
fn document_write_external_script_executes_once() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><body>
<div id="out">0</div>
<script>window.COUNT = 0; document.write('<script src="/written.js"><\/script>');</script>
<script src="/tail.js"></script>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/tail.js".to_owned(),
            ),
        ],
        body: br#"document.getElementById('out').textContent = 'count:' + window.COUNT;"#.to_vec(),
    });
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "script".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/written.js".to_owned(),
            ),
        ],
        body: br#"window.COUNT += 1;"#.to_vec(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("count:1"));
}

#[test]
fn print_media_stylesheet_does_not_hide_screen_content() {
    let mut renderer = CoreRenderer::new();
    renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" media="print" href="/print.css">
</head><body>
<div id="sidebar" class="extra-services">Access Paper PDF</div>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/print.css".to_owned(),
            ),
        ],
        body: br#".extra-services { display: none; }"#.to_vec(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "body")
        .expect("query body")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert!(
        text.as_deref().unwrap_or("").contains("Access Paper PDF"),
        "print-only stylesheet must not hide screen text, got: {text:?}"
    );
}

#[test]
fn stylesheet_link_dispatches_load_and_error_events() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head>
        <link id="ok-css" rel="stylesheet" href="/a.css">
        <link id="bad-css" rel="stylesheet" href="/missing.css">
    </head><body><div id="out"></div><script>
        var log = [];
        document.getElementById("ok-css").addEventListener("load", function() {
            log.push("load:/a.css");
            document.getElementById("out").textContent = log.join("|");
        });
        document.getElementById("bad-css").addEventListener("error", function() {
            log.push("error:/missing.css");
            document.getElementById("out").textContent = log.join("|");
        });
    </script></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/a.css".to_owned(),
            ),
        ],
        body: br#"body { color: black; }"#.to_vec(),
    });
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 404,
        headers: vec![
            ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/missing.css".to_owned(),
            ),
        ],
        body: Vec::new(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("load:/a.css|error:/missing.css"));
}

#[test]
fn window_origin_link_rel_and_dynamic_stylesheet_hint_and_load() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head></head><body><div id="out"></div><script>
        var originOk = (globalThis.origin === window.origin) && (window.origin === location.origin) && (window.origin === "https://www.typescriptlang.org");
        var link = document.createElement("link");
        link.rel = "stylesheet";
        link.href = "/dyn.css";
        var relOk = link.rel === "stylesheet" && link.getAttribute("rel") === "stylesheet";
        link.addEventListener("load", function() {
            document.getElementById("out").textContent = originOk + "|" + relOk + "|loaded";
        });
        document.head.appendChild(link);
        document.getElementById("out").textContent = originOk + "|" + relOk + "|pending";
    </script></body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(
            1,
            "https://www.typescriptlang.org/play",
            Some(html),
            Vec::new(),
        )
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    assert!(
        subresources.iter().any(|h| {
            h.kind == browsr_ipc::WireSubresourceKind::Stylesheet && h.raw_url == "/dyn.css"
        }),
        "expected dynamic stylesheet hint, got: {subresources:?}"
    );
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://www.typescriptlang.org/dyn.css".to_owned(),
            ),
        ],
        body: br#"body { color: green; }"#.to_vec(),
    });
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("true|true|loaded"));
}
