//! Session history that a page shares with the Back and Forward buttons of its tab.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axp_browser_host::{ActorContext, ExecOptions, HistoryNavKind, HostError};

use axp_browser_proto::LoadErrorKind;

use super::harness::spawn_http_router_at;
use super::windows::{Browser, page};

const FIRST: &str = r"
addEventListener('popstate', function (e) {
  put('pop', JSON.stringify(e.state) + location.pathname);
});
onPress(function () {
  put('kept', 'yes');
  history.pushState({ n: 1 }, '', '/virtual');
});";

const OTHERS: &str = r"
put('at', location.pathname + JSON.stringify(history.state) + history.length);
addEventListener('popstate', function (e) {
  put('pop', JSON.stringify(e.state) + location.pathname);
});
onPress(function () { history.back(); });";

/// Wait until the tab shows `path`.
async fn expect_path(browser: &Browser, path: &str) {
    let expected = format!("{}{path}", browser.base);
    let mut url = String::new();
    for _ in 0..600 {
        let tab = browser.state.get_tab(browser.first_tab).await;
        url = tab.expect("tab").url;
        if url == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(url, expected);
}

/// Back and Forward move inside a page that made its own entries, without loading it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn back_and_forward_move_inside_a_page() {
    let browser = Browser::start(FIRST, OTHERS).await;
    let (tab, actor, options) = (
        browser.first_tab,
        ActorContext::Human,
        ExecOptions::default(),
    );
    browser.press().await;
    // The command follows the click at once, before the page reported its new entry.
    let commands = browser.state.commands();
    let back = commands.go_back(&actor, tab, &options).await.expect("back");
    assert_eq!(back.url, format!("{}/", browser.base));
    assert!(!back.can_go_back && back.can_go_forward);
    browser.expect_text(tab, "pop", "null/").await;
    browser.expect_text(tab, "kept", "yes").await;

    let forward = commands.go_forward(&actor, tab, &options).await;
    let forward = forward.expect("forward");
    assert_eq!(forward.url, format!("{}/virtual", browser.base));
    assert_eq!(forward.document_epoch, back.document_epoch);
    browser.expect_text(tab, "pop", r#"{"n":1}/virtual"#).await;
    expect_path(&browser, "/virtual").await;
    browser.stop().await;
}

/// `history.back()` leaves the page at its first entry, and the page before has its old entries.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_goes_back_to_the_page_before() {
    let browser = Browser::start(FIRST, OTHERS).await;
    let (tab, actor, options) = (
        browser.first_tab,
        ActorContext::Human,
        ExecOptions::default(),
    );
    browser.press().await;
    browser.expect_text(tab, "kept", "yes").await;
    expect_path(&browser, "/virtual").await;
    let commands = browser.state.commands();
    let other = format!("{}/other", browser.base);
    let opened = commands.navigate(&actor, tab, &other, &options).await;
    assert!(opened.expect("other page").can_go_back);
    browser.expect_text(tab, "at", "/othernull3").await;

    browser.press().await;
    browser.expect_text(tab, "at", r#"/virtual{"n":1}3"#).await;
    expect_path(&browser, "/virtual").await;
    // This entry belongs to the page that shows now, so it stays in place.
    browser.press().await;
    browser.expect_text(tab, "pop", "null/").await;
    expect_path(&browser, "/").await;

    let forward = commands.go_forward(&actor, tab, &options).await;
    let forward = forward.expect("forward");
    assert!(forward.can_go_back && forward.can_go_forward);
    let reload = commands.reload(&actor, tab, &options).await;
    let reload = reload.expect("reload");
    assert!(reload.can_go_back && reload.can_go_forward);
    browser.expect_text(tab, "at", r#"/virtual{"n":1}3"#).await;
    browser.stop().await;
}

const FORM: &str = r"
onPress(function () {
  var form = document.createElement('form');
  form.method = 'post';
  form.action = location.pathname === '/' ? '/sent' : '/moved';
  form.innerHTML = '<input name=item value=book>';
  document.body.appendChild(form);
  form.submit();
});";

/// Serve a form page. `/sent` answers a form with its count, `/moved` redirects the form.
fn form_site(
    sent: &AtomicUsize,
    path: &str,
    request: &str,
) -> (String, Vec<(String, String)>, String) {
    if !request.starts_with("POST ") {
        let mut reply = page(FORM);
        reply.2.push_str("<h2>plain</h2>");
        return reply;
    }
    let count = sent.fetch_add(1, Ordering::SeqCst) + 1;
    if path == "/moved" {
        let headers = vec![("Location".to_owned(), "/moved".to_owned())];
        return ("303 See Other".to_owned(), headers, String::new());
    }
    let mut reply = page(FORM);
    reply.2.push_str(&format!("<h2>count={count}</h2>"));
    reply
}

/// A page that answers a form loads again only when the person agrees to send the form again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_goes_out_again_only_with_consent() {
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&sent);
    let browser = Browser::serve(move |path, request| form_site(&counter, &path, &request)).await;
    let (tab, actor, options) = (
        browser.first_tab,
        ActorContext::Human,
        ExecOptions::default(),
    );
    browser.press().await;
    browser.expect_text(tab, "count", "1").await;

    let commands = browser.state.commands();
    let refused = commands.reload(&actor, tab, &options).await;
    let Err(HostError::FormResend { delta: 0, form, .. }) = refused else {
        panic!("the reload asks first: {refused:?}");
    };
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    let agree = async |delta, form| {
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let kind = HistoryNavKind::Resend { delta, form };
        commands
            .history_navigate_cancellable(&actor, tab, kind, &options, cancel)
            .await
    };
    let other_form = agree(0, form + 1).await;
    assert!(matches!(other_form, Err(HostError::FormResend { .. })));
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    agree(0, form).await.expect("reload").expect("a page");
    browser.expect_text(tab, "count", "2").await;

    // The server answers this form with a redirect, so its page loads again with GET.
    browser.press().await;
    expect_path(&browser, "/moved").await;
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    let reload = commands.reload(&actor, tab, &options).await;
    assert!(reload.expect("plain reload").can_go_back);

    let refused = commands.go_back(&actor, tab, &options).await;
    let Err(HostError::FormResend {
        delta: -1, form, ..
    }) = refused
    else {
        panic!("going back asks first: {refused:?}");
    };
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    agree(-1, form).await.expect("back").expect("a page");
    browser.expect_text(tab, "count", "4").await;
    browser.stop().await;
}

