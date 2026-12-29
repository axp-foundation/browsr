//! Mouse buttons in pages with one renderer process for each site.
#![allow(clippy::expect_used)]

use axp_browser_host::{EngineAdapter, InputResult};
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

/// Like [`PAGE`], with a menu over the iframe.
const PAGE_WITH_MENU: &str = r"
    document.documentElement.style.background = 'lime';
    document.getElementById('press').style.height = '50px';
    var frame = document.createElement('iframe');
    frame.style.cssText = 'border:0;width:300px;height:150px;display:block';
    frame.src = OTHER + '/frame';
    document.body.appendChild(frame);
    var menu = document.createElement('div');
    menu.style.cssText = 'position:absolute;left:0;top:50px;width:60px;height:60px;background:red';
    menu.onmousedown = function () { put('menu', 'hit'); };
    document.body.appendChild(menu);
    window.addEventListener('message', function (e) { put(e.data, 'yes'); });";

/// A blue box, and nothing behind the rest. An iframe of the first site is inside.
const CLEAR_FRAME: &str = r"
    var box = document.getElementById('press');
    if (location.pathname === '/frame') {
      box.style.cssText = 'width:150px;height:75px;background:blue';
      box.textContent = '';
      var inner = document.createElement('iframe');
      inner.style.cssText = 'border:0;width:40px;height:40px;position:absolute;left:200px;top:100px';
      inner.src = 'http://127.0.0.1:' + location.port + '/inner';
      document.body.appendChild(inner);
      window.addEventListener('mousedown', function () { parent.postMessage('frame', '*'); });
      parent.postMessage('ready', '*');
    } else {
      box.style.cssText = 'width:100px;height:100px;background:black';
      box.textContent = '';
    }";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_menu_lies_over_an_iframe_of_another_site_and_takes_the_click() {
    let browser = Browser::start(PAGE_WITH_MENU, CLEAR_FRAME).await;
    let page = browser.first_tab;
    browser.expect_text(page, "ready", "yes").await;
    let root = browser.state.get_tab(page).await.expect("tab");
    let root = root.root_frame_id;
    let adapter = browser.state.adapter();
    let expected = [
        ((20, 60), [255, 0, 0, 255], "the menu"),
        ((100, 60), [0, 0, 255, 255], "the iframe"),
        ((200, 60), [0, 255, 0, 255], "the page behind the iframe"),
        ((220, 170), [0, 0, 0, 255], "the iframe in the iframe"),
        ((400, 400), [0, 255, 0, 255], "the page"),
    ];
    for redacted in [false, true] {
        let mut seen = Vec::new();
        for _ in 0..200 {
            let picture = if redacted {
                adapter.capture_redacted(root, 1280, 720).await
            } else {
                adapter.capture(root, 1280, 720).await
            };
            let picture = picture.expect("capture");
            seen = expected
                .iter()
                .map(|((x, y), _, what)| {
                    let at = (y * picture.width as usize + x) * 4;
                    (picture.rgba[at..at + 4].to_vec(), *what)
                })
                .collect();
            if seen.iter().zip(&expected).all(|(s, e)| s.0 == e.1) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        for (seen, expected) in seen.iter().zip(&expected) {
            assert_eq!(seen.0, expected.1, "{}", expected.2);
        }
    }
    let button = 0;
    for (x, y, id, text) in [(20, 60, "menu", "hit"), (100, 60, "frame", "yes")] {
        send(&browser, WireInputEvent::PointerDown { x, y, button }).await;
        send(&browser, WireInputEvent::PointerUp { x, y, button }).await;
        browser.expect_text(page, id, text).await;
        if id == "menu" {
            let texts = browser.texts(page).await;
            assert!(!texts.contains(&"frame=yes".to_owned()), "{texts:?}");
        }
    }
    browser.stop().await;
}

