#![cfg(test)]

use browsr_ipc::RendererToHost;

use crate::engine::CoreRenderer;
use crate::subresource::CompletedSubresource;

use super::tests::make_completed;

#[test]
fn stylesheet_load_event_and_query_selector_text_see_waiting_stylesheet() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head>
        <link id="s" rel="stylesheet" href="https://example.test/late.css">
    </head><body>
        <div id="box">visible</div>
        <div id="hidden">secret</div>
        <div id="out">pending</div>
        <script>
          document.getElementById("s").addEventListener("load", function() {
            var box = document.getElementById("box");
            var cs = getComputedStyle(box);
            var rect = box.getBoundingClientRect();
            document.getElementById("out").textContent = [
              cs.color,
              cs.width,
              Math.round(rect.width),
              box.offsetWidth
            ].join("|");
          });
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "stylesheet",
        "https://example.test/late.css",
        "text/css",
        "#box { color: rgb(0, 128, 0); width: 240px; } #hidden { display: none; }",
    ));
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("rgb(0, 128, 0)|240px|240|240"));
    let RendererToHost::QuerySelectorTextResult {
        found: body_found,
        text: body_text,
    } = renderer
        .query_selector_text(frame_id, "body")
        .expect("query body")
    else {
        panic!("unexpected body query result");
    };
    assert!(body_found);
    let body_text = body_text.unwrap_or_default();
    assert!(
        !body_text.contains("secret"),
        "expected display:none from waiting stylesheet to hide #hidden, got: {body_text:?}"
    );
}

#[test]
fn cross_origin_json_script_blocked_by_orb_fires_error_without_syntax_error() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out">pending</div>
        <script defer id="orb-target" src="https://api.other.test/data.json"></script>
        <script>
          document.getElementById("orb-target").addEventListener("error", function() {
            document.getElementById("out").textContent = "blocked-error";
          });
          document.getElementById("orb-target").addEventListener("load", function() {
            document.getElementById("out").textContent = "unexpected-load";
          });
        </script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "script",
        "https://api.other.test/data.json",
        "application/json; charset=utf-8",
        r#"{"key": "value"}"#,
    ));
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("blocked-error"));
    assert!(
        renderer
            .last_script_error(frame_id)
            .is_none_or(|e| !e.contains("SyntaxError")),
        "ORB-blocked JSON script must not raise SyntaxError, got: {:?}",
        renderer.last_script_error(frame_id)
    );
}

#[test]
fn script_inserted_after_many_images_is_still_requested() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><script>
        for (var i = 0; i < 1100; i++) {
            var img = document.createElement("img");
            img.src = "/img-" + i + ".png";
            document.body.appendChild(img);
        }
        var chunk = document.createElement("script");
        chunk.src = "/route-chunk.js";
        document.body.appendChild(chunk);
    </script></body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        mut subresources,
        ..
    } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    for _ in 0..3 {
        let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = renderer.tick_frame(frame_id, 0).expect("tick")
        else {
            panic!("expected TickFrameResult");
        };
        subresources.extend(pending_subresources);
    }
    assert!(
        subresources
            .iter()
            .any(|h| h.raw_url.ends_with("/route-chunk.js")),
        "route chunk was dropped from {} hints",
        subresources.len()
    );
}

#[test]
fn script_parsed_after_many_images_is_still_requested() {
    let mut renderer = CoreRenderer::new();
    let mut html = "<!doctype html><html><body>".to_owned();
    for i in 0..1100 {
        html.push_str(&format!("<img src=\"/img-{i}.png\">"));
    }
    html.push_str("<script src=\"/app.js\"></script></body></html>");
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://app.example.test/", Some(&html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), browsr_ipc::MAX_SUBRESOURCE_HINTS);
    let RendererToHost::TickFrameResult {
        pending_subresources,
        ..
    } = renderer.tick_frame(frame_id, 0).expect("tick")
    else {
        panic!("expected TickFrameResult");
    };
    assert_eq!(
        pending_subresources
            .iter()
            .filter(|h| h.raw_url.ends_with("/app.js"))
            .count(),
        1
    );
}

