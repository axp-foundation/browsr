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
