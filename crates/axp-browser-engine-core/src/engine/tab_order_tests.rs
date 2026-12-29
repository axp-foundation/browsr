//! Tests of the Tab key and of the arrow keys in a group of radio buttons.

use axp_browser_ipc::{
    RendererToHost, WireInputEvent, WireInputFollowUp, WireInputOutcome, WireModifiers,
};

use super::iframe_input_tests::attach_agent_doc;
use crate::engine::CoreRenderer;

pub(super) struct Page(pub(super) CoreRenderer, pub(super) u64);

impl Page {
    pub(super) fn open(body: &str) -> Self {
        let html = format!(
            "<!doctype html><style>body{{margin:0}} p{{margin:0;height:20px}}</style>
             <p id=out></p>{body}"
        );
        let mut renderer = CoreRenderer::new();
        let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
        match reply.expect("open") {
            RendererToHost::Navigated { frame_id, .. } => Self(renderer, frame_id),
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    pub(super) fn send(&mut self, event: WireInputEvent) -> WireInputOutcome {
        match self.0.handle_input_event(self.1, event).expect("input") {
            RendererToHost::InputOutcome(outcome) => outcome,
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    pub(super) fn press(&mut self, key: &str) -> WireInputOutcome {
        let key = key.to_owned();
        self.send(WireInputEvent::KeyDown { key })
    }

    pub(super) fn shift(&mut self, shift: bool) {
        let keys = WireModifiers {
            shift,
            ..WireModifiers::default()
        };
        self.send(WireInputEvent::Modifiers(keys));
    }

    pub(super) fn click(&mut self, x: u32, y: u32) {
        let button = 0;
        self.send(WireInputEvent::PointerDown { x, y, button });
        self.send(WireInputEvent::PointerUp { x, y, button });
    }

    pub(super) fn value(&mut self, script: &str) -> String {
        let script = format!("document.getElementById('out').textContent = {script}");
        self.0.eval_script(self.1, &script).expect("script");
        let dom = self.0.dom(self.1).expect("dom");
        let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
        dom.text_content(slot.expect("out").slot_index)
    }

    /// Run the timers and tasks of the page that are due.
    pub(super) fn run_tasks(&mut self) {
        for _ in 0..4 {
            self.0.tick_frame(self.1, 5).expect("tick");
        }
    }

    /// Press the Tab key `count` times. Return the IDs of the elements that got the focus.
    fn tab(&mut self, count: usize) -> String {
        let focused = "(d => { while (d.activeElement.contentDocument)
            d = d.activeElement.contentDocument; return d.activeElement.id; })(document)";
        let ids = (0..count).map(|_| {
            self.press("Tab");
            self.value(focused)
        });
        ids.collect::<Vec<_>>().join(" ")
    }
}

#[test]
fn the_tab_key_follows_the_page_and_not_the_age_of_its_elements() {
    let mut page = Page::open(
        "<button id=b>b</button><button id=c>c</button><script>
         const a = document.createElement('button'); a.id = 'a';
         document.getElementById('b').before(a);</script>",
    );
    assert_eq!(page.tab(4), "a b c a");
    page.shift(true);
    assert_eq!(page.tab(3), "c b a");
}

#[test]
fn numbers_come_first_and_what_nobody_sees_is_left_out() {
    let mut page = Page::open(
        "<button id=a>a</button><button id=x2 tabindex=2>x</button><button id=x1 tabindex=1>x</button>
         <button tabindex=-1>x</button><button disabled>x</button><button hidden>x</button>
         <div style='display:none'><button>x</button></div><button style='visibility:hidden'>x</button>
         <div style='visibility:hidden'><button id=seen style='visibility:visible'>x</button></div>
         <div inert><button>x</button></div><a>no address</a><a id=link href='/'>x</a>
         <details><summary id=sum>x</summary><button>x</button></details>
         <details open><summary id=sum2>x</summary><button id=open>x</button></details>",
    );
    assert_eq!(page.tab(8), "x1 x2 a seen link sum sum2 open");
}

#[test]
fn a_shadow_tree_takes_its_place_in_the_page() {
    let mut page = Page::open(
        "<button id=a>a</button><div id=host></div><button id=b>b</button><script>
         window.seen = '';
         const root = document.getElementById('host').attachShadow({mode: 'open'});
         root.innerHTML = '<button id=in1>1</button><button id=in2 tabindex=3>2</button>';
         root.addEventListener('focusin', e => { seen += e.target.id + ' '; });</script>",
    );
    assert_eq!(page.tab(4), "a host host b");
    assert_eq!(page.value("seen"), "in2 in1 ");
    let inner = "(root.getElementById('in1').focus(), root.activeElement.id)";
    assert_eq!(page.value(inner), "in1");
}

#[test]
fn the_tab_key_starts_where_the_user_clicked() {
    let mut page = Page::open(
        "<button id=a>a</button><p id=text>text</p><button id=b>b</button><button id=c>c</button>
         <style>button{display:block;height:20px}</style>",
    );
    page.click(5, 50);
    assert_eq!(page.value("document.activeElement.tagName"), "BODY");
    assert_eq!(page.tab(1), "b");
    page.click(5, 50);
    page.shift(true);
    assert_eq!(page.tab(1), "a");
    page.shift(false);
    // The page took the focus away. The key goes on from the last element.
    page.value("(document.activeElement.blur(), '')");
    assert_eq!(page.tab(1), "b");
}

#[test]
fn the_tab_key_starts_where_the_user_clicked_in_an_iframe() {
    let mut page = Page::open(
        "<iframe style='border:0;display:block' srcdoc=\"<style>body{margin:0}
         button,p{display:block;height:20px;margin:0}</style><button id=a>a</button><p>text</p>
         <button id=b>b</button>\"></iframe><button id=c>c</button>",
    );
    // The iframe starts at 20, and the text in it at 20.
    page.click(5, 50);
    assert_eq!(page.tab(2), "b c");
    page.click(5, 50);
    page.shift(true);
    assert_eq!(page.tab(1), "a");
}

#[test]
fn a_group_of_radio_buttons_is_one_stop_and_has_arrow_keys() {
    let mut page = Page::open(
        "<button id=a>a</button><form><input type=radio name=r id=r1><input type=radio name=r id=r2>
         <input type=radio name=r id=r3 disabled><input type=radio name=r id=r4></form>
         <button id=b>b</button><script>window.log = '';
         addEventListener('change', e => { log += e.target.id + ' '; });</script>",
    );
    assert_eq!(page.tab(3), "a r1 b");
    page.shift(true);
    assert_eq!(page.tab(1), "r4");
    page.shift(false);
    let state = "[document.activeElement.id, document.querySelector(':checked')?.id].join()";
    page.press("ArrowRight");
    assert_eq!(page.value(state), "r1,r1");
    page.press("ArrowDown");
    page.press("ArrowDown");
    assert_eq!(page.value(state), "r4,r4");
    page.press("ArrowUp");
    assert_eq!(page.value(state), "r2,r2");
    assert_eq!(page.value("log"), "r1 r2 r4 r2 ");
    // The chosen button is the stop of the group.
    assert_eq!(page.tab(3), "b a r2");
}

#[test]
fn the_tab_key_goes_through_iframes() {
    let mut page = Page::open(
        "<button id=a>a</button><iframe id=f srcdoc='<button id=i1>1</button><button id=i2>2</button>'>
         </iframe><iframe id=empty srcdoc='<body id=text>text'></iframe><button id=b>b</button>",
    );
    assert_eq!(page.tab(6), "a i1 i2 text b a");
    page.shift(true);
    assert_eq!(page.tab(5), "b text i2 i1 a");
}

#[test]
fn the_tab_key_goes_through_an_iframe_of_another_origin() {
    let mut page = Page::open(
        "<button id=a>a</button><iframe id=f></iframe><button id=b>b</button><script>
         window.log = ''; ['focus', 'blur'].forEach(type => ['a', 'b'].forEach(id =>
           document.getElementById(id).addEventListener(type, () => { log += type + id + ' '; })));
         </script>",
    );
    attach_agent_doc(&mut page.0, page.1, "<body><button id=in>in</button>");
    assert_eq!(page.tab(1), "a");
    page.press("Tab");
    assert_eq!(page.value("log"), "focusa blura ");
    page.press("Tab");
    assert_eq!(page.value("document.activeElement.id"), "b");
    assert_eq!(page.value("log"), "focusa blura focusb ");
}

#[test]
fn the_browser_moves_the_focus_to_an_iframe_of_another_process() {
    let mut page = Page::open("<button id=a>a</button><iframe></iframe><button id=b>b</button>");
    let frame = page.0.frames.get_mut(&page.1).expect("page");
    let iframe = frame.dom.iter_slots().find(|n| n.tag() == Some("iframe"));
    let slot = iframe.expect("iframe").slot_index;
    let parent = frame.frame_tree.current_doc_frame_id();
    let tree = &mut frame.frame_tree;
    let (url, origin) = ("https://b.example/", "https://b.example");
    tree.attach_remote_child_frame(parent, 77, slot, "", url, origin);
    assert_eq!(page.tab(1), "a");
    let (frame_id, backward) = (77, false);
    let into = WireInputFollowUp::TabInto { frame_id, backward };
    assert_eq!(page.press("Tab").follow_up, Some(into));
    let from = Some(frame_id);
    page.send(WireInputEvent::Tab { from, backward });
    assert_eq!(page.value("document.activeElement.id"), "b");
}

#[test]
fn an_iframe_shows_its_focus_and_hover_styles() {
    let mut page = Page::open(
        "<iframe style='border:0;width:100px;height:100px' srcdoc='<style>*{margin:0;border:0}
         button{display:block;width:100px;height:50px;background:#fff}
         :focus{background:#f00} #two:hover{background:#00f}</style>
         <button id=one></button><button id=two></button>'></iframe>",
    );
    let colors = |page: &mut Page| {
        let reply = page.0.capture(page.1, 1280, 720);
        let RendererToHost::CaptureFrame { width, rgba, .. } = reply.expect("picture") else {
            panic!("no picture");
        };
        let width = width as usize;
        [(50, 45), (50, 95)].map(|(x, y): (usize, usize)| {
            let at = (y * width + x) * 4;
            [rgba[at], rgba[at + 1], rgba[at + 2]]
        })
    };
    assert_eq!(colors(&mut page), [[255; 3], [255; 3]]);
    page.press("Tab");
    assert_eq!(colors(&mut page), [[255, 0, 0], [255; 3]]);
    page.send(WireInputEvent::PointerMove { x: 50, y: 95 });
    assert_eq!(colors(&mut page), [[255, 0, 0], [0, 0, 255]]);
}