#[test]
fn inline_scripts_wait_only_for_blocking_scripts_above_them() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out"></div>
        <script>function log(s) { document.getElementById("out").textContent += s + ";"; }
            log("first");</script>
        <script async src="/tracker.js"></script>
        <script>log("after-async");</script>
        <script defer src="/late.js"></script>
        <script src="/blocking.js"></script>
        <script>log("after-blocking");</script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let out = |renderer: &mut CoreRenderer| {
        let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query out")
        else {
            panic!("unexpected query result");
        };
        text.unwrap_or_default()
    };
    assert_eq!(out(&mut renderer), "first;after-async;");
    for (stream, name) in [(1, "late"), (2, "blocking")] {
        let _ = renderer.ingest_completed_subresource(make_completed(
            stream,
            frame_id,
            "script",
            &format!("https://app.example.test/{name}.js"),
            "text/javascript",
            &format!("log('{name}');"),
        ));
    }
    assert_eq!(
        out(&mut renderer),
        "first;after-async;blocking;after-blocking;"
    );
    let _ = renderer.ingest_completed_subresource(make_completed(
        3,
        frame_id,
        "script",
        "https://app.example.test/tracker.js",
        "text/javascript",
        "log('tracker');",
    ));
    assert_eq!(
        out(&mut renderer),
        "first;after-async;blocking;after-blocking;tracker;late;"
    );
}

#[test]
fn live_pages_get_web_scale_script_budgets() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out"></div><script>
        var total = 0, fired = 0;
        for (var i = 0; i < 300000; i++) total += 1;
        function depth(n) { return n === 0 ? 0 : 1 + depth(n - 1); }
        var d = depth(500);
        for (var t = 0; t < 200; t++) setTimeout(function() { fired++; }, 0);
        setTimeout(function() {
            document.getElementById("out").textContent = total + "|" + d + "|" + fired;
        }, 5);
    </script></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    for _ in 0..4 {
        renderer.tick_frame(frame_id, 10).expect("tick");
    }
    let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert_eq!(text.as_deref(), Some("300000|500|200"));
}

#[test]
fn same_origin_and_js_mime_scripts_execute_normally() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="out">init</div>
        <script src="https://app.example.test/same.js"></script>
        <script src="https://cdn.other.test/cross.js"></script>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "script",
        "https://app.example.test/same.js",
        "application/json",
        r#"document.getElementById("out").textContent = "same";"#,
    ));
    let _ = renderer.ingest_completed_subresource(make_completed(
        2,
        frame_id,
        "script",
        "https://cdn.other.test/cross.js",
        "text/javascript; charset=utf-8",
        r#"document.getElementById("out").textContent += "|cross";"#,
    ));
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query out")
    else {
        panic!("unexpected query result");
    };
    assert!(found);
    assert_eq!(text.as_deref(), Some("same|cross"));
}

#[test]
fn stylesheet_and_font_ingestion_preserves_intrinsic_image_and_font_layout() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" href="/site.css">
</head><body style="margin:0;padding:0;font-family:'WideFace', sans-serif;font-size:16px;">
<img id="hero" src="/hero.png">
<p id="label">Measurement sample</p>
</body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/", Some(html), Vec::new())
        .expect("open page")
    else {
        panic!("expected Navigated");
    };

    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgba8(120, 48)
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode 120x48 png");
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "image".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            ("content-type".to_owned(), "image/png".to_owned()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/hero.png".to_owned(),
            ),
        ],
        body: png_bytes,
    });

    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 2,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "stylesheet".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/site.css".to_owned(),
            ),
        ],
        body: br#"@font-face { font-family: 'WideFace'; src: url('/wide.ttf'); font-weight: 400; } p { margin: 0; }"#
            .to_vec(),
    });

    let wide_font_bytes =
        crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 700, false).to_vec();
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 3,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "font".to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            (
                "x-axp-url".to_owned(),
                "https://app.example.test/wide.ttf".to_owned(),
            ),
        ],
        body: wide_font_bytes,
    });

    let _ = renderer
        .capture(frame_id, 400, 300)
        .expect("capture after stylesheet and font ingestion");
    let dom = renderer.dom(frame_id).expect("dom");
    let layout = renderer.layout(frame_id).expect("layout");
    let img_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("hero"))
        .expect("hero img")
        .slot_index;
    let bounds = layout.bounds(img_slot).expect("hero bounds");
    assert_eq!(
        (bounds[2], bounds[3]),
        (120.0, 48.0),
        "intrinsic <img> dimensions must survive stylesheet and font ingestion"
    );
}

