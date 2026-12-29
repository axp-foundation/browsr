//! Tests of the mouse buttons, the menu of a page, and links in new tabs.

use browsr_ipc::{
    RendererToHost, WireCursor, WireEditCommand, WireInputEvent, WireInputFollowUp,
    WireInputOutcome, WireMenuTarget, WireModifiers,
};

use super::agent_pool::CrossAgentMessage;
use crate::engine::CoreRenderer;

const LEFT: u8 = 0;
const MIDDLE: u8 = 1;
const RIGHT: u8 = 2;
const BACK: u8 = 3;

/// Rows of 40 pixels: a box, a link, an image in a link, a text, and a field.
const BODY: &str = "<!doctype html><style>*{margin:0} body>*{display:block;height:40px}
    body{font:16px/40px monospace}</style><div id=box></div><a id=link href='/next?a=1'>link text</a>
    <a href='https://b.example/'><img id=img src='pic.png' width=40 height=40></a>
    <p id=text>some words here</p><input id=field value='in field'>
    <iframe id=frame style='border:0;width:300px' srcdoc=\"<body style='margin:0'>
      <a href='inside' style='display:block;height:40px'>in</a>\"></iframe>";

struct Page(CoreRenderer, u64);

impl Page {
    fn open(script: &str) -> Self {
        let html = format!(
            "{BODY}<script>window.log = []; const el = id => document.getElementById(id);
             const watch = (target, ...types) => types.forEach(type => target.addEventListener(type,
               e => log.push([e.type, e.button, e.buttons, e.detail].join())));
             {script}</script>"
        );
        let mut renderer = CoreRenderer::new();
        let reply = renderer.open_url(1, "https://a.example/dir/", Some(&html), Vec::new());
        match reply.expect("open") {
            RendererToHost::Navigated { frame_id, .. } => Self(renderer, frame_id),
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    fn send(&mut self, event: WireInputEvent) -> WireInputOutcome {
        match self.0.handle_input_event(self.1, event).expect("input") {
            RendererToHost::InputOutcome(outcome) => outcome,
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    fn down(&mut self, button: u8, (x, y): (u32, u32)) -> WireInputOutcome {
        self.send(WireInputEvent::PointerDown { x, y, button })
    }

    fn up(&mut self, button: u8, (x, y): (u32, u32)) -> WireInputOutcome {
        self.send(WireInputEvent::PointerUp { x, y, button })
    }

    fn click(&mut self, button: u8, at: (u32, u32)) -> WireInputOutcome {
        self.down(button, at);
        self.up(button, at)
    }

    fn menu(&mut self, at: (u32, u32)) -> WireMenuTarget {
        match self.down(RIGHT, at).follow_up {
            Some(WireInputFollowUp::Menu(menu)) => *menu,
            other => panic!("no menu: {other:?}"),
        }
    }

    fn eval(&mut self, script: &str) -> String {
        let script = format!("el('box').textContent = {script}");
        self.0.eval_script(self.1, &script).expect("script");
        let dom = &self.0.frames[&self.1].dom;
        let slot = dom.iter_slots().find(|node| node.attr("id") == Some("box"));
        let text = dom.text_content(slot.expect("box").slot_index);
        self.0
            .eval_script(self.1, "el('box').textContent = ''")
            .expect("script");
        text
    }

    fn log(&mut self) -> String {
        self.eval("log.splice(0).join(' ')")
    }

    /// Take the new tabs that the page asked for: `(address, behind the page)`.
    fn tabs(&mut self) -> Vec<(String, bool)> {
        let frame = self.0.frames.get_mut(&self.1).expect("page");
        std::mem::take(&mut frame.queued_agent_messages)
            .into_iter()
            .filter_map(|message| match message {
                CrossAgentMessage::Window(browsr_proto::WireWindowMessage::Open {
                    navigation,
                    in_background,
                    keep_opener,
                    ..
                }) => {
                    assert!(!keep_opener);
                    Some((navigation?.url, in_background))
                }
                _ => None,
            })
            .collect()
    }

    fn hold(&mut self, ctrl: bool, shift: bool) {
        let mac = cfg!(target_os = "macos");
        self.send(WireInputEvent::Modifiers(WireModifiers {
            ctrl: ctrl && !mac,
            meta: ctrl && mac,
            shift,
            alt: false,
        }));
    }
}

const ALL: &str = "'pointerdown','mousedown','pointermove','mousemove','pointerup','mouseup',
    'click','auxclick','contextmenu','dblclick'";

#[test]
fn a_right_press_offers_the_menu_to_the_page() {
    let mut page = Page::open(&format!("watch(el('box'), {ALL})"));
    let menu = page.menu((5, 5));
    assert_eq!((menu.x, menu.y), (5, 5));
    assert_eq!(menu.link_url.or(menu.image_url), None);
    assert_eq!(
        page.log(),
        "pointerdown,2,2,0 mousedown,2,2,1 contextmenu,2,2,0"
    );
    // The menu of the browser gets the release.
    assert!(!page.up(RIGHT, (5, 5)).applied);
    assert_eq!(page.log(), "");
}

#[test]
fn a_page_with_its_own_menu_gets_the_whole_click() {
    let script = format!(
        "watch(el('box'), {ALL}); addEventListener('contextmenu', e => e.preventDefault())"
    );
    let mut page = Page::open(&script);
    assert_eq!(page.down(RIGHT, (5, 5)).follow_up, None);
    page.up(RIGHT, (5, 5));
    assert_eq!(
        page.log(),
        "pointerdown,2,2,0 mousedown,2,2,1 contextmenu,2,2,0 pointerup,2,0,0 mouseup,2,0,1 \
         auxclick,2,0,1"
    );
}

#[test]
fn more_buttons_only_change_a_pointer_that_is_down() {
    let mut page = Page::open(&format!("watch(el('box'), {ALL})"));
    page.down(LEFT, (5, 5));
    page.down(MIDDLE, (5, 5));
    page.up(LEFT, (5, 5));
    page.up(MIDDLE, (5, 5));
    assert_eq!(
        page.log(),
        "pointerdown,0,1,0 mousedown,0,1,1 pointermove,1,5,0 mousedown,1,5,1 \
         pointermove,0,4,0 mouseup,0,4,1 click,0,4,1 pointerup,1,0,0 mouseup,1,0,1 auxclick,1,0,1"
    );
}

#[test]
fn a_canceled_pointerdown_stops_the_mouse_events() {
    let script = format!(
        "watch(el('box'), {ALL}); addEventListener('pointerdown', e => e.preventDefault())"
    );
    let mut page = Page::open(&script);
    page.down(LEFT, (5, 5));
    page.send(WireInputEvent::PointerMove { x: 6, y: 5 });
    page.up(LEFT, (6, 5));
    page.log();
    page.down(LEFT, (5, 5));
    page.send(WireInputEvent::PointerMove { x: 7, y: 5 });
    page.up(LEFT, (7, 5));
    let log = page.log();
    assert!(!log.contains("mouse"), "{log}");
    assert!(log.contains("pointerup,0,0,0 click,0,0"), "{log}");
}

#[test]
fn the_history_buttons_leave_the_page_unless_it_cancels() {
    let mut page = Page::open(&format!("watch(el('box'), {ALL})"));
    let outcome = page.click(BACK, (5, 5));
    assert_eq!(outcome.follow_up, Some(WireInputFollowUp::Back));
    let outcome = page.click(BACK + 1, (5, 5));
    assert_eq!(outcome.follow_up, Some(WireInputFollowUp::Forward));
    assert!(page.log().starts_with("pointerdown,3,8,0 mousedown,3,8,1"));
    page.eval("addEventListener('mouseup', e => e.preventDefault()) || ''");
    assert_eq!(page.click(BACK, (5, 5)).follow_up, None);
    assert_eq!(page.up(BACK, (5, 5)).follow_up, None);
}

#[test]
fn a_link_opens_in_a_tab_with_the_middle_button_or_a_modifier() {
    let next = "https://a.example/next?a=1".to_owned();
    let mut page = Page::open("");
    assert_eq!(page.click(MIDDLE, (5, 45)).navigation, None);
    assert_eq!(page.tabs(), [(next.clone(), true)]);
    page.hold(true, false);
    assert_eq!(page.click(LEFT, (5, 45)).navigation, None);
    assert_eq!(page.tabs(), [(next.clone(), true)]);
    page.hold(true, true);
    page.click(LEFT, (5, 45));
    assert_eq!(page.tabs(), [(next.clone(), false)]);
    page.hold(false, false);
    let loaded = page.click(LEFT, (5, 45)).navigation.expect("navigation");
    assert_eq!(loaded.url, next);
    assert_eq!(page.tabs(), []);
}

#[test]
fn a_right_click_or_a_canceled_middle_click_opens_no_tab() {
    let mut page = Page::open("addEventListener('contextmenu', e => e.preventDefault())");
    page.hold(true, false);
    page.click(RIGHT, (5, 45));
    assert_eq!(page.tabs(), []);
    page.hold(false, false);
    page.eval("addEventListener('auxclick', e => e.preventDefault()) || ''");
    page.click(MIDDLE, (5, 45));
    assert_eq!(page.tabs(), []);
}

#[test]
fn the_menu_knows_the_link_and_the_image() {
    let mut page = Page::open("");
    let menu = page.menu((5, 45));
    assert_eq!(menu.link_url.as_deref(), Some("https://a.example/next?a=1"));
    assert_eq!(menu.image_url, None);
    let menu = page.menu((5, 85));
    assert_eq!(menu.link_url.as_deref(), Some("https://b.example/"));
    let image = Some("https://a.example/dir/pic.png");
    assert_eq!(menu.image_url.as_deref(), image);
    let menu = page.menu((5, 205));
    assert_eq!(
        menu.link_url.as_deref(),
        Some("https://a.example/dir/inside")
    );
    assert_eq!((menu.x, menu.y), (5, 205));
}

#[test]
fn a_right_press_keeps_the_selection_under_it() {
    let mut page = Page::open("getSelection().selectAllChildren(el('text'))");
    let menu = page.menu((15, 140));
    assert_eq!(menu.selected_text, "some words here");
    assert_eq!(page.eval("getSelection().toString()"), "some words here");
    let copied = page.send(WireInputEvent::Edit(WireEditCommand::Copy));
    let sent = copied.copied_text.is_some()
        || page.0.frames[&page.1]
            .queued_agent_messages
            .iter()
            .any(|message| {
                matches!(message, CrossAgentMessage::Window(browsr_proto::WireWindowMessage::CopyText { text })
                if text == "some words here")
            });
    assert!(sent, "the menu copies the selection");
    let menu = page.menu((280, 45));
    assert_eq!(menu.selected_text, "");
}

#[test]
fn a_field_tells_what_its_menu_can_do() {
    let mut page = Page::open("el('field').select()");
    let menu = page.menu((10, 180));
    let field = menu.field.expect("field");
    assert_eq!(menu.selected_text, "in field");
    assert!(field.can_copy && field.can_delete && !field.can_undo);
    page.send(WireInputEvent::Edit(WireEditCommand::Delete));
    assert_eq!(page.eval("el('field').value"), "");
    let field = page.menu((10, 180)).field.expect("field");
    assert!(field.can_undo && !field.can_copy && !field.can_redo);
    page.send(WireInputEvent::Edit(WireEditCommand::Undo));
    assert_eq!(page.eval("el('field').value"), "in field");
    page.eval("el('field').type = 'password'");
    page.send(WireInputEvent::Edit(WireEditCommand::SelectAll));
    let menu = page.menu((10, 180));
    assert_eq!(menu.selected_text, "");
    assert!(!menu.field.expect("field").can_copy);
}

#[test]
fn the_menu_key_opens_the_menu_of_the_focused_element() {
    let mut page = Page::open("watch(document, 'contextmenu'); el('field').focus()");
    let key = "ContextMenu".to_owned();
    let outcome = page.send(WireInputEvent::KeyDown { key });
    let Some(WireInputFollowUp::Menu(menu)) = outcome.follow_up else {
        panic!("no menu");
    };
    assert!(menu.field.is_some() && menu.y >= 180);
    assert_eq!(page.log(), "contextmenu,0,0,0");
}

#[test]
fn the_cursor_follows_what_is_under_the_pointer() {
    let mut page = Page::open("");
    let mut at = |x, y| page.send(WireInputEvent::PointerMove { x, y }).pointer;
    assert_eq!(at(5, 5), Some(WireCursor::Default));
    assert_eq!(at(5, 60), Some(WireCursor::Pointer), "link");
    assert_eq!(at(5, 100), Some(WireCursor::Pointer), "image in a link");
    assert_eq!(at(20, 140), Some(WireCursor::Text), "text");
    assert_eq!(at(600, 140), Some(WireCursor::Default), "beside the text");
    assert_eq!(at(20, 180), Some(WireCursor::Text), "field");
    assert_eq!(at(5, 215), Some(WireCursor::Pointer), "link in an iframe");
    page.eval("el('text').style.cursor = 'grab'");
    page.eval("el('box').style.cursor = 'none'");
    let mut at = |x, y| page.send(WireInputEvent::PointerMove { x, y }).pointer;
    assert_eq!(at(20, 140), Some(WireCursor::Grab));
    assert_eq!(at(5, 5), Some(WireCursor::None));
    page.eval("el('text').style.cssText = 'user-select:none'");
    let move_to_text = WireInputEvent::PointerMove { x: 20, y: 140 };
    assert_eq!(page.send(move_to_text).pointer, Some(WireCursor::Default));
}

#[test]
fn a_release_far_from_the_press_reaches_the_page() {
    let mut page = Page::open("watch(window, 'mousedown', 'mouseup', 'click')");
    for at in [(0, 500), (300, 5), (700, 60)] {
        page.down(LEFT, (20, 140));
        page.send(WireInputEvent::PointerMove { x: at.0, y: at.1 });
        page.up(LEFT, at);
        let log = page.log();
        assert!(log.contains(" mouseup,0,0,"), "{at:?}: {log}");
    }
}

#[test]
fn the_root_element_takes_what_no_box_covers() {
    let mut page = Page::open(
        "addEventListener('mousemove', e => log.push(e.target.tagName));
         addEventListener('mousedown', e => log.push(e.target.tagName))",
    );
    page.send(WireInputEvent::PointerMove { x: 300, y: 500 });
    page.click(LEFT, (300, 500));
    page.click(MIDDLE, (300, 500));
    assert_eq!(page.log(), "HTML HTML HTML");
    let at = "[document.elementFromPoint(300, 500)?.tagName, document.elementFromPoint(-1, 5),
        document.elementFromPoint(5, 1e6),
        document.elementsFromPoint(5, 60).map(e => e.tagName)].join()";
    assert_eq!(page.eval(at), "HTML,,,A,BODY,HTML");
}

#[test]
fn a_box_in_the_center_by_a_transform_takes_the_mouse_there() {
    let mut page = Page::open(
        "const box = document.createElement('div');
         box.id = 'dialog';
         box.style.cssText = 'position:fixed;left:50%;top:50%;width:100px;height:20px;' +
           'transform:translate(-50%,-50%)';
         document.body.append(box);
         addEventListener('mousedown', e => log.push(e.target.id || e.target.tagName))",
    );
    let center = page.eval("innerWidth / 2 + ' ' + innerHeight / 2");
    let mut center = center
        .split(' ')
        .map(|n| n.parse::<f32>().expect("number") as u32);
    let (x, y) = (center.next().expect("x"), center.next().expect("y"));
    page.click(LEFT, (x - 45, y - 5));
    page.click(LEFT, (x + 60, y + 15));
    assert_eq!(page.log(), "dialog HTML");
}

#[test]
fn ctrl_and_enter_open_a_link_behind_the_page() {
    let mut page = Page::open(
        "watch(document, 'click'); el('link').focus();
         addEventListener('click', e => log.push(e.ctrlKey || e.metaKey, e.isTrusted))",
    );
    let enter = || WireInputEvent::KeyDown {
        key: "Enter".to_owned(),
    };
    page.hold(true, false);
    page.send(enter());
    assert_eq!(page.log(), "click,0,0,0 true true");
    page.hold(true, true);
    page.send(enter());
    let next = "https://a.example/next?a=1".to_owned();
    assert_eq!(page.tabs(), [(next.clone(), true), (next, false)]);
}

#[test]
fn ctrl_click_on_a_button_sends_its_form_to_a_new_tab() {
    let mut page = Page::open(
        "el('text').outerHTML = `<form id=form action=/find><input name=q value=word>
           <button id=go>go</button></form>`;
         el('go').style.cssText = 'position:fixed;left:0;top:0;width:90px;height:30px'",
    );
    page.hold(true, false);
    page.click(LEFT, (20, 15));
    let found = "https://a.example/find?q=word".to_owned();
    assert_eq!(page.tabs(), [(found, true)]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_middle_click_in_a_field_asks_for_the_text_selected_last() {
    let mut page = Page::open("");
    let selected = |outcome: WireInputOutcome| match outcome.follow_up {
        Some(WireInputFollowUp::Selected(text)) => Some(text),
        None => None,
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!(selected(page.click(LEFT, (20, 140))), None);
    assert_eq!(
        selected(page.click(LEFT, (20, 140))),
        Some("some".to_owned())
    );
    // The same selection goes out once.
    let shift = WireInputEvent::KeyDown {
        key: "Shift".to_owned(),
    };
    assert_eq!(selected(page.send(shift)), None);
    let paste = Some(WireInputFollowUp::PasteSelected);
    assert_eq!(page.click(MIDDLE, (20, 180)).follow_up, paste);
    page.send(WireInputEvent::Paste {
        text: "some".to_owned(),
        is_last: true,
    });
    assert!(page.eval("el('field').value").contains("some"));
    assert_eq!(page.click(MIDDLE, (20, 140)).follow_up, None, "plain text");
    page.eval("el('field').type = 'password'");
    page.click(LEFT, (20, 180));
    assert_eq!(
        selected(page.click(LEFT, (20, 180))),
        None,
        "a password stays"
    );
    page.eval("el('field').onauxclick = e => e.preventDefault()");
    page.eval("el('field').addEventListener('mouseup', e => e.preventDefault())");
    assert_eq!(page.click(MIDDLE, (20, 180)).follow_up, None, "canceled");
}

#[test]
fn a_selection_scrolls_while_the_pointer_rests_outside() {
    let mut page = Page::open(
        "el('box').insertAdjacentHTML('afterend', `<div id=area style='height:60px;overflow:auto'>
           ${'<p>line</p>'.repeat(20)}</div>`);
         el('frame').insertAdjacentHTML('afterend', `<div id=tall style='height:3000px'>${
           '<p>row</p>'.repeat(70)}</div>`)",
    );
    let step = |page: &mut Page, x, y| page.send(WireInputEvent::DragStep { x, y }).applied;
    let state = "[el('area').scrollTop > 0, scrollY > 0, getSelection().toString().length].join()";
    assert!(!step(&mut page, 20, 500), "no button is down");
    page.down(LEFT, (20, 60));
    assert!(!step(&mut page, 25, 70), "inside the area");
    assert!(step(&mut page, 20, 180), "below the area");
    let first = page.eval(state);
    assert!(first.starts_with("true,false,"), "{first}");
    for _ in 0..40 {
        step(&mut page, 20, 900);
    }
    let last = page.eval(state);
    assert!(last.starts_with("true,true,"), "{last}");
    page.up(LEFT, (20, 700));
    assert!(!step(&mut page, 20, 900), "the button is up");
}
