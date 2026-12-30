//! Tests of the keys and the caret in rich text editors.

use browsr_ipc::{RendererToHost, WireInputEvent, WireModifiers};

use crate::engine::CoreRenderer;

const STYLE: &str = "<!doctype html><style>
    body { margin: 0; font-size: 20px; line-height: 30px }
    #e, #f { color: #fff; caret-color: #f00; outline: none; padding: 0 0 0 10px; width: 200px }
    #e > * { margin: 0 }</style>";

struct Editor {
    renderer: CoreRenderer,
    page: u64,
}

impl Editor {
    /// Open an editor with `html` and put the caret after `offset` children or letters of `at`.
    fn open(html: &str, at: &str, offset: usize) -> Self {
        let page = format!(
            "{STYLE}<div id=e contenteditable>{html}</div><p id=out hidden></p><script>
             const e = document.getElementById('e');
             const log = t => {{ document.getElementById('out').textContent += t + ';'; }};
             e.focus(); getSelection().collapse({at}, {offset});</script>"
        );
        Self::open_page(&page)
    }

    fn open_page(html: &str) -> Self {
        crate::engine::dom_hooks::ensure_dom_hooks();
        let mut renderer = CoreRenderer::new();
        let reply = renderer.open_url(1, "https://a.example/", Some(html), Vec::new());
        match reply.expect("open") {
            RendererToHost::Navigated { frame_id, .. } => Self {
                renderer,
                page: frame_id,
            },
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    fn send(&mut self, event: WireInputEvent) {
        self.renderer
            .handle_input_event(self.page, event)
            .expect("input");
    }

    fn type_text(&mut self, text: &str) {
        let text = text.to_owned();
        self.send(WireInputEvent::TextInput { text });
    }

    fn key(&mut self, key: &str) {
        let key = key.to_owned();
        self.send(WireInputEvent::KeyDown { key });
    }

    /// Press `key` with the shortcut key of the system.
    fn shortcut(&mut self, key: &str, shift: bool) {
        let mac = cfg!(target_os = "macos");
        let modifiers = WireModifiers {
            ctrl: !mac,
            meta: mac,
            shift,
            ..WireModifiers::default()
        };
        self.send(WireInputEvent::Modifiers(modifiers));
        self.key(key);
        self.send(WireInputEvent::Modifiers(WireModifiers::default()));
    }

    /// Return the text that `script` gives.
    fn value(&mut self, script: &str) -> String {
        let script = format!("document.getElementById('out').textContent = {script}");
        self.renderer
            .eval_script(self.page, &script)
            .expect("script");
        let dom = self.renderer.dom(self.page).expect("dom");
        let out = dom.iter_slots().find(|n| n.attr("id") == Some("out"));
        dom.text_content(out.expect("out").slot_index)
    }

    fn html(&mut self) -> String {
        self.value("e.innerHTML")
    }

    /// Return the left, top, and height of the red caret in the picture of the page.
    fn caret(&mut self) -> Option<(usize, usize, usize)> {
        let size = {
            let frame = &self.renderer.frames[&self.page];
            (frame.viewport.width as u32, frame.viewport.height as u32)
        };
        let reply = self
            .renderer
            .capture_page(self.page, size.0, size.1, false, true);
        let RendererToHost::CaptureFrame {
            width,
            height,
            rgba,
            ..
        } = reply.expect("capture")
        else {
            panic!("no picture");
        };
        let is_red = |x: usize, y: usize| {
            let at = (y * width as usize + x) * 4;
            rgba[at] > 200 && rgba[at + 1] < 60 && rgba[at + 2] < 60
        };
        let left = (0..width as usize).find(|&x| (0..height as usize).any(|y| is_red(x, y)))?;
        let rows: Vec<usize> = (0..height as usize).filter(|&y| is_red(left, y)).collect();
        Some((left, *rows.first()?, rows.len()))
    }
}

#[test]
fn the_caret_shows_where_text_goes() {
    let mut editor = Editor::open("<p>ab</p><p><br></p>", "e.firstChild.firstChild", 0);
    let (start, top, height) = editor.caret().expect("caret at the start");
    assert_eq!(start, 10);
    assert!(top < 30 && height >= 20, "{top} {height}");
    editor.key("End");
    let (end, same_top, _) = editor.caret().expect("caret after the text");
    assert!(end > start + 10, "{end}");
    assert_eq!(same_top, top);
    editor.key("ArrowDown");
    let (left, below, _) = editor.caret().expect("caret in the empty paragraph");
    assert_eq!((left, below >= 30), (10, true));
}

#[test]
fn the_caret_shows_in_empty_editors_and_empty_lines() {
    let mut editor = Editor::open("", "e", 0);
    assert_eq!(editor.caret().map(|caret| caret.0), Some(10));
    editor.type_text("a");
    editor.key("Enter");
    let (left, top, _) = editor.caret().expect("caret in the new paragraph");
    assert_eq!((left, top >= 30), (10, true));

    let mut lines = Editor::open("a<br><br>", "e", 2);
    let (left, top, _) = lines.caret().expect("caret in the empty line");
    assert_eq!((left, top >= 30), (10, true));
}

#[test]
fn the_caret_needs_the_focus_and_no_selection() {
    let mut editor = Editor::open("text", "e.firstChild", 0);
    assert!(editor.caret().is_some());
    editor.value("(getSelection().selectAllChildren(e), '')");
    assert_eq!(editor.caret(), None);
    editor.value("(getSelection().collapse(e, 0), e.blur(), '')");
    assert_eq!(editor.caret(), None);
}

#[test]
fn a_field_in_an_iframe_shows_its_caret() {
    let mut editor = Editor::open_page(&format!(
        "{STYLE}<iframe style='border:0;width:300px;height:100px' srcdoc=\"{STYLE}
         <div id=f contenteditable>text</div>\"></iframe>"
    ));
    assert_eq!(editor.caret(), None);
    let (x, y) = (12, 15);
    editor.send(WireInputEvent::PointerDown { x, y, button: 0 });
    editor.send(WireInputEvent::PointerUp { x, y, button: 0 });
    assert!(editor.caret().is_some());
}

#[test]
fn keys_edit_the_paragraphs() {
    let mut editor = Editor::open("<p>one two</p>", "e.firstChild.firstChild", 3);
    editor.key("Enter");
    assert_eq!(editor.html(), "<p>one</p><p>&nbsp;two</p>");
    editor.key("Backspace");
    assert_eq!(editor.html(), "<p>one&nbsp;two</p>");
    editor.shortcut("Backspace", false);
    assert_eq!(editor.html(), "<p>&nbsp;two</p>");
}

#[test]
fn shortcuts_change_the_format_and_undo_it() {
    let mut editor = Editor::open("<p>one</p>", "e.firstChild.firstChild", 3);
    editor.shortcut("b", false);
    editor.type_text("two");
    assert_eq!(editor.html(), "<p>one<b>two</b></p>");
    editor.shortcut("z", false);
    assert_eq!(editor.html(), "<p>one</p>");
    editor.shortcut("z", true);
    assert_eq!(editor.html(), "<p>one<b>two</b></p>");
}

#[test]
fn a_page_can_take_over_the_editing() {
    let mut editor = Editor::open("<p>one</p>", "e.firstChild.firstChild", 3);
    editor.value(
        "(e.addEventListener('beforeinput', ev => {
            window.seen = (window.seen || '') + ev.inputType + ':' + ev.data + ';';
            ev.preventDefault();
          }), '')",
    );
    editor.type_text("x");
    editor.key("Enter");
    editor.key("Backspace");
    assert_eq!(editor.html(), "<p>one</p>");
    assert_eq!(
        editor.value("window.seen"),
        "insertText:x;insertParagraph:null;deleteContentBackward:null;"
    );
}

#[test]
fn text_beside_a_block_stays_visible() {
    let mut editor = Editor::open("", "e", 0);
    editor.type_text("one");
    editor.key("Enter");
    editor.type_text("two");
    assert_eq!(editor.html(), "one<div>two</div>");
    editor.value("(e.style.color = '#f00', e.blur(), '')");
    let (left, top, _) = editor.caret().expect("red text");
    assert!(left < 14 && top < 30, "{left} {top}");
    // The caret goes through the lines in the order of the page.
    editor.value(
        "(e.style.color = '', e.focus(), getSelection().collapse(e.lastChild.firstChild, 0), '')",
    );
    editor.key("ArrowLeft");
    editor.type_text("!");
    assert_eq!(editor.html(), "one!<div>two</div>");
}