#[test]
fn same_origin_iframe_document_open_and_cross_frame_object_methods() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="log"></div>
        <script>
          window.runs = 0;
          window.sameDoc = false;
          window.controller = {
            step: function(fn) { fn(); },
            done: function() {
              var el = document.createElement("div");
              el.id = "done";
              el.textContent = [window.runs, window.sameDoc, document === window.document].join("|");
              document.body.appendChild(el);
            }
          };
          window.recordOpen = function(ok) { window.sameDoc = ok; };
        </script>
        <iframe src="https://example.test/child.html"></iframe>
    </body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/parent.html",
            Some(html),
            Vec::new(),
        )
        .expect("open parent")
    else {
        panic!("expected Navigated");
    };
    let child_html = r#"<script>
        parent.runs = parent.runs + 1;
        parent.controller.step(function() {
            parent.recordOpen(document.open() === document);
        });
        setTimeout(function() { parent.controller.done(); }, 0);
        document.close();
    </script>"#;
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "document",
        "https://example.test/child.html",
        "text/html",
        child_html,
    ));
    let _ = renderer.tick_frame(frame_id, 16).expect("tick 1");
    let _ = renderer.tick_frame(frame_id, 16).expect("tick 2");
    let RendererToHost::QuerySelectorTextResult { found, text } = renderer
        .query_selector_text(frame_id, "#done")
        .expect("query #done")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    assert!(found, "#done must be appended to parent document");
    assert_eq!(text.as_deref(), Some("1|true|true"));
}

#[test]
fn script_runs_html_matches_spec_zero_wrong() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><meta charset=utf-8><body><pre id=rn></pre><pre id=log></pre><div id=a></div><div id=b></div>
<script id=s0 src=count.js></script>
<div id=w1><script id=s1 src=count.js></script></div>
<div id=w2><script id=s2>window.__i=(window.__i||0)+1</script></div>
<script>
var bad=0,L=[];function eq(n,g,w){if(g!==w){bad++;L.push(n+': got '+g+', want '+w)}}
var a=document.getElementById('a'),b=document.getElementById('b');
eq('parsed external',window.__c,2);eq('parsed inline',window.__i,1);
b.appendChild(document.getElementById('s1'));b.appendChild(document.getElementById('w1'));a.prepend(document.getElementById('s2'));a.append(document.getElementById('w2'));
var f=document.createDocumentFragment();f.append(document.getElementById('s0'));b.append(f);
var cl=document.getElementById('s1').cloneNode(true);cl.id='clone';b.append(cl);
var h=document.createElement('div');h.innerHTML='<script src=count.js><\/script><script>window.__i=100<\/script>';b.append(h);
eq('inline after moves',window.__i,1);
var dyn=document.createElement('script');dyn.id='dyn';dyn.src='count.js';b.append(dyn);
var empty=document.createElement('script');b.append(empty);empty.textContent='window.__e=(window.__e||0)+1';eq('empty script then text',window.__e,1);
a.append(empty);eq('moved after run',window.__e,1);
var late=document.createElement('script');b.append(late);late.src='count.js';
setTimeout(function(){a.append(dyn);a.append(late);},600);
setTimeout(function(){eq('external total',window.__c,4);L.push('ran: '+(window.__who||[]).join());
document.getElementById('log').textContent=L.join('\n');document.getElementById('rn').textContent=bad},1600);
</script>"#;
    let count_js = r#"window.__c=(window.__c||0)+1;(window.__who=window.__who||[]).push(document.currentScript&&document.currentScript.id);"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/script-runs.html",
            Some(html),
            Vec::new(),
        )
        .expect("open script-runs.html")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "script",
        "https://example.test/count.js",
        "application/javascript",
        count_js,
    ));
    let _ = renderer.tick_frame(frame_id, 0).expect("tick 0");
    let _ = renderer.tick_frame(frame_id, 700).expect("tick 700");
    let _ = renderer.tick_frame(frame_id, 1000).expect("tick 1000");
    let RendererToHost::QuerySelectorTextResult { text: rn, .. } = renderer
        .query_selector_text(frame_id, "#rn")
        .expect("query #rn")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    let RendererToHost::QuerySelectorTextResult { text: log, .. } = renderer
        .query_selector_text(frame_id, "#log")
        .expect("query #log")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    assert_eq!(rn.as_deref(), Some("0"), "log={log:?}");
    assert_eq!(log.as_deref(), Some("ran: s0,s1,dyn,"));
}

