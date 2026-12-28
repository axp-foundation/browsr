//! Mouse and keyboard input: events, focus, typing, and page loads.

use axp_browser_engine_core::CoreRenderer;
use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireInputEvent, WireInputOutcome, WireModifiers,
    WireSubresourceKind,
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

#[test]
fn keys_edit_a_field_at_the_caret_that_scripts_also_see() {
    let html = r#"<!doctype html><body><input id="a" value="held"><p id="log"></p><script>
        const a = document.getElementById('a');
        const log = document.getElementById('log');
        a.addEventListener('input', () => log.textContent += a.selectionStart);
        a.addEventListener('keydown', e => {
            if (e.key === 'F2') a.setSelectionRange(1, 3, 'backward');
            if (e.key === 'F3') log.textContent = [a.selectionStart, a.selectionEnd,
                a.selectionDirection].join();
            if (e.key === 'F4') a.value = 'new';
        });</script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    press(&mut renderer, frame, "ArrowLeft");
    press(&mut renderer, frame, "ArrowLeft");
    type_text(&mut renderer, frame, "l");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("helld"));
    press(&mut renderer, frame, "Delete");
    press(&mut renderer, frame, "Home");
    type_text(&mut renderer, frame, "s");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("sheld"));
    assert_eq!(log_of(&renderer, frame), "331");

    press(&mut renderer, frame, "F2");
    press(&mut renderer, frame, "F3");
    assert_eq!(log_of(&renderer, frame), "1,3,backward");
    type_text(&mut renderer, frame, "-");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("s-ld"));
    press(&mut renderer, frame, "F4");
    type_text(&mut renderer, frame, "er");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("newer"));
}

#[test]
fn keys_edit_a_field_on_a_page_without_scripts() {
    let html = r#"<!doctype html><body><input id="a" value="abc"><textarea id="t">one</textarea>
        </body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    press(&mut renderer, frame, "Home");
    press(&mut renderer, frame, "Delete");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("bc"));
    click(&mut renderer, frame, "t");
    press(&mut renderer, frame, "Home");
    type_text(&mut renderer, frame, "zero\r\n");
    assert_eq!(
        value_of(&renderer, frame, "t").as_deref(),
        Some("zero\none")
    );
    press(&mut renderer, frame, "ArrowUp");
    press(&mut renderer, frame, "Enter");
    assert_eq!(
        value_of(&renderer, frame, "t").as_deref(),
        Some("\nzero\none")
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn copy_and_cut_give_the_text_of_a_field_but_never_a_password() {
    let html = r#"<!doctype html><body><input id="a" value="text"><input id="r" value="fixed" readonly>
        <input id="p" type="password" value="secret"></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    hold(
        &mut renderer,
        frame,
        WireModifiers {
            ctrl: true,
            ..WireModifiers::default()
        },
    );
    let mut copied = |id: &str, key: &str| {
        click(&mut renderer, frame, id);
        press(&mut renderer, frame, "a");
        let text = press(&mut renderer, frame, key).copied_text;
        (text, value_of(&renderer, frame, id).unwrap_or_default())
    };
    let expected = |text: Option<&str>, value: &str| (text.map(str::to_owned), value.to_owned());
    assert_eq!(copied("a", "c"), expected(Some("text"), "text"));
    assert_eq!(copied("a", "x"), expected(Some("text"), ""));
    assert_eq!(copied("r", "x"), expected(Some("fixed"), "fixed"));
    assert_eq!(copied("p", "x"), expected(None, "secret"));
}

#[test]
fn the_tab_key_selects_the_text_of_the_next_field() {
    let html = r#"<!doctype html><body><input id="a" value="abc"><input id="b" value="old">
        </body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "a");
    press(&mut renderer, frame, "Tab");
    type_text(&mut renderer, frame, "new");
    assert_eq!(value_of(&renderer, frame, "b").as_deref(), Some("new"));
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
            document_epoch: None,
            attention: None,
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

fn release(renderer: &mut CoreRenderer, frame_id: u64, key: &str) {
    let key = key.to_owned();
    send_ev(renderer, frame_id, WireInputEvent::KeyUp { key });
}

fn move_to(renderer: &mut CoreRenderer, frame_id: u64, id: &str) -> WireInputOutcome {
    let (x, y) = center_of_id(renderer, frame_id, id);
    send_ev(renderer, frame_id, WireInputEvent::PointerMove { x, y })
}

fn hold(renderer: &mut CoreRenderer, frame_id: u64, modifiers: WireModifiers) {
    send_ev(renderer, frame_id, WireInputEvent::Modifiers(modifiers));
}

#[test]
fn a_key_stroke_fires_three_events_with_the_fields_that_pages_read() {
    let html = r#"<!doctype html><body><input id="i"><p id="log"></p><script>
        for (const t of ['keydown', 'keypress', 'keyup']) {
            document.addEventListener(t, e => {
                document.getElementById('log').textContent += [t, e.key, e.code, e.keyCode,
                    e.which, e.charCode, e.shiftKey, e.isTrusted,
                    e instanceof KeyboardEvent].join(',') + ';';
            });
        }</script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "i");
    let shift = WireModifiers {
        shift: true,
        ..WireModifiers::default()
    };
    hold(&mut renderer, frame, shift);
    press(&mut renderer, frame, "A");
    type_text(&mut renderer, frame, "A");
    release(&mut renderer, frame, "A");
    hold(&mut renderer, frame, WireModifiers::default());
    press(&mut renderer, frame, "Escape");
    release(&mut renderer, frame, "Escape");
    assert_eq!(
        log_of(&renderer, frame),
        "keydown,A,KeyA,65,65,0,true,true,true;\
         keypress,A,KeyA,65,65,65,true,true,true;\
         keyup,A,KeyA,65,65,0,true,true,true;\
         keydown,Escape,Escape,27,27,0,false,true,true;\
         keyup,Escape,Escape,27,27,0,false,true,true;"
    );
    assert_eq!(value_of(&renderer, frame, "i").as_deref(), Some("A"));
}

