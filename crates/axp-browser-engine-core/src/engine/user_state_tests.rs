//! Tests of the focus ring and of the selectors that follow the focus and the mouse.

use axp_browser_ipc::WireInputEvent;

use super::tab_order_tests::Page;

const BUTTONS: &str = "<style>button,input{display:block;height:40px;width:200px;margin:0}
    #a:hover{width:150px} #a:hover::after{content:'x'}</style>
    <button id=a>a</button><button id=b>b</button><input id=t>";
const RING: &str = "getComputedStyle(document.activeElement).outlineStyle + ' ' \
    + document.activeElement.id + ' ' + document.activeElement.matches(':focus-visible')";

#[test]
fn the_keyboard_shows_a_focus_ring_and_the_mouse_shows_none() {
    let mut page = Page::open(BUTTONS);
    page.click(20, 40);
    assert_eq!(page.value(RING), "none a false");
    page.press("Tab");
    assert_eq!(page.value(RING), "auto b true");
    // The element keeps its ring when the mouse only moves.
    page.send(WireInputEvent::PointerMove { x: 20, y: 40 });
    assert_eq!(page.value(RING), "auto b true");
    page.click(20, 40);
    assert_eq!(page.value(RING), "none a false");
    page.press("x");
    assert_eq!(page.value(RING), "auto a true");
    // A text field shows its focus after a click too.
    page.click(20, 120);
    assert_eq!(page.value(RING), "auto t true");
}

#[test]
fn a_script_shows_the_ring_only_when_the_user_did_not_click() {
    let focus_b = "(document.getElementById('b').focus(), document.querySelector(':focus').id)";
    let mut page = Page::open(BUTTONS);
    assert_eq!(page.value(focus_b), "b");
    assert_eq!(page.value(RING), "auto b true");
    page.click(20, 40);
    assert_eq!(page.value(focus_b), "b");
    assert_eq!(page.value(RING), "none b false");
    let blur = "(document.activeElement.blur(), String(document.querySelector(':focus')))";
    assert_eq!(page.value(blur), "null");
}

#[test]
fn scripts_see_the_element_under_the_pointer() {
    let state = "['hover', 'active', 'focus-within'].map(s =>
        document.querySelectorAll('button:' + s).length).join('') + ' ' + a.offsetWidth";
    let mut page = Page::open(BUTTONS);
    assert_eq!(page.value(state), "000 200");
    page.send(WireInputEvent::PointerMove { x: 20, y: 40 });
    assert_eq!(page.value(state), "100 150");
    page.send(WireInputEvent::PointerDown {
        x: 20,
        y: 40,
        button: 0,
    });
    assert_eq!(page.value(state), "111 150");
    page.send(WireInputEvent::PointerUp {
        x: 20,
        y: 40,
        button: 0,
    });
    page.send(WireInputEvent::PointerMove { x: 20, y: 80 });
    assert_eq!(page.value(state), "101 200");
    page.send(WireInputEvent::PointerLeave);
    assert_eq!(page.value(state), "001 200");
}

#[test]
fn a_page_replaces_the_focus_ring() {
    let mut page = Page::open(
        "<style>#a:focus-visible{outline:3px dotted red} #b{outline:none}</style>
         <button id=a>a</button><button id=b>b</button>",
    );
    page.press("Tab");
    assert_eq!(page.value(RING), "dotted a true");
    page.press("Tab");
    assert_eq!(page.value(RING), "none b true");
}

#[test]
fn an_iframe_has_its_own_focus_ring() {
    let mut page = Page::open("<iframe id=f srcdoc=\"<button id=i>i</button>\"></iframe>");
    page.press("Tab");
    let inside = "(d => getComputedStyle(d.activeElement).outlineStyle
        + ' ' + d.activeElement.id)(document.getElementById('f').contentDocument)";
    assert_eq!(page.value(inside), "auto i");
}

#[test]
fn only_the_focused_one_of_equal_siblings_has_a_ring() {
    let list = "<style>i{display:block;height:20px}</style>".to_owned()
        + &"<i class=x tabindex=0>x</i>".repeat(12);
    let rings = "[...document.querySelectorAll('i')]
        .map(e => getComputedStyle(e).outlineStyle === 'auto' ? 1 : 0).join('')";
    let mut page = Page::open(&list);
    assert_eq!(page.value(rings), "000000000000");
    page.press("Tab");
    assert_eq!(page.value(rings), "100000000000");
    for _ in 0..4 {
        page.press("Tab");
    }
    assert_eq!(page.value(rings), "000010000000");
}