#[test]
fn script_same_address_html_matches_spec_zero_wrong() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><meta charset=utf-8><body><pre id=rn></pre><pre id=log></pre>
<script>window.O=[];var L=[],bad=0;function eq(n,g,w){if(g!==w){bad++;L.push(n+': got '+g+', want '+w)}else L.push('ok '+n)}</script>
<script id=p1 src="mark.js"></script><script>O.push('i1')</script>
<script id=p2 src="mark.js"></script><script>O.push('i2')</script>
<script id=p3 src="mark.js?x=3"></script><script>O.push('i3');eq('parser order',O.join(),'p1,i1,p2,i2,p3,i3')</script>
<script>
var N=0;function add(id,src){var s=document.createElement('script');s.id=id;s.async=false;s.onload=function(){O.push('load:'+id)};s.src=src;document.body.append(s);return s}
O=[];var d1=add('d1','mark.js?d'),d2=add('d2','mark.js?d'),d3=add('d3','mark.js?e');
setTimeout(function(){eq('dynamic, same address',O.join(),'d1,load:d1,d2,load:d2,d3,load:d3');O=[];
var w=document.createElement('div');document.body.append(w);w.append(d1);w.append(document.getElementById('p1'));w.append(document.getElementById('p3'));
var l=document.createElement('script');l.id='late';document.body.append(l);l.src='mark.js?late';
var t=document.createElement('script');document.body.append(t);t.append('O.push("text")');eq('text added later runs at once',O.join(),'text');
setTimeout(function(){eq('moved scripts stay silent, late src runs',O.join(),'text,late');
document.getElementById('log').textContent=L.join('\n');document.getElementById('rn').textContent=bad},700)},900);
</script>"#;
    let mark_js = r#"O.push(document.currentScript?document.currentScript.id:"none");"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/script-same-address.html",
            Some(html),
            Vec::new(),
        )
        .expect("open script-same-address.html")
    else {
        panic!("expected Navigated");
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "script",
        "https://example.test/mark.js",
        "application/javascript",
        mark_js,
    ));
    let _ = renderer.ingest_completed_subresource(make_completed(
        2,
        frame_id,
        "script",
        "https://example.test/mark.js?x=3",
        "application/javascript",
        mark_js,
    ));
    let RendererToHost::TickFrameResult {
        pending_subresources: dyn_hints,
        ..
    } = renderer.tick_frame(frame_id, 0).expect("tick 0")
    else {
        panic!("expected TickFrameResult");
    };
    let dyn_script_urls: Vec<String> = dyn_hints
        .into_iter()
        .filter(|h| matches!(h.kind, browsr_ipc::WireSubresourceKind::Script))
        .map(|h| h.raw_url)
        .collect();
    assert_eq!(
        dyn_script_urls,
        vec!["mark.js?d".to_owned(), "mark.js?e".to_owned()],
        "duplicate mark.js?d should emit a single network download"
    );
    // Deliver out of order: mark.js?e arrives before mark.js?d.
    let _ = renderer.ingest_completed_subresource(make_completed(
        3,
        frame_id,
        "script",
        "https://example.test/mark.js?e",
        "application/javascript",
        mark_js,
    ));
    let _ = renderer.ingest_completed_subresource(make_completed(
        4,
        frame_id,
        "script",
        "https://example.test/mark.js?d",
        "application/javascript",
        mark_js,
    ));
    let _ = renderer.tick_frame(frame_id, 950).expect("tick 950");
    let _ = renderer.ingest_completed_subresource(make_completed(
        5,
        frame_id,
        "script",
        "https://example.test/mark.js?late",
        "application/javascript",
        mark_js,
    ));
    let _ = renderer.tick_frame(frame_id, 750).expect("tick 750");
    let RendererToHost::QuerySelectorTextResult { text: rn, .. } = renderer
        .query_selector_text(frame_id, "#rn")
        .expect("query #rn")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    let RendererToHost::QuerySelectorTextResult { text: log, .. } = renderer
        .query_selector_text(frame_id, "#log")
        .expect("query #log")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    assert_eq!(rn.as_deref(), Some("0"), "log={log:?}");
}