#[test]
fn a_canceled_key_types_nothing() {
    let html = r#"<!doctype html><body><input id="i"><script>
        const i = document.getElementById('i');
        i.addEventListener('keydown', e => { if (e.key === 'x') e.preventDefault(); });
        i.addEventListener('keypress', e => { if (e.key === ' ') e.preventDefault(); });
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "i");
    for key in ["a", "x", " ", "b"] {
        press(&mut renderer, frame, key);
        type_text(&mut renderer, frame, key);
        release(&mut renderer, frame, key);
    }
    assert_eq!(value_of(&renderer, frame, "i").as_deref(), Some("ab"));
}

#[test]
fn a_canceled_keypress_stops_the_form() {
    let html = r#"<!doctype html><body><form action="/x"><input id="i" name="i"
        onkeypress="return event.keyCode !== 13"></form></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "i");
    assert_eq!(press(&mut renderer, frame, "Enter").navigation, None);
}

#[test]
fn the_space_bar_presses_a_button_and_scrolls_a_page() {
    let html = r#"<!doctype html><body><button id="b" onclick="this.textContent = 'on'">off
        </button><div style="height:9000px"></div></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    assert!(press(&mut renderer, frame, " ").applied);
    assert!(press(&mut renderer, frame, "Home").applied);
    assert!(!press(&mut renderer, frame, "Home").applied);
    press(&mut renderer, frame, "Tab");
    press(&mut renderer, frame, " ");
    assert_eq!(text_by_id(renderer.dom(frame).expect("dom"), "b"), "on");
    assert!(!press(&mut renderer, frame, "Home").applied);
}

