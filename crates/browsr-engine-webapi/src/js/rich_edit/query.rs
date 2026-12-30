//! Names of the commands of `document.execCommand`, and what the queries return about them.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{arg_str, js_bool, js_str};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::blocks::{BlockChange, item_around};
use super::command::{EditCommand, Selected, next_format, selected_editor};
use super::delete::Amount;
use super::format::{Format, Style};
use super::tree::{Editor, ancestors, has_tag, text};
use super::undo::has_step;

/// Blocks that `formatBlock` can make.
const FORMAT_BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "div",
    "dl",
    "dt",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "pre",
    "section",
];

/// Return the letter format with this command name.
fn format_named(name: &str) -> Option<Format> {
    Some(match name {
        "bold" => Format::Bold,
        "italic" => Format::Italic,
        "underline" => Format::Underline,
        "strikethrough" => Format::Strike,
        "subscript" => Format::Subscript,
        "superscript" => Format::Superscript,
        _ => return None,
    })
}

fn escape(value: &str) -> String {
    let value = value.replace('&', "&amp;").replace('"', "&quot;");
    value.replace('<', "&lt;")
}

/// Return the command with this name in lower case. `None` when no editable element has it, or
/// when it cannot use `value`.
pub(crate) fn command_named(name: &str, value: &str) -> Option<EditCommand> {
    if let Some(format) = format_named(name) {
        return Some(EditCommand::Style(Style::Toggle(format)));
    }
    let value = value.to_owned();
    let delete = |amount, forward| EditCommand::Delete { amount, forward };
    Some(match name {
        "inserttext" => EditCommand::Text(value),
        "inserthtml" => EditCommand::Html(value),
        "insertparagraph" => EditCommand::Paragraph,
        "insertlinebreak" => EditCommand::LineBreak,
        "inserthorizontalrule" => EditCommand::Html("<hr>".to_owned()),
        "insertimage" => EditCommand::Html(format!("<img src=\"{}\">", escape(&value))),
        "delete" => delete(Amount::Character, false),
        "forwarddelete" => delete(Amount::Character, true),
        "createlink" if !value.is_empty() => EditCommand::Style(Style::Link(value)),
        "unlink" => EditCommand::Style(Style::Unlink),
        "removeformat" => EditCommand::Style(Style::Clear),
        "forecolor" => EditCommand::Style(Style::Font("color", value)),
        "fontname" => EditCommand::Style(Style::Font("face", value)),
        "fontsize" => EditCommand::Style(Style::Font("size", value)),
        "backcolor" | "hilitecolor" => EditCommand::Style(Style::Css("background-color", value)),
        "formatblock" => {
            let tag = value.trim().trim_matches(['<', '>']).to_ascii_lowercase();
            if !FORMAT_BLOCKS.contains(&tag.as_str()) {
                return None;
            }
            EditCommand::Block(BlockChange::Tag(tag))
        }
        "insertorderedlist" => EditCommand::Block(BlockChange::List("ol")),
        "insertunorderedlist" => EditCommand::Block(BlockChange::List("ul")),
        "justifyleft" => EditCommand::Block(BlockChange::Align("left")),
        "justifycenter" => EditCommand::Block(BlockChange::Align("center")),
        "justifyright" => EditCommand::Block(BlockChange::Align("right")),
        "justifyfull" => EditCommand::Block(BlockChange::Align("justify")),
        "indent" => EditCommand::Block(BlockChange::Indent),
        "outdent" => EditCommand::Block(BlockChange::Outdent),
        "undo" => EditCommand::Undo,
        "redo" => EditCommand::Redo,
        _ => return None,
    })
}

/// Return whether `execCommand` knows the command for editable elements.
pub(crate) fn is_edit_command(name: &str) -> bool {
    matches!(name, "createlink" | "formatblock") || command_named(name, "").is_some()
}

/// Return whether the command can run on the selection of `doc_id`.
pub(crate) fn is_enabled(vm: &mut Vm, doc_id: Option<u32>, name: &str) -> EcmaResult<bool> {
    match name {
        "undo" => return Ok(has_step(vm, false)),
        "redo" => return Ok(has_step(vm, true)),
        _ => {}
    }
    let Some(selected) = selected_editor(vm, doc_id)? else {
        return Ok(false);
    };
    let needs_text = matches!(name, "createlink" | "unlink" | "removeformat");
    let is_empty = selected.points().is_none_or(|(start, end)| start == end);
    Ok(!needs_text || !is_empty)
}

