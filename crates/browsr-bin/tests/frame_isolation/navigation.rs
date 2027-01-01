//! Navigation of cross-site iframes that run in their own process.
#![cfg(unix)]
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use browsr_host::{
    ActorContext, BrowserServerState, ExecOptions, OopifProcessPoolBridge, SocketPairAdapter,
    spawn_headless_live_loop,
};
use browsr_ipc::{WireInputEvent, WireModifiers};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::cases::build_shared_profile_state;
use super::harness::{spawn_http_router_headers, spawn_http_router_on};
use super::windows::{Browser, page};

/// Script for the page around the iframes. It records loads and messages, and reports them.
const RECORDER: &str = r#"
var loads = 0, got = [], first = null, same = true;
window.addEventListener('message', function (e) {
  first = first || e.source;
  same = same && e.source === first;
  got.push(e.data);
  log();
});
function log() {
  var d = document.getElementById('log') || document.createElement('div');
  d.id = 'log';
  d.textContent = got.join() + '|' + loads;
  document.body.appendChild(d);
}
function report(text) {
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = text;
  document.body.appendChild(d);
}
function when(ready, text) {
  if (ready()) report(text()); else setTimeout(function () { when(ready, text); }, 20);
}
"#;

type Reply = (String, Vec<(String, String)>, String);

fn html(body: impl Into<String>) -> Reply {
    let headers = vec![("Content-Type".to_owned(), "text/html".to_owned())];
    ("200 OK".to_owned(), headers, body.into())
}

fn not_found() -> Reply {
    ("404 Not Found".to_owned(), Vec::new(), String::new())
}

/// A page that posts `name` to the top-level page and then runs `script`.
fn speaker(name: &str, script: &str) -> Reply {
    html(format!(
        "<!doctype html><title>{name}</title><body><script>\
         top.postMessage('{name}', '*');{script}</script></body>"
    ))
}

struct Session {
    state: Arc<BrowserServerState<SocketPairAdapter>>,
    bridge: Arc<OopifProcessPoolBridge>,
    renderer: JoinHandle<()>,
    live_loop: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
    data_dir: std::path::PathBuf,
    tab_id: u64,
    frame_id: u64,
}

