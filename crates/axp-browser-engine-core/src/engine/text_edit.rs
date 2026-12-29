//! Caret movement and editing in a text field.

use axp_browser_ipc::{MAX_COPIED_TEXT_BYTES, WireModifiers};
use unicode_segmentation::UnicodeSegmentation;

use crate::dom::{SlabDom, TextSelection};
use crate::field_undo::FieldState;

use super::input_helpers::{editable_value, limit_to_max_length};

/// Text of one field while the user edits it. Offsets are bytes at character limits.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldText {
    value: String,
    /// End of the selection that stays when Shift moves the caret.
    anchor: usize,
    caret: usize,
    is_multiline: bool,
    /// Word commands treat a password as one word, so its spaces stay secret.
    is_password: bool,
    is_read_only: bool,
}

/// Result of one key in a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyResult {
    pub(super) outcome: EditOutcome,
    /// Text for the clipboard.
    pub(super) copied_text: Option<String>,
}

/// What an editing key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditOutcome {
    /// The key is no editing key.
    Unused,
    /// The caret or the selection can have moved. The value is the same.
    Moved,
    /// The value changed.
    Changed,
}

fn byte_of(value: &str, utf16_offset: usize) -> usize {
    let mut units = 0usize;
    for (index, ch) in value.char_indices() {
        if units >= utf16_offset {
            return index;
        }
        units = units.saturating_add(ch.len_utf16());
    }
    value.len()
}

fn utf16_of(value: &str, byte: usize) -> usize {
    value.get(..byte).unwrap_or(value).encode_utf16().count()
}

/// Return whether the main shortcut key is down.
fn is_command(modifiers: WireModifiers) -> bool {
    let is_down = if cfg!(target_os = "macos") {
        modifiers.meta
    } else {
        modifiers.ctrl
    };
    is_down && !modifiers.alt
}

/// Return whether `key` cuts the selection. Return `None` when it neither copies nor cuts.
pub(super) fn copy_shortcut(key: &str, modifiers: WireModifiers) -> Option<bool> {
    let is_cut = key.eq_ignore_ascii_case("x");
    (is_command(modifiers) && !modifiers.shift && (is_cut || key.eq_ignore_ascii_case("c")))
        .then_some(is_cut)
}

