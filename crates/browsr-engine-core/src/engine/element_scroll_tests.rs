//! Tests of elements that scroll their own content.

use browsr_ipc::{HostToRenderer, RendererToHost, WireActionOp, WireInputEvent};

use crate::engine::CoreRenderer;

const STYLE: &str = "<!doctype html><style>body{margin:0}
    #area{width:200px;height:100px;overflow:auto;border:5px solid black;padding:10px 0}
    #a{height:300px} #b{height:50px}</style><p id=out style='margin:0;height:20px'></p>";
const AREA: &str = "<div id=area><div id=a></div><div id=b></div></div>";

fn open(body: &str, script: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "{STYLE}{body}<script>const el = id => document.getElementById(id);
         const log = t => {{ el('out').textContent += t + ';'; }};
         const top_ = id => Math.round(el(id).getBoundingClientRect().top);
         {script}</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

/// Turn the wheel at `(x, y)`. Return whether something scrolled.
fn wheel_at(renderer: &mut CoreRenderer, page: u64, (x, y): (u32, u32), dy: f32) -> bool {
    renderer
        .handle_input_event(page, WireInputEvent::PointerMove { x, y })
        .expect("move");
    let reply = renderer.handle_input_event(page, WireInputEvent::Wheel { dx: 0.0, dy });
    match reply.expect("wheel") {
        RendererToHost::InputOutcome(outcome) => outcome.applied,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn log(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    let script = format!("el('out').textContent = ''; {script}");
    renderer.eval_script(page, &script).expect("script");
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    dom.text_content(slot.expect("out").slot_index)
}

const STATE: &str = "log([el('area').scrollTop, top_('b'), el('b').offsetTop, scrollY].join())";

#[test]
fn the_wheel_scrolls_the_area_under_the_pointer_first() {
    let (mut renderer, page) = open(&format!("{AREA}<div style='height:3000px'></div>"), "");
    assert_eq!(log(&mut renderer, page, STATE), "0,335,335,0;");
    assert!(wheel_at(&mut renderer, page, (50, 60), 100.0));
    assert_eq!(log(&mut renderer, page, STATE), "100,235,335,0;");
    // The content has 350 pixels and 20 of padding in a box of 120.
    wheel_at(&mut renderer, page, (50, 60), 1000.0);
    assert_eq!(log(&mut renderer, page, STATE), "250,85,335,0;");
    assert_eq!(
        log(
            &mut renderer,
            page,
            "log([el('area').scrollHeight, el('area').clientHeight,
             document.elementFromPoint(50, 100).id, document.elementFromPoint(50, 23).id].join())"
        ),
        "370,120,b,area;"
    );
    // At its end, the page around it scrolls.
    wheel_at(&mut renderer, page, (50, 60), 40.0);
    assert_eq!(log(&mut renderer, page, STATE), "250,45,335,40;");
}

#[test]
fn a_scrolled_area_shows_its_later_content() {
    let body = "<style>#a{background:#f00}#b{background:#0f0}</style>".to_owned() + AREA;
    let (mut renderer, page) = open(&body, "");
    let pixel = |renderer: &mut CoreRenderer, x: usize, y: usize| {
        let layout = renderer.layout(page).expect("layout");
        let (width, _, rgba) = crate::raster::render_layout_rgba(layout, 1280, 720);
        let at = (y * width as usize + x) * 4;
        [rgba[at], rgba[at + 1], rgba[at + 2]]
    };
    assert_eq!(pixel(&mut renderer, 50, 100), [255, 0, 0]);
    wheel_at(&mut renderer, page, (50, 60), 1000.0);
    log(&mut renderer, page, "");
    assert_eq!(pixel(&mut renderer, 50, 100), [0, 255, 0]);
}

#[test]
fn scripts_and_events_see_the_offset() {
    let (mut renderer, page) = open(
        AREA,
        "el('area').onscroll = e => log(e.type + el('area').scrollTop + e.bubbles);",
    );
    wheel_at(&mut renderer, page, (50, 60), 30.0);
    renderer.tick_frame(page, 16).expect("tick");
    assert_eq!(log(&mut renderer, page, STATE), "30,305,335,0;");
    let steps = "const area = el('area');
        area.scrollTop = 9999; log(area.scrollTop); area.scrollTop = -5; log(area.scrollTop);
        area.scrollBy(0, 20); log(top_('b')); el('b').scrollTop = 9; log(el('b').scrollTop);
        el('b').scrollIntoView({block: 'end'}); log(area.scrollTop + ' ' + scrollY);
        el('a').style.height = '100px'; log(area.scrollTop);";
    assert_eq!(log(&mut renderer, page, steps), "250;0;315;0;240 0;50;");
}

#[test]
fn a_header_sticks_inside_its_area() {
    let (mut renderer, page) = open(
        "<div id=area style='padding:0'><div id=b style='position:sticky;top:0'></div>
         <div id=a></div></div>",
        "",
    );
    wheel_at(&mut renderer, page, (50, 60), 60.0);
    assert_eq!(
        log(&mut renderer, page, "log([top_('b'), top_('a')].join())"),
        "25,15;"
    );
}

#[test]
fn content_that_an_area_hides_does_not_scroll_the_page() {
    let (mut renderer, page) = open(AREA, "");
    wheel_at(&mut renderer, page, (50, 60), 1000.0);
    assert!(!wheel_at(&mut renderer, page, (50, 60), 1000.0));
    assert_eq!(log(&mut renderer, page, "log(scrollY)"), "0;");
}

#[test]
fn a_page_with_hidden_overflow_scrolls_by_scripts_only() {
    let (mut renderer, page) = open(
        "<style>body{overflow:hidden}</style><div style='height:3000px'></div>",
        "",
    );
    assert!(!wheel_at(&mut renderer, page, (50, 60), 100.0));
    assert_eq!(
        log(&mut renderer, page, "scrollTo(0, 70); log(scrollY)"),
        "70;"
    );
}

#[test]
fn keys_scroll_the_area_of_the_focused_element() {
    let (mut renderer, page) = open(
        "<div id=area><div id=a tabindex=0></div><div id=b></div></div>",
        "el('a').focus({preventScroll: true});",
    );
    let mut press = |key: &str| {
        let event = WireInputEvent::KeyDown {
            key: key.to_owned(),
        };
        renderer.handle_input_event(page, event).expect("key");
        log(&mut renderer, page, "log(el('area').scrollTop)")
    };
    assert_eq!(press("ArrowDown"), "40;");
    assert_eq!(press("PageDown"), "145;");
    assert_eq!(press("End"), "250;");
    assert_eq!(press("Home"), "0;");
}

#[test]
fn an_agent_scrolls_the_area_around_its_element() {
    let (mut renderer, page) = open(AREA, "");
    let (origin_id, document_epoch) = {
        let frame = &renderer.frames[&page];
        (frame.origin_id, frame.document_epoch)
    };
    let dom = renderer.dom(page).expect("dom");
    let node = dom.iter_slots().find(|node| node.attr("id") == Some("a"));
    let (slot_index, slot_generation) = node.map(|n| (n.slot_index, n.generation)).expect("a");
    let act = HostToRenderer::Act {
        frame_id: page,
        origin_id,
        document_epoch,
        control_generation: renderer.live_control_generation,
        slot_index,
        slot_generation,
        op: WireActionOp::Scroll { dx: 0.0, dy: 70.0 },
    };
    match renderer.handle_command_sync(act) {
        RendererToHost::ActionOutcome {
            applied, detail, ..
        } => assert_eq!((applied, detail), (true, None)),
        other => panic!("unexpected reply: {other:?}"),
    }
    assert_eq!(log(&mut renderer, page, "log(el('area').scrollTop)"), "70;");
}

#[test]
fn an_area_inside_a_frame_scrolls() {
    let (mut renderer, page) = open(
        "<iframe id=f style='border:0;width:300px;height:200px'></iframe>",
        "el('f').srcdoc = '<body style=margin:0><div id=area style=\"height:100px;overflow:auto\">'
             + '<div style=height:400px></div></div>';",
    );
    for _ in 0..2 {
        renderer.tick_frame(page, 16).expect("tick");
    }
    assert!(wheel_at(&mut renderer, page, (50, 60), 80.0));
    let inner = "log(el('f').contentDocument.getElementById('area').scrollTop)";
    assert_eq!(log(&mut renderer, page, inner), "80;");
}

#[test]
fn scripts_get_the_wheel_and_can_stop_the_scroll() {
    let (mut renderer, page) = open(
        AREA,
        "let stop = false;
         el('area').addEventListener('wheel', e => {
             if (stop) { e.preventDefault(); }
             log([e.constructor.name, e.target.id, e.deltaY, e.deltaMode, e.clientX, e.cancelable].join());
         });",
    );
    wheel_at(&mut renderer, page, (50, 60), 30.0);
    let read = "log(el('area').scrollTop); stop = true;";
    let dom = renderer.dom(page).expect("dom");
    let out = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    let seen = dom.text_content(out.expect("out").slot_index);
    assert_eq!(seen, "WheelEvent,a,30,0,50,true;");
    assert_eq!(log(&mut renderer, page, read), "30;");
    wheel_at(&mut renderer, page, (50, 60), 30.0);
    assert_eq!(log(&mut renderer, page, "log(el('area').scrollTop)"), "30;");
}
