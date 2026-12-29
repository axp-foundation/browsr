//! Document lifecycle timing: `readyState`, `DOMContentLoaded`, and a `load` that waits for frames.

use axp_browser_ipc::{RendererToHost, WireCrossProcessMessage, WireIdbDbSeed};

use super::oopif_routing::OpenChildFrameArgs;
use super::renderer::CoreRenderer;
use crate::subresource::CompletedSubresource;

const PAGE: &str = "http://127.0.0.1:8080/index.html";

/// Records every lifecycle step of the main document in `#log`.
const LOGGER: &str = r#"<div id="log"></div><script>
  function log(m) { document.getElementById("log").textContent += m + ";"; }
  log("script:" + document.readyState);
  document.addEventListener("readystatechange", function () { log("rs:" + document.readyState); });
  document.addEventListener("DOMContentLoaded", function () { log("dcl:" + document.readyState); });
  window.addEventListener("load", function () { log("load:" + document.readyState); });
</script>"#;

fn frame_of(reply: RendererToHost) -> u64 {
    match reply {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("expected Navigated, got {other:?}"),
    }
}

fn open(renderer: &mut CoreRenderer, html: &str) -> u64 {
    frame_of(
        renderer
            .open_url(1, PAGE, Some(html), Vec::new())
            .expect("open page"),
    )
}

fn deliver(
    renderer: &mut CoreRenderer,
    frame: u64,
    kind: &str,
    url: &str,
    status: u16,
    body: &str,
) {
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status,
        headers: vec![
            ("x-axp-frame-id".to_owned(), frame.to_string()),
            ("x-axp-kind".to_owned(), kind.to_owned()),
            ("x-axp-url".to_owned(), url.to_owned()),
        ],
        body: body.as_bytes().to_vec(),
    });
}

fn text(renderer: &mut CoreRenderer, frame: u64, selector: &str) -> String {
    match renderer
        .query_selector_text(frame, selector)
        .expect("query")
    {
        RendererToHost::QuerySelectorTextResult { text, .. } => text.unwrap_or_default(),
        other => panic!("unexpected query result: {other:?}"),
    }
}

const BEFORE_LOAD: &str = "script:loading;rs:interactive;dcl:interactive;";
const WITH_LOAD: &str = "script:loading;rs:interactive;dcl:interactive;rs:complete;load:complete;";

#[test]
fn page_without_iframes_loads_in_one_turn() {
    let mut renderer = CoreRenderer::new();
    let frame = open(&mut renderer, LOGGER);
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
    renderer.tick_frame(frame, 0).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn load_waits_for_iframe_and_its_script() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe src='/a.html' onload='log(\"iframe\")'></iframe>\
         <iframe src='/b.html'></iframe>"
    );
    let frame = open(&mut renderer, &html);
    renderer.tick_frame(frame, 0).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);

    let child = "<p>a</p><script src='/a.js'></script>";
    deliver(&mut renderer, frame, "document", "/a.html", 200, child);
    deliver(&mut renderer, frame, "document", "/b.html", 200, "<p>b</p>");
    renderer.tick_frame(frame, 0).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);

    let script = "parent.log('child:' + document.readyState);\
                  addEventListener('load', () => parent.log('child:' + document.readyState));";
    let url = "http://127.0.0.1:8080/a.js";
    deliver(&mut renderer, frame, "script", url, 200, script);
    let expected =
        format!("{BEFORE_LOAD}child:loading;child:complete;iframe;rs:complete;load:complete;");
    assert_eq!(text(&mut renderer, frame, "#log"), expected);
    renderer.tick_frame(frame, 0).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), expected);
}

#[test]
fn load_waits_for_srcdoc_and_cross_origin_iframes() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe srcdoc='<script>parent.log(\"srcdoc\")</script>'></iframe>\
         <iframe src='http://localhost:9/x.html'></iframe>"
    );
    let frame = open(&mut renderer, &html);
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        format!("{BEFORE_LOAD}srcdoc;")
    );
    let url = "http://localhost:9/x.html";
    deliver(
        &mut renderer,
        frame,
        "document",
        url,
        200,
        "<script>1</script>",
    );
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        format!("{BEFORE_LOAD}srcdoc;rs:complete;load:complete;")
    );
}