#[test]
fn inline_script_text_after_insertion_runs_once_via_text_content_and_append_child() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out"></div><script>
        window.n = 0;
        var s1 = document.createElement('script');
        document.body.appendChild(s1);
        s1.textContent = 'window.n += 1;';
        s1.textContent = 'window.n += 10;';
        document.body.appendChild(s1);

        var s2 = document.createElement('script');
        document.body.appendChild(s2);
        s2.appendChild(document.createTextNode('window.n += 100;'));
        s2.appendChild(document.createTextNode('window.n += 1000;'));
        document.body.appendChild(s2);

        document.getElementById('out').textContent = String(window.n);
    </script></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/late-text.html",
            Some(html),
            Vec::new(),
        )
        .expect("open late-text.html")
    else {
        panic!("expected Navigated");
    };
    let RendererToHost::QuerySelectorTextResult { text, .. } = renderer
        .query_selector_text(frame_id, "#out")
        .expect("query #out")
    else {
        panic!("expected QuerySelectorTextResult");
    };
    assert_eq!(text.as_deref(), Some("101"));
}

fn ingest_font_test_resource(
    renderer: &mut CoreRenderer,
    frame_id: u64,
    stream_id: u64,
    kind: &str,
    url: &str,
    status: u16,
    body: Vec<u8>,
) {
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id,
        status,
        headers: vec![
            ("x-axp-kind".to_owned(), kind.to_owned()),
            ("x-axp-frame-id".to_owned(), frame_id.to_string()),
            ("x-axp-url".to_owned(), url.to_owned()),
        ],
        body,
    });
}

fn assert_pending_font_settled(renderer: &CoreRenderer, frame_id: u64, status: u16) {
    let frame = renderer.frames.get(&frame_id).expect("frame");
    assert!(
        frame.pending_font_urls.is_empty(),
        "status={status}: font URL must be removed from pending_font_urls"
    );
    assert!(
        frame.lifecycle_dispatched,
        "status={status}: lifecycle (DOMContentLoaded/load) must dispatch"
    );
    let expected_state = if status == 200 {
        crate::font_face::FontFaceLoadState::Loaded
    } else {
        crate::font_face::FontFaceLoadState::Error
    };
    assert!(
        frame
            .font_faces
            .faces()
            .iter()
            .any(|f| f.load_state == expected_state),
        "status={status}: expected font face state {expected_state:?}"
    );
}