#[test]
fn a_hovered_element_moves_what_comes_after_it() {
    let body = "<style>div{height:20px} #a:hover{height:50px} #a:hover + div{padding-left:30px}
        #b i{display:inline-block;width:10px}</style>
        <div id=a></div><div id=b><i id=i></i></div><div id=c></div>";
    let places = "['i', 'c'].map(id => document.getElementById(id).getBoundingClientRect())
        .map(r => r.left + ',' + r.top).join(' ') + ' ' + document.body.offsetHeight";
    let mut page = Page::open(body);
    let plain = page.value(places);
    page.send(WireInputEvent::PointerMove { x: 20, y: 30 });
    let hovered = page.value(places);
    let at = |text: &str| -> Vec<f64> {
        let numbers = text.split([' ', ',']).map(|n| n.parse().expect("number"));
        numbers.collect()
    };
    let moved: Vec<f64> = at(&hovered)
        .iter()
        .zip(at(&plain))
        .map(|(new, old)| new - old)
        .collect();
    assert_eq!(moved, [30.0, 30.0, 0.0, 30.0, 30.0], "{plain} / {hovered}");
    page.send(WireInputEvent::PointerLeave);
    assert_eq!(page.value(places), plain);
}

#[test]
fn a_textarea_has_its_first_text_and_its_keys_follow_the_wrapped_lines() {
    let mut page = Page::open(
        "<textarea id=t style='width:120px;height:120px;font:16px sans-serif'>\
         one two three four five six seven eight</textarea>",
    );
    assert_eq!(page.value("t.value.length"), "39");
    page.click(12, 30);
    page.press("Home");
    let caret = "t.selectionStart + '-' + t.selectionEnd";
    assert_eq!(page.value(caret), "0-0");
    page.press("ArrowDown");
    let second: usize = page.value("t.selectionStart").parse().expect("offset");
    assert!(second > 0 && second < 20, "{second}");
    page.press("End");
    let end: usize = page.value("t.selectionStart").parse().expect("offset");
    assert!(end > second && end < 39, "{end}");
    page.press("ArrowUp");
    page.press("ArrowUp");
    assert_eq!(page.value(caret), "0-0");
}

#[test]
fn a_button_grows_with_its_label() {
    let mut page = Page::open("<input id=b type=button value=a>");
    let width = |page: &mut Page| -> f32 { page.value("b.offsetWidth").parse().expect("width") };
    let before = width(&mut page);
    assert_eq!(
        page.value("(b.value = 'a much longer label', b.value)"),
        "a much longer label"
    );
    assert!(width(&mut page) > before + 40.0);
}

#[test]
fn a_textarea_scrolls_its_text_and_shows_the_caret() {
    let mut page = Page::open(
        "<textarea id=t style='width:200px;height:60px;padding:0;border:0;display:block;\
         font:16px/20px sans-serif'></textarea><script>window.scrolls = 0;
         t.addEventListener('scroll', () => window.scrolls++);
         t.value = Array.from({length: 10}, (_, i) => 'line ' + i).join('\\n');</script>",
    );
    let state = "t.scrollTop + '/' + t.scrollHeight + '/' + t.clientHeight";
    assert_eq!(page.value(state), "0/200/60");
    page.send(WireInputEvent::PointerMove { x: 20, y: 40 });
    page.send(WireInputEvent::Wheel { dx: 0.0, dy: 50.0 });
    assert_eq!(page.value(state), "50/200/60");
    page.run_tasks();
    assert_eq!(page.value("window.scrolls"), "1");
    // A click hits the line that the user sees there: line 3 starts at 60 of the text.
    page.click(1, 35);
    assert_eq!(page.value("t.selectionStart"), "21");
    page.press("ArrowUp");
    assert_eq!(page.value(state), "40/200/60");
    page.press("PageDown");
    page.press("PageDown");
    assert_eq!(page.value("t.selectionStart"), "42");
    assert_eq!(page.value(state), "80/200/60");
    page.press("Enter");
    page.send(WireInputEvent::TextInput {
        text: "x".to_owned(),
    });
    assert_eq!(page.value(state), "100/220/60");
    // A script empties the field, so nothing scrolls.
    assert_eq!(page.value("(t.value = '', 0)"), "0");
    assert_eq!(page.value(state), "0/60/60");
}

#[test]
fn a_textarea_grows_with_its_text_when_a_script_asks_for_it() {
    let mut page = Page::open(
        "<textarea id=t rows=1 style='width:100px;padding:5px;border:0;display:block;\
         overflow:hidden;font:16px/20px sans-serif'></textarea><script>
         t.addEventListener('input', () => {
             t.style.height = 'auto'; t.style.height = (t.scrollHeight - 10) + 'px'; });</script>",
    );
    page.click(20, 35);
    for (typed, height) in [("a", "30"), ("\n", "50"), ("wide words that wrap", "70")] {
        let text = typed.to_owned();
        if typed == "\n" {
            page.press("Enter");
        } else {
            page.send(WireInputEvent::TextInput { text });
        }
        assert_eq!(
            page.value("t.offsetHeight + '/' + t.scrollTop"),
            format!("{height}/0")
        );
    }
}
