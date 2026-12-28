//! Mouse buttons in pages with one renderer process for each site.
#![allow(clippy::expect_used)]

use axp_browser_host::InputResult;
use axp_browser_ipc::{WireInputEvent, WireInputFollowUp, WireModifiers};

use super::windows::{Browser, page};

const RIGHT: u8 = 2;
const MIDDLE: u8 = 1;

/// The page has an iframe of another site at (0, 50). It holds one link.
const PAGE: &str = r"
    document.getElementById('press').style.height = '50px';
    var frame = document.createElement('iframe');
    frame.style.cssText = 'border:0;width:300px;height:150px;display:block';
    frame.src = OTHER + '/frame';
    document.body.appendChild(frame);
    window.addEventListener('message', function (e) { put(e.data, 'yes'); });";

const FRAME: &str = r"
    if (location.pathname === '/frame') {
      document.getElementById('press').innerHTML = '<a href=/linked>link</a>' +
        '<p style=margin:0>text</p><p style=margin-top:900px>end</p>';
      window.addEventListener('scroll', function () { parent.postMessage('scrolled', '*'); });
      ['mousedown', 'mouseup'].forEach(function (type) {
        window.addEventListener(type, function (e) {
          parent.postMessage(type + e.button + e.buttons, '*');
        });
      });
      parent.postMessage('ready', '*');
    } else {
      put('there', location.pathname + document.visibilityState);
    }";

async fn send(browser: &Browser, event: WireInputEvent) -> InputResult {
    let commands = browser.state.commands();
    let sent = commands.send_human_input(browser.first_tab, event).await;
    sent.expect("input")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iframe_of_another_site_has_menus_and_keeps_a_drag() {
    let browser = Browser::start(PAGE, FRAME).await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    let (x, y) = (10, 60);
    let button = RIGHT;
    let outcome = send(&browser, WireInputEvent::PointerDown { x, y, button }).await;
    let Some(WireInputFollowUp::Menu(menu)) = outcome.follow_up else {
        panic!("no menu: {outcome:?}");
    };
    assert_eq!((menu.x, menu.y), (10, 60), "the place is in the page");
    let link = menu.link_url.expect("link");
    assert!(link.starts_with("http://localhost:") && link.ends_with("/linked"));
    browser.expect_text(page, "mousedown22", "yes").await;

    // The iframe gets the release, although the pointer is over the page.
    let button = 0;
    let (x, y) = (150, 140);
    send(&browser, WireInputEvent::PointerDown { x, y, button }).await;
    send(&browser, WireInputEvent::PointerMove { x: 150, y: 10 }).await;
    send(&browser, WireInputEvent::PointerUp { x, y: 10, button }).await;
    browser.expect_text(page, "mouseup00", "yes").await;
    browser.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_middle_click_opens_a_tab_behind_the_page() {
    let browser = Browser::start(PAGE, FRAME).await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    let (x, y, button) = (10, 60, MIDDLE);
    send(&browser, WireInputEvent::PointerDown { x, y, button }).await;
    send(&browser, WireInputEvent::PointerUp { x, y, button }).await;
    let tab = browser.expect_tabs(2).await;
    assert_ne!(tab, page);
    assert_eq!(browser.state.active_tab_id(1), Some(page));
    let text = "/linkedvisible";
    browser.expect_text(tab, "there", text).await;
    browser.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iframe_scrolls_while_a_selection_is_dragged_out_of_it() {
    let browser = Browser::start(PAGE, FRAME).await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    let (x, y, button) = (10, 78, 0);
    let step = WireInputEvent::DragStep { x: 10, y: 400 };
    assert!(!send(&browser, step.clone()).await.applied, "no drag yet");
    send(&browser, WireInputEvent::PointerDown { x, y, button }).await;
    send(&browser, WireInputEvent::PointerMove { x: 10, y: 400 }).await;
    assert!(send(&browser, step).await.applied);
    browser.expect_text(page, "scrolled", "yes").await;
    browser.stop().await;
}

const FORM: &str = r"
    document.getElementById('press').innerHTML = '<form method=post action=/sent>' +
      '<input type=hidden name=q value=word><button style=width:200px;height:90px>Go</button>';";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_click_sends_a_form_from_a_tab_behind_the_page() {
    let browser = Browser::serve(|path, request| {
        let is_sent = request.starts_with("POST ") && request.ends_with("q=word");
        match (path.as_str(), is_sent) {
            ("/sent", true) => page("put('form', 'arrived')"),
            _ => page(FORM),
        }
    })
    .await;
    let mac = cfg!(target_os = "macos");
    let keys = WireModifiers {
        ctrl: !mac,
        meta: mac,
        ..WireModifiers::default()
    };
    send(&browser, WireInputEvent::Modifiers(keys)).await;
    browser.press().await;
    let tab = browser.expect_tabs(2).await;
    assert_eq!(browser.state.active_tab_id(1), Some(browser.first_tab));
    browser.expect_text(tab, "form", "arrived").await;
    browser.stop().await;
}

const FIELDS: &str = r"
    document.body.innerHTML = '<button id=i1>1</button><button id=i2>2</button>';
    addEventListener('focusin', function (e) { parent.postMessage('focus ' + e.target.id, '*'); });";

const AROUND: &str = r"
    var trail = [];
    window.addEventListener('message', function (e) {
      trail.push(e.data);
      put('trail', trail.length + ' ' + e.data);
    });
    var frame = document.createElement('iframe');
    frame.src = OTHER + '/frame';
    frame.onload = function () { put('ready', 'yes'); };
    document.body.insertAdjacentHTML('beforeend', '<button id=a>a</button>');
    document.body.appendChild(frame);
    document.body.insertAdjacentHTML('beforeend', '<button id=b>b</button>');
    addEventListener('focusin', function (e) { postMessage('focus ' + e.target.id, '*'); });";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tab_key_goes_through_an_iframe_of_another_process() {
    let browser = Browser::start(AROUND, FIELDS).await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    let mut count = 0;
    for (shift, ids) in [
        (false, vec!["a", "i1", "i2", "b", "a", "i1"]),
        (true, vec!["a", "b", "i2", "i1", "a"]),
    ] {
        let keys = WireModifiers {
            shift,
            ..WireModifiers::default()
        };
        send(&browser, WireInputEvent::Modifiers(keys)).await;
        for id in ids {
            let key = "Tab".to_owned();
            send(&browser, WireInputEvent::KeyDown { key }).await;
            count += 1;
            let text = format!("{count} focus {id}");
            browser.expect_text(page, "trail", &text).await;
        }
    }
    browser.stop().await;
}