/// Fields around an iframe of the first site. The iframe has fields too.
const NESTED: &str = r"
    var tell = function (text) { top.postMessage(text, '*'); };
    addEventListener('focusin', function (e) { tell('focus ' + e.target.id); });
    if (location.pathname === '/frame') {
      document.body.style.margin = '0';
      document.body.innerHTML = '<button id=i1>1</button><iframe src=http://127.0.0.1:' +
        location.port + '/inner style=position:absolute;border:0;left:100px;top:50px;width:150px;' +
        'height:80px></iframe><button id=i2>2</button><p style=height:900px>';
      addEventListener('mousedown', function () { tell('outer press'); });
      addEventListener('keydown', function (e) { tell('outer ' + e.key); });
    } else {
      document.body.style.margin = '0';
      document.body.innerHTML = '<input id=x1 style=display:block;width:90px;height:30px;' +
        'box-sizing:border-box><button id=x2 style=height:30px>x</button><p style=height:300px>';
      addEventListener('mousedown', function (e) { tell('press ' + e.clientX + ' ' + e.clientY); });
      addEventListener('mouseout', function (e) { if (!e.relatedTarget) tell('left'); });
      addEventListener('keydown', function (e) { tell('key ' + e.key + document.hasFocus()); });
      addEventListener('input', function (e) { tell('value ' + e.target.value); });
      addEventListener('scroll', function () { tell('scroll ' + scrollY); });
      requestAnimationFrame(function () { tell('up'); });
    }";

const AROUND_NESTED: &str = r"
    document.body.style.margin = '0';
    document.getElementById('press').style.display = 'none';
    var last = '', count = 0;
    window.addEventListener('message', function (e) {
      if (e.data === 'up') return put('ready', 'yes');
      last += e.data + ';';
      put('log', last);
      if (/^focus/.test(e.data)) put('trail', ++count + ' ' + e.data);
    });
    addEventListener('mousedown', function () { postMessage('page press', '*'); });
    var frame = document.createElement('iframe');
    frame.src = OTHER + '/frame';
    frame.style.cssText = 'position:absolute;border:0;left:0;top:100px;width:400px;height:200px';
    document.body.insertAdjacentHTML('beforeend', '<button id=a>a</button>');
    document.body.appendChild(frame);
    document.body.insertAdjacentHTML('beforeend', '<button id=b>b</button>');
    addEventListener('focusin', function (e) { postMessage('focus ' + e.target.id, '*'); });";

/// Send `events` and wait for what the frames report about them.
async fn expect_log(browser: &Browser, log: &mut String, events: Vec<WireInputEvent>, more: &str) {
    for event in events {
        send(browser, event).await;
    }
    log.push_str(more);
    browser.expect_text(browser.first_tab, "log", log).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iframe_in_an_iframe_of_another_site_gets_the_mouse_and_the_keys() {
    let browser = Browser::start(AROUND_NESTED, NESTED).await;
    browser.expect_text(browser.first_tab, "ready", "yes").await;
    let button = 0;
    let click = |x, y| {
        vec![
            WireInputEvent::PointerMove { x, y },
            WireInputEvent::PointerDown { x, y, button },
            WireInputEvent::PointerUp { x, y, button },
        ]
    };
    let mut log = String::new();
    // The inner iframe starts at (100, 150) in the page.
    let pressed = "press 10 15;focus x1;";
    expect_log(&browser, &mut log, click(110, 165), pressed).await;
    let key = || WireInputEvent::KeyDown { key: "k".into() };
    let text = "k".to_owned();
    let typed = vec![key(), WireInputEvent::TextInput { text }];
    expect_log(&browser, &mut log, typed, "key ktrue;value k;").await;
    let wheel = vec![WireInputEvent::Wheel { dx: 0.0, dy: 40.0 }];
    expect_log(&browser, &mut log, wheel, "scroll 40;").await;
    // The iframe around it takes the pointer and the keys back, then the page.
    let outer = click(300, 250);
    expect_log(&browser, &mut log, outer, "left;outer press;").await;
    expect_log(&browser, &mut log, vec![key()], "outer k;").await;
    expect_log(&browser, &mut log, click(600, 400), "page press;").await;
    browser.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tab_key_goes_through_iframes_inside_each_other() {
    let browser = Browser::start(AROUND_NESTED, NESTED).await;
    browser.expect_text(browser.first_tab, "ready", "yes").await;
    let mut count = 0;
    for (shift, ids) in [
        (false, ["a", "i1", "x1", "x2", "i2", "b"]),
        (true, ["i2", "x2", "x1", "i1", "a", "b"]),
    ] {
        let keys = WireModifiers {
            shift,
            ..WireModifiers::default()
        };
        send(&browser, WireInputEvent::Modifiers(keys)).await;
        for id in ids {
            let key = "Tab".to_owned();
            let sent = send(&browser, WireInputEvent::KeyDown { key }).await;
            assert!(sent.applied, "{id}");
            count += 1;
            let text = format!("{count} focus {id}");
            browser.expect_text(browser.first_tab, "trail", &text).await;
        }
    }
    browser.stop().await;
}
