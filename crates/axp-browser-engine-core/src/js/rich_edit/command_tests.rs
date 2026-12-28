//! Tests of `document.execCommand` and the `queryCommand` functions together.

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::{FetchCacheMap, JsLimits, eval_script_on_dom_with_fetch};

fn run(html: &str, script: &str) -> SlabDom {
    let mut dom = parse_html_chunked(html);
    let cache = FetchCacheMap::default();
    let (_out, err) = eval_script_on_dom_with_fetch(
        &mut dom,
        script,
        Some("https://example.test/"),
        JsLimits::default(),
        &cache,
        None,
    );
    assert!(err.is_none(), "script failed: {err:?}");
    dom
}

fn text_of(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element present")
        .slot_index;
    dom.text_content(slot)
}

#[test]
fn exec_command_insert_text_and_delete() {
    let dom = run(
        "<html><body><div id='ed' contenteditable='true'>hello</div><div id='out'></div></body></html>",
        r#"
        const ed = document.getElementById('ed');
        const sel = window.getSelection();
        sel.collapse(ed.firstChild, 5);
        const ok1 = document.execCommand('insertText', false, ' world');
        sel.collapse(ed.firstChild, 11);
        const ok2 = document.execCommand('delete', false, '');
        const sup = document.queryCommandSupported('insertText');
        const en = document.queryCommandEnabled('delete');
        document.getElementById('out').textContent = [ok1, ok2, sup, en, ed.textContent].join('|');
        "#,
    );
    assert_eq!(text_of(&dom, "out"), "true|true|true|true|hello worl");
}

#[test]
fn exec_command_bold_and_query_state() {
    let dom = run(
        "<html><body><div id='ed' contenteditable='true'>hello world</div><div id='out'></div></body></html>",
        r#"
        const ed = document.getElementById('ed');
        const sel = window.getSelection();
        sel.setBaseAndExtent(ed.firstChild, 0, ed.firstChild, 5);
        const before = document.queryCommandState('bold');
        const ok = document.execCommand('bold', false, '');
        const after = document.queryCommandState('bold');
        const hasB = ed.querySelector('b') ? ed.querySelector('b').textContent : '';
        document.getElementById('out').textContent = [before, ok, after, hasB, ed.textContent].join('|');
        "#,
    );
    assert_eq!(text_of(&dom, "out"), "false|true|true|hello|hello world");
}

#[test]
fn exec_command_select_all_and_format_block() {
    let dom = run(
        "<html><body><div id='ed' contenteditable='true'>title</div><div id='out'></div></body></html>",
        r#"
        const ed = document.getElementById('ed');
        const sel = window.getSelection();
        sel.collapse(ed.firstChild, 0);
        const okSel = document.execCommand('selectAll', false, '');
        const selected = sel.toString();
        const okFmt = document.execCommand('formatBlock', false, '<h2>');
        const fmtVal = document.queryCommandValue('formatBlock');
        document.getElementById('out').textContent = [okSel, selected, okFmt, fmtVal].join('|');
        "#,
    );
    assert_eq!(text_of(&dom, "out"), "true|title|true|h2");
}
