//! Tests of the session history that a page shares with its tab.

use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireCrossProcessMessage, WireDocumentSource,
    WireHistoryContext, WireHistoryEntry, WireHistoryStep, WireWindowContext, WireWindowMessage,
};

use crate::engine::CoreRenderer;

const PAGE: &str = "https://a.example/list";

fn open(script: &str, history: WireHistoryContext) -> (CoreRenderer, u64) {
    let html = format!(
        "<!doctype html><body><p id=out></p><div style='height:5000px'></div><script>
         function log(t) {{ document.getElementById('out').textContent += t + ';'; }}
         addEventListener('popstate', e => log('pop ' + JSON.stringify(e.state) + location.pathname));
         addEventListener('hashchange', () => log('hash ' + location.hash));
         {script}</script></body>"
    );
    let mut renderer = CoreRenderer::new();
    let source = WireDocumentSource {
        window: WireWindowContext {
            history,
            ..WireWindowContext::default()
        },
        ..WireDocumentSource::default()
    };
    let reply = renderer.handle_command_sync(HostToRenderer::OpenUrl {
        tab_id: 1,
        url: PAGE.to_owned(),
        html: Some(html),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
        source,
    });
    match reply {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn steps(renderer: &mut CoreRenderer, page: u64, select: Option<u32>) -> Vec<WireHistoryStep> {
    match renderer.handle_command_sync(HostToRenderer::PageHistory {
        frame_id: page,
        document_epoch: 1,
        select,
    }) {
        RendererToHost::PageHistorySteps { mut steps } => {
            steps.retain(|step| !matches!(step, WireHistoryStep::Scrolled { .. }));
            steps
        }
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn out(renderer: &CoreRenderer, page: u64) -> String {
    let dom = renderer.dom(page).expect("dom");
    let slot = dom
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("out"))
        .expect("out");
    dom.text_content(slot.slot_index)
}

fn run(renderer: &mut CoreRenderer, page: u64, script: &str) {
    renderer.eval_script(page, script).expect("script");
}

/// Show each step as one word.
fn words(steps: &[WireHistoryStep]) -> Vec<String> {
    let path = |url: &str| url.trim_start_matches("https://a.example").to_owned();
    steps
        .iter()
        .map(|step| match step {
            WireHistoryStep::Push { url, key, .. } => format!("push {key} {}", path(url)),
            WireHistoryStep::Replace { url, key, .. } => format!("replace {key} {}", path(url)),
            WireHistoryStep::Select { key, .. } => format!("select {key}"),
            WireHistoryStep::Go { delta } => format!("go {delta}"),
            WireHistoryStep::ScrollMode { key, manual } => format!("manual {key} {manual}"),
            WireHistoryStep::Scrolled { key, to } => format!("scrolled {key} {to:?}"),
        })
        .collect()
}

#[test]
fn the_host_gets_every_step_once_and_in_order() {
    let script = "history.replaceState(1, '', '/a'); history.pushState(2, '', '/b');";
    let (mut renderer, page) = open(script, WireHistoryContext::default());
    run(
        &mut renderer,
        page,
        "history.back(); history.back(); history.pushState(3, '', '/c')",
    );
    let made = steps(&mut renderer, page, None);
    assert_eq!(
        words(&made),
        [
            "replace 0 /a",
            "push 1 /b",
            "select 0",
            "go -1",
            "push 2 /c"
        ]
    );
    assert_eq!(steps(&mut renderer, page, None), []);
}

#[test]
fn steps_wait_until_the_host_fetches_them() {
    let (mut renderer, page) = open(
        "history.pushState(1, '', '/a')",
        WireHistoryContext::default(),
    );
    for _ in 0..2 {
        let RendererToHost::TickFrameResult {
            outbound_cross_process_messages,
            ..
        } = renderer.tick_frame(page, 16).expect("tick")
        else {
            panic!("unexpected reply");
        };
        assert_eq!(
            outbound_cross_process_messages,
            [WireCrossProcessMessage::Window(
                WireWindowMessage::HistoryChanged
            )]
        );
    }
    let other_document = HostToRenderer::PageHistory {
        frame_id: page,
        document_epoch: 2,
        select: Some(0),
    };
    assert_eq!(
        renderer.handle_command_sync(other_document),
        RendererToHost::PageHistorySteps { steps: Vec::new() }
    );
    assert_eq!(words(&steps(&mut renderer, page, None)), ["push 1 /a"]);
}

#[test]
fn the_host_moves_the_page_to_one_of_its_entries() {
    let script = "history.pushState({n: 1}, '', '/one'); history.pushState(null, '', '/two');";
    let (mut renderer, page) = open(script, WireHistoryContext::default());
    steps(&mut renderer, page, None);
    assert_eq!(words(&steps(&mut renderer, page, Some(1))), ["select 1"]);
    assert_eq!(out(&renderer, page), "pop {\"n\":1}/one;");
    assert_eq!(steps(&mut renderer, page, Some(77)), []);
}

#[test]
fn a_fragment_is_an_entry_and_fires_both_events() {
    let (mut renderer, page) = open("", WireHistoryContext::default());
    renderer.tick_frame(page, 16).expect("tick");
    run(&mut renderer, page, "location.hash = 'x'");
    run(&mut renderer, page, "location.replace('#y')");
    assert_eq!(
        words(&steps(&mut renderer, page, None)),
        ["push 1 /list#x", "replace 1 /list#y"]
    );
    assert_eq!(words(&steps(&mut renderer, page, Some(0))), ["select 0"]);
    assert_eq!(
        out(&renderer, page),
        "pop null/list;hash #x;pop null/list;hash #y;pop null/list;hash ;"
    );
}

#[test]
fn a_page_that_loads_again_has_its_old_entries() {
    let entry = |key: u32, path: &str| WireHistoryEntry {
        key,
        url: format!("https://a.example{path}"),
        state: Some(format!(
            r#"{{"root":{{"NumBits":{}}},"nodes":[]}}"#,
            f64::from(key).to_bits()
        )),
        scroll: (0, 0),
        manual_scroll: false,
    };
    let history = WireHistoryContext {
        before: 2,
        after: 1,
        entries: vec![entry(4, "/home"), entry(5, "/list"), entry(6, "/item")],
        index: 1,
    };
    let script = "log(history.length + ' ' + history.state);";
    let (mut renderer, page) = open(script, history);
    assert_eq!(out(&renderer, page), "6 5;");
    run(&mut renderer, page, "history.forward(); history.forward()");
    assert_eq!(
        words(&steps(&mut renderer, page, None)),
        ["select 6", "go 1"]
    );
    run(
        &mut renderer,
        page,
        "history.pushState(0, '', '/new'); log(history.length)",
    );
    assert_eq!(words(&steps(&mut renderer, page, None)), ["push 7 /new"]);
    assert_eq!(out(&renderer, page), "6 5;pop 6/item;6;");
}

#[test]
fn an_entry_gets_its_scroll_position_back_unless_the_page_objects() {
    let (mut renderer, page) = open("", WireHistoryContext::default());
    let scroll = |renderer: &CoreRenderer| renderer.frames[&page].viewport.scroll_y;
    run(&mut renderer, page, "scrollTo(0, 700)");
    run(&mut renderer, page, "history.pushState(0, '', '/b')");
    run(&mut renderer, page, "scrollTo(0, 90)");
    steps(&mut renderer, page, Some(0));
    assert_eq!(scroll(&renderer), 700.0);
    steps(&mut renderer, page, Some(1));
    assert_eq!(scroll(&renderer), 90.0);
    run(
        &mut renderer,
        page,
        "history.back(); history.scrollRestoration = 'manual'; history.forward()",
    );
    assert_eq!(scroll(&renderer), 90.0);
    steps(&mut renderer, page, Some(0));
    assert_eq!(scroll(&renderer), 90.0);
}

#[test]
fn a_page_can_add_more_entries_than_the_limit() {
    let script = "for (let i = 0; i < 700; i++) history.pushState(i, '', '/' + i);
                  log(history.state + location.pathname);";
    let (mut renderer, page) = open(script, WireHistoryContext::default());
    assert_eq!(out(&renderer, page), "699/699;");
    let made = words(&steps(&mut renderer, page, None));
    assert_eq!((made.len(), made[255].as_str()), (256, "push 700 /699"));
}

#[test]
fn a_page_in_another_charset_shows_its_characters() {
    let mut renderer = CoreRenderer::new();
    let source = WireDocumentSource {
        undecoded: Some(axp_browser_ipc::WireUndecodedPage {
            bytes: b"<meta charset=iso-8859-2><p id=out>\xb1 caf\xe9</p>".to_vec(),
            content_type: "text/html".to_owned(),
        }),
        ..WireDocumentSource::default()
    };
    let reply = renderer.handle_command_sync(HostToRenderer::OpenUrl {
        tab_id: 1,
        url: PAGE.to_owned(),
        html: Some(String::new()),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
        source,
    });
    let RendererToHost::Navigated { frame_id, .. } = reply else {
        panic!("the page opens: {reply:?}");
    };
    assert_eq!(out(&renderer, frame_id), "\u{105} caf\u{e9}");
}

/// Return the place of a page that has one entry, which was scrolled to `y`.
fn scrolled_before(y: u32, manual_scroll: bool) -> WireHistoryContext {
    WireHistoryContext {
        entries: vec![WireHistoryEntry {
            key: 3,
            url: PAGE.to_owned(),
            state: None,
            scroll: (0, y),
            manual_scroll,
        }],
        ..WireHistoryContext::default()
    }
}

fn scroll_after_layout(renderer: &mut CoreRenderer, page: u64) -> f32 {
    let frame = renderer.frames.get_mut(&page).expect("page");
    frame.ensure_layout_fresh();
    frame.viewport.scroll_y
}

fn reported(renderer: &mut CoreRenderer, page: u64) -> Vec<WireHistoryStep> {
    let request = HostToRenderer::PageHistory {
        frame_id: page,
        document_epoch: 1,
        select: None,
    };
    let RendererToHost::PageHistorySteps { mut steps } = renderer.handle_command_sync(request)
    else {
        panic!("unexpected reply");
    };
    steps.retain(|step| matches!(step, WireHistoryStep::Scrolled { .. }));
    steps
}

#[test]
fn a_page_that_loads_again_gets_its_scroll_position_back() {
    let (mut renderer, page) = open("", scrolled_before(700, false));
    assert_eq!(scroll_after_layout(&mut renderer, page), 700.0);
    // It happens once. After that the page stays where the user puts it.
    run(&mut renderer, page, "scrollTo(0, 90)");
    assert_eq!(scroll_after_layout(&mut renderer, page), 90.0);
    let to = (0, 90);
    let now = WireHistoryStep::Scrolled { key: 3, to };
    assert_eq!(reported(&mut renderer, page), [now]);

    let (mut renderer, page) = open("log(history.scrollRestoration)", scrolled_before(700, true));
    assert_eq!(scroll_after_layout(&mut renderer, page), 0.0);
    assert_eq!(out(&renderer, page), "manual;");
    let script = "history.scrollRestoration = 'manual'";
    let (mut renderer, page) = open(script, scrolled_before(700, false));
    assert_eq!(scroll_after_layout(&mut renderer, page), 0.0);
    assert_eq!(words(&steps(&mut renderer, page, None)), ["manual 3 true"]);
}

#[test]
fn a_page_that_grows_waits_for_its_scroll_position() {
    let (mut renderer, page) = open("", scrolled_before(9000, false));
    renderer.frames.get_mut(&page).expect("page").dom.readiness =
        crate::dom_readiness::DocumentReadiness::Interactive;
    assert_eq!(scroll_after_layout(&mut renderer, page), 0.0);
    // The host still hears the old position when the user leaves before that.
    let old = WireHistoryStep::Scrolled {
        key: 3,
        to: (0, 9000),
    };
    assert_eq!(reported(&mut renderer, page), [old]);
    run(
        &mut renderer,
        page,
        "document.querySelector('div').style.height = '20000px'",
    );
    assert_eq!(scroll_after_layout(&mut renderer, page), 9000.0);

    // A loaded page that is shorter now goes to its end.
    let (mut renderer, page) = open("", scrolled_before(9000, false));
    renderer.frames.get_mut(&page).expect("page").dom.readiness =
        crate::dom_readiness::DocumentReadiness::Complete;
    let end = scroll_after_layout(&mut renderer, page);
    assert!(end > 3000.0 && end < 5200.0, "{end}");
}

#[test]
fn a_turn_for_another_document_takes_nothing_from_the_page() {
    let mut renderer = CoreRenderer::new();
    let html = "<!doctype html><script>location.href = '/next'</script>";
    let reply = renderer.open_url(1, "https://a.example/", Some(html), Vec::new());
    let RendererToHost::Navigated {
        frame_id,
        document_epoch,
        ..
    } = reply.expect("open")
    else {
        panic!("expected a page");
    };
    let mut navigates = |epoch| {
        let reply = renderer.tick_document(frame_id, epoch, 16, true);
        let RendererToHost::TickFrameResult { navigation, .. } = reply.expect("tick") else {
            panic!("expected a tick result");
        };
        navigation.is_some()
    };
    assert!(!navigates(Some(document_epoch + 1)));
    assert!(navigates(Some(document_epoch)));
}