impl Session {
    async fn open(name: &str, url: &str) -> Self {
        let data_dir =
            std::env::temp_dir().join(format!("axp-iframe-nav-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&data_dir).expect("create data_dir");
        let (state, bridge, renderer) = build_shared_profile_state(
            &data_dir.join("cookies.redb"),
            &data_dir.join("webstorage.redb"),
            name,
        )
        .await
        .expect("state");
        let (shutdown, shutdown_rx) = watch::channel(false);
        let live_loop = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
        let tab = state
            .commands()
            .create_tab(
                &ActorContext::Human,
                1,
                Some(name),
                url,
                &ExecOptions::default(),
            )
            .await
            .expect("create_tab");
        Self {
            state,
            bridge,
            renderer,
            live_loop,
            shutdown,
            data_dir,
            tab_id: tab.tab_id,
            frame_id: tab.frame_id,
        }
    }

    /// Wait until `selector` exists in the page and return its text.
    async fn text_of(&self, selector: &str) -> Option<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            let adapter = self.state.adapter();
            if let Ok(q) = adapter.query_selector_text(self.frame_id, selector).await
                && q.found
            {
                return q.text;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let adapter = self.state.adapter();
        let log = adapter.query_selector_text(self.frame_id, "#log").await;
        eprintln!("{selector} is missing, log: {log:?}");
        None
    }

    async fn send(&self, event: WireInputEvent) {
        let commands = self.state.commands();
        commands
            .send_human_input(self.tab_id, event)
            .await
            .expect("send input");
    }

    async fn click(&self, x: u32, y: u32) {
        let button = 0;
        self.send(WireInputEvent::PointerDown { x, y, button })
            .await;
        self.send(WireInputEvent::PointerUp { x, y, button }).await;
    }

    async fn type_text(&self, text: &str) {
        let text = text.to_owned();
        self.send(WireInputEvent::TextInput { text }).await;
    }

    async fn close(self) {
        self.bridge.terminate_all().await;
        let _ = self.shutdown.send(true);
        let _ = self.live_loop.await;
        self.renderer.abort();
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// One iframe visits two sites that need their own process and ends on the site of the page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_site_iframe_navigates_itself_between_processes() {
    // Site A is the page, B and C are other sites.
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(|path, req| {
        let port_b = path.split('?').nth(1).unwrap_or("").to_owned();
        match path.split('?').next().unwrap_or("/") {
            "/top.html" => {
                let mut page = html(format!(
                    "<!doctype html><body><iframe id=f src='http://localhost:{port_b}/one.html'>\
                     </iframe><script>{RECORDER}\
                     var f = document.getElementById('f');\
                     f.addEventListener('load', function () {{ loads++; log(); }});\
                     when(function () {{ return got.length >= 4 && loads >= 4; }}, function () {{\
                       return [got.join(), loads, same, first === f.contentWindow,\
                               f.contentDocument.title].join('|');\
                     }});</script></body>"
                ));
                let cookie = "strict=1; SameSite=Strict; Path=/".to_owned();
                page.1.push(("Set-Cookie".to_owned(), cookie));
                page
            }
            // The request comes from site C, so the strict cookie must stay out.
            "/home.html" if req.contains("strict=1") => speaker("home-with-cookie", ""),
            "/home.html" => speaker("home", ""),
            _ => not_found(),
        }
    })
    .await;
    let (_, port_c, srv_c) = spawn_http_router_on("127.0.0.2", move |path, _| match &*path {
        "/three.html" => speaker(
            "three",
            &format!("setTimeout(function () {{ location.replace('http://127.0.0.1:{port_a}/home.html'); }}, 30);"),
        ),
        _ => not_found(),
    })
    .await;
    let (_, port_b, srv_b) = spawn_http_router_headers(move |path, _| match &*path {
        "/one.html" => speaker("one", "location.href = '/two.html';"),
        "/two.html" => speaker(
            "two",
            &format!("setTimeout(function () {{ location = 'http://127.0.0.2:{port_c}/three.html'; }}, 30);"),
        ),
        _ => not_found(),
    })
    .await;

    let session = Session::open("self", &format!("{origin_a}/top.html?{port_b}")).await;
    let done = session.text_of("#done").await;
    let children = session
        .bridge
        .child_bindings_for_parent(session.frame_id)
        .await;
    let slots = session.bridge.active_slot_count().await;
    session.close().await;
    for srv in [srv_a, srv_b, srv_c] {
        srv.abort();
    }
    assert_eq!(done.as_deref(), Some("one,two,three,home|4|true|true|home"));
    assert!(children.is_empty(), "left over: {children:?}");
    assert_eq!(slots, 1, "the processes of sites B and C must end");
}

/// The page navigates a cross-site iframe, and a cross-site iframe navigates its own iframe.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_navigates_a_cross_site_iframe_through_its_window() {
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(|path, _| {
        let port_b = path.split('?').nth(1).unwrap_or("").to_owned();
        match path.split('?').next().unwrap_or("/") {
            "/top.html" => html(format!(
                "<!doctype html><body><iframe id=f src='http://localhost:{port_b}/one.html'>\
                 </iframe><script>{RECORDER}\
                 when(function () {{ return got.length >= 1; }}, function () {{ return 'ready'; }});\
                 when(function () {{ return got.length >= 1; }}, function () {{\
                   document.getElementById('done').id = 'ready';\
                   document.getElementById('f').contentWindow.location =\
                     'http://localhost:{port_b}/outer.html';\
                   when(function () {{ return got.length >= 4; }}, function () {{\
                     return got.join();\
                   }});\
                   return '';\
                 }});</script></body>"
            )),
            "/inner1.html" => speaker("inner1", "parent.postMessage('go', '*');"),
            "/inner2.html" => speaker("inner2", ""),
            _ => not_found(),
        }
    })
    .await;
    let (_, port_b, srv_b) = spawn_http_router_headers(move |path, _| match &*path {
        "/one.html" => speaker("one", ""),
        "/outer.html" => {
            let mut page = speaker(
                "outer",
                &format!(
                    "addEventListener('message', function () {{\
                       frames[0].location = 'http://127.0.0.1:{port_a}/inner2.html'; }});"
                ),
            );
            let frame = format!("<iframe src='http://127.0.0.1:{port_a}/inner1.html'></iframe>");
            page.2.push_str(&frame);
            page
        }
        _ => not_found(),
    })
    .await;

    let session = Session::open("window", &format!("{origin_a}/top.html?{port_b}")).await;
    let ready = session.text_of("#ready").await;
    let done = session.text_of("#done:not(:empty)").await;
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    assert!(ready.is_some());
    assert_eq!(done.as_deref(), Some("one,outer,inner1,inner2"));
}

/// A link navigates the iframe that contains it, unless its `target` names the page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_in_cross_site_iframe_navigates_the_frame_it_names() {
    let (origin_a, port_a, srv_a) = spawn_http_router_headers(|path, _| {
        let port_b = path.split('?').nth(1).unwrap_or("").to_owned();
        match path.split('?').next().unwrap_or("/") {
            "/top.html" => html(format!(
                "<!doctype html><body style='margin:0'><iframe style='display:block;border:0;\
                 width:200px;height:120px' src='http://localhost:{port_b}/one.html'></iframe>\
                 <script>{RECORDER}\
                 when(function () {{ return got.length >= 1; }}, function () {{\
                   document.body.appendChild(document.createElement('i')).id = 'one';\
                   when(function () {{ return got.length >= 2; }}, function () {{\
                     return got.join();\
                   }});\
                   return '';\
                 }});</script></body>"
            )),
            "/away.html" => html("<!doctype html><body><b id=away>away</b></body>"),
            _ => not_found(),
        }
    })
    .await;
    let link = "display:block;width:200px;height:120px";
    let (_, port_b, srv_b) = spawn_http_router_headers(move |path, _| {
        let (name, target, href) = match &*path {
            "/one.html" => ("one", "", "/two.html".to_owned()),
            "/two.html" => (
                "two",
                "_top",
                format!("http://127.0.0.1:{port_a}/away.html"),
            ),
            _ => return not_found(),
        };
        html(format!(
            "<!doctype html><body style='margin:0'><a style='{link}' target='{target}'\
             href='{href}'>go</a><script>top.postMessage('{name}', '*');</script></body>"
        ))
    })
    .await;

    let session = Session::open("link", &format!("{origin_a}/top.html?{port_b}")).await;
    assert!(session.text_of("#one").await.is_some());
    session.click(40, 20).await;
    let after_link = session.text_of("#done:not(:empty)").await;
    session.click(40, 20).await;
    let after_top_link = session.text_of("#away").await;
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    assert_eq!(after_link.as_deref(), Some("one,two"));
    assert_eq!(after_top_link.as_deref(), Some("away"));
}

/// An iframe in another process learns about hover, modifier keys, and key releases.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_site_iframe_gets_hover_and_key_events() {
    let (origin_a, _, srv_a) = spawn_http_router_headers(|path, _| {
        let port_b = path.split('?').nth(1).unwrap_or("").to_owned();
        match path.split('?').next().unwrap_or("/") {
            "/top.html" => html(format!(
                "<!doctype html><body style='margin:0'><iframe id=f style='display:block;\
                 border:0;width:200px;height:120px' src='http://localhost:{port_b}/in.html'>\
                 </iframe><p style='margin:0;height:80px'>page</p><script>{RECORDER}\
                 document.getElementById('f').onmouseover = function () {{ got.push('page'); }};\
                 when(function () {{ return got.length >= 1; }}, function () {{\
                   document.body.appendChild(document.createElement('i')).id = 'ready';\
                   when(function () {{ return got.length >= 6; }}, function () {{\
                     return got.sort().join();\
                   }});\
                   return '';\
                 }});</script></body>"
            )),
            _ => not_found(),
        }
    })
    .await;
    let (_, port_b, srv_b) = spawn_http_router_headers(move |path, _| match &*path {
        "/in.html" => html(
            "<!doctype html><body style='margin:0;height:100px'>in<script>\
             var say = function (t) { top.postMessage(t, '*'); };\
             onmousemove = function () { say('move'); };\
             document.documentElement.onmouseleave = function () { say('leave'); };\
             onkeydown = function (e) { say('down-' + e.key + e.shiftKey); };\
             onkeyup = function (e) { say('up-' + e.key); };\
             say('loaded');</script></body>",
        ),
        _ => not_found(),
    })
    .await;

