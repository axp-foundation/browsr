//! Tests of `visibilitychange`, window focus, and `hasFocus()`.

use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireDocumentSource, WireInputEvent, WirePageAttention,
    WireWindowContext,
};

use crate::engine::CoreRenderer;

use WirePageAttention::{FocusInFrame, Focused, Hidden, Visible};

const BODY: &str = "<!doctype html><style>body{margin:0} *{height:40px} #out{display:none}</style>
    <input id=a><input id=b><p id=out></p>";

const LOGS: &str = "const el = id => document.getElementById(id);
    const log = t => { el('out').textContent += t + ';'; };
    const state = (d = document) => [d.visibilityState, d.hidden, d.hasFocus()].join();
    for (const type of ['focus', 'blur', 'focusin', 'focusout'])
      document.addEventListener(type, e => log(type + ' ' + e.target.id), true);
    addEventListener('focus', e => log('window focus ' + (e instanceof FocusEvent)));
    addEventListener('blur', () => log('window blur'));
    document.addEventListener('visibilitychange', e => log(state() + e.bubbles));";

fn open_with(attention: WirePageAttention, body: &str, script: &str) -> (CoreRenderer, u64) {
    let html = format!("{BODY}{body}<script>{LOGS}{script}</script>");
    let mut renderer = CoreRenderer::new();
    let reply = renderer.handle_command_sync(HostToRenderer::OpenUrl {
        tab_id: 1,
        url: "https://a.example/".to_owned(),
        html: Some(html),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
        source: WireDocumentSource {
            window: WireWindowContext {
                attention,
                ..WireWindowContext::default()
            },
            ..WireDocumentSource::default()
        },
    });
    match reply {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

/// Return what the page logged since the last call.
fn logged(renderer: &mut CoreRenderer, page: u64) -> String {
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    let text = dom.text_content(slot.expect("out").slot_index);
    renderer
        .eval_script(page, "el('out').textContent = ''")
        .expect("clear");
    text
}

/// Run a turn with `attention` and return what the page logged.
fn turn(renderer: &mut CoreRenderer, page: u64, attention: Option<WirePageAttention>) -> String {
    let reply = renderer.handle_command_sync(HostToRenderer::TickFrame {
        frame_id: page,
        advance_ms: 16,
        run_raf: true,
        document_epoch: None,
        attention,
    });
    assert!(matches!(reply, RendererToHost::TickFrameResult { .. }));
    logged(renderer, page)
}

fn run(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    renderer.eval_script(page, script).expect("script");
    logged(renderer, page)
}

fn press(renderer: &mut CoreRenderer, page: u64, x: u32, y: u32) -> String {
    for event in [
        WireInputEvent::PointerDown { x, y, button: 0 },
        WireInputEvent::PointerUp { x, y, button: 0 },
    ] {
        renderer.handle_input_event(page, event).expect("press");
    }
    logged(renderer, page)
}

#[test]
fn a_page_learns_when_its_tab_goes_away_and_comes_back() {
    let (mut renderer, page) = open_with(Focused, "", "log(state())");
    assert_eq!(turn(&mut renderer, page, None), "visible,false,true;");
    assert_eq!(turn(&mut renderer, page, Some(Focused)), "");
    let away = turn(&mut renderer, page, Some(Hidden));
    assert_eq!(away, "window blur;hidden,true,falsetrue;");
    assert_eq!(turn(&mut renderer, page, Some(Hidden)), "");
    let back = turn(&mut renderer, page, Some(Focused));
    assert_eq!(back, "visible,false,truetrue;window focus true;");
}

#[test]
fn a_page_that_opens_in_the_background_is_hidden_from_its_first_script() {
    let (mut renderer, page) = open_with(Hidden, "", "log(state())");
    assert_eq!(turn(&mut renderer, page, None), "hidden,true,false;");
    let shown = turn(&mut renderer, page, Some(Visible));
    assert_eq!(shown, "visible,false,falsetrue;");
}

#[test]
fn the_focused_field_follows_the_focus_of_the_window() {
    let (mut renderer, page) = open_with(Focused, "", "");
    let gained = run(&mut renderer, page, "el('a').focus()");
    assert_eq!(gained, "focus a;focusin a;");
    let lost = turn(&mut renderer, page, Some(Visible));
    assert_eq!(lost, "blur a;focusout a;window blur;");
    let state = run(
        &mut renderer,
        page,
        "log(document.activeElement.id + state())",
    );
    assert_eq!(state, "avisible,false,false;");
    // A script can move the focus now, and the field learns it when the window has the focus.
    assert_eq!(run(&mut renderer, page, "el('b').focus()"), "");
    let back = turn(&mut renderer, page, Some(Focused));
    assert_eq!(back, "window focus true;focus b;focusin b;");
}

#[test]
fn the_window_has_the_focus_before_the_field_that_the_press_hits() {
    let (mut renderer, page) = open_with(Visible, "", "");
    assert_eq!(turn(&mut renderer, page, Some(Visible)), "");
    let focus = WireInputEvent::PageFocus { focused: true };
    renderer.handle_input_event(page, focus).expect("focus");
    let pressed = press(&mut renderer, page, 5, 20);
    assert_eq!(pressed, "window focus true;focus a;focusin a;");
    assert_eq!(turn(&mut renderer, page, Some(Focused)), "");
}

#[test]
fn an_agent_that_works_in_the_background_reaches_the_field() {
    let (mut renderer, page) = open_with(Hidden, "", "");
    let pressed = press(&mut renderer, page, 5, 20);
    assert_eq!(pressed, "focus a;focusin a;");
    assert_eq!(turn(&mut renderer, page, Some(Hidden)), "");
    let shown = turn(&mut renderer, page, Some(Focused));
    assert_eq!(shown, "visible,false,truetrue;window focus true;");
}

#[test]
fn the_focus_moves_between_the_windows_of_a_page_and_its_iframe() {
    let (mut renderer, page) = open_with(
        Focused,
        "<iframe id=frame style='display:block;border:0' srcdoc=\"<body style='margin:0;height:90px'>
         <input id=c><script>onfocus = () => parent.log('frame focus');
         onblur = () => parent.log('frame blur');
         document.addEventListener('visibilitychange',
           () => parent.log('frame ' + document.visibilityState));</script>\"></iframe>",
        "window.log = log; const inner = () => el('frame').contentDocument;
         const both = () => log(document.hasFocus() + ' ' + inner().hasFocus());",
    );
    turn(&mut renderer, page, None);
    assert_eq!(run(&mut renderer, page, "both()"), "true false;");
    let entered = run(&mut renderer, page, "inner().getElementById('c').focus()");
    assert_eq!(entered, "window blur;frame focus;");
    assert_eq!(run(&mut renderer, page, "both()"), "true true;");
    let hidden = turn(&mut renderer, page, Some(Hidden));
    assert_eq!(hidden, "frame blur;hidden,true,falsetrue;frame hidden;");
    let shown = turn(&mut renderer, page, Some(Focused));
    assert_eq!(shown, "visible,false,truetrue;frame visible;frame focus;");
    let left = press(&mut renderer, page, 5, 20);
    assert_eq!(left, "frame blur;window focus true;focus a;focusin a;");
}

#[test]
fn an_iframe_of_another_process_takes_the_window_focus_but_not_has_focus() {
    let (mut renderer, page) = open_with(Focused, "", "");
    turn(&mut renderer, page, None);
    let left = turn(&mut renderer, page, Some(FocusInFrame(900)));
    assert_eq!(left, "window blur;");
    let state = run(&mut renderer, page, "log(state())");
    assert_eq!(state, "visible,false,true;");
}

#[test]
fn a_parsed_document_is_hidden_and_without_focus() {
    let script = "log(state(new DOMParser().parseFromString('<p>', 'text/html')));
        log(typeof document.onvisibilitychange);
        document.onvisibilitychange = () => log('handler');";
    let (mut renderer, page) = open_with(Focused, "", script);
    let first = turn(&mut renderer, page, None);
    assert_eq!(first, "hidden,true,false;object;");
    let away = turn(&mut renderer, page, Some(Hidden));
    assert_eq!(away, "window blur;hidden,true,falsetrue;handler;");
}
