//! Tests of modal dialogs and popovers: focus, clicks, the Escape key, and events.

use super::tab_order_tests::Page;

const DIALOG: &str = "<style>button{display:block;height:20px;width:100px;margin:0}</style>
    <button id=out1>x</button>
    <dialog id=d><div hidden><button>x</button></div><button id=in1>x</button><button id=in2>x</button></dialog>
    <button id=out2>x</button><script>window.log = [];
    for (const type of ['beforetoggle','toggle','cancel','close','click'])
      document.getElementById('d').addEventListener(type, e =>
        log.push(type + (e.newState ? ':' + e.newState : '') + (e.target.id == 'd' ? '' : '-in')));
    const el = id => document.getElementById(id);</script>";
const FOCUS: &str = "document.activeElement.id || document.activeElement.tagName";
/// Call that runs the waiting tasks of the page.
const LOG: &str = "log.splice(0).join(' ')";

fn dialog() -> Page {
    let mut page = Page::open(DIALOG);
    page.value("(el('out2').focus(), el('d').showModal(), '')");
    page
}

#[test]
fn a_modal_dialog_keeps_the_focus_and_the_mouse() {
    let mut page = dialog();
    assert_eq!(page.value(FOCUS), "in1");
    assert_eq!(page.value("String(el('d').matches(':modal'))"), "true");
    // The Tab key stays inside, and nothing outside takes the focus.
    page.press("Tab");
    assert_eq!(page.value(FOCUS), "in2");
    assert_eq!(page.value(&format!("(el('out1').focus(), {FOCUS})")), "in2");
    page.run_tasks();
    page.value(LOG);
    page.value("(el('out1').onclick = () => log.push('out1'), '')");
    page.click(5, 30);
    assert_eq!(page.value(LOG), "click");
    page.value("(el('d').close('yes'), '')");
    assert_eq!(page.value(FOCUS), "out2");
    assert_eq!(page.value("el('d').returnValue"), "yes");
    page.click(5, 30);
    assert_eq!(page.value("log.filter(x => x == 'out1').join()"), "out1");
}

#[test]
fn a_dialog_stands_in_the_middle_above_everything() {
    let mut page = dialog();
    let inside = "(r => [r.left + r.right == innerWidth, r.top + r.bottom == innerHeight,
        r.width < 200, getComputedStyle(el('d')).position].join())(el('d').getBoundingClientRect())";
    assert_eq!(page.value(inside), "true,true,true,fixed");
    // A box around it neither moves nor clips it.
    page.value(
        "(() => { const b = document.createElement('div'); el('d').close();
         b.style = 'transform:translateX(50px);overflow:hidden;height:5px;width:5px;z-index:9';
         document.body.append(b); b.append(el('d')); el('d').style.position = 'fixed';
         el('d').showModal(); return ''; })()",
    );
    assert_eq!(page.value(inside), "true,true,true,fixed");
    page.value("(el('d').style.position = 'relative', '')");
    assert_eq!(page.value("getComputedStyle(el('d')).position"), "absolute");
}

#[test]
fn escape_asks_the_page_once_and_then_closes() {
    let mut page = dialog();
    page.run_tasks();
    assert_eq!(page.value(LOG), "beforetoggle:open toggle:open");
    page.press("Escape");
    page.run_tasks();
    let closed = "cancel beforetoggle:closed toggle:closed close";
    assert_eq!(page.value(LOG), closed);
    assert_eq!(page.value(FOCUS), "out2");
    page.value("(el('d').oncancel = e => e.preventDefault(), el('d').showModal(), '')");
    page.press("x");
    page.press("Escape");
    assert_eq!(page.value("String(el('d').open)"), "true");
    page.press("Escape");
    assert_eq!(page.value("String(el('d').open)"), "false");
    page.value("(el('d').closedBy = 'none', el('d').showModal(), '')");
    page.press("Escape");
    assert_eq!(page.value("String(el('d').open)"), "true");
}

#[test]
fn a_click_outside_closes_only_a_dialog_that_allows_it() {
    let mut page = dialog();
    page.click(5, 5);
    assert_eq!(page.value("String(el('d').open)"), "true");
    page.value("(el('d').closedBy = 'any', '')");
    let middle = "(r => (r.top + 3) + ' ' + (r.left + 5))(el('d').getBoundingClientRect())";
    let at = page.value(middle);
    let mut at = at.split(' ').map(|n| n.parse::<f32>().unwrap() as u32);
    let (y, x) = (at.next().unwrap(), at.next().unwrap());
    page.click(x, y);
    assert_eq!(page.value("String(el('d').open)"), "true");
    page.click(5, 5);
    assert_eq!(page.value("String(el('d').open)"), "false");
}