    let session = Session::open("hover", &format!("{origin_a}/top.html?{port_b}")).await;
    assert!(session.text_of("#ready").await.is_some());
    session.click(40, 20).await;
    session
        .send(WireInputEvent::PointerMove { x: 42, y: 20 })
        .await;
    let shift = WireModifiers {
        shift: true,
        ..WireModifiers::default()
    };
    session.send(WireInputEvent::Modifiers(shift)).await;
    let key = || "A".to_owned();
    session.send(WireInputEvent::KeyDown { key: key() }).await;
    session.send(WireInputEvent::KeyUp { key: key() }).await;
    session
        .send(WireInputEvent::PointerMove { x: 40, y: 160 })
        .await;
    let done = session.text_of("#done:not(:empty)").await;
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    assert_eq!(
        done.as_deref(),
        Some("down-Atrue,leave,loaded,move,page,up-A")
    );
}

/// Typed text follows the click between the page and an iframe in another process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typing_goes_to_the_frame_that_the_user_clicked() {
    const FIELDS: &str = "<style>*{box-sizing:border-box}body{margin:0}\
        input{display:block;width:150px;height:30px}</style><input id=a><input id=b>";
    let (_, port_b, srv_b) = spawn_http_router_headers(|path, _| match &*path {
        "/in.html" => html(format!(
            "<!doctype html><body>{FIELDS}<script>\
             b.oninput = function () {{ top.postMessage('b=' + b.value, '*'); }};\
             b.onchange = function () {{ top.postMessage('change', '*'); }};\
             top.postMessage('ready', '*');</script></body>"
        )),
        _ => not_found(),
    })
    .await;
    let (origin_a, _, srv_a) = spawn_http_router_headers(move |path, _| match &*path {
        "/top.html" => html(format!(
            "<!doctype html><body>{FIELDS}\
             <iframe style='display:block;border:0;width:200px;height:80px'\
             src='http://localhost:{port_b}/in.html'></iframe><p id=log></p><script>\
             var got = [];\
             function log(m) {{\
               got.push(m); document.getElementById('log').textContent = got.join();\
               if (m === 'ready' || m === 'page=xy')\
                 document.body.appendChild(document.createElement('i')).id = m.slice(0, 4);\
             }}\
             window.onmessage = function (e) {{ log(e.data); }};\
             a.oninput = function () {{ log('page=' + a.value); }};\
             a.onblur = function () {{ log('blur'); }};</script></body>"
        )),
        _ => not_found(),
    })
    .await;

    let session = Session::open("typing", &format!("{origin_a}/top.html")).await;
    assert!(session.text_of("#read").await.is_some());
    session.click(20, 15).await;
    session.type_text("x").await;
    // The second field of the iframe, which starts at 60.
    session.click(20, 105).await;
    session.type_text("hi").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    session.click(20, 15).await;
    session.type_text("y").await;
    let finished = session.text_of("#page").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = session.text_of("#log").await.unwrap_or_default();
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    assert!(finished.is_some(), "{log}");
    let mut events: Vec<&str> = log.split(',').collect();
    // Messages of the iframe arrive later than the events of the page.
    events.sort_unstable();
    assert_eq!(
        events,
        ["b=hi", "blur", "change", "page=x", "page=xy", "ready"]
    );
}