impl FieldText {
    fn read(dom: &SlabDom, slot: u32) -> Option<Self> {
        let node = dom.get(slot)?;
        let is_multiline = node
            .tag()
            .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"));
        let is_password = node
            .attr("type")
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("password"));
        let is_read_only = node.attr("readonly").is_some();
        let value = editable_value(dom, slot);
        let (anchor, caret) = match node.selection {
            None => (value.len(), value.len()),
            Some(TextSelection {
                start,
                end,
                backward,
            }) => {
                let (start, end) = (byte_of(&value, start), byte_of(&value, end));
                if backward { (end, start) } else { (start, end) }
            }
        };
        Some(Self {
            value,
            anchor,
            caret,
            is_multiline,
            is_password,
            is_read_only,
        })
    }

    fn state(&self) -> FieldState {
        let (start, end) = self.range();
        FieldState {
            value: self.value.clone(),
            selection: TextSelection {
                start: utf16_of(&self.value, start),
                end: utf16_of(&self.value, end),
                backward: self.caret < self.anchor,
            },
        }
    }

    fn write(self, dom: &mut SlabDom, slot: u32, changed: bool) {
        let (start, end) = self.range();
        let selection = TextSelection {
            start: utf16_of(&self.value, start),
            end: utf16_of(&self.value, end),
            backward: self.caret < self.anchor,
        };
        if changed {
            dom.set_value(slot, self.value);
        }
        if let Some(generation) = dom.get(slot).map(|node| node.generation) {
            dom.set_text_selection(slot, generation, selection);
        }
    }

    fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    fn replace_selection(&mut self, text: &str) {
        let (start, end) = self.range();
        self.value.replace_range(start..end, text);
        self.caret = start + text.len();
        self.anchor = self.caret;
    }

    fn previous_character(&self, from: usize) -> usize {
        self.value[..from]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_character(&self, from: usize) -> usize {
        self.value[from..]
            .graphemes(true)
            .next()
            .map_or(from, |cluster| from + cluster.len())
    }

    fn previous_word(&self, from: usize) -> usize {
        if self.is_password {
            return 0;
        }
        self.value[..from]
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next_word(&self, from: usize) -> usize {
        if self.is_password {
            return self.value.len();
        }
        self.value[from..]
            .unicode_word_indices()
            .next()
            .map_or(self.value.len(), |(index, word)| from + index + word.len())
    }

    fn line_start(&self, from: usize) -> usize {
        self.value[..from].rfind('\n').map_or(0, |index| index + 1)
    }

    fn line_end(&self, from: usize) -> usize {
        self.value[from..]
            .find('\n')
            .map_or(self.value.len(), |index| from + index)
    }

    /// Return the place one line up or down in the same column. Wrapped lines count as one line.
    fn other_line(&self, down: bool) -> usize {
        let start = self.line_start(self.caret);
        let column = self.value[start..self.caret].graphemes(true).count();
        let target = if down {
            let end = self.line_end(self.caret);
            if end == self.value.len() {
                return end;
            }
            end + 1
        } else {
            if start == 0 {
                return 0;
            }
            self.line_start(start - 1)
        };
        self.value[target..self.line_end(target)]
            .grapheme_indices(true)
            .nth(column)
            .map_or_else(|| self.line_end(target), |(index, _)| target + index)
    }

    /// Return where `key` moves the caret. `None` when it does not move the caret.
    fn destination(&self, key: &str, modifiers: WireModifiers) -> Option<usize> {
        let mac = cfg!(target_os = "macos");
        let by_word = if mac { modifiers.alt } else { modifiers.ctrl };
        let to_edge = mac && modifiers.meta;
        if !mac && (modifiers.alt || modifiers.meta) {
            return None;
        }
        let (start, end) = self.range();
        let ends_selection = start != end && !modifiers.shift && !by_word && !to_edge;
        let caret = self.caret;
        Some(match key {
            "ArrowLeft" if to_edge => self.line_start(caret),
            "ArrowRight" if to_edge => self.line_end(caret),
            "ArrowUp" if to_edge => 0,
            "ArrowDown" if to_edge => self.value.len(),
            "ArrowLeft" if ends_selection => start,
            "ArrowRight" if ends_selection => end,
            "ArrowLeft" if by_word => self.previous_word(caret),
            "ArrowRight" if by_word => self.next_word(caret),
            "ArrowLeft" => self.previous_character(caret),
            "ArrowRight" => self.next_character(caret),
            "ArrowUp" if self.is_multiline => self.other_line(false),
            "ArrowDown" if self.is_multiline => self.other_line(true),
            "ArrowUp" => 0,
            "ArrowDown" => self.value.len(),
            "Home" if modifiers.ctrl => 0,
            "End" if modifiers.ctrl => self.value.len(),
            "Home" => self.line_start(caret),
            "End" => self.line_end(caret),
            _ => return None,
        })
    }

    fn delete(&mut self, forward: bool, modifiers: WireModifiers) -> bool {
        let by_word = if cfg!(target_os = "macos") {
            modifiers.alt
        } else {
            modifiers.ctrl
        };
        if self.anchor == self.caret {
            self.anchor = match (forward, by_word) {
                (false, false) => self.previous_character(self.caret),
                (false, true) => self.previous_word(self.caret),
                (true, false) => self.next_character(self.caret),
                (true, true) => self.next_word(self.caret),
            };
        }
        let changes = self.anchor != self.caret;
        self.replace_selection("");
        changes
    }

    fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.range();
        self.value.get(start..end).filter(|text| {
            !self.is_password && !text.is_empty() && text.len() <= MAX_COPIED_TEXT_BYTES
        })
    }

    /// Copy or cut the selection. Return `None` when `key` is no such shortcut.
    fn copy(&mut self, key: &str, modifiers: WireModifiers) -> Option<KeyResult> {
        let is_cut = copy_shortcut(key, modifiers)?;
        let copied_text = self.selected_text().map(str::to_owned);
        let outcome = if is_cut && !self.is_read_only && copied_text.is_some() {
            self.replace_selection("");
            EditOutcome::Changed
        } else {
            EditOutcome::Moved
        };
        Some(KeyResult {
            outcome,
            copied_text,
        })
    }

    fn press(&mut self, key: &str, modifiers: WireModifiers) -> EditOutcome {
        if key == "Backspace" || key == "Delete" {
            if self.is_read_only {
                return EditOutcome::Unused;
            }
            return if self.delete(key == "Delete", modifiers) {
                EditOutcome::Changed
            } else {
                EditOutcome::Moved
            };
        }
        if key == "Enter" && self.is_multiline && !self.is_read_only {
            self.replace_selection("\n");
            return EditOutcome::Changed;
        }
        if is_command(modifiers) && key.eq_ignore_ascii_case("a") {
            self.anchor = 0;
            self.caret = self.value.len();
            return EditOutcome::Moved;
        }
        let Some(caret) = self.destination(key, modifiers) else {
            return EditOutcome::Unused;
        };
        self.caret = caret;
        if !modifiers.shift {
            self.anchor = caret;
        }
        EditOutcome::Moved
    }
}

