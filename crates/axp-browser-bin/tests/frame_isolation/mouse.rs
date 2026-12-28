//! Mouse buttons in pages with one renderer process for each site.
#![allow(clippy::expect_used)]

use axp_browser_host::InputResult;
use axp_browser_ipc::{WireInputEvent, WireInputFollowUp};

use super::windows::Browser;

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
      document.getElementById('press').innerHTML = '<a href=/linked>link</a>';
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
