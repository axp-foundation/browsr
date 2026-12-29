//! Tests of what scripts see when a page scrolls.

use axp_browser_ipc::{RendererToHost, WireInputEvent};

use crate::engine::CoreRenderer;

const STYLE: &str = "<!doctype html><style>body{margin:0}
    #fixed{position:fixed;top:10px;left:0;width:50px;height:20px}
    #sticky{position:sticky;top:40px;height:20px}
    #low{position:absolute;top:1000px;left:0;width:50px;height:50px}</style>
    <p id=out></p><div id=fixed></div><div id=low></div>
    <div style='height:5000px'><div id=sticky></div></div>";

fn open(script: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "{STYLE}<script>const el = id => document.getElementById(id);
         const log = t => {{ el('out').textContent += t + ';'; }};
         const top = id => Math.round(el(id).getBoundingClientRect().top);
         {script}</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn wheel(renderer: &mut CoreRenderer, page: u64, dy: f32) {
    renderer
        .handle_input_event(page, WireInputEvent::Wheel { dx: 0.0, dy })
        .expect("wheel");
}

/// Run `script` and return what it logs.
fn log(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    let script = format!("el('out').textContent = ''; {script}");
    renderer.eval_script(page, &script).expect("script");
    out(renderer, page)
}

fn out(renderer: &CoreRenderer, page: u64) -> String {
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    dom.text_content(slot.expect("out").slot_index)
}

#[test]
fn scripts_see_the_position_after_the_user_scrolls() {
    let (mut renderer, page) = open("");
    wheel(&mut renderer, page, 300.0);
    let read = "log([scrollY, window.scrollY, pageYOffset,
                    document.documentElement.scrollTop].join());";
    assert_eq!(log(&mut renderer, page, read), "300,300,300,300;");
    let step = "scrollBy(0, 50); log(scrollY)";
    assert_eq!(log(&mut renderer, page, step), "350;");
    assert_eq!(renderer.frames[&page].viewport.scroll_y, 350.0);
    // The next turn still knows the position that a script set.
    assert_eq!(log(&mut renderer, page, read), "350,350,350,350;");
}

#[test]
fn rectangles_follow_the_scroll_position() {
    let (mut renderer, page) = open("");
    let tops = "log([top('fixed'), top('sticky'), top('low')].join());";
    let start = log(&mut renderer, page, tops);
    assert!(start.starts_with("10,"), "{start}");
    wheel(&mut renderer, page, 900.0);
    assert_eq!(log(&mut renderer, page, tops), "10,40,100;");
    let hit = "log([15, 110].map(y => document.elementFromPoint(5, y).id).join())";
    assert_eq!(log(&mut renderer, page, hit), "fixed,low;");
    wheel(&mut renderer, page, -900.0);
    assert_eq!(log(&mut renderer, page, tops), start);
}

#[test]
fn each_scroll_fires_its_events_once() {
    let (mut renderer, page) = open(
        "document.addEventListener('scroll', e => log(e.type + scrollY + (e.target === document)));
         addEventListener('scroll', () => log('window'));
         addEventListener('scrollend', () => log('end'));",
    );
    renderer.tick_frame(page, 16).expect("tick");
    assert_eq!(out(&renderer, page), "");
    wheel(&mut renderer, page, 30.0);
    wheel(&mut renderer, page, 30.0);
    renderer.tick_frame(page, 16).expect("tick");
    renderer.tick_frame(page, 16).expect("tick");
    assert_eq!(out(&renderer, page), "scroll60true;window;end;");
    assert_eq!(log(&mut renderer, page, "scrollTo(0, 5)"), "");
    renderer.tick_frame(page, 16).expect("tick");
    assert_eq!(out(&renderer, page), "scroll5true;window;end;");
}

#[test]
fn mouse_events_have_page_and_target_coordinates() {
    let (mut renderer, page) = open("");
    wheel(&mut renderer, page, 900.0);
    let read = "el('low').onclick = e => log([e.x, e.pageX, e.pageY, e.offsetX, e.offsetY].join());
                el('low').dispatchEvent(new MouseEvent('click', {clientX: 7, clientY: 120}));";
    assert_eq!(log(&mut renderer, page, read), "7,7,1020,7,20;");
}

#[test]
fn a_frame_scrolls_its_own_document() {
    let (mut renderer, page) = open(
        "const frame = document.createElement('iframe');
         frame.srcdoc = '<body><div style=height:3000px></div>';
         document.body.append(frame);",
    );
    renderer.tick_frame(page, 16).expect("tick");
    let scroll = "frame.contentWindow.scrollTo(0, 70);
                  log([frame.contentWindow.scrollY, scrollY,
                       frame.contentDocument.documentElement.scrollTop].join())";
    assert_eq!(log(&mut renderer, page, scroll), "70,0,70;");
    assert_eq!(renderer.frames[&page].viewport.scroll_y, 0.0);
}

#[test]
fn a_click_on_a_scrolled_page_puts_the_caret_at_the_letter() {
    let (mut renderer, page) = open(
        "el('low').innerHTML = '<textarea id=field style=\"font:20px monospace;width:300px;height:200px;border:0;padding:0\">one\\ntwo\\nthree</textarea>'",
    );
    wheel(&mut renderer, page, 900.0);
    let caret = |renderer: &mut CoreRenderer, x, y| {
        for event in [
            WireInputEvent::PointerDown { x, y, button: 0 },
            WireInputEvent::PointerUp { x, y, button: 0 },
        ] {
            renderer.handle_input_event(page, event).expect("click");
        }
        log(renderer, page, "log(el('field').selectionStart)")
    };
    assert_eq!(caret(&mut renderer, 1, 105), "0;");
    assert_eq!(caret(&mut renderer, 290, 105), "3;");
    assert_eq!(caret(&mut renderer, 1, 290), "8;");
}