#[test]
fn shift_tab_moves_the_focus_back() {
    let html = r#"<!doctype html><body><input id="a"><input id="b"></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "b");
    let shift = WireModifiers {
        shift: true,
        ..WireModifiers::default()
    };
    hold(&mut renderer, frame, shift);
    press(&mut renderer, frame, "Tab");
    type_text(&mut renderer, frame, "x");
    assert_eq!(value_of(&renderer, frame, "a").as_deref(), Some("x"));
}

const HOVER_PAGE: &str = r#"<!doctype html><body><div id="menu"><span id="a">one</span>
    <span id="b">two</span></div><p id="log"></p><script>
    const types = ['pointerover', 'pointerenter', 'pointermove', 'pointerout', 'pointerleave',
        'mouseover', 'mouseenter', 'mousemove', 'mouseout', 'mouseleave'];
    const log = document.getElementById('log');
    for (const id of ['menu', 'a', 'b']) {
        const el = document.getElementById(id);
        for (const t of types) {
            el.addEventListener(t, e => {
                if (e.target !== el) return;
                const other = e.relatedTarget ? e.relatedTarget.id || e.relatedTarget.tagName : '-';
                log.textContent += t + ':' + id + ':' + other + ' ';
            });
        }
    }</script></body>"#;

#[test]
fn the_pointer_fires_hover_events_in_the_standard_order() {
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, HOVER_PAGE);
    move_to(&mut renderer, frame, "a");
    assert_eq!(
        log_of(&renderer, frame).trim(),
        "pointerover:a:- pointerenter:menu:- pointerenter:a:- pointermove:a:- \
         mouseover:a:- mouseenter:menu:- mouseenter:a:- mousemove:a:-"
    );
    let before = log_of(&renderer, frame);
    move_to(&mut renderer, frame, "b");
    let after = log_of(&renderer, frame);
    assert_eq!(
        after[before.len()..].trim(),
        "pointerout:a:b pointerleave:a:b pointerover:b:a pointerenter:b:a pointermove:b:- \
         mouseout:a:b mouseleave:a:b mouseover:b:a mouseenter:b:a mousemove:b:-"
    );
    send_ev(&mut renderer, frame, WireInputEvent::PointerLeave);
    assert_eq!(
        log_of(&renderer, frame)[after.len()..].trim(),
        "pointerout:b:- pointerleave:b:- pointerleave:menu:- \
         mouseout:b:- mouseleave:b:- mouseleave:menu:-"
    );
}

#[test]
fn a_move_that_changes_nothing_asks_for_no_new_image() {
    let html = r#"<!doctype html><body><p id="a">one</p>
        <script>addEventListener('mousemove', () => {});</script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    assert!(move_to(&mut renderer, frame, "a").applied);
    assert!(!move_to(&mut renderer, frame, "a").applied);
}

#[test]
fn an_iframe_gets_the_moves_inside_it() {
    let html = r#"<!doctype html><body style="margin:0"><p id="top">top</p>
        <iframe id="f" style="width:200px;height:100px" srcdoc="<body><script>
            const say = t => parent.document.getElementById('log').textContent += t + ' ';
            document.addEventListener('mousemove', () => say('move'));
            document.documentElement.addEventListener('mouseleave', () => say('leave'));
        </script></body>"></iframe><p id="log"></p></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    move_to(&mut renderer, frame, "f");
    move_to(&mut renderer, frame, "top");
    assert_eq!(log_of(&renderer, frame).trim(), "move leave");
}

#[test]
fn events_from_scripts_are_not_trusted() {
    let html = r#"<!doctype html><body><button id="b">Go</button><p id="log"></p><script>
        const b = document.getElementById('b');
        b.addEventListener('click', e => {
            document.getElementById('log').textContent += e.isTrusted + ' ';
        });
        b.click();
        b.dispatchEvent(new MouseEvent('click'));
        </script></body>"#;
    let mut renderer = CoreRenderer::new();
    let frame = open_renderer_frame(&mut renderer, PAGE, html);
    click(&mut renderer, frame, "b");
    assert_eq!(log_of(&renderer, frame).trim(), "false false true");
}