#[test]
fn pending_font_urls_do_not_deadlock_scripts_or_onload_on_200_and_404() {
    for status in [200u16, 404u16] {
        let mut renderer = CoreRenderer::new();
        let _ = renderer.set_bench_mode(true);
        let html = r#"<!doctype html>
<html><head>
<link rel="stylesheet" href="/fonts/ahem.css">
<script src="/resources/helper.js"></script>
<script>
window.addEventListener("load", function() {
  var el = document.getElementById("out");
  el.textContent = (window.__helper || "missing") + ":loaded";
});
</script>
</head><body><div id="out">pending</div></body></html>"#;
        let RendererToHost::Navigated { frame_id, .. } = renderer
            .open_url(
                1,
                "https://app.example.test/test.html",
                Some(html),
                Vec::new(),
            )
            .expect("open page")
        else {
            panic!("expected Navigated");
        };

        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            1,
            "stylesheet",
            "https://app.example.test/fonts/ahem.css",
            200,
            br#"@font-face { font-family: 'Ahem'; src: url('/fonts/Ahem.ttf'); }"#.to_vec(),
        );
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .pending_font_urls
                .is_empty(),
            "status={status}: stylesheet should enqueue pending font URL"
        );

        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            2,
            "script",
            "https://app.example.test/resources/helper.js",
            200,
            b"window.__helper = 'ok';".to_vec(),
        );
        assert!(
            !renderer
                .frames
                .get(&frame_id)
                .expect("frame")
                .lifecycle_dispatched,
            "status={status}: scripts must wait for pending font before dispatching lifecycle"
        );

        let body = if status == 200 {
            crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 400, false).to_vec()
        } else {
            b"Not Found".to_vec()
        };
        ingest_font_test_resource(
            &mut renderer,
            frame_id,
            3,
            "font",
            "https://app.example.test/fonts/Ahem.ttf",
            status,
            body,
        );
        assert_pending_font_settled(&renderer, frame_id, status);
        let RendererToHost::QuerySelectorTextResult { found, text } = renderer
            .query_selector_text(frame_id, "#out")
            .expect("query #out")
        else {
            panic!("expected QuerySelectorTextResult");
        };
        assert!(found);
        assert_eq!(text.as_deref(), Some("ok:loaded"), "status={status}");
    }
}

#[test]
fn stylesheet_after_script_waits_for_font_before_finalizing_scripts() {
    let mut renderer = CoreRenderer::new();
    let _ = renderer.set_bench_mode(true);
    let html = r#"<!doctype html>
<html><head>
<script src="/resources/helper.js"></script>
<link rel="stylesheet" href="/fonts/ahem.css">
<script>
document.fonts.ready.then(function() {
  var el = document.getElementById("out");
  el.textContent = (window.__helper || "missing") + ":" + (document.fonts.check("10px Ahem") ? "ahem" : "fallback");
});
</script>
</head><body><div id="out">pending</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://app.example.test/test.html",
            Some(html),
            Vec::new(),
        )
        .expect("open page")
    else {
        panic!("expected Navigated");
    };

    ingest_font_test_resource(
        &mut renderer,
        frame_id,
        1,
        "script",
        "https://app.example.test/resources/helper.js",
        200,
        b"window.__helper = 'ok';".to_vec(),
    );
    assert!(
        !renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .lifecycle_dispatched,
        "scripts must wait for pending stylesheet before finalizing"
    );

    ingest_font_test_resource(
        &mut renderer,
        frame_id,
        2,
        "stylesheet",
        "https://app.example.test/fonts/ahem.css",
        200,
        br#"@font-face { font-family: 'Ahem'; src: url('/fonts/Ahem.ttf'); }"#.to_vec(),
    );
    assert!(
        !renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .lifecycle_dispatched,
        "scripts must keep waiting for Ahem.ttf queued by ahem.css"
    );

    let font_bytes =
        crate::fonts::resolve_bundled_orlo_font(Some("Orlo Mono"), 400, false).to_vec();
    ingest_font_test_resource(
        &mut renderer,
        frame_id,
        3,
        "font",
        "https://app.example.test/fonts/Ahem.ttf",
        200,
        font_bytes,
    );
    assert!(
        renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .lifecycle_dispatched,
        "lifecycle must dispatch once Ahem.ttf finishes loading"
    );
}

