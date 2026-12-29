//! Document editing commands (`queryCommandSupported`, `queryCommandEnabled`,
//! `execCommand`), per-realm clipboard buffer, and text-control selection state
//! (`selectionStart`, `selectionEnd`, `setSelectionRange`, `select`).

use ecmar::{EcmaResult, JsValue, Vm};
use unicode_segmentation::UnicodeSegmentation;

use super::clipboard::{ClipboardKind, command_target, copy_or_cut, read_clipboard_text};
use super::focus::active_element_for_doc;
use super::input_selection::{
    get_input_selection, is_editable_text_control, is_text_control_slot, node_value_string,
    read_text_control_len, set_input_selection, utf16_len, utf16_to_byte,
};
use super::selection::{active_selection_range, set_selection_range};
use crate::dom::{NO_NODE, SlabDom, TextSelection};
use crate::field_undo::FieldState;
use crate::js::dom_ranges::RangeInner;
use crate::js::ecmar_rt::{arg_str, js_bool};
use crate::js::element::ElementHandle;
use crate::js::iframe::{read_doc_dom, read_doc_id, with_doc_dom};
use crate::js::rich_edit::{
    EditCommand, command_named, cut_selection, exec_edit, fire_field_input, is_edit_command,
    is_enabled,
};
use crate::js::web_apis::find_first_matching;

fn is_slot_content_editable(dom: &SlabDom, start_slot: u32) -> bool {
    let mut cur = start_slot;
    let mut hops = 0usize;
    while cur != NO_NODE && hops < 256 {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if let Some(raw) = node.attr("contenteditable") {
            let lower = raw.to_ascii_lowercase();
            if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                return true;
            }
            if lower == "false" {
                return false;
            }
        }
        cur = node.parent;
        hops = hops.saturating_add(1);
    }
    false
}

fn is_dom_range_editable(vm: &Vm, inner: &RangeInner) -> EcmaResult<bool> {
    let Some(ref container) = inner.start_container else {
        return Ok(false);
    };
    read_doc_dom(vm, container.doc_id, |state| {
        state
            .dom
            .get_checked(container.slot, container.generation)
            .is_some()
            && is_slot_content_editable(&state.dom, container.slot)
    })
}

/// Native `document.queryCommandSupported(commandId)`.
pub(crate) fn document_query_command_supported(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    let is_page_command = matches!(cmd.as_str(), "selectall" | "copy" | "cut" | "paste");
    Ok(js_bool(is_page_command || is_edit_command(&cmd)))
}

fn query_command_context(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<(bool, bool, bool, bool)> {
    let active = active_element_for_doc(vm, doc_id);
    let (active_is_tc, active_editable) = match active.as_ref() {
        Some(h) => with_doc_dom(vm, h.doc_id, |state| {
            let tc = is_text_control_slot(&state.dom, h.slot, h.generation);
            let ce = state.dom.get_checked(h.slot, h.generation).is_some()
                && is_slot_content_editable(&state.dom, h.slot);
            let ed = is_editable_text_control(&state.dom, h) || ce;
            (tc, ed)
        })?,
        None => (false, false),
    };
    let tc_non_empty = match (active_is_tc, active.as_ref()) {
        (true, Some(h)) => {
            let len = read_text_control_len(vm, h)?.unwrap_or(0);
            let (s, e) = get_input_selection(vm, h, len);
            s != e
        }
        _ => false,
    };
    let dom_sel = active_selection_range(vm);
    let (dom_non_empty, dom_editable) = match dom_sel {
        Some(ref inner) => (
            inner.start_container != inner.end_container || inner.start_offset != inner.end_offset,
            is_dom_range_editable(vm, inner)?,
        ),
        None => (false, false),
    };
    let has_body = with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .is_some()
    })?;
    Ok((
        active_editable || dom_editable,
        tc_non_empty || dom_non_empty,
        active_is_tc || has_body,
        active_is_tc,
    ))
}

/// Native `document.queryCommandEnabled(commandId)`.
pub(crate) fn document_query_command_enabled(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    let doc_id = read_doc_id(vm, this);
    let (editable, has_selection, can_select_all, is_field) = query_command_context(vm, doc_id)?;
    let enabled = match cmd.as_str() {
        "copy" => has_selection,
        "cut" => has_selection && editable,
        "selectall" => can_select_all,
        "paste" => editable,
        name if is_field => editable && FIELD_COMMANDS.contains(&name),
        name => is_edit_command(name) && is_enabled(vm, doc_id, name)?,
    };
    Ok(js_bool(enabled))
}