/// Return whether `key` takes the last change back. `Some(true)` does it again.
fn undo_shortcut(key: &str, modifiers: WireModifiers) -> Option<bool> {
    if !is_command(modifiers) {
        return None;
    }
    match (key.to_ascii_lowercase().as_str(), modifiers.shift) {
        ("z", redo) => Some(redo),
        ("y", false) => Some(true),
        _ => None,
    }
}

/// Return the name of the change that `key` makes in the field at `slot`, if it makes one.
pub(super) fn peek_key(
    dom: &SlabDom,
    slot: u32,
    key: &str,
    modifiers: WireModifiers,
) -> Option<&'static str> {
    let mut field = FieldText::read(dom, slot)?;
    if let Some(redo) = undo_shortcut(key, modifiers) {
        let name = if redo { "historyRedo" } else { "historyUndo" };
        let has_step = !field.is_read_only && dom.has_field_step(slot, &field.value, redo);
        return has_step.then_some(name);
    }
    let by_word = if cfg!(target_os = "macos") {
        modifiers.alt
    } else {
        modifiers.ctrl
    };
    let is_selected = field.anchor != field.caret;
    if let Some(result) = field.copy(key, modifiers) {
        return (result.outcome == EditOutcome::Changed).then_some("deleteByCut");
    }
    if field.press(key, modifiers) != EditOutcome::Changed {
        return None;
    }
    Some(match key {
        "Backspace" if by_word && !is_selected => "deleteWordBackward",
        "Backspace" => "deleteContentBackward",
        "Delete" if by_word && !is_selected => "deleteWordForward",
        "Delete" => "deleteContentForward",
        _ => "insertLineBreak",
    })
}

/// Type or paste `text` over the selection of the field at `slot`. Return whether it changed.
pub(super) fn insert_text(dom: &mut SlabDom, slot: u32, text: &str, is_typed: bool) -> bool {
    let Some(mut field) = FieldText::read(dom, slot) else {
        return false;
    };
    let (start, end) = field.range();
    let kept = format!("{}{}", &field.value[..start], &field.value[end..]);
    let text = limit_to_max_length(dom, slot, &kept, text);
    if text.is_empty() {
        return false;
    }
    let before = field.state();
    field.replace_selection(&text);
    let after = field.state();
    field.write(dom, slot, true);
    dom.keep_field_step(slot, before, after, is_typed && start == end);
    true
}

/// Let `key` edit the field at `slot` or move its caret.
pub(super) fn press_key(
    dom: &mut SlabDom,
    slot: u32,
    key: &str,
    modifiers: WireModifiers,
) -> KeyResult {
    let unused = KeyResult {
        outcome: EditOutcome::Unused,
        copied_text: None,
    };
    let Some(mut field) = FieldText::read(dom, slot) else {
        return unused;
    };
    if let Some(redo) = undo_shortcut(key, modifiers) {
        let taken = (!field.is_read_only)
            .then(|| dom.take_field_step(slot, &field.value, redo))
            .flatten();
        let generation = dom.get(slot).map(|node| node.generation);
        let (Some(state), Some(generation)) = (taken, generation) else {
            return KeyResult {
                outcome: EditOutcome::Moved,
                copied_text: None,
            };
        };
        dom.set_value(slot, state.value);
        dom.set_text_selection(slot, generation, state.selection);
        return KeyResult {
            outcome: EditOutcome::Changed,
            copied_text: None,
        };
    }
    let before = field.state();
    if key == "Enter" && limit_to_max_length(dom, slot, &before.value, "\n").is_empty() {
        return unused;
    }
    let result = field.copy(key, modifiers).unwrap_or_else(|| KeyResult {
        outcome: field.press(key, modifiers),
        copied_text: None,
    });
    if result.outcome != EditOutcome::Unused {
        let is_changed = result.outcome == EditOutcome::Changed;
        let after = field.state();
        field.write(dom, slot, is_changed);
        if is_changed {
            dom.keep_field_step(slot, before, after, false);
        }
    }
    result
}

/// Return the UTF-16 offset of the caret in the field at `slot`.
pub(super) fn caret_offset(dom: &SlabDom, slot: u32) -> Option<usize> {
    let field = FieldText::read(dom, slot)?;
    Some(utf16_of(&field.value, field.caret))
}

/// Move the caret of the field at `slot` to `offset`. With `extends` the selection grows.
pub(super) fn move_caret(dom: &mut SlabDom, slot: u32, offset: usize, extends: bool) {
    if let Some(mut field) = FieldText::read(dom, slot) {
        field.caret = byte_of(&field.value, offset);
        if !extends {
            field.anchor = field.caret;
        }
        field.write(dom, slot, false);
    }
}

