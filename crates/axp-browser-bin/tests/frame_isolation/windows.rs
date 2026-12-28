//! Windows that pages open in other tabs, with one renderer process for each site.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, ChildRendererConfig, EngineAdapter,
    ExecOptions, MultiProcessEngine, spawn_headless_live_loop,
};
use axp_browser_ipc::{WireInputEvent, WireObservation};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::harness::spawn_http_router_headers;

const WINDOW: u64 = 1;

/// Script that every page has. `OTHER` is the same server under another site.
const PRELUDE: &str = r#"
var OTHER = 'http://localhost:' + location.port;
function put(id, text) {
  var d = document.getElementById(id) || document.createElement('h2');
  d.id = id;
  d.textContent = id + '=' + text;
  document.body.appendChild(d);
}
function when(ready, then) {
  if (ready()) then(); else setTimeout(function () { when(ready, then); }, 20);
}
function onPress(run) {
  document.getElementById('press').addEventListener('click', run);
}
"#;

pub(super) fn page(script: &str) -> (String, Vec<(String, String)>, String) {
    let headers = vec![("Content-Type".to_owned(), "text/html".to_owned())];
    let body = format!(
        "<!doctype html><body style='margin:0'><div id=press \
         style='width:200px;height:100px;background:#0a0'>press</div>\
         <script>{PRELUDE}{script}</script></body>"
    );
    ("200 OK".to_owned(), headers, body)
}

pub(super) struct Browser {
    pub(super) state: Arc<BrowserServerState<MultiProcessEngine>>,
    live_loop: JoinHandle<()>,
    shutdown: watch::Sender<bool>,
    server: JoinHandle<()>,
    pub(super) base: String,
    pub(super) first_tab: u64,
}

impl Browser {
    /// Open the page `/` whose script is `opener`. Every other path has the script `popup`.
    ///
    /// The page `/isolated` also has `Cross-Origin-Opener-Policy: same-origin`.
    pub(super) async fn start(opener: &'static str, popup: &'static str) -> Self {
        Self::serve(move |path, _| {
            if path == "/" {
                return page(opener);
            }
            let mut reply = page(popup);
            if path.starts_with("/isolated") {
                reply.1.push((
                    "Cross-Origin-Opener-Policy".to_owned(),
                    "same-origin".to_owned(),
                ));
            }
            reply
        })
        .await
    }

    /// Open the page `/` of a server that answers each path and request with `handler`.
    pub(super) async fn serve<F>(handler: F) -> Self
    where
        F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
    {
        Self::serve_with(BrowserServerOptions::default(), handler).await
    }

    /// Like [`Self::serve`], with `options` for the browser.
    pub(super) async fn serve_with<F>(options: BrowserServerOptions, handler: F) -> Self
    where
        F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
    {
        let (base, _, server) = spawn_http_router_headers(handler).await;
        let config = ChildRendererConfig {
            binary: env!("CARGO_BIN_EXE_axp-browser").into(),
            sandbox: false,
            allow_degraded_sandbox: false,
            allow_jit: false,
            open_timeout: Duration::from_secs(10),
            allow_loopback: true,
            proxy_url: None,
            browser_headers: false,
        };
        let engine = match options.profile_registry.clone() {
            Some(profiles) => MultiProcessEngine::with_profile_registry(config, profiles),
            None => MultiProcessEngine::new(config),
        };
        let state = BrowserServerState::with_options(Arc::new(engine), options);
        let state = Arc::new(state.expect("state"));
        let (shutdown, shutdown_rx) = watch::channel(false);
        let live_loop = spawn_headless_live_loop(Arc::clone(&state), shutdown_rx);
        let options = ExecOptions::default();
        let tab = state
            .commands()
            .create_tab(&ActorContext::Human, WINDOW, None, &base, &options)
            .await
            .expect("create_tab");
        Self {
            state,
            live_loop,
            shutdown,
            server,
            base,
            first_tab: tab.tab_id,
        }
    }

    pub(super) async fn press(&self) {
        let (x, y, button) = (50, 50, 0);
        for event in [
            WireInputEvent::PointerDown { x, y, button },
            WireInputEvent::PointerUp { x, y, button },
        ] {
            self.state
                .commands()
                .send_human_input(self.first_tab, event)
                .await
                .expect("send input");
        }
    }