#[test]
fn failed_iframe_does_not_block_load() {
    for status in [0, 404] {
        let mut renderer = CoreRenderer::new();
        let html = format!(
            "{LOGGER}<iframe id='f' src='/a.html' onload='log(\"iframe:\" + this.contentDocument)'></iframe>"
        );
        let frame = open(&mut renderer, &html);
        deliver(&mut renderer, frame, "document", "/a.html", status, "");
        assert_eq!(
            text(&mut renderer, frame, "#log"),
            format!("{BEFORE_LOAD}iframe:null;rs:complete;load:complete;"),
            "status {status}"
        );
    }
}

#[test]
fn removed_iframe_does_not_block_load() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe id='f' src='/a.html'></iframe>\
         <script>setTimeout(() => document.getElementById('f').remove(), 5)</script>"
    );
    let frame = open(&mut renderer, &html);
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);
    renderer.tick_frame(frame, 10).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn iframe_that_returns_to_an_earlier_url_loads_it_again() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe id='f' src='/a.html'></iframe><iframe src='/hold.html'></iframe>\
         <script>var f = document.getElementById('f');\
         setTimeout(() => {{ f.src = '/b.html'; }}, 5);\
         setTimeout(() => {{ f.src = '/a.html'; }}, 50);</script>"
    );
    let frame = open(&mut renderer, &html);
    renderer.tick_frame(frame, 0).expect("tick");
    deliver(&mut renderer, frame, "document", "/a.html", 200, "<p>a</p>");
    let mut requested = Vec::new();
    for _ in 0..2 {
        let reply = renderer.tick_frame(frame, 60).expect("tick");
        if let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = reply
        {
            requested.extend(pending_subresources.into_iter().map(|h| h.raw_url));
        }
    }
    assert!(requested.iter().any(|u| u == "/a.html"), "{requested:?}");
    deliver(&mut renderer, frame, "document", "/a.html", 200, "<p>a</p>");
    deliver(&mut renderer, frame, "document", "/hold.html", 200, "");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn external_script_kinds_see_the_matching_ready_state() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<script>document.onreadystatechange = () => log('on');</script>\
         <script src='/c.js'></script><script defer src='/d.js'></script>\
         <script type='module'>log('module:' + document.readyState)</script>"
    );
    let frame = open(&mut renderer, &html);
    for (name, label) in [("c", "classic"), ("d", "defer")] {
        let url = format!("http://127.0.0.1:8080/{name}.js");
        let body = format!("log('{label}:' + document.readyState)");
        deliver(&mut renderer, frame, "script", &url, 200, &body);
    }
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        "script:loading;classic:loading;rs:interactive;on;defer:interactive;module:interactive;\
         dcl:interactive;rs:complete;on;load:complete;"
    );
}

/// Open `html` as an iframe of a page in another process.
fn open_child(renderer: &mut CoreRenderer, html: String) -> RendererToHost {
    let reply = renderer.open_child_frame(OpenChildFrameArgs {
        tab_id: 1,
        child_frame_id: 1_000_000,
        parent_frame_id: 1,
        top_frame_id: 1,
        parent_length: 1,
        viewport_width: 300,
        viewport_height: 150,
        referrer: String::new(),
        attention: axp_browser_ipc::WirePageAttention::Visible,
        url: "http://localhost:8862/child.html".to_owned(),
        html,
        top_url: PAGE.to_owned(),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
    });
    reply.expect("open child")
}

/// Return what a child document sends: the text of a message, or `loaded`.
fn sent(messages: Vec<WireCrossProcessMessage>) -> Vec<String> {
    let texts = messages.into_iter().filter_map(|message| match message {
        WireCrossProcessMessage::PostMessage { payload_json, .. } => Some(payload_json),
        WireCrossProcessMessage::FrameLoaded { .. } => Some("loaded".to_owned()),
        _ => None,
    });
    texts.collect()
}

const TELL_LOAD: &str =
    "<script>addEventListener('load', () => parent.postMessage('mine', '*'))</script>";

#[test]
fn a_child_of_another_process_reports_its_load_once() {
    let mut renderer = CoreRenderer::new();
    let RendererToHost::Navigated {
        outbound_cross_process_messages,
        ..
    } = open_child(&mut renderer, TELL_LOAD.to_owned())
    else {
        panic!("not opened");
    };
    let messages = sent(outbound_cross_process_messages);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("mine") && messages[1] == "loaded");

    // An image delays both the event and the report.
    let mut renderer = CoreRenderer::new();
    let html = format!("{TELL_LOAD}<img src='/a.png'>");
    let reply = open_child(&mut renderer, html);
    let RendererToHost::Navigated {
        frame_id,
        outbound_cross_process_messages,
        ..
    } = reply
    else {
        panic!("not opened");
    };
    assert!(sent(outbound_cross_process_messages).is_empty());
    deliver(&mut renderer, frame_id, "image", "/a.png", 404, "");
    let frame = renderer.frames.get_mut(&frame_id).expect("frame");
    let messages = sent(std::mem::take(&mut frame.pending_cross_process_messages));
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("mine") && messages[1] == "loaded");
    let RendererToHost::TickFrameResult {
        outbound_cross_process_messages,
        ..
    } = renderer.tick_frame(frame_id, 5).expect("tick")
    else {
        panic!("no tick");
    };
    assert!(sent(outbound_cross_process_messages).is_empty());
}