/// An address that fails keeps the page before it, and a reload tries the address again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_load_can_go_back_or_try_again() {
    let browser = Browser::start(FIRST, OTHERS).await;
    let (tab, actor, options) = (
        browser.first_tab,
        ActorContext::Human,
        ExecOptions::default(),
    );
    browser.press().await;
    browser.expect_text(tab, "kept", "yes").await;
    expect_path(&browser, "/virtual").await;
    let row = async || {
        let tabs = browser.state.build_state_snapshot("state://browser/tabs");
        let tabs: serde_json::Value =
            serde_json::from_str(&tabs.await.expect("tabs")).expect("JSON");
        tabs["tabs"][0].clone()
    };
    assert!(row().await["load_error"].is_null());

    // Nothing listens on this port yet.
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let address = port.expect("free port").local_addr().expect("address");
    let gone = format!("http://{address}/gone");
    let commands = browser.state.commands();
    let failed = commands.navigate(&actor, tab, &gone, &options).await;
    let unreachable = LoadErrorKind::Unreachable;
    assert!(
        matches!(&failed, Err(HostError::PageLoad { kind, .. }) if *kind == unreachable),
        "{failed:?}"
    );
    let shown = row().await;
    assert_eq!(shown["load_error"]["kind"], "unreachable");
    assert_eq!(shown["load_error"]["url"], gone);
    assert_eq!(shown["can_go_back"], true);

    let back = commands.go_back(&actor, tab, &options).await.expect("back");
    assert_eq!(back.url, format!("{}/virtual", browser.base));
    assert!(row().await["load_error"].is_null());
    browser.expect_text(tab, "kept", "yes").await;

    let failed = commands.navigate(&actor, tab, &gone, &options).await;
    assert!(failed.is_err());
    let (_, _, server) = spawn_http_router_at(address, |_, _| page(OTHERS)).await;
    let retried = commands.reload(&actor, tab, &options).await;
    let retried = retried.expect("second try");
    assert_eq!(retried.url, gone);
    assert!(retried.can_go_back && !retried.can_go_forward);
    assert!(row().await["load_error"].is_null());
    browser.expect_text(tab, "at", "/gonenull3").await;
    server.abort();
    browser.stop().await;
}

const LONG: &str = r"
document.body.insertAdjacentHTML('beforeend', '<div style=height:9000px></div>');
onPress(function () { scrollTo(0, 1234); });
setInterval(function () { put('y', Math.round(scrollY)); }, 20);";

/// Back and Reload load the page again, and it returns to where the person was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_loads_again_returns_to_its_scroll_position() {
    let browser = Browser::start(LONG, OTHERS).await;
    let (tab, actor, options) = (
        browser.first_tab,
        ActorContext::Human,
        ExecOptions::default(),
    );
    browser.press().await;
    browser.expect_text(tab, "y", "1234").await;
    let commands = browser.state.commands();
    let reload = commands.reload(&actor, tab, &options).await;
    let reload = reload.expect("reload");
    browser.expect_text(tab, "y", "1234").await;

    let other = format!("{}/other", browser.base);
    let opened = commands.navigate(&actor, tab, &other, &options).await;
    opened.expect("other page");
    let back = commands.go_back(&actor, tab, &options).await.expect("back");
    assert!(back.document_epoch > reload.document_epoch);
    browser.expect_text(tab, "y", "1234").await;
    browser.stop().await;
}