/// Select the text of the field at `slot`, or put the caret at its end.
pub(super) fn select_field(dom: &mut SlabDom, slot: u32, select_all: bool) {
    if let Some(mut field) = FieldText::read(dom, slot) {
        field.caret = field.value.len();
        field.anchor = if select_all { 0 } else { field.caret };
        field.write(dom, slot, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: WireModifiers = WireModifiers {
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };
    const SHIFT: WireModifiers = WireModifiers {
        shift: true,
        ..NONE
    };
    #[cfg(not(target_os = "macos"))]
    const CTRL: WireModifiers = WireModifiers { ctrl: true, ..NONE };

    /// `[` marks the anchor and `|` marks the caret. Without `[` nothing is selected.
    fn field(marked: &str, is_multiline: bool) -> FieldText {
        let caret = marked.replace('[', "").find('|').expect("caret");
        let anchor = marked.replace('|', "").find('[').unwrap_or(caret);
        FieldText {
            value: marked.replace(['[', '|'], ""),
            anchor,
            caret,
            is_multiline,
            is_password: false,
            is_read_only: false,
        }
    }

    fn after(marked: &str, keys: &[(&str, WireModifiers)]) -> FieldText {
        let mut text = field(marked, marked.contains('\n'));
        for (key, modifiers) in keys {
            text.press(key, *modifiers);
        }
        text
    }

    #[test]
    fn keys_move_the_caret_by_visible_characters() {
        let left = [("ArrowLeft", NONE)];
        assert_eq!(after("abc|", &left), field("ab|c", false));
        assert_eq!(after("|abc", &left), field("|abc", false));
        assert_eq!(after("ae\u{301}|", &left), field("a|e\u{301}", false));
        assert_eq!(after("x👨‍👩‍👧|", &left), field("x|👨‍👩‍👧", false));
        assert_eq!(after("a[bc|d", &left), field("a|bcd", false));
        assert_eq!(
            after("a[bc|d", &[("ArrowRight", NONE)]),
            field("abc|d", false)
        );
        assert_eq!(after("ab|c", &[("Home", NONE)]), field("|abc", false));
        assert_eq!(after("ab|c", &[("End", SHIFT)]), field("ab[c|", false));
    }

    #[test]
    fn keys_move_between_the_lines_of_a_text_area() {
        let text = "one\nlonger\nx|";
        assert_eq!(
            after(text, &[("ArrowUp", NONE)]),
            field("one\nl|onger\nx", true)
        );
        assert_eq!(
            after("one\nlonger|\nx", &[("ArrowDown", NONE)]),
            field("one\nlonger\nx|", true)
        );
        assert_eq!(
            after("one\nlon|ger", &[("Home", NONE)]),
            field("one\n|longer", true)
        );
    }

    #[test]
    fn delete_keys_remove_the_selection_or_one_character() {
        assert_eq!(after("ab|c", &[("Backspace", NONE)]), field("a|c", false));
        assert_eq!(after("ab|c", &[("Delete", NONE)]), field("ab|", false));
        assert_eq!(after("a[b|c", &[("Delete", NONE)]), field("a|c", false));
        assert_eq!(after("|abc", &[("Backspace", NONE)]), field("|abc", false));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn control_works_on_words_and_on_the_whole_text() {
        let left = [("ArrowLeft", CTRL)];
        assert_eq!(after("one two|", &left), field("one |two", false));
        assert_eq!(
            after("|one two", &[("ArrowRight", CTRL)]),
            field("one| two", false)
        );
        assert_eq!(
            after("one two|", &[("Backspace", CTRL)]),
            field("one |", false)
        );
        assert_eq!(after("ab|c", &[("a", CTRL)]), field("[abc|", false));
        assert_eq!(after("ab|c", &[("c", CTRL)]), field("ab|c", false));
        let mut password = field("one two|", false);
        password.is_password = true;
        password.press("ArrowLeft", CTRL);
        assert_eq!(password.caret, 0);
        password.press("a", CTRL);
        assert_eq!(password.selected_text(), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn copy_keeps_the_text_and_cut_removes_it() {
        let copied = |text: &mut FieldText, key| text.copy(key, CTRL).expect("shortcut");
        let mut text = field("a[bc|d", false);
        let result = copied(&mut text, "c");
        assert_eq!(result.copied_text.as_deref(), Some("bc"));
        assert_eq!(text, field("a[bc|d", false));
        text.is_read_only = true;
        assert_eq!(copied(&mut text, "x").outcome, EditOutcome::Moved);
        text.is_read_only = false;
        assert_eq!(copied(&mut text, "x").outcome, EditOutcome::Changed);
        assert_eq!(text, field("a|d", false));
        assert_eq!(copied(&mut text, "x").copied_text, None);
    }
}