    pub(super) fn tabs(&self) -> Vec<u64> {
        let mut tabs: Vec<u64> = self
            .state
            .list_snapshots()
            .iter()
            .map(|tab| tab.tab_id)
            .collect();
        tabs.sort_unstable();
        tabs
    }

    /// Return what the page of `tab_id` shows, one text for each element.
    pub(super) async fn texts(&self, tab_id: u64) -> Vec<String> {
        let Ok(tab) = self.state.get_tab(tab_id).await else {
            return Vec::new();
        };
        let adapter = self.state.adapter();
        match adapter.observe(tab.root_frame_id, None, 64).await {
            Ok(WireObservation::Patch(patch)) => {
                patch.nodes.into_iter().map(|node| node.label).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Wait until the script of the page in `tab_id` put `text` under `id`.
    pub(super) async fn expect_text(&self, tab_id: u64, id: &str, text: &str) {
        let expected = format!("{id}={text}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut texts = Vec::new();
        while tokio::time::Instant::now() < deadline {
            texts = self.texts(tab_id).await;
            if texts.contains(&expected) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            texts.contains(&expected),
            "tab {tab_id} has no {expected:?}: {texts:?}"
        );
    }

    /// Wait until `count` tabs are open and return the newest.
    pub(super) async fn expect_tabs(&self, count: usize) -> u64 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while self.tabs().len() != count && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let tabs = self.tabs();
        let texts = self.texts(self.first_tab).await;
        assert_eq!(tabs.len(), count, "first tab shows {texts:?}");
        tabs[count - 1]
    }

    pub(super) async fn stop(self) {
        let tabs = self.tabs();
        let _ = self.shutdown.send(true);
        let _ = self.live_loop.await;
        for tab_id in tabs {
            let _ = self.state.adapter().close(tab_id).await;
        }
        self.server.abort();
    }
}

/// A sign-in window of another site answers its opener and then closes itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn popup_of_another_site_talks_to_its_opener_and_closes() {
    let browser = Browser::start(
        r"
        var got = [], popup = null;
        onPress(function () { popup = window.open(OTHER + '/popup', 'signin', 'width=400'); });
        window.addEventListener('message', function (e) {
          got.push(e.data + ':' + (e.source === popup) + ':' + (e.origin === OTHER));
          put('log', got.join());
          popup.postMessage(e.data === 'ready' ? 'token?' : 'bye', OTHER);
        });
        onPress(function () {
          when(function () { return popup.closed; }, function () { put('done', 'closed'); });
        });",
        r"
        window.addEventListener('message', function (e) {
          if (e.data === 'bye') window.close();
          else opener.postMessage('token for ' + (e.source === window.opener), '*');
        });
        var blocked = 'no';
        try { window.opener.document; } catch (e) { blocked = e.name; }
        put('blocked', blocked + window.name);
        setTimeout(function () { window.opener.postMessage('ready', '*'); }, 300);",
    )
    .await;
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    assert_eq!(browser.state.active_tab_id(WINDOW), Some(popup));
    let opener = browser.first_tab;
    browser
        .expect_text(opener, "log", "ready:true:true,token for true:true:true")
        .await;
    browser.expect_text(opener, "done", "closed").await;
    assert_eq!(browser.expect_tabs(1).await, opener);
    assert_eq!(browser.state.active_tab_id(WINDOW), Some(opener));
    browser.stop().await;
}

/// The opener reads the address of a window of its own site, reuses it by name, and closes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opener_controls_a_window_of_its_own_site() {
    let browser = Browser::start(
        r"
        onPress(function () {
          var w = window.open('', 'work');
          put('blank', String(w.location.href) + w.closed);
          w.location = '/one';
          when(function () { return w.location.pathname === '/one'; }, function () {
            var again = window.open('/two', 'work');
            put('same', String(again === w));
            when(function () { return w.location.pathname === '/two'; }, function () {
              put('two', 'yes');
              window.addEventListener('message', function () {
                w.close();
                when(function () { return w.closed; }, function () { put('done', 'closed'); });
              });
            });
          });
        });",
        r"
        put('seen', location.pathname + ' ' + window.opener.location.pathname);
        window.addEventListener('message', function () {});
        onPress(function () { window.opener.postMessage('close me', location.origin); });",
    )
    .await;
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    let opener = browser.first_tab;
    browser
        .expect_text(opener, "blank", "about:blankfalse")
        .await;
    browser.expect_text(opener, "same", "true").await;
    browser.expect_text(opener, "two", "yes").await;
    browser.expect_text(popup, "seen", "/two /").await;
    assert_eq!(browser.tabs().len(), 2, "the name finds the open window");
    for event in [
        WireInputEvent::PointerDown {
            x: 50,
            y: 50,
            button: 0,
        },
        WireInputEvent::PointerUp {
            x: 50,
            y: 50,
            button: 0,
        },
    ] {
        let commands = browser.state.commands();
        commands
            .send_human_input(popup, event)
            .await
            .expect("input");
    }
    browser.expect_text(opener, "done", "closed").await;
    browser.expect_tabs(1).await;
    browser.stop().await;
}

/// `noopener` cuts both ends, and a page without a click opens nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_without_opener_or_click() {
    let browser = Browser::start(
        r"
        put('blocked', String(window.open('/early')));
        onPress(function () {
          put('result', String(window.open('/popup', '_blank', 'noopener')));
          put('second', String(window.open('/second')));
        });",
        "put('opener', String(window.opener) + ' ' + document.referrer);",
    )
    .await;
    let opener = browser.first_tab;
    browser.expect_text(opener, "blocked", "null").await;
    assert_eq!(browser.tabs().len(), 1);
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    browser.expect_text(opener, "result", "null").await;
    browser.expect_text(opener, "second", "null").await;
    let expected = format!("null {}/", browser.base);
    browser.expect_text(popup, "opener", &expected).await;
    browser.stop().await;
}