/// Commands that change the text of a field.
const FIELD_COMMANDS: &[&str] = &[
    "inserttext",
    "insertlinebreak",
    "insertparagraph",
    "inserthtml",
    "delete",
    "forwarddelete",
    "undo",
    "redo",
];

/// Return the bytes that a command replaces when nothing is selected.
fn deleted_range(value: &str, caret: usize, command: &EditCommand) -> (usize, usize) {
    match command {
        EditCommand::Delete { forward: false, .. } => {
            let last = value[..caret].graphemes(true).next_back();
            (caret - last.map_or(0, str::len), caret)
        }
        EditCommand::Delete { forward: true, .. } => {
            let first = value[caret..].graphemes(true).next();
            (caret, caret + first.map_or(0, str::len))
        }
        _ => (caret, caret),
    }
}

/// Run `command` on the text of the field `h`. Return whether it did something.
fn edit_field(vm: &mut Vm, h: &ElementHandle, command: &EditCommand) -> EcmaResult<bool> {
    let Some((old, is_multiline)) = with_doc_dom(vm, h.doc_id, |state| {
        is_editable_text_control(&state.dom, h).then(|| {
            let tag = state.dom.get(h.slot).and_then(|node| node.tag());
            let is_multiline = tag.is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"));
            (node_value_string(&state.dom, h), is_multiline)
        })
    })?
    else {
        return Ok(false);
    };
    let (start, end) = get_input_selection(vm, h, utf16_len(&old));
    let before = FieldState {
        value: old,
        selection: TextSelection {
            start,
            end,
            backward: false,
        },
    };
    let is_redo = *command == EditCommand::Redo;
    let after = match command {
        EditCommand::Undo | EditCommand::Redo => {
            let taken = with_doc_dom(vm, h.doc_id, |state| {
                state.dom.take_field_step(h.slot, &before.value, is_redo)
            })?;
            let Some(after) = taken else {
                return Ok(false);
            };
            after
        }
        _ => {
            let mut from = utf16_to_byte(&before.value, start);
            let mut to = utf16_to_byte(&before.value, end);
            if from == to {
                (from, to) = deleted_range(&before.value, from, command);
            }
            let text = match command {
                EditCommand::Text(text) | EditCommand::Paste(text) | EditCommand::Html(text) => {
                    text.replace("\r\n", "\n")
                }
                EditCommand::LineBreak | EditCommand::Paragraph => "\n".to_owned(),
                _ => String::new(),
            };
            let text = if is_multiline {
                text
            } else {
                text.replace('\n', " ")
            };
            let is_line = matches!(command, EditCommand::LineBreak | EditCommand::Paragraph);
            if (is_line && !is_multiline) || (from == to && text.is_empty()) {
                return Ok(false);
            }
            let caret = utf16_len(&before.value[..from]) + utf16_len(&text);
            FieldState {
                value: format!("{}{text}{}", &before.value[..from], &before.value[to..]),
                selection: TextSelection {
                    start: caret,
                    end: caret,
                    backward: false,
                },
            }
        }
    };
    let is_step_back = matches!(command, EditCommand::Undo | EditCommand::Redo);
    let selection = after.selection;
    with_doc_dom(vm, h.doc_id, |state| {
        if state.dom.set_value(h.slot, after.value.clone()) {
            state.dom_mutated = true;
        }
        state
            .dom
            .set_text_selection(h.slot, h.generation, selection);
        if !is_step_back {
            state.dom.keep_field_step(h.slot, before, after, false);
        }
    })?;
    let mut change = command.change();
    if let Some(text) = change.transfer.take() {
        change.data = Some(text);
    }
    fire_field_input(vm, h, false, &change)?;
    Ok(true)
}

fn find_editing_host(dom: &SlabDom, start_slot: u32) -> Option<u32> {
    let mut cur = start_slot;
    let mut host = None;
    let mut hops = 0usize;
    while cur != NO_NODE && hops < 256 {
        let node = dom.get(cur)?;
        if let Some(raw) = node.attr("contenteditable") {
            let lower = raw.to_ascii_lowercase();
            if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                host = Some(cur);
            } else if lower == "false" {
                break;
            }
        }
        cur = node.parent;
        hops = hops.saturating_add(1);
    }
    host
}

