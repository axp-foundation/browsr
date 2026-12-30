//! Commands that change an editable element.

use std::any::Any;

use ecmar::{EcmaResult, HostData, JsValue, Vm};

use crate::css::WhiteSpace;
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::RangeInner;
use crate::js::ecmar_rt::{get_vm_data, set_vm_data};
use crate::js::element::ElementHandle;
use crate::js::focus_forms::{
    active_selection_range, select_document_selection, set_selection_range,
};
use crate::js::iframe::with_doc_dom;

use super::blocks::BlockChange;
use super::delete::Amount;
use super::format::{Format, Style};
use super::input_event::{InputChange, fire};
use super::tree::{Editor, Point, editing_host, first_caret, is_plain_text, text_len};
use super::undo::{self, Step};

/// One change of an editable element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditCommand {
    /// Typed text.
    Text(String),
    /// Text from the clipboard.
    Paste(String),
    /// Raw HTML fragment insertion.
    Html(String),
    /// Delete text by character or word.
    Delete {
        /// Deletion granularity.
        amount: Amount,
        /// Whether to delete forward instead of backward.
        forward: bool,
    },
    /// Remove the selected text, which went to the clipboard.
    Cut,
    /// Insert a paragraph break.
    Paragraph,
    /// Insert a line break.
    LineBreak,
    /// Apply or clear an inline style command.
    Style(Style),
    /// Change block structure or formatting.
    Block(BlockChange),
    /// Undo the previous edit.
    Undo,
    /// Redo the previously undone edit.
    Redo,
}

impl EditCommand {
    /// Return what the events say about the command.
    pub fn change(&self) -> InputChange {
        let (input_type, data) = match self {
            Self::Text(text) => ("insertText", Some(text.clone())),
            Self::Paste(text) => {
                return InputChange {
                    input_type: "insertFromPaste",
                    transfer: Some(text.clone()),
                    ..InputChange::default()
                };
            }
            Self::Delete { amount, forward } => {
                let name = match (amount, forward) {
                    (Amount::Character, false) => "deleteContentBackward",
                    (Amount::Character, true) => "deleteContentForward",
                    (Amount::Word, false) => "deleteWordBackward",
                    (Amount::Word, true) => "deleteWordForward",
                };
                (name, None)
            }
            Self::Cut => ("deleteByCut", None),
            Self::Paragraph => ("insertParagraph", None),
            Self::LineBreak => ("insertLineBreak", None),
            Self::Style(style) => match style {
                Style::Toggle(format) => (format.input_type(), None),
                Style::Link(address) => ("insertLink", Some(address.clone())),
                Style::Font("color", value) => ("formatFontColor", Some(value.clone())),
                Style::Font("face", value) => ("formatFontName", Some(value.clone())),
                Style::Css(_, value) => ("formatBackColor", Some(value.clone())),
                Style::Clear => ("formatRemove", None),
                Style::Unlink | Style::Font(..) => ("", None),
            },
            Self::Block(change) => (change.input_type(), None),
            Self::Undo => ("historyUndo", None),
            Self::Redo => ("historyRedo", None),
            Self::Html(_) => ("", None),
        };
        InputChange {
            input_type,
            data,
            ..InputChange::default()
        }
    }

    /// Return whether an element that holds only plain text ignores the command.
    const fn needs_rich_text(&self) -> bool {
        matches!(self, Self::Style(_) | Self::Block(_))
    }
}

/// Formats that the next typed letter gets, because the user chose them without a selection.
#[derive(Debug, Clone, Default)]
struct NextFormats {
    caret: RangeInner,
    formats: Vec<(Format, bool)>,
}

impl HostData for NextFormats {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, _visitor: &mut dyn FnMut(JsValue)) {}
}

/// Return the format that the next typed letter gets at `caret`.
pub(super) fn next_format(vm: &Vm, caret: &RangeInner, format: Format) -> Option<bool> {
    let next = get_vm_data::<NextFormats>(vm).filter(|next| next.caret == *caret)?;
    let found = next.formats.iter().find(|(known, _)| *known == format)?;
    Some(found.1)
}

/// Editable element with the selection in it.
#[derive(Debug, Clone)]
pub(super) struct Selected {
    pub(super) host: ElementHandle,
    pub(super) range: RangeInner,
}

fn point(node: Option<&ElementHandle>, offset: usize) -> Option<Point> {
    node.map(|node| Point {
        slot: node.slot,
        offset,
    })
}

impl Selected {
    pub(super) fn points(&self) -> Option<(Point, Point)> {
        Some((
            point(self.range.start_container.as_ref(), self.range.start_offset)?,
            point(self.range.end_container.as_ref(), self.range.end_offset)?,
        ))
    }
}