#[test]
fn external_link_stylesheet_keeps_document_order_before_style_tag() {
    let html = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"./support/table-tentative.css\">",
        "<style>main td { padding: 20px; }</style>",
        "</head><body><main><table><tr><td id=\"c\">x</td></tr></table></main></body></html>",
    );
    let mut renderer = CoreRenderer::new();
    let nav = renderer
        .open_url(
            1,
            "https://app.example.test/t/page.html",
            Some(html),
            Vec::new(),
        )
        .expect("open html");
    let frame_id = match nav {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("expected Navigated, got {other:?}"),
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "stylesheet",
        "https://app.example.test/t/support/table-tentative.css",
        "text/css",
        "main td { padding: 0; }",
    ));
    let frame = renderer.frames.get(&frame_id).expect("frame");
    let styles = crate::css::compute_styles(&frame.dom);
    let td_slot = (0..frame.dom.len() as u32)
        .find(|&idx| frame.dom.get(idx).and_then(|s| s.attr("id")) == Some("c"))
        .expect("td slot");
    let td_style = styles.get(&td_slot).expect("td style");
    assert_eq!(td_style.padding.top, 20.0);
    assert_eq!(td_style.padding.left, 20.0);
}

#[test]
fn duplicate_link_inside_template_does_not_hijack_stylesheet_anchor() {
    let html = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"main.css\">",
        "</head><body>",
        "<div id=\"target\">ok</div>",
        "<template id=\"PlaceholderHTML\">",
        "<link rel=\"stylesheet\" href=\"main.css\">",
        "</template>",
        "</body></html>",
    );
    let mut renderer = CoreRenderer::new();
    let nav = renderer
        .open_url(
            1,
            "https://app.example.test/page.html",
            Some(html),
            Vec::new(),
        )
        .expect("open html");
    let frame_id = match nav {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("expected Navigated, got {other:?}"),
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "stylesheet",
        "https://app.example.test/main.css",
        "text/css",
        "#target { padding: 33px; }",
    ));
    let frame = renderer.frames.get(&frame_id).expect("frame");
    let head_slot = frame
        .dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("head")))
        .expect("head slot")
        .slot_index;
    let injected_style = frame
        .dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
        .expect("injected style slot");
    assert_eq!(injected_style.parent, head_slot);
    assert!(
        !super::super::subresource_ingest_helpers::is_inside_template(
            &frame.dom,
            injected_style.slot_index
        )
    );
    let styles = crate::css::compute_styles(&frame.dom);
    let target_slot = frame
        .dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("target"))
        .expect("target slot")
        .slot_index;
    assert_eq!(
        styles.get(&target_slot).expect("target style").padding.top,
        33.0
    );
}

#[test]
fn stylesheet_before_initial_script_finalization_does_not_seed_transition_baseline() {
    let html = concat!(
        "<!doctype html><html><head>",
        "<link rel=\"stylesheet\" href=\"app.css\">",
        "<script src=\"init.js\" defer></script>",
        "</head><body>",
        "<input id=\"cb\" type=\"checkbox\">",
        "<div class=\"sb\">sidebar</div>",
        "</body></html>",
    );
    let mut renderer = CoreRenderer::new();
    let nav = renderer
        .open_url(1, "https://app.example.test/book/", Some(html), Vec::new())
        .expect("open html");
    let frame_id = match nav {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("expected Navigated, got {other:?}"),
    };
    let _ = renderer.ingest_completed_subresource(make_completed(
        1,
        frame_id,
        "stylesheet",
        "https://app.example.test/book/app.css",
        "text/css",
        ".sb { transition: transform 0.5s linear; transform: none; } #cb:not(:checked) ~ .sb { transform: translateX(-308px); }",
    ));
    assert!(
        !renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .lifecycle_dispatched,
        "initial script must still be pending after stylesheet arrives"
    );
    let _ = renderer.ingest_completed_subresource(make_completed(
        2,
        frame_id,
        "script",
        "https://app.example.test/book/init.js",
        "application/javascript",
        "document.getElementById('cb').checked = true;",
    ));
    let frame = renderer.frames.get(&frame_id).expect("frame");
    assert!(frame.lifecycle_dispatched, "initial script must finalize");
    let sb_slot = frame
        .dom
        .iter_slots()
        .find(|s| s.attr("class") == Some("sb"))
        .expect("sb slot")
        .slot_index;
    let sb_style = frame.styles.get(&sb_slot).expect("sb style");
    assert!(
        sb_style.transform.is_identity(),
        "expected no bogus transition transform, got {:?}",
        sb_style.transform
    );
}