fn exec_select_all(
    vm: &mut Vm,
    doc_id: Option<u32>,
    active: Option<ElementHandle>,
) -> EcmaResult<bool> {
    if let Some(ref h) = active
        && let Some(len) = read_text_control_len(vm, h)?
    {
        set_input_selection(vm, h, 0, len, len);
        return Ok(true);
    }
    let sel_start = active_selection_range(vm).and_then(|range| range.start_container);
    let target = with_doc_dom(vm, doc_id, |state| {
        if let Some(ref h) = active
            && state.dom.get_checked(h.slot, h.generation).is_some()
            && is_slot_content_editable(&state.dom, h.slot)
        {
            let count = state.dom.get(h.slot).map_or(0, |n| n.children.len());
            return Some((h.clone(), count));
        }
        if let Some(ref sh) = sel_start
            && state.dom.get_checked(sh.slot, sh.generation).is_some()
            && let Some(ce) = find_editing_host(&state.dom, sh.slot)
            && let Some(ce_node) = state.dom.get(ce)
        {
            return Some((
                ElementHandle {
                    slot: ce,
                    generation: ce_node.generation,
                    doc_id,
                },
                ce_node.children.len(),
            ));
        }
        let body = find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })?;
        let count = state.dom.get(body.slot).map_or(0, |n| n.children.len());
        Some((
            ElementHandle {
                slot: body.slot,
                generation: body.generation,
                doc_id,
            },
            count,
        ))
    })?;
    let Some((el, child_count)) = target else {
        return Ok(false);
    };
    set_selection_range(
        vm,
        RangeInner {
            start_container: Some(el.clone()),
            start_offset: 0,
            end_container: Some(el),
            end_offset: child_count,
            doc_id,
        },
    )?;
    Ok(true)
}

/// Selected text of a document.
pub(super) struct SelectedText {
    pub(super) text: String,
    /// It is in a text field.
    pub(super) is_field: bool,
}

/// Return the selected text of the field `active`, else of the page. `None` when it is empty.
///
/// The text of a password field stays secret.
pub(super) fn selected_text(
    vm: &mut Vm,
    active: Option<&ElementHandle>,
) -> EcmaResult<Option<SelectedText>> {
    if let Some(h) = active
        && let Some((val, is_password)) = with_doc_dom(vm, h.doc_id, |state| {
            let node = state.dom.get(h.slot)?;
            let is_password = node
                .attr("type")
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("password"));
            is_text_control_slot(&state.dom, h.slot, h.generation)
                .then(|| (node_value_string(&state.dom, h), is_password))
        })?
    {
        let len = utf16_len(&val);
        let (s, e) = get_input_selection(vm, h, len);
        if s == e || is_password {
            return Ok(None);
        }
        let sb = utf16_to_byte(&val, s);
        let eb = utf16_to_byte(&val, e);
        return Ok(Some(SelectedText {
            text: val[sb..eb].to_owned(),
            is_field: true,
        }));
    }
    let text = super::selection::visible_selection(vm)?;
    Ok(text
        .filter(|text| !text.is_empty())
        .map(|text| SelectedText {
            text,
            is_field: false,
        }))
}

/// Delete the selection in the field `active`, else in the page. Return whether it went away.
pub(super) fn delete_selection(
    vm: &mut Vm,
    active: Option<&ElementHandle>,
    doc_id: Option<u32>,
    by_user: bool,
) -> EcmaResult<bool> {
    if let Some(h) = active
        && read_text_control_len(vm, h)?.is_some()
    {
        return edit_field(vm, h, &EditCommand::Cut);
    }
    cut_selection(vm, doc_id, by_user)
}