/// Each request shows what the policy permits, and a page reads the same value.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_and_pages_see_the_referrer_that_the_policy_permits() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let record = |site: &'static str, seen: &Arc<std::sync::Mutex<Vec<String>>>| {
        let seen = Arc::clone(seen);
        move |path: &str, request: &str| {
            let referrer = request
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("referer").then(|| value.trim())
                })
                .unwrap_or("-");
            let entry = format!("{site}{path} {referrer}");
            seen.lock().expect("lock").push(entry);
        }
    };
    let record_b = record("B", &seen);
    let (origin_b, _, srv_b) = spawn_http_router_on("127.0.0.2", move |path, request| {
        record_b(&path, &request);
        let (page, back) = path.split_once('?').unwrap_or((&path, ""));
        match page {
            // Its header permits the full address, also to another site.
            "/two.html" => {
                let mut reply = html(format!(
                    "<!doctype html><body><a id=go href='{back}/three.html'>x</a><script>\
                     go.href += '?' + document.referrer; go.click();</script></body>"
                ));
                let policy = ("Referrer-Policy".to_owned(), "unsafe-url".to_owned());
                reply.1.push(policy);
                reply
            }
            _ => not_found(),
        }
    })
    .await;
    let record_a = record("A", &seen);
    let target = origin_b.clone();
    let (origin_a, _, srv_a) = spawn_http_router_headers(move |path, request| {
        record_a(&path, &request);
        match path.split('?').next().unwrap_or("/") {
            "/one.html" => html(format!(
                "<!doctype html><body><img referrerpolicy=origin src='/image.png'><script>\
                 fetch('/full').then(function () {{\
                   return fetch('/hidden', {{ referrerPolicy: 'no-referrer' }});\
                 }}).then(function () {{\
                   location.href = '{target}/two.html?' + location.origin;\
                 }});</script></body>"
            )),
            "/three.html" => html(
                "<!doctype html><body><a id=go rel=noreferrer href='/four.html'>x</a><script>\
                 go.href += '?' + document.referrer.split('?')[0]; go.click();</script></body>",
            ),
            // The page of an error status loads like any other page.
            "/four.html" => {
                let mut reply = html(
                    "<!doctype html><body><b id=done></b><script>\
                     done.textContent = '[' + document.referrer + ']';</script></body>",
                );
                reply.0 = "404 Not Found".to_owned();
                reply
            }
            "/full" | "/hidden" => html("ok"),
            _ => not_found(),
        }
    })
    .await;

    let session = Session::open("referrer", &format!("{origin_a}/one.html?q=1#part")).await;
    let done = session.text_of("#done:not(:empty)").await;
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    let mut seen = std::mem::take(&mut *seen.lock().expect("lock"));
    assert_eq!(done.as_deref(), Some("[]"), "{seen:?}");
    seen.sort_unstable();
    let page = format!("{origin_a}/one.html?q=1");
    let second = format!("{origin_b}/two.html");
    assert_eq!(
        seen,
        [
            format!("A/four.html?{second} -"),
            format!("A/full {page}"),
            "A/hidden -".to_owned(),
            format!("A/image.png {origin_a}/"),
            "A/one.html?q=1 -".to_owned(),
            format!("A/three.html?{origin_a}/ {second}?{origin_a}"),
            format!("B/two.html?{origin_a} {origin_a}/"),
        ]
    );
}