/// A page that isolates itself is a closed window for its opener.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opener_policy_cuts_the_link() {
    let browser = Browser::start(
        r"
        onPress(function () {
          var w = window.open(OTHER + '/isolated');
          when(function () { return w.closed; }, function () { put('done', 'cut'); });
        });",
        "put('opener', String(window.opener));",
    )
    .await;
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    browser.expect_text(popup, "opener", "null").await;
    browser.expect_text(browser.first_tab, "done", "cut").await;
    assert_eq!(browser.tabs().len(), 2, "the tab stays open");
    browser.stop().await;
}

/// A `_blank` link opens a tab and leaves the page as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blank_link_opens_a_tab() {
    let browser = Browser::start(
        r"
        var a = document.createElement('a');
        a.href = '/linked';
        a.target = '_blank';
        a.textContent = 'open';
        document.getElementById('press').addEventListener('click', function (e) {
          if (e.target.id === 'press') a.click();
        });
        document.body.appendChild(a);
        put('here', location.pathname);",
        "put('there', location.pathname + String(window.opener));",
    )
    .await;
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    browser.expect_text(popup, "there", "/linkednull").await;
    browser.expect_text(browser.first_tab, "here", "/").await;
    browser.stop().await;
}

/// A window that an iframe of another site opened has that iframe as its opener.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iframe_of_another_site_opens_a_window() {
    let browser = Browser::start(
        r"
        document.getElementById('press').remove();
        var frame = document.createElement('iframe');
        frame.style.cssText = 'border:0;width:300px;height:150px;display:block';
        frame.src = OTHER + '/frame';
        document.body.appendChild(frame);
        window.addEventListener('message', function (e) {
          put('got', e.data + ':' + (e.source === frame.contentWindow));
          if (e.data === 'ready') put('ready', 'yes');
        });",
        r"
        if (location.pathname === '/frame') {
          var popup = null;
          onPress(function () { popup = window.open('/popup'); });
          window.addEventListener('message', function (e) {
            parent.postMessage(e.data + (e.source === popup), '*');
          });
          parent.postMessage('ready', '*');
        } else {
          put('path', opener.location.pathname);
          opener.postMessage('from popup ', location.origin);
        }",
    )
    .await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    browser.press().await;
    let popup = browser.expect_tabs(2).await;
    browser.expect_text(popup, "path", "/frame").await;
    browser
        .expect_text(page, "got", "from popup true:true")
        .await;
    browser.stop().await;
}
