//! Tests of editing with `execCommand`, which uses the same functions as the keys.

use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::realm::FrameJsRealm;

/// Run `script` in an editor. `[` and `]` in `html` are the ends of the selection, `|` the caret.
///
/// Return the HTML of the editor after it, with the same marks.
fn edit_in(attributes: &str, html: &str, script: &str) -> String {
    let page = format!("<body><div id=e {attributes}>{html}</div><p id=log></p></body>");
    let mut dom = parse_html_chunked(&page);
    let cache = crate::js::FetchCacheMap::default();
    let before = "const e = document.getElementById('e');
        const run = (name, value) => document.execCommand(name, false, value);
        {
          const range = document.createRange();
          const walker = document.createTreeWalker(e, NodeFilter.SHOW_TEXT);
          const nodes = []; while (walker.nextNode()) nodes.push(walker.currentNode);
          for (const node of nodes) for (const mark of ['[', ']', '|']) {
            let at = node.data.indexOf(mark);
            if (at < 0) continue;
            node.deleteData(at, 1);
            let where = node;
            if (!node.data) {
              at = [...node.parentNode.childNodes].indexOf(node);
              where = node.parentNode; node.remove();
            }
            if (mark !== ']') range.setStart(where, at);
            if (mark !== '[') range.setEnd(where, at);
          }
          getSelection().removeAllRanges(); getSelection().addRange(range);
        }";
    let after = "{
          const s = getSelection().getRangeAt(0);
          const mark = (node, at, text) => {
            if (node.nodeType === 3) node.insertData(at, text);
            else node.insertBefore(document.createTextNode(text), node.childNodes[at] || null);
          };
          const same = s.collapsed;
          const [a, i, b, j] = [s.startContainer, s.startOffset, s.endContainer, s.endOffset];
          if (same) mark(a, i, '|'); else { mark(b, j, ']'); mark(a, i, '['); }
          document.getElementById('log').textContent = e.innerHTML;
        }";
    let mut realm = FrameJsRealm::new(1);
    for script in [before, script, after] {
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("script");
    }
    let log = dom.iter_slots().find(|n| n.attr("id") == Some("log"));
    let text = dom.text_content(log.expect("log").slot_index);
    text.replace('\u{a0}', "_")
        .replace("&nbsp;", "_")
        .replace("<br></br>", "<br>")
}

fn edit(html: &str, script: &str) -> String {
    edit_in("contenteditable", html, script)
}

#[test]
fn text_goes_to_the_caret() {
    assert_eq!(edit("a|c", "run('insertText', 'b')"), "ab|c");
    assert_eq!(edit("a[xx]c", "run('insertText', 'b')"), "ab|c");
    assert_eq!(
        edit("<div>|<br></div>", "run('insertText', 'b')"),
        "<div>b|</div>"
    );
    assert_eq!(edit("<b>a|</b>c", "run('insertText', 'b')"), "<b>ab|</b>c");
    assert_eq!(edit("a|", "run('insertText', ' ')"), "a_|");
    assert_eq!(
        edit("a|", "run('insertText', ' ');run('insertText', 'b')"),
        "a b|"
    );
}

#[test]
fn delete_removes_one_visible_character() {
    assert_eq!(edit("ab|c", "run('delete')"), "a|c");
    assert_eq!(edit("a|bc", "run('forwardDelete')"), "a|c");
    assert_eq!(edit("e👩‍👩‍👧|", "run('delete')"), "e|");
    assert_eq!(edit("a<b>b|</b>c", "run('delete')"), "a|c");
    assert_eq!(edit("a<b>b</b>|c", "run('delete')"), "a|c");
    assert_eq!(edit("a<br>|b", "run('delete')"), "a|b");
    assert_eq!(edit("a<img>|b", "run('delete')"), "a|b");
    assert_eq!(edit("<div>a|</div>", "run('delete')"), "<div>|<br></div>");
}