/// The window focus moves into an iframe of another process and back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_site_iframe_takes_the_window_focus_and_gives_it_back() {
    let (origin_a, _, srv_a) = spawn_http_router_headers(|path, _| {
        let port_b = path.split('?').nth(1).unwrap_or("");
        html(format!(
            "<!doctype html><style>*{{margin:0;border:0}} iframe,input{{display:block;height:100px}}\
             </style><input id=a><iframe src='http://localhost:{port_b}/'></iframe>\
             <script>{RECORDER}\
             const note = text => {{ got.push(text + ' ' + document.hasFocus()); log(); }};\
             addEventListener('focus', () => note('page focus'));\
             addEventListener('blur', () => note('page blur'));\
             when(() => got.length >= 5, () => got.join(', '));</script>"
        ))
    })
    .await;
    let (_, port_b, srv_b) = spawn_http_router_headers(|_, _| {
        html(
            "<!doctype html><style>*{margin:0}</style><div style='height:100px'></div><script>\
             const note = text => top.postMessage(text + ' ' + document.hasFocus(), '*');\
             note('frame start');\
             addEventListener('focus', () => note('frame focus'));\
             addEventListener('blur', () => note('frame blur'));</script>",
        )
    })
    .await;
    let session = Session::open("window-focus", &format!("{origin_a}/?{port_b}")).await;
    assert!(session.text_of("#log").await.is_some());
    session.click(50, 150).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    session.click(50, 50).await;
    let done = session.text_of("#done").await;
    session.close().await;
    srv_a.abort();
    srv_b.abort();
    let done = done.expect("all focus events");
    let mut notes: Vec<&str> = done.split(", ").collect();
    // The two processes report each move at the same time.
    notes[1..3].sort_unstable();
    notes[3..5].sort_unstable();
    assert_eq!(
        notes[..5],
        [
            "frame start false",
            "frame focus true",
            "page blur true",
            "frame blur false",
            "page focus true",
        ]
    );
}

