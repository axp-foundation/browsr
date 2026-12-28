//! Tests of the focus and of agent actions on elements that are out of view.

use axp_browser_ipc::{RendererToHost, WireActionOp, WireInputEvent};

use super::iframe_input_tests::attach_agent_doc;
use crate::engine::CoreRenderer;

const HEAD: &str = "<!doctype html><style>body{margin:0} p{margin:0;height:20px}
    #area{width:200px;height:100px;overflow:auto;position:relative}
    #fill{height:400px} button{display:block;height:20px;padding:0;border:0}
    iframe{display:block;border:0;width:200px;height:100px}</style><p id=out></p>";
const AREA: &str =
    "<div id=area><button id=a>a</button><div id=fill></div><button id=b>b</button></div>";
const STATE: &str = "[el('area').scrollTop, scrollY].join()";

fn open(body: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "{HEAD}{body}<script>const el = id => document.getElementById(id); let clicks = 0;
         addEventListener('click', e => {{ clicks += 1; last = [e.clientX, e.clientY]; }});
         let last;</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn value(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    let script = format!("el('out').textContent = {script}");
    renderer.eval_script(page, &script).expect("script");
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    dom.text_content(slot.expect("out").slot_index)
}

fn press(renderer: &mut CoreRenderer, page: u64, key: &str) {
    let key = key.to_owned();
    renderer
        .handle_input_event(page, WireInputEvent::KeyDown { key })
        .expect("key");
}

/// Act on the element `id`. Return whether it worked, and the detail.
fn act(
    renderer: &mut CoreRenderer,
    page: u64,
    id: &str,
    op: WireActionOp,
) -> (bool, Option<String>) {
    let frame = renderer.frames.get(&page).expect("page");
    let node = frame.dom.iter_slots().find(|n| n.attr("id") == Some(id));
    let (slot, generation) = node.map(|n| (n.slot_index, n.generation)).expect("node");
    let (origin, epoch) = (frame.origin_id, frame.document_epoch);
    let control = renderer.live_control_generation;
    let reply = renderer.act(page, origin, epoch, control, slot, generation, op);
    match reply.expect("act") {
        RendererToHost::ActionOutcome {
            applied, detail, ..
        } => (applied, detail),
        other => panic!("unexpected reply: {other:?}"),
    }
}

#[test]
fn a_script_focus_shows_the_element() {
    let (mut renderer, page) = open(&format!("{AREA}<p style='height:3000px'></p>"));
    let script = |renderer: &mut CoreRenderer, code: &str| value(renderer, page, code);
    let quiet = format!("(el('b').focus({{preventScroll: true}}), {STATE})");
    assert_eq!(script(&mut renderer, &quiet), "0,0");
    // It already has the focus, and it still comes into view.
    let shown = format!("(el('b').focus(), {STATE})");
    assert_eq!(script(&mut renderer, &shown), "340,0");
    // It is in view now, so nothing moves.
    script(&mut renderer, "(el('area').scrollTop = 330, '')");
    assert_eq!(script(&mut renderer, &shown), "340,0");
    let body = "(document.body.tabIndex = 0, scrollTo(0, 7), document.body.focus(), scrollY)";
    assert_eq!(script(&mut renderer, body), "7");
}

#[test]
fn the_tab_key_brings_the_next_field_into_view() {
    let body = format!(
        "{AREA}<p style='height:3000px'></p><button id=c>c</button>
         <button id=d style='position:fixed;top:900px'>d</button><p style='height:2000px'></p>"
    );
    let (mut renderer, page) = open(&body);
    press(&mut renderer, page, "Tab");
    assert_eq!(value(&mut renderer, page, STATE), "0,0");
    press(&mut renderer, page, "Tab");
    assert_eq!(value(&mut renderer, page, STATE), "340,0");
    press(&mut renderer, page, "Tab");
    // The center of the button is in the center of the window.
    let at = "[document.activeElement.id, Math.round(el('c').getBoundingClientRect().top)].join()";
    assert_eq!(value(&mut renderer, page, at), "c,350");
    let before = value(&mut renderer, page, "scrollY");
    press(&mut renderer, page, "Tab");
    assert_eq!(value(&mut renderer, page, "document.activeElement.id"), "d");
    assert_eq!(value(&mut renderer, page, "scrollY"), before);
}

#[test]
fn an_agent_clicks_what_was_out_of_view() {
    let body = format!("<p style='height:2000px'></p>{AREA}<p style='height:2000px'></p>");
    let (mut renderer, page) = open(&body);
    let clicked = act(&mut renderer, page, "b", WireActionOp::Activate);
    assert_eq!(clicked, (true, None));
    let place = "[clicks, el('area').scrollTop, last[1] > 0 && last[1] < innerHeight].join()";
    assert_eq!(value(&mut renderer, page, place), "1,340,true");
}

#[test]
fn an_agent_reaches_a_row_under_a_sticky_header() {
    let head = "<b style='position:sticky;top:0;display:block;height:30px;background:red'>h</b>";
    let area = AREA.replace("<button id=a>", &format!("{head}<button id=a>"));
    let more = area.replace(
        "<button id=b>",
        "<button id=m>m</button><p style='height:300px'></p><button id=b>",
    );
    let (mut renderer, page) = open(&more);
    // The header covers the row at the top of the area.
    value(&mut renderer, page, "(el('area').scrollTop = 450, '')");
    let clicked = act(&mut renderer, page, "m", WireActionOp::Activate);
    assert_eq!(clicked, (true, None));
    assert_eq!(value(&mut renderer, page, "clicks"), "1");
}

#[test]
fn a_covered_element_leaves_the_page_where_it_was() {
    let cover = "<div style='position:fixed;top:0;left:0;width:100%;height:100%'></div>";
    let (mut renderer, page) = open(&format!("{AREA}<p style='height:3000px'></p>{cover}"));
    value(
        &mut renderer,
        page,
        "(el('area').scrollTop = 330, scrollTo(0, 5), '')",
    );
    let (is_clicked, detail) = act(&mut renderer, page, "b", WireActionOp::Activate);
    assert!(!is_clicked);
    assert_eq!(
        detail.as_deref(),
        Some("target occluded by another element")
    );
    assert_eq!(value(&mut renderer, page, STATE), "340,5");
}

#[test]
fn a_focus_in_an_iframe_scrolls_the_page_around_it() {
    let (mut renderer, page) =
        open("<p style='height:3000px'></p><iframe></iframe><p style='height:3000px'></p>");
    let (_, child) = attach_agent_doc(
        &mut renderer,
        page,
        "<style>body{margin:0}</style><div style='height:500px'></div><input id=i autofocus>",
    );
    let frame = renderer.frames.get_mut(&page).expect("page");
    let found = super::child_frames::child_by_frame(frame, child).expect("child");
    let (dom, _) = super::child_frames::child_view(frame, &found).expect("view");
    let field = dom.iter_slots().find(|n| n.attr("id") == Some("i"));
    let (slot, generation) = field.map(|n| (n.slot_index, n.generation)).expect("field");
    let element = super::input_context::ElementRef {
        child: Some(found.clone()),
        slot,
        generation,
    };
    assert!(super::reveal::reveal(frame, &element));
    let (_, scroll) = super::child_frames::child_view(frame, &found).expect("view");
    assert!(scroll.1 > 400.0, "{scroll:?}");
    let top = frame.viewport.scroll_y;
    assert!((2500.0..3020.0).contains(&top), "{top}");
    // Everything is in view now.
    assert!(!super::reveal::reveal(frame, &element));
}