/// Native `document.execCommand(commandId, showUI?, value?)`.
pub(crate) fn document_exec_command(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    let value = arg_str(vm, args, 2);
    let doc_id = read_doc_id(vm, this);
    let active = active_element_for_doc(vm, doc_id);
    let active_is_tc = match active.as_ref() {
        Some(h) => read_text_control_len(vm, h)?.is_some(),
        None => false,
    };
    let tc = if active_is_tc { active.as_ref() } else { None };
    let ok = match cmd.as_str() {
        "selectall" => exec_select_all(vm, doc_id, active)?,
        "copy" | "cut" => {
            let kind = if cmd == "cut" {
                ClipboardKind::Cut
            } else {
                ClipboardKind::Copy
            };
            match command_target(vm, doc_id, active.as_ref())? {
                Some(target) => copy_or_cut(vm, &target, kind, false)?,
                None => false,
            }
        }
        name => {
            let command = if name == "paste" {
                Some(EditCommand::Paste(read_clipboard_text(vm)))
            } else {
                command_named(name, &value)
            };
            match (command, tc) {
                (Some(command), Some(h)) => edit_field(vm, h, &command)?,
                (Some(command), None) => exec_edit(vm, doc_id, &command)?,
                (None, _) => false,
            }
        }
    };
    Ok(js_bool(ok))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(html: &str, script: &str) -> Vec<String> {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        state.borrow().console_logs.clone()
    }

    #[test]
    fn query_command_supported_case_insensitive() {
        let logs = run(
            "<html><body></body></html>",
            r#"
            console.log(document.queryCommandSupported("insertText"));
            console.log(document.queryCommandSupported("INSERTHTML"));
            console.log(document.queryCommandSupported("delete"));
            console.log(document.queryCommandSupported("forwardDelete"));
            console.log(document.queryCommandSupported("selectAll"));
            console.log(document.queryCommandSupported("copy"));
            console.log(document.queryCommandSupported("cut"));
            console.log(document.queryCommandSupported("paste"));
            console.log(document.queryCommandSupported("insertLineBreak"));
            console.log(document.queryCommandSupported("bogusCommand"));
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "true", "true", "true", "true", "true", "true", "true", "true", "true", "false"
            ]
        );
    }

    #[test]
    fn exec_command_input_edit_copy_cut_paste_and_events() {
        let logs = run(
            r#"<html><body><input id="inp" type="text" value="hello world"></body></html>"#,
            r#"
            const inp = document.getElementById("inp");
            let inputEvents = 0;
            inp.addEventListener("input", () => { inputEvents++; });
            console.log("before-insert-enabled:" + document.queryCommandEnabled("insertText"));
            console.log("before-copy-enabled:" + document.queryCommandEnabled("copy"));
            inp.focus();
            inp.setSelectionRange(6, 11);
            console.log("focused-insert-enabled:" + document.queryCommandEnabled("insertText"));
            console.log("focused-copy-enabled:" + document.queryCommandEnabled("copy"));
            console.log("copy:" + document.execCommand("copy", false, ""));
            inp.setSelectionRange(0, 5);
            console.log("cut:" + document.execCommand("cut", false, ""));
            console.log("after-cut:" + inp.value);
            inp.setSelectionRange(inp.value.length, inp.value.length);
            console.log("paste:" + document.execCommand("paste", false, ""));
            console.log("after-paste:" + inp.value);
            inp.setSelectionRange(0, 0);
            console.log("insert:" + document.execCommand("insertText", false, "hi "));
            console.log("after-insert:" + inp.value);
            console.log("forwardDelete:" + document.execCommand("forwardDelete", false, ""));
            console.log("after-fwd:" + inp.value);
            console.log("delete:" + document.execCommand("delete", false, ""));
            console.log("after-del:" + inp.value);
            console.log("selectAll:" + document.execCommand("selectAll", false, ""));
            console.log("sel:" + inp.selectionStart + "-" + inp.selectionEnd);
            console.log("events:" + inputEvents);
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "before-insert-enabled:false",
                "before-copy-enabled:false",
                "focused-insert-enabled:true",
                "focused-copy-enabled:true",
                "copy:true",
                "cut:true",
                "after-cut: world",
                "paste:true",
                "after-paste: worldhello",
                "insert:true",
                "after-insert:hi  worldhello",
                "forwardDelete:true",
                "after-fwd:hi worldhello",
                "delete:true",
                "after-del:hiworldhello",
                "selectAll:true",
                "sel:0-12",
                "events:5",
            ]
        );
    }

    #[test]
    fn exec_command_contenteditable_insert_html_and_linebreak() {
        let logs = run(
            r#"<html><body><div id="ed" contenteditable="true"></div></body></html>"#,
            r#"
            const ed = document.getElementById("ed");
            ed.focus();
            const r = document.createRange();
            r.setStart(ed, 0);
            r.collapse(true);
            const sel = window.getSelection();
            sel.removeAllRanges();
            sel.addRange(r);
            console.log("text:" + document.execCommand("insertText", false, "abc"));
            console.log("br:" + document.execCommand("insertLineBreak", false, ""));
            console.log("html:" + document.execCommand("insertHTML", false, "<b>bold</b>"));
            console.log("inner:" + ed.innerHTML);
            console.log("selAll:" + document.execCommand("selectAll", false, ""));
            console.log("selStr:" + window.getSelection().toString());
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "text:true",
                "br:true",
                "html:true",
                "inner:abc<br><b>bold</b>",
                "selAll:true",
                "selStr:abc\nbold",
            ]
        );
    }
}