/// An `<iframe>` shows its document until the next one is here. Then the old scripts end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iframe_keeps_its_document_until_the_next_one_arrives() {
    let browser = super::windows::Browser::serve(|path, _| {
        if path.starts_with("/next") {
            std::thread::sleep(Duration::from_millis(400));
        }
        super::windows::page(match path.as_str() {
            "/" => {
                "var f = document.createElement('iframe'), w, ticks = 0, seen = [], at;
                 f.src = '/first';
                 document.body.appendChild(f);
                 function load(start, path, then) {
                   var before = w.location.pathname, count = ticks;
                   start();
                   seen.push(w.location.pathname === before);
                   f.onload = function () {
                     seen.push(before === '/next1' || ticks > count);
                     seen.push(w === f.contentWindow && w.location.pathname === path);
                     seen.push(w.mark === undefined);
                     then();
                   };
                 }
                 f.onload = function () {
                   w = f.contentWindow;
                   w.mark = 1;
                   load(function () { w.location.href = '/next1'; }, '/next1', function () {
                     at = ticks;
                     seen.push(f.getAttribute('src'));
                     load(function () { f.src = '/next2'; }, '/next2', function () {
                       setTimeout(function () { put('done', seen.join() + (ticks === at)); }, 300);
                     });
                   });
                 };"
            }
            "/first" => "setInterval(function () { parent.ticks++; }, 20);",
            _ => "",
        })
    })
    .await;
    let expected = "true,true,true,true,/first,true,true,true,truetrue";
    browser
        .expect_text(browser.first_tab, "done", expected)
        .await;
    browser.stop().await;
}

const AROUND_NESTED: &str = r"
    var log = '';
    function note(what) { log += what + ';'; put('log', log); }
    window.addEventListener('message', function (e) { note(e.data); });
    window.addEventListener('load', function () { note('page'); });
    var frame = document.createElement('iframe');
    frame.onload = function () { note('iframe'); };
    frame.src = OTHER + '/frame';
    document.body.appendChild(frame);";

const NESTED: &str = r"
    if (location.pathname === '/frame') {
      var inner = document.createElement('iframe');
      inner.src = 'http://127.0.0.1:' + location.port + '/inner';
      document.body.appendChild(inner);
      window.addEventListener('load', function () { top.postMessage('frame', '*'); });
    } else {
      window.addEventListener('load', function () { top.postMessage('inner', '*'); });
    }";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_events_wait_for_the_iframes_inside() {
    let browser = Browser::start(AROUND_NESTED, NESTED).await;
    let page = browser.first_tab;
    browser
        .expect_text(page, "log", "inner;frame;iframe;page;")
        .await;
    browser.stop().await;
}

const AROUND_RESOURCES: &str = r"
    var log = '';
    function note(what) { log += what + ';'; put('log', log); }
    window.addEventListener('message', function (e) { note(e.data); });
    window.addEventListener('load', function () { note('page'); });
    var frame = document.createElement('iframe');
    frame.src = OTHER + '/frame';
    document.body.appendChild(frame);";