#[test]
fn wrong_calls_throw_and_right_ones_do_nothing_twice() {
    let mut page = Page::open(DIALOG);
    let name = "f => { try { f(); return 'ok'; } catch (e) { return e.name; } }";
    let calls = format!(
        "(t => [t(() => document.createElement('dialog').showModal()),
         (el('d').show(), t(() => el('d').show())), t(() => el('d').showModal()),
         String(el('d').matches(':modal')), (el('d').close(), t(() => el('d').close())),
         t(() => el('d').showModal()), t(() => el('d').show())].join())({name})"
    );
    let expected = "InvalidStateError,ok,InvalidStateError,false,ok,ok,InvalidStateError";
    assert_eq!(page.value(&calls), expected);
    // A dialog that leaves the page blocks nothing.
    page.value("(el('d').remove(), el('out1').focus(), '')");
    assert_eq!(page.value(FOCUS), "out1");
}

const POPOVERS: &str = "<style>button{display:block;height:20px;width:100px;margin:0}
    [popover]{margin:0;inset:auto;top:100px;left:0;height:60px;width:200px;border:0;padding:0}</style>
    <button id=menu popovertarget=a>x</button>
    <div id=a popover><button id=more popovertarget=b>x</button></div>
    <div id=b popover style='top:200px'>x</div>
    <div id=m popover=manual style='top:300px'>x</div>
    <button id=cmd commandfor=d command=show-modal>x</button>
    <dialog id=d>x<button id=shut commandfor=d command=close value=v>x</button></dialog>
    <script>const el = id => document.getElementById(id);</script>";
const OPEN: &str = "[...document.querySelectorAll(':popover-open')].map(e => e.id).join('')";

#[test]
fn buttons_open_popovers_and_clicks_elsewhere_close_them() {
    let mut page = Page::open(POPOVERS);
    page.value("(el('m').showPopover(), '')");
    page.click(5, 30);
    assert_eq!(page.value(OPEN), "am");
    page.click(5, 110);
    assert_eq!(page.value(OPEN), "abm");
    // A click inside the first one closes the second one.
    page.click(150, 150);
    assert_eq!(page.value(OPEN), "am");
    page.click(5, 30);
    assert_eq!(page.value(OPEN), "m");
    page.click(5, 30);
    page.click(5, 110);
    page.press("Escape");
    assert_eq!(page.value(OPEN), "am");
    page.click(300, 400);
    assert_eq!(page.value(OPEN), "m");
}

#[test]
fn commands_open_and_close_a_dialog_without_a_script() {
    let mut page = Page::open(POPOVERS);
    page.value("(el('a').showPopover(), '')");
    page.click(5, 50);
    assert_eq!(page.value("String(el('d').matches(':modal'))"), "true");
    assert_eq!(page.value(OPEN), "");
    assert_eq!(page.value(FOCUS), "shut");
    page.press("Enter");
    assert_eq!(page.value("el('d').open + el('d').returnValue"), "falsev");
    let links = "[el('cmd').commandForElement.id, el('cmd').command,
        el('menu').popoverTargetElement.id, el('menu').popoverTargetAction].join()";
    assert_eq!(page.value(links), "d,show-modal,a,toggle");
}

#[test]
fn an_inert_element_lets_the_mouse_through() {
    let mut page = Page::open(
        "<div id=back style='height:100px' onclick='window.hit = event.target.id'>
         <div id=front inert style='height:50px'>x</div></div>",
    );
    page.click(5, 40);
    assert_eq!(page.value("String(window.hit)"), "back");
}

#[test]
fn a_box_is_as_wide_as_its_widest_child() {
    let boxes = [
        "<div id=B>some text<button>x</button></div>",
        "<div id=B><button>x</button></div>",
        "<div id=B>some text<i>x</i></div>",
        "<div id=B><i>x</i></div>",
        "<div id=B style='position:absolute'>some text<button>x</button></div>",
        "<div id=B style='position:fixed;left:0;right:0;margin:auto'>some text<button>x</button></div>",
        "<div id=B style='position:fixed;left:0;right:0;margin:auto'>some text<i>x</i></div>",
        "<div id=B style='position:fixed;left:0;right:0;margin:auto'><button>x</button></div>",
    ];
    let widths = boxes.map(|html| {
        let mut page = Page::open(&format!(
            "<style>button,i{{display:block;width:200px;margin:0}} #B{{width:fit-content}}</style>{html}"
        ));
        page.value("B.offsetWidth + ''")
    });
    assert_eq!(widths, [(); 8].map(|()| "200"));
}