fn node_handle(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Option<ElementHandle> {
    let generation = dom.get(slot)?.generation;
    Some(ElementHandle {
        slot,
        generation,
        doc_id,
    })
}

fn range_of(
    dom: &SlabDom,
    (start, end): (Point, Point),
    doc_id: Option<u32>,
) -> Option<RangeInner> {
    Some(RangeInner {
        start_container: Some(node_handle(dom, start.slot, doc_id)?),
        start_offset: start.offset,
        end_container: Some(node_handle(dom, end.slot, doc_id)?),
        end_offset: end.offset,
        doc_id,
    })
}

/// Return the editable element that holds the whole selection of `doc_id`.
pub(super) fn selected_editor(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Option<Selected>> {
    let mut range = active_selection_range(vm).filter(|range| range.doc_id == doc_id);
    if range.is_none() {
        // The user can select text before the first script of the document runs.
        select_document_selection(vm, doc_id)?;
        range = active_selection_range(vm).filter(|range| range.doc_id == doc_id);
    }
    let Some(mut range) = range else {
        return Ok(None);
    };
    with_doc_dom(vm, doc_id, |state| {
        let dom = &state.dom;
        let start = range.start_container.as_ref()?;
        let end = range.end_container.as_ref()?;
        dom.get_checked(start.slot, start.generation)?;
        dom.get_checked(end.slot, end.generation)?;
        let host = editing_host(dom, start.slot)?;
        if editing_host(dom, end.slot) != Some(host) {
            return None;
        }
        // A script can shorten a text after the user selected it.
        let limit = |slot: u32| match dom.get(slot).map(|node| &node.kind) {
            Some(NodeKind::Text(_)) => text_len(dom, slot),
            _ => super::tree::children(dom, slot).len(),
        };
        range.start_offset = range.start_offset.min(limit(start.slot));
        range.end_offset = range.end_offset.min(limit(end.slot));
        Some(Selected {
            host: node_handle(dom, host, doc_id)?,
            range,
        })
    })
}

/// Return whether the page shows all white space in the element `slot`.
fn shows_all_spaces(vm: &mut Vm, doc_id: Option<u32>, slot: u32) -> EcmaResult<bool> {
    Ok(
        crate::js::doc_layout_runtime::with_doc_styles(vm, doc_id, |_, styles| {
            styles.get(&slot).is_some_and(|style| {
                matches!(
                    style.white_space,
                    WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
                )
            })
        })?
        .unwrap_or(false),
    )
}

/// Remove the selected text of an editable element, which went to the clipboard.
///
/// Return whether the page took the command.
pub(crate) fn cut_selection(vm: &mut Vm, doc_id: Option<u32>, by_user: bool) -> EcmaResult<bool> {
    if !by_user {
        return exec_edit(vm, doc_id, &EditCommand::Cut);
    }
    let Some(selected) = selected_editor(vm, doc_id)? else {
        return Ok(false);
    };
    let keeps_spaces = shows_all_spaces(vm, doc_id, selected.host.slot)?;
    edit_by_user(vm, &selected.host, &EditCommand::Cut, keeps_spaces)?;
    Ok(true)
}

/// Return the selection in the editable element around `target`, else its first place.
fn selection_for_user(vm: &mut Vm, target: &ElementHandle) -> EcmaResult<Option<Selected>> {
    let doc_id = target.doc_id;
    let host = with_doc_dom(vm, doc_id, |state| {
        state.dom.get_checked(target.slot, target.generation)?;
        editing_host(&state.dom, target.slot)
    })?;
    let Some(host) = host else {
        return Ok(None);
    };
    if let Some(selected) = selected_editor(vm, doc_id)?
        && selected.host.slot == host
    {
        return Ok(Some(selected));
    }
    let selected = with_doc_dom(vm, doc_id, |state| {
        let caret = first_caret(&state.dom, host);
        Some(Selected {
            host: node_handle(&state.dom, host, doc_id)?,
            range: range_of(&state.dom, (caret, caret), doc_id)?,
        })
    })?;
    if let Some(selected) = &selected {
        set_selection_range(vm, selected.range.clone())?;
    }
    Ok(selected)
}

/// Let the user change the editable element around `target`.
///
/// Return whether a listener canceled it.
pub(crate) fn edit_by_user(
    vm: &mut Vm,
    target: &ElementHandle,
    command: &EditCommand,
    keeps_spaces: bool,
) -> EcmaResult<bool> {
    let Some(selected) = selection_for_user(vm, target)? else {
        return Ok(false);
    };
    let mut change = command.change();
    let is_plain = with_doc_dom(vm, target.doc_id, |state| {
        let host = selected.host.slot;
        let editor = Editor { host, keeps_spaces };
        let replaced = match (command, selected.points()) {
            (EditCommand::Delete { amount, forward }, Some((start, end))) if start == end => {
                editor.key_range(&state.dom, start, *amount, *forward)
            }
            (EditCommand::Undo | EditCommand::Redo, _) => None,
            (_, points) => points,
        };
        let range = replaced.and_then(|points| range_of(&state.dom, points, target.doc_id));
        change.ranges.extend(range);
        is_plain_text(&state.dom, host)
    })?;
    if is_plain && command.needs_rich_text() {
        return Ok(false);
    }
    if is_plain && let Some(text) = change.transfer.take() {
        change.data = Some(text);
    }
    if fire(vm, &selected.host, true, &change)? {
        return Ok(true);
    }
    // A listener can change the page and the selection.
    let Some(selected) = selection_for_user(vm, target)? else {
        return Ok(false);
    };
    if run(vm, &selected, command, keeps_spaces)? {
        fire(vm, &selected.host, false, &change)?;
    }
    Ok(false)
}

/// Run `command` for a script on the selection of `doc_id`. Return whether it did something.
pub(crate) fn exec_edit(
    vm: &mut Vm,
    doc_id: Option<u32>,
    command: &EditCommand,
) -> EcmaResult<bool> {
    let Some(selected) = selected_editor(vm, doc_id)? else {
        return Ok(false);
    };
    let host = selected.host.slot;
    let keeps_spaces = shows_all_spaces(vm, doc_id, host)?;
    let is_plain = with_doc_dom(vm, doc_id, |state| is_plain_text(&state.dom, host))?;
    if is_plain && command.needs_rich_text() {
        return Ok(false);
    }
    let is_done = run(vm, &selected, command, keeps_spaces)?;
    if is_done {
        fire(vm, &selected.host, false, &command.change())?;
    }
    Ok(is_done)
}

/// Return the lines of a text. A line break at the end starts one more line.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

impl Editor {
    /// Insert `value`, where each line break starts a new paragraph.
    fn insert_lines(
        self,
        dom: &mut SlabDom,
        caret: Point,
        value: &str,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        let mut caret = caret;
        for (index, line) in lines(value).enumerate() {
            if index > 0 {
                caret = self.new_line(dom, caret, true, removed)?;
            }
            if !line.is_empty() {
                caret = self.insert_text(dom, caret, line, removed);
            }
        }
        Some(caret)
    }

    fn new_line(
        self,
        dom: &mut SlabDom,
        caret: Point,
        is_paragraph: bool,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        if is_plain_text(dom, self.host) {
            self.insert_plain_break(dom, caret, removed)
        } else if is_paragraph {
            self.insert_paragraph(dom, caret, removed)
        } else {
            self.insert_break(dom, caret)
        }
    }

    fn insert_html(
        self,
        dom: &mut SlabDom,
        caret: Point,
        html: &str,
        removed: &mut Vec<u32>,
    ) -> Option<Point> {
        let context = dom.get(self.host)?.tag().unwrap_or("div").to_owned();
        let nodes = dom.parse_html_fragment_into(NO_NODE, &context, html);
        self.insert_nodes(dom, caret, &nodes, removed)
    }

    /// Change the document. Return the new selection. `None` means that nothing changed.
    fn apply(
        self,
        dom: &mut SlabDom,
        (start, end): (Point, Point),
        command: &EditCommand,
        next_formats: &[(Format, bool)],
        removed: &mut Vec<u32>,
    ) -> Option<(Point, Point)> {
        match command {
            EditCommand::Style(style) => {
                return self.set_style(dom, (start, end), style, None, removed);
            }
            EditCommand::Block(change) => {
                self.change_blocks(dom, (start, end), change, removed)?;
                return Some((start, end));
            }
            EditCommand::Cut if start == end => return None,
            EditCommand::Delete { amount, forward } if start == end => {
                if !*forward && let Some(points) = self.leave_block(dom, start, removed) {
                    return Some(points);
                }
                let (start, end) = self.key_range(dom, start, *amount, *forward)?;
                return self
                    .remove(dom, start, end, removed)
                    .map(|caret| (caret, caret));
            }
            _ => {}
        }
        let mut caret = start;
        if start != end {
            caret = self.remove(dom, start, end, removed)?;
        }
        let caret = match command {
            EditCommand::Text(value) | EditCommand::Paste(value) => {
                let caret = self.insert_lines(dom, caret, value, removed)?;
                let length = value.encode_utf16().count();
                self.format_typed(dom, caret, length, next_formats, removed)
            }
            EditCommand::Html(html) => self.insert_html(dom, caret, html, removed)?,
            EditCommand::Paragraph => self.new_line(dom, caret, true, removed)?,
            EditCommand::LineBreak => self.new_line(dom, caret, false, removed)?,
            _ => caret,
        };
        Some((caret, caret))
    }

    /// Give the last `length` typed letters the formats that the user chose before.
    fn format_typed(
        self,
        dom: &mut SlabDom,
        caret: Point,
        length: usize,
        formats: &[(Format, bool)],
        removed: &mut Vec<u32>,
    ) -> Point {
        let mut range = (
            Point {
                slot: caret.slot,
                offset: caret.offset.saturating_sub(length),
            },
            caret,
        );
        for &(format, is_on) in formats {
            let style = Style::Toggle(format);
            if let Some(new) = self.set_style(dom, range, &style, Some(is_on), removed) {
                range = new;
            }
        }
        range.1
    }
}

/// Turn a format on or off for the next typed letter.
fn toggle_next(vm: &mut Vm, selected: &Selected, format: Format, editor: Editor) -> EcmaResult<()> {
    let caret = selected.range.clone();
    let is_on = match next_format(vm, &caret, format) {
        Some(is_on) => is_on,
        None => with_doc_dom(vm, caret.doc_id, |state| {
            let slot = caret.start_container.as_ref().map(|node| node.slot);
            slot.is_some_and(|slot| editor.has_format(&state.dom, slot, format))
        })?,
    };
    let mut formats = get_vm_data::<NextFormats>(vm)
        .filter(|next| next.caret == caret)
        .map(|next| next.formats.clone())
        .unwrap_or_default();
    formats.retain(|(known, _)| *known != format);
    formats.push((format, !is_on));
    set_vm_data(vm, NextFormats { caret, formats });
    Ok(())
}

/// Run `command` on the selection. Return whether it did something.
fn run(
    vm: &mut Vm,
    selected: &Selected,
    command: &EditCommand,
    keeps_spaces: bool,
) -> EcmaResult<bool> {
    let host = &selected.host;
    if let EditCommand::Undo | EditCommand::Redo = command {
        let Some((host, range, removed)) = undo::take_back(vm, *command == EditCommand::Redo)?
        else {
            return Ok(false);
        };
        settle(vm, &host, &removed)?;
        set_selection_range(vm, range)?;
        return Ok(true);
    }
    let editor = Editor {
        host: host.slot,
        keeps_spaces,
    };
    let Some((start, end)) = selected.points() else {
        return Ok(false);
    };
    if let EditCommand::Style(Style::Toggle(format)) = command
        && start == end
    {
        toggle_next(vm, selected, *format, editor)?;
        return Ok(true);
    }
    let next_formats = get_vm_data::<NextFormats>(vm)
        .filter(|next| next.caret == selected.range)
        .map(|next| next.formats.clone())
        .unwrap_or_default();
    let mut removed = Vec::new();
    let (after, changes) = with_doc_dom(vm, host.doc_id, |state| {
        state.dom.start_recording();
        let points = editor.apply(
            &mut state.dom,
            (start, end),
            command,
            &next_formats,
            &mut removed,
        );
        let changes = state.dom.stop_recording();
        state.dom_mutated |= !changes.is_empty();
        let range = points.and_then(|points| range_of(&state.dom, points, host.doc_id));
        (range, changes)
    })?;
    settle(vm, host, &removed)?;
    let is_done = after.is_some();
    let after = after.unwrap_or_else(|| selected.range.clone());
    let step = Step {
        host: host.clone(),
        changes,
        before: selected.range.clone(),
        after: after.clone(),
        is_typing: start == end && matches!(command, EditCommand::Text(_)),
    };
    undo::keep(vm, step);
    set_selection_range(vm, after)?;
    Ok(is_done)
}

/// Tell the rest of the page about the nodes that a command took out of `host`.
fn settle(vm: &mut Vm, host: &ElementHandle, removed: &[u32]) -> EcmaResult<()> {
    let (gone, iframes) = with_doc_dom(vm, host.doc_id, |state| {
        let is_gone = |slot: &u32| state.dom.get(*slot).is_some_and(|n| n.parent == NO_NODE);
        let mut gone: Vec<u32> = removed.iter().copied().filter(is_gone).collect();
        gone.sort_unstable();
        gone.dedup();
        let iframes = crate::js::iframe_globals::collect_removed_iframes(&state.dom, &gone);
        (gone, iframes)
    })?;
    if !iframes.is_empty() {
        crate::js::iframe_globals::cleanup_removed_iframes(vm, host.doc_id, &iframes);
    }
    crate::js::ecmar_rt::detach_subtrees_tree_group(vm, host.doc_id, host.slot, true, &gone);
    crate::js::dom_bridge_install::sync_window_named_for_slots(vm, host.doc_id, &gone);
    Ok(())
}