#[test]
fn images_and_style_sheets_delay_the_load_event() {
    for (tag, kind, url) in [
        ("<img src='/a.png'>", "image", "/a.png"),
        (
            "<link rel=stylesheet href='/a.css'>",
            "stylesheet",
            "/a.css",
        ),
    ] {
        for status in [200, 404] {
            let mut renderer = CoreRenderer::new();
            let frame = open(&mut renderer, &format!("{LOGGER}{tag}"));
            assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD, "{tag}");
            deliver(&mut renderer, frame, kind, url, status, "");
            assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD, "{tag}");
        }
    }
    let mut renderer = CoreRenderer::new();
    let frame = open(&mut renderer, &format!("{LOGGER}<img src='data:,x'>"));
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn cross_process_child_runs_inline_scripts_once() {
    let mut renderer = CoreRenderer::new();
    let html = format!("{LOGGER}<script src='/c.js'></script><script>log('after')</script>");
    let frame = frame_of(open_child(&mut renderer, html));
    assert_eq!(text(&mut renderer, frame, "#log"), "script:loading;");
    let url = "http://localhost:8862/c.js";
    deliver(&mut renderer, frame, "script", url, 200, "log('external')");
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        "script:loading;external;after;rs:interactive;dcl:interactive;rs:complete;load:complete;"
    );
}

#[test]
fn page_with_external_script_reads_stored_databases() {
    let mut renderer = CoreRenderer::new();
    let seed = WireIdbDbSeed {
        name: "app".to_owned(),
        version: 3,
        stores: vec![("items".to_owned(), b"{}".to_vec())],
        records: Vec::new(),
    };
    let reply = renderer
        .open_url_with_idb(
            1,
            PAGE,
            Some("<div id='log'></div><script src='/c.js'></script>"),
            Vec::new(),
            vec![seed],
        )
        .expect("open page");
    let frame = frame_of(reply);
    let script = "var r = indexedDB.open('app'); r.onsuccess = () => {\
                  document.getElementById('log').textContent = r.result.version + ':' \
                  + r.result.objectStoreNames.contains('items'); };";
    let url = "http://127.0.0.1:8080/c.js";
    deliver(&mut renderer, frame, "script", url, 200, script);
    renderer.tick_frame(frame, 5).expect("tick");
    assert_eq!(text(&mut renderer, frame, "#log"), "3:true");
}

#[test]
fn document_is_the_target_of_its_own_events() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<div id="log"></div><b id="b"></b><script>
      var log = document.getElementById("log");
      document.onclick = function (e) {
        log.textContent += "on:" + (this === document) + (e.currentTarget === document) + (e.target.id) + ";";
      };
      document.addEventListener("x", function (e) {
        log.textContent += (e.target === document) + ":" + (e.composedPath()[0] === document) + ";";
      });
      document.getElementById("b").click();
      document.dispatchEvent(new Event("x"));
      document.onclick = null;
      document.getElementById("b").click();
    </script>"#;
    let frame = open(&mut renderer, html);
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        "on:truetrueb;true:true;"
    );
}

#[test]
fn cross_origin_iframe_fires_load_before_the_window() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe src='http://localhost:9/x.html' \
         onload='log(\"iframe:\" + this.contentDocument)'></iframe>"
    );
    let frame = open(&mut renderer, &html);
    let url = "http://localhost:9/x.html";
    deliver(
        &mut renderer,
        frame,
        "document",
        url,
        200,
        "<script>1</script>",
    );
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        format!("{BEFORE_LOAD}iframe:null;rs:complete;load:complete;")
    );
}