const WITH_RESOURCES: &str = r"
    var count = 0;
    top.postMessage('start', '*');
    function add(tag, key, url) {
      var node = document.createElement(tag);
      node.onload = function () { count += 1; if (count === 3) top.postMessage('all', '*'); };
      node.rel = 'stylesheet';
      node[key] = url;
      document.body.appendChild(node);
    }
    add('img', 'src', '/200.svg');
    add('link', 'href', '/500.css');
    add('script', 'src', '/800.js');
    window.addEventListener('load', function () { top.postMessage('frame', '*'); });";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_events_wait_for_what_a_script_adds_in_an_iframe_of_another_site() {
    let browser = Browser::serve(|path, _| match path.as_str() {
        "/" => page(AROUND_RESOURCES),
        "/frame" => page(WITH_RESOURCES),
        path => {
            let (wait, kind) = path[1..].split_once('.').expect("a resource");
            std::thread::sleep(Duration::from_millis(wait.parse().expect("a time")));
            let (kind, body) = match kind {
                "svg" => ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>"),
                "css" => ("text/css", "p { color: red }"),
                _ => ("text/javascript", "var done = 1;"),
            };
            let kind = ("Content-Type".to_owned(), kind.to_owned());
            ("200 OK".to_owned(), vec![kind], body.to_owned())
        }
    })
    .await;
    let tab = browser.first_tab;
    browser
        .expect_text(tab, "log", "start;all;frame;page;")
        .await;
    browser.stop().await;
}

/// Serve `pages` as raw bytes, so that they can hold text that is not UTF-8.
async fn spawn_byte_server(
    host: &str,
    pages: Vec<(&'static str, &'static str, Vec<u8>)>,
) -> (u16, JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind((host, 0))
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0u8; 8192];
            let read = stream.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or("/");
            let (status, kind, body) = pages.iter().find(|(page, _, _)| *page == path).map_or(
                ("404 Not Found", "text/html", &[][..]),
                |(_, kind, body)| ("200 OK", *kind, body.as_slice()),
            );
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });
    (port, server)
}

/// A frame of another site shows its text in any charset: at first, after it navigates, and
/// inside a frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_site_iframe_shows_pages_that_are_not_utf8() {
    let say = |text: &[u8], then: &str| {
        let mut page = b"<!doctype html><body><p id=t>".to_vec();
        page.extend_from_slice(text);
        page.extend_from_slice(
            format!("</p><script>top.postMessage(document.getElementById('t').textContent, '*');{then}</script>")
                .as_bytes(),
        );
        page
    };
    let deep = vec![(
        "/deep.html",
        "text/html; charset=shift_jis",
        say(b"\x93\xfa", ""),
    )];
    let (deep_port, deep_frame) = spawn_byte_server("127.0.0.3", deep).await;
    let mut plain = say(b"plain", "");
    let nested = format!("<iframe src='http://127.0.0.3:{deep_port}/deep.html'></iframe>");
    plain.extend_from_slice(nested.as_bytes());
    let pages = vec![
        ("/plain.html", "text/html; charset=utf-8", plain),
        (
            "/one.html",
            "text/html; charset=iso-8859-1",
            say(b"caf\xe9", "location.href = '/two.html';"),
        ),
        (
            "/two.html",
            "text/html; charset=gb2312",
            say(b"\xd6\xd0", ""),
        ),
    ];
    let (port, frames) = spawn_byte_server("127.0.0.2", pages).await;
    let (origin, _, top) = spawn_http_router_headers(move |path, _| match &*path {
        "/top.html" => html(format!(
            "<!doctype html><body><iframe src='http://127.0.0.2:{port}/plain.html'></iframe>\
             <iframe src='http://127.0.0.2:{port}/one.html'></iframe><script>{RECORDER}\
             when(function () {{ return got.length >= 4; }},\
                  function () {{ return got.sort().join(); }});</script></body>"
        )),
        _ => not_found(),
    })
    .await;

    let session = Session::open("charset", &format!("{origin}/top.html")).await;
    let done = session.text_of("#done").await;
    session.close().await;
    deep_frame.abort();
    frames.abort();
    top.abort();
    assert_eq!(done.as_deref(), Some("caf\u{e9},plain,\u{4e2d},\u{65e5}"));
}