/// Return the text node that decides about the style of the selection.
fn styled_node(state: &crate::dom::SlabDom, selected: &Selected) -> Option<(Editor, u32)> {
    let editor = Editor {
        host: selected.host.slot,
        keeps_spaces: true,
    };
    let (start, end) = selected.points()?;
    if start == end {
        return Some((editor, start.slot));
    }
    let texts = editor.texts_between(state, start, end);
    Some((editor, texts.first().copied().unwrap_or(start.slot)))
}

/// Native `document.queryCommandState(commandId)`.
pub(crate) fn document_query_command_state(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    let doc_id = read_doc_id(vm, this);
    let Some(selected) = selected_editor(vm, doc_id)? else {
        return Ok(js_bool(false));
    };
    if let Some(format) = format_named(&name) {
        if let Some(is_on) = next_format(vm, &selected.range, format) {
            return Ok(js_bool(is_on));
        }
        let is_on = with_doc_dom(vm, doc_id, |state| {
            let (editor, slot) = styled_node(&state.dom, &selected)?;
            Some(editor.has_format(&state.dom, slot, format))
        })?;
        return Ok(js_bool(is_on == Some(true)));
    }
    let Some(EditCommand::Block(change)) = command_named(&name, "") else {
        return Ok(js_bool(false));
    };
    let is_on = with_doc_dom(vm, doc_id, |state| {
        let dom = &state.dom;
        let (editor, slot) = styled_node(dom, &selected)?;
        Some(match change {
            BlockChange::List(tag) => item_around(dom, editor.host, slot)
                .is_some_and(|(_, list)| has_tag(dom, list, &[tag])),
            BlockChange::Align(side) => {
                let style = dom.get(editor.block(dom, slot))?.attr("style")?;
                style
                    .replace(' ', "")
                    .contains(&format!("text-align:{side}"))
            }
            _ => false,
        })
    })?;
    Ok(js_bool(is_on == Some(true)))
}

/// Native `document.queryCommandValue(commandId)`.
pub(crate) fn document_query_command_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    let doc_id = read_doc_id(vm, this);
    if format_named(&name).is_some() {
        let state = document_query_command_state(vm, this, args)?;
        return js_str(vm, if vm.is_truthy(state) { "true" } else { "false" });
    }
    let Some(selected) = selected_editor(vm, doc_id)? else {
        return js_str(vm, "");
    };
    let value = match name.as_str() {
        "formatblock" => with_doc_dom(vm, doc_id, |state| {
            let (editor, slot) = styled_node(&state.dom, &selected)?;
            let block = editor.block(&state.dom, slot);
            let tag = state.dom.get(block)?.tag()?.to_ascii_lowercase();
            (block != editor.host && FORMAT_BLOCKS.contains(&tag.as_str())).then_some(tag)
        })?,
        "forecolor" | "backcolor" | "hilitecolor" | "fontname" => {
            let slot = with_doc_dom(vm, doc_id, |state| {
                let (_, slot) = styled_node(&state.dom, &selected)?;
                let is_element = |&slot: &u32| text(&state.dom, slot).is_none();
                ancestors(&state.dom, slot).find(is_element)
            })?;
            computed_value(vm, doc_id, slot, &name)?
        }
        "fontsize" => with_doc_dom(vm, doc_id, |state| {
            let (editor, slot) = styled_node(&state.dom, &selected)?;
            ancestors(&state.dom, slot)
                .take_while(|&slot| slot != editor.host)
                .find_map(|slot| state.dom.get(slot)?.attr("size").map(str::to_owned))
        })?,
        _ => None,
    };
    js_str(vm, &value.unwrap_or_default())
}

/// Return the value of the CSS property that belongs to the command.
fn computed_value(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: Option<u32>,
    name: &str,
) -> EcmaResult<Option<String>> {
    let Some(slot) = slot else {
        return Ok(None);
    };
    let property = match name {
        "forecolor" => "color",
        "fontname" => "font-family",
        _ => "background-color",
    };
    crate::js::doc_layout_runtime::with_doc_styles(vm, doc_id, |_, styles| {
        let style = styles.get(&slot)?;
        crate::js::dom_extras::computed_property(style, property)
    })
    .map(Option::flatten)
}
