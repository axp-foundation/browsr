//! Mouse and keyboard input: events, focus, typing, and page loads.

use axp_browser_engine_core::CoreRenderer;
use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireInputEvent, WireInputOutcome, WireSubresourceKind,
};

use crate::web_parity::{center_of_id, open_renderer_frame, send_ev, text_by_id};

const PAGE: &str = "https://app.example.test/dir/page";

fn click(renderer: &mut CoreRenderer, frame_id: u64, id: &str) -> WireInputOutcome {
    let (x, y) = center_of_id(renderer, frame_id, id);
    send_ev(
        renderer,
        frame_id,
        WireInputEvent::PointerDown { x, y, button: 0 },
    );
    send_ev(
        renderer,
        frame_id,
        WireInputEvent::PointerUp { x, y, button: 0 },
    )
}

fn press(renderer: &mut CoreRenderer, frame_id: u64, key: &str) -> WireInputOutcome {
    let key = key.to_owned();
    send_ev(renderer, frame_id, WireInputEvent::KeyDown { key })
}

fn type_text(renderer: &mut CoreRenderer, frame_id: u64, text: &str) {
    let text = text.to_owned();
    send_ev(renderer, frame_id, WireInputEvent::TextInput { text });
}

#[test]
fn mouse_click_on_a_link_reports_the_page_load() {
    let html = r#"<!doctype html><body><a id="l" href="next">go</a></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    let navigation = click(&mut renderer, frame, "l")
        .navigation
        .expect("page load");
    assert_eq!(navigation.url, "https://app.example.test/dir/next");
    assert_eq!(
        navigation.source_origin.as_deref(),
        Some("https://app.example.test")
    );
}

#[test]
fn enter_in_a_text_field_posts_the_form_through_its_button() {
    let html = r#"<!doctype html><body><form method="post" action="/login">
        <input id="u" name="user"><button id="b" name="act" value="in">Go</button></form>
        <p id="log"></p><script>
        document.querySelector('form').addEventListener('submit', e => {
            document.getElementById('log').textContent = e.submitter.id;
        });</script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "u");
    type_text(&mut renderer, frame, "me");
    let navigation = press(&mut renderer, frame, "Enter")
        .navigation
        .expect("page load");
    assert_eq!(navigation.url, "https://app.example.test/login");
    let post = navigation.post.expect("POST body");
    assert_eq!(post.content_type, "application/x-www-form-urlencoded");
    assert_eq!(post.body, b"user=me&act=in");
    assert_eq!(text_by_id(renderer.dom(frame).expect("dom"), "log"), "b");
}

#[test]
fn canceled_submit_keeps_the_page() {
    let html = r#"<!doctype html><body><form action="/x" onsubmit="return false">
        <button id="b">Go</button></form></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    assert_eq!(click(&mut renderer, frame, "b").navigation, None);
}

fn log_of(renderer: &CoreRenderer, frame_id: u64) -> String {
    renderer
        .dom(frame_id)
        .map(|dom| text_by_id(dom, "log"))
        .unwrap_or_default()
}

fn value_of(renderer: &CoreRenderer, frame_id: u64, id: &str) -> Option<String> {
    renderer
        .dom(frame_id)?
        .iter_slots()
        .find(|n| n.attr("id") == Some(id))
        .and_then(|n| n.value.clone())
}

#[test]
fn a_click_fires_the_standard_events_in_order() {
    let html = r#"<!doctype html><body style="margin:0"><input id="a"><input id="b">
        <p id="log"></p><script>
        var log = document.getElementById('log'), b = document.getElementById('b');
        for (const t of ['pointerdown','mousedown','focus','pointerup','mouseup','click'])
            b.addEventListener(t, e => log.textContent += t + ' ');
        b.addEventListener('mousedown', e => {
            log.textContent += [e instanceof MouseEvent, e.buttons, e.clientX > 0] + ' '; });
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "b");
    assert_eq!(
        log_of(&renderer, frame),
        "pointerdown mousedown true,1,true focus pointerup mouseup click "
    );
}

#[test]
fn event_interfaces_inherit_in_the_standard_order() {
    let html = r#"<!doctype html><body><p id="log"></p><script>
        var up = c => Object.getPrototypeOf(c.prototype).constructor.name;
        document.getElementById('log').textContent = [PointerEvent, WheelEvent, DragEvent,
            MouseEvent, KeyboardEvent, FocusEvent, InputEvent, UIEvent, CustomEvent].map(up);
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    assert_eq!(
        log_of(&renderer, frame),
        "MouseEvent,MouseEvent,MouseEvent,UIEvent,UIEvent,UIEvent,UIEvent,Event,Event"
    );
}

#[test]
fn canceled_mousedown_keeps_the_focus() {
    let html = r#"<!doctype html><body><input id="a"><button id="b">x</button><script>
        document.getElementById('b').addEventListener('mousedown', e => e.preventDefault());
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    click(&mut renderer, frame, "b");
    type_text(&mut renderer, frame, "k");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("k"));
}

#[test]
fn typing_follows_the_focus_that_a_script_moves() {
    let html = r#"<!doctype html><body><input id="a"><input id="b">
        <button id="next">Next</button><script>
        document.getElementById('next').onclick = () => document.getElementById('b').focus();
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    type_text(&mut renderer, frame, "one");
    click(&mut renderer, frame, "next");
    type_text(&mut renderer, frame, "two");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("one"));
    assert_eq!(value_of(&renderer, frame, "b").as_deref(), Some("two"));
}

#[test]
fn typing_appends_to_the_value_and_respects_the_limits() {
    let html = r#"<!doctype html><body><input id="a" value="ab" maxlength="4">
        <input id="r" value="keep" readonly><p id="log"></p><script>
        document.getElementById('a').addEventListener('change', e => {
            document.getElementById('log').textContent += e.target.value; });</script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    type_text(&mut renderer, frame, "cdef");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("abcd"));
    assert_eq!(log_of(&renderer, frame), "", "change waits for the blur");
    click(&mut renderer, frame, "r");
    assert_eq!(log_of(&renderer, frame), "abcd");
    type_text(&mut renderer, frame, "x");
    assert_eq!(value_of(&renderer, frame, "r").as_deref(), Some("keep"));
}

#[tokio::test]
async fn a_request_from_a_click_handler_reaches_the_host() {
    let html = r#"<!doctype html><body><button id="b">x</button><script>
        document.getElementById('b').onclick = () => fetch('/api', {method: 'POST', body: 'q'});
        </script></body>"#;
    let (mut host, transport) = axp_browser_ipc::FramedTransport::pair().expect("transport");
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "b");
    let server = tokio::spawn(async move {
        let _ = renderer.serve_loop(transport, "build-test").await;
    });
    host.handshake_host("build-test").await.expect("handshake");
    host.send_request(&axp_browser_ipc::WireRequest {
        request_id: 1,
        command: HostToRenderer::TickFrame {
            frame_id: frame,
            advance_ms: 0,
            run_raf: false,
        },
    })
    .await
    .expect("send");
    let RendererToHost::TickFrameResult {
        pending_subresources,
        ..
    } = host.recv_response().await.expect("reply").reply
    else {
        panic!("expected a tick result");
    };
    let fetch = pending_subresources
        .iter()
        .find(|h| h.kind == WireSubresourceKind::Fetch)
        .expect("fetch request");
    assert!(fetch.raw_url.ends_with("/api"), "{}", fetch.raw_url);
    assert_eq!(fetch.method.as_deref(), Some("POST"));
    assert_eq!(fetch.body.as_deref(), Some(&b"q"[..]));
    server.abort();
}