#[test]
fn delete_joins_paragraphs() {
    let joined = "<p>a|b</p>";
    assert_eq!(edit("<p>a</p><p>|b</p>", "run('delete')"), joined);
    assert_eq!(edit("<p>a|</p><p>b</p>", "run('forwardDelete')"), joined);
    assert_eq!(
        edit("<p>a[x</p><p>y</p><p>z]b</p>", "run('delete')"),
        joined
    );
    assert_eq!(edit("a<div>|b</div>", "run('delete')"), "a|b");
    assert_eq!(edit("<div>a</div>|b", "run('delete')"), "<div>a|b</div>");
    assert_eq!(edit("<p>a</p><p>|<br></p>", "run('delete')"), "<p>a|</p>");
    assert_eq!(
        edit("<ul><li>a</li><li>|b</li></ul>", "run('delete')"),
        "<ul><li>a|b</li></ul>"
    );
}

#[test]
fn enter_starts_a_paragraph() {
    let enter = "run('insertParagraph')";
    assert_eq!(edit("<p>a|b</p>", enter), "<p>a</p><p>|b</p>");
    assert_eq!(edit("<p>a|</p>", enter), "<p>a</p><p>|<br></p>");
    assert_eq!(edit("<p>|a</p>", enter), "<p><br></p><p>|a</p>");
    assert_eq!(edit("a|b", enter), "a<div>|b</div>");
    assert_eq!(edit("a|", enter), "a<div>|<br></div>");
    assert_eq!(edit("<h1>a|</h1>", enter), "<h1>a</h1><div>|<br></div>");
    assert_eq!(
        edit("<p>a<b>b|c</b></p>", enter),
        "<p>a<b>b</b></p><p><b>|c</b></p>"
    );
    assert_eq!(
        edit("<ul><li>a|</li></ul>", enter),
        "<ul><li>a</li><li>|<br></li></ul>"
    );
    assert_eq!(
        edit("<ul><li>a</li><li>|<br></li></ul>", enter),
        "<ul><li>a</li></ul><div>|<br></div>"
    );
    assert_eq!(
        edit(
            "<div>a|</div>",
            "run('insertParagraph');run('insertText', 'b')"
        ),
        "<div>a</div><div>b|</div>"
    );
}

#[test]
fn a_line_break_stays_in_the_paragraph() {
    let line = "run('insertLineBreak')";
    assert_eq!(edit("<p>a|b</p>", line), "<p>a<br>|b</p>");
    assert_eq!(edit("<p>a|</p>", line), "<p>a<br>|<br></p>");
    assert_eq!(
        edit("<p>a|</p>", "run('insertLineBreak');run('insertText', 'b')"),
        "<p>a<br>b|</p>"
    );
}

#[test]
fn plain_text_elements_get_no_new_elements() {
    let plain = |html, script| {
        let attributes = "contenteditable=plaintext-only style='white-space: pre-wrap'";
        edit_in(attributes, html, script)
    };
    assert_eq!(plain("a|b", "run('insertParagraph')"), "a\n|b");
    assert_eq!(plain("a|", "run('insertParagraph')"), "a\n|\n");
    assert_eq!(plain("a|", "run('insertText', '  ')"), "a  |");
    assert_eq!(plain("[a]", "run('bold')"), "[a]");
}

#[test]
fn html_goes_to_the_caret() {
    assert_eq!(edit("a|b", "run('insertHTML', '<i>x</i>')"), "a<i>x|</i>b");
    assert_eq!(
        edit("<p>a|b</p>", "run('insertHTML', '<p>x</p>')"),
        "<p>a</p><p>x|</p><p>b</p>"
    );
}