#[test]
fn cross_process_iframe_fires_load_before_the_window() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "{LOGGER}<iframe id='c' src='http://other.test/x.html' onload='log(\"attr\")'></iframe>\
         <script>document.getElementById('c').addEventListener('load', function () {{ log('listener'); }});</script>"
    );
    let frame = open(&mut renderer, &html);
    let slot = renderer.frames[&frame].dom.load_delaying_iframes()[0].0;
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-frame-id".to_owned(), frame.to_string()),
            ("x-axp-kind".to_owned(), "document".to_owned()),
            (
                "x-axp-url".to_owned(),
                "http://other.test/x.html".to_owned(),
            ),
            ("x-axp-oopif-frame-id".to_owned(), "900".to_owned()),
            ("x-axp-oopif-slot".to_owned(), slot.to_string()),
        ],
        body: Vec::new(),
    });
    renderer.tick_frame(frame, 0).expect("tick");
    // The child process has not reported its document yet.
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);
    renderer
        .deliver_cross_process_message(
            frame,
            WireCrossProcessMessage::FrameLoaded {
                parent_frame_id: frame,
                child_frame_id: 900,
                iframe_slot: slot,
            },
        )
        .expect("deliver");
    assert_eq!(
        text(&mut renderer, frame, "#log"),
        format!("{BEFORE_LOAD}attr;listener;rs:complete;load:complete;")
    );
}

#[test]
fn throwing_iframe_handler_does_not_block_the_window_load() {
    let mut renderer = CoreRenderer::new();
    let html = format!("{LOGGER}<iframe src='/a.html' onload='missingFunction()'></iframe>");
    let frame = open(&mut renderer, &html);
    let url = "http://127.0.0.1:8080/a.html";
    deliver(&mut renderer, frame, "document", url, 200, "<p>a</p>");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn window_load_waits_for_image_decode_and_exposes_intrinsic_size() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body style="margin:0">
        <div id="log"></div>
        <img id="i" src="support/solidblue.png">
        <script>
            window.addEventListener('load', function () {
                const img = document.getElementById('i');
                document.getElementById('log').textContent = img.offsetWidth + 'x' + img.offsetHeight;
            });
        </script>
    </body></html>"#;
    let frame = open(&mut renderer, html);
    assert_eq!(text(&mut renderer, frame, "#log"), "");

    let mut png = Vec::new();
    image::DynamicImage::new_rgba8(16, 16)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode 16x16 png");
    let _ = renderer.ingest_completed_subresource(CompletedSubresource {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("x-axp-frame-id".to_owned(), frame.to_string()),
            ("x-axp-kind".to_owned(), "image".to_owned()),
            ("x-axp-url".to_owned(), "support/solidblue.png".to_owned()),
            ("content-type".to_owned(), "image/png".to_owned()),
        ],
        body: png,
    });
    assert_eq!(text(&mut renderer, frame, "#log"), "16x16");
}

#[test]
fn failed_image_does_not_block_window_load() {
    let mut renderer = CoreRenderer::new();
    let html = format!("{LOGGER}<img src='missing.png'>");
    let frame = open(&mut renderer, &html);
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);
    deliver(&mut renderer, frame, "image", "missing.png", 404, "");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}

#[test]
fn load_waits_for_a_style_sheet_that_a_script_adds_and_requests_each_sheet_once() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        "<link rel=stylesheet href='/page.css'>{LOGGER}<script>
         const link = document.createElement('link');
         link.rel = 'stylesheet'; link.href = '/added.css'; document.head.append(link);
         </script>"
    );
    let opened = renderer.open_url(1, PAGE, Some(&html), Vec::new());
    let RendererToHost::Navigated {
        frame_id: frame,
        subresources,
        ..
    } = opened.expect("open page")
    else {
        panic!("expected Navigated");
    };
    let mut requested: Vec<String> = subresources.into_iter().map(|h| h.raw_url).collect();
    deliver(&mut renderer, frame, "stylesheet", "/page.css", 200, "p{}");
    for _ in 0..4 {
        let RendererToHost::TickFrameResult {
            pending_subresources,
            ..
        } = renderer.tick_frame(frame, 0).expect("tick")
        else {
            panic!("expected TickFrameResult");
        };
        requested.extend(pending_subresources.into_iter().map(|hint| hint.raw_url));
    }
    requested.sort();
    assert_eq!(requested, ["/added.css", "/page.css"]);
    assert_eq!(text(&mut renderer, frame, "#log"), BEFORE_LOAD);
    deliver(&mut renderer, frame, "stylesheet", "/added.css", 404, "");
    assert_eq!(text(&mut renderer, frame, "#log"), WITH_LOAD);
}