#[test]
fn formats_go_on_and_off() {
    let bold = "run('bold')";
    assert_eq!(edit("a[b]c", bold), "a<b>[b]</b>c");
    assert_eq!(edit("<b>a[b]c</b>", bold), "<b>a</b>[b]<b>c</b>");
    assert_eq!(
        edit("<b>a<i>[b]c</i></b>", bold),
        "<b>a</b><i>[b]</i><b><i>c</i></b>"
    );
    assert_eq!(edit("[a<i>b</i>c]", bold), "<b>[a<i>b</i>c]</b>");
    assert_eq!(
        edit("<p>a[b</p><p>c]d</p>", bold),
        "<p>a<b>[b</b></p><p><b>c]</b>d</p>"
    );
    assert_eq!(
        edit("<span style='font-weight: bold'>[a]</span>", bold),
        "[a]"
    );
    assert_eq!(
        edit(
            "a|",
            "run('bold');run('insertText', 'b');run('bold');run('insertText', 'c')"
        ),
        "a<b>b</b>c|"
    );
    assert_eq!(
        edit("[a]", "run('createLink', '/x')"),
        "<a href=\"/x\">[a]</a>"
    );
    assert_eq!(edit("<a href=x>[a]</a>", "run('unlink')"), "[a]");
    assert_eq!(
        edit("<b>x<i>[a]</i></b>", "run('removeFormat')"),
        "<b>x</b>[a]"
    );
}

#[test]
fn paragraphs_become_lists_and_headings() {
    let list = "run('insertUnorderedList')";
    assert_eq!(
        edit("<p>|a</p>", "run('formatBlock', '<h2>')"),
        "<h2>|a</h2>"
    );
    assert_eq!(edit("a|", "run('formatBlock', 'h2')"), "<h2>a|</h2>");
    assert_eq!(
        edit("<div>[a</div><div>b]</div>", list),
        "<ul><li>[a</li><li>b]</li></ul>"
    );
    assert_eq!(
        edit("<ul><li>a</li><li>|b</li><li>c</li></ul>", list),
        "<ul><li>a</li></ul><div>|b</div><ul><li>c</li></ul>"
    );
    assert_eq!(
        edit("<ul><li>|a</li></ul>", "run('delete')"),
        "<div>|a</div>"
    );
}

#[test]
fn undo_and_redo_restore_the_text_and_the_caret() {
    let types = "run('insertText', 'b');run('insertText', 'c');";
    assert_eq!(edit("a|", &format!("{types} run('undo')")), "a|");
    assert_eq!(
        edit("a|", &format!("{types} run('undo');run('redo')")),
        "abc|"
    );
    for (html, script) in [
        ("<p>a[x</p><p>y</p><p>z]b</p>", "run('delete')"),
        ("<p>a<b>b|c</b></p>", "run('insertParagraph')"),
        ("<b>a[b]c</b>", "run('bold')"),
        (
            "<ul><li>a</li><li>|b</li><li>c</li></ul>",
            "run('insertUnorderedList')",
        ),
        ("a[b]", "run('insertHTML', '<h1>x</h1>')"),
    ] {
        assert_eq!(edit(html, &format!("{script};run('undo')")), html);
        let redone = edit(html, &format!("{script};run('undo');run('redo')"));
        assert_eq!(redone, edit(html, script), "{html}");
    }
}

#[test]
fn queries_describe_the_selection() {
    let log = |html, name: &str| {
        let script = format!(
            "e.setAttribute('q', [document.queryCommandState('{name}'),
               document.queryCommandValue('{name}'), document.queryCommandEnabled('{name}')])"
        );
        let show =
            format!("{script}; e.innerHTML = e.getAttribute('q'); getSelection().collapse(e, 0)");
        edit(html, &show).replace('|', "")
    };
    assert_eq!(log("<b>[a]</b>", "bold"), "true,true,true");
    assert_eq!(log("[a]", "bold"), "false,false,true");
    assert_eq!(log("<h2>|a</h2>", "formatBlock"), "false,h2,true");
    assert_eq!(
        log("<ol><li>|a</li></ol>", "insertOrderedList"),
        "true,,true"
    );
    assert_eq!(log("[a]", "undo"), "false,,false");
}

#[test]
fn input_events_describe_the_change() {
    let html = edit(
        "a|",
        "let log = [];
         for (const type of ['beforeinput', 'input'])
           e.addEventListener(type, x => log.push(type, x.inputType, x.data, x instanceof InputEvent));
         run('insertText', 'b'); run('delete');
         e.textContent = log; getSelection().collapse(e.firstChild, 0)",
    );
    assert_eq!(
        html,
        "|input,insertText,b,true,input,deleteContentBackward,,true"
    );
}
