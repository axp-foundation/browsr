//! Key and text input for the focused element.

use browsr_ipc::{WireEditCommand, WireInputOutcome, WireModifiers};

use crate::dom::SlabDom;
use crate::js::activation::{KeyPhase, UserEvent, fires_keypress, single_char};
use crate::js::rich_edit::{Amount, EditCommand, Format, InputChange, Style};
use crate::raster::LineMove;

use super::child_frames::document_dom_mut;
use super::ime::record_ime_sequence;
use super::input_context::{ElementRef, InputContext, bump_version, restyle_for_interaction};
use super::input_helpers::{EditableKind, editable_kind, is_text_field};
use super::input_scroll::ScrollStep;
use super::text_edit::{
    EditOutcome, caret_offset, copy_shortcut, insert_text, move_caret, peek_key, press_key,
    select_field,
};

/// Distance of one arrow key step in CSS pixels.
const ARROW_SCROLL: f32 = 40.0;

/// Part of the viewport that a page step moves.
const PAGE_SCROLL: f32 = 0.875;

/// Controls that use the scroll keys themselves.
const KEY_CONTROLS: &[&str] = &["input", "textarea", "select", "button", "summary"];

/// Largest text that the user can paste.
const MAX_PASTE_BYTES: usize = 8 * 1024 * 1024;

/// Keyboard state of one page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct KeyState {
    /// Modifier keys that are down.
    pub(super) modifiers: WireModifiers,
    /// A listener canceled the key, so its text does not go into the page.
    drops_text: bool,
    /// Pasted text that arrived so far.
    pasted: String,
    /// The pasted text is over [`MAX_PASTE_BYTES`], so nothing of it goes into the page.
    is_paste_too_large: bool,
    /// Text that the current key copied.
    pub(super) copied_text: Option<String>,
    /// Phase of the text caret.
    pub(super) caret: super::caret_blink::CaretBlink,
}

impl InputContext<'_> {
    pub(super) fn text_input(&mut self, text: &str) -> WireInputOutcome {
        self.insert(text, false)
    }

    /// Put typed or pasted text into the focused element.
    fn insert(&mut self, text: &str, is_pasted: bool) -> WireInputOutcome {
        if self.frame.keys.drops_text {
            return self.outcome(false);
        }
        let Some((target, kind)) = self.editable() else {
            return self.outcome(false);
        };
        let is_rich = kind == EditableKind::ContentEditable;
        let keeps_lines = is_rich || self.is_text_area(&target);
        let filtered: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter(|ch| !ch.is_control() || (keeps_lines && matches!(ch, '\n' | '\t')))
            .collect();
        if filtered.is_empty() {
            return self.outcome(false);
        }
        let command = if is_pasted {
            EditCommand::Paste(filtered.clone())
        } else {
            EditCommand::Text(filtered.clone())
        };
        if is_rich {
            record_ime_sequence(self.frame, &filtered);
            return self.edit_rich(&target, command);
        }
        let mut change = command.change();
        change.transfer = None;
        change.data = Some(filtered.clone());
        if self.field_event(&target, true, &change) {
            return self.outcome(true);
        }
        record_ime_sequence(self.frame, &filtered);
        let is_typed = !is_pasted;
        self.frame.selecting.field_goal_x = None;
        let changed = self.edit_dom(&target, |dom, slot| {
            insert_text(dom, slot, &filtered, is_typed)
        });
        if changed != Some(true) {
            return self.outcome(false);
        }
        bump_version(self.frame);
        self.field_event(&target, false, &change);
        self.show_field_caret(&target);
        self.outcome(true)
    }

    /// Fire `beforeinput` or `input` at a text field. Return whether a listener canceled it.
    fn field_event(&mut self, target: &ElementRef, is_before: bool, change: &InputChange) -> bool {
        let event = UserEvent::FieldInput {
            is_before,
            change: change.clone(),
        };
        self.send(target, event).prevented
    }

    /// Run `command` on the editable element around `target`.
    fn edit_rich(&mut self, target: &ElementRef, command: EditCommand) -> WireInputOutcome {
        self.frame.ensure_layout_fresh();
        let keeps_spaces = self.shows_all_spaces(target);
        self.send(
            target,
            UserEvent::Edit {
                command,
                keeps_spaces,
            },
        );
        restyle_for_interaction(self.frame);
        self.show_caret(target.child.as_ref());
        self.outcome(true)
    }

    /// Let the focused editable element use an editing key. Return `None` when it does not.
    fn press_in_editor(&mut self, key: &str, modifiers: WireModifiers) -> Option<WireInputOutcome> {
        let (target, kind) = self.editable()?;
        if kind != EditableKind::ContentEditable {
            return None;
        }
        let is_command = modifiers.ctrl || modifiers.meta;
        let amount = if is_command {
            Amount::Word
        } else {
            Amount::Character
        };
        let command = match key {
            "Backspace" => EditCommand::Delete {
                amount,
                forward: false,
            },
            "Delete" => EditCommand::Delete {
                amount,
                forward: true,
            },
            "Enter" if modifiers.shift => EditCommand::LineBreak,
            "Enter" => EditCommand::Paragraph,
            _ if !is_command || modifiers.alt => return None,
            _ => match (key.to_ascii_lowercase().as_str(), modifiers.shift) {
                ("b", false) => EditCommand::Style(Style::Toggle(Format::Bold)),
                ("i", false) => EditCommand::Style(Style::Toggle(Format::Italic)),
                ("u", false) => EditCommand::Style(Style::Toggle(Format::Underline)),
                ("z", false) => EditCommand::Undo,
                ("z", true) | ("y", false) => EditCommand::Redo,
                _ => return None,
            },
        };
        Some(self.edit_rich(&target, command))
    }

    /// Take the next part of a pasted text. Paste it when `is_last` is set.
    pub(super) fn paste(&mut self, part: &str, is_last: bool) -> WireInputOutcome {
        let room = MAX_PASTE_BYTES.saturating_sub(self.frame.keys.pasted.len());
        if part.len() <= room {
            self.frame.keys.pasted.push_str(part);
        } else {
            self.frame.keys.is_paste_too_large = true;
        }
        if !is_last {
            return self.outcome(false);
        }
        let text = std::mem::take(&mut self.frame.keys.pasted);
        let is_too_large = std::mem::take(&mut self.frame.keys.is_paste_too_large);
        // A `keydown` listener that cancels the shortcut stops the paste.
        if is_too_large || text.is_empty() || self.frame.keys.drops_text {
            return self.outcome(false);
        }
        if let Some(target) = self.key_target() {
            let offer = UserEvent::Paste { text: text.clone() };
            if self.send(&target, offer).prevented {
                restyle_for_interaction(self.frame);
                return self.outcome(true);
            }
        }
        self.insert(&text, true)
    }

    pub(super) fn key_down(&mut self, key: &str) -> WireInputOutcome {
        let target = self.key_target();
        self.record_activation(target.as_ref().and_then(|t| t.child.as_ref()));
        let modifiers = self.frame.keys.modifiers;
        let mut prevented =
            target.is_some_and(|t| self.send_key(&t, KeyPhase::Down, key).prevented);
        // A `keydown` listener can move the focus.
        if !prevented
            && fires_keypress(key, modifiers.into())
            && let Some(target) = self.key_target()
        {
            prevented = self.send_key(&target, KeyPhase::Press, key).prevented;
        }
        self.frame.keys.drops_text = prevented && single_char(key).is_some();
        // The key can press a button, follow a link, or submit a form.
        let navigates = matches!(key, "Enter" | " ") && self.frame.pending_navigation.is_some();
        if prevented || navigates {
            return self.outcome(true);
        }
        self.run_key(key, modifiers)
    }

    /// Run an editing command that the user chose in a menu.
    pub(super) fn edit(&mut self, command: WireEditCommand) -> WireInputOutcome {
        let target = self.key_target();
        self.record_activation(target.as_ref().and_then(|t| t.child.as_ref()));
        let (key, shift) = match command {
            WireEditCommand::Undo => ("z", false),
            WireEditCommand::Redo => ("z", true),
            WireEditCommand::Cut => ("x", false),
            WireEditCommand::Copy => ("c", false),
            WireEditCommand::SelectAll => ("a", false),
            WireEditCommand::Delete => return self.run_key("Delete", WireModifiers::default()),
        };
        let modifiers = WireModifiers {
            ctrl: !cfg!(target_os = "macos"),
            meta: cfg!(target_os = "macos"),
            shift,
            ..WireModifiers::default()
        };
        self.run_key(key, modifiers)
    }

    /// Do what `key` does when no listener cancels it.
    fn run_key(&mut self, key: &str, modifiers: WireModifiers) -> WireInputOutcome {
        if let Some(is_cut) = copy_shortcut(key, modifiers)
            && let Some(target) = self.key_target()
        {
            if self.send(&target, UserEvent::Copy { is_cut }).prevented {
                restyle_for_interaction(self.frame);
                return self.outcome(true);
            }
            if let Some(outcome) = self.copy_without_realm() {
                return outcome;
            }
        }
        if let Some(outcome) = self.press_in_field(key, modifiers) {
            return outcome;
        }
        if let Some(outcome) = self.press_in_page(key, modifiers) {
            return outcome;
        }
        if let Some(outcome) = self.press_in_editor(key, modifiers) {
            return outcome;
        }
        if let Some(outcome) = self.step_radio(key, modifiers) {
            return outcome;
        }
        match key {
            "Tab" => self.tab(modifiers.shift),
            "ContextMenu" => self.menu_by_key(),
            "F10" if modifiers.shift => self.menu_by_key(),
            _ => match self.scroll_step(key, modifiers) {
                Some(step) => self.scroll_by_key(step),
                None => self.outcome(false),
            },
        }
    }

    pub(super) fn key_up(&mut self, key: &str) -> WireInputOutcome {
        self.frame.keys.drops_text = false;
        if let Some(target) = self.key_target() {
            self.send_key(&target, KeyPhase::Up, key);
        }
        self.outcome(false)
    }

    /// Return how far `key` scrolls. Return `None` when the focused control uses the key.
    fn scroll_step(&self, key: &str, modifiers: WireModifiers) -> Option<ScrollStep> {
        if modifiers.ctrl || modifiers.alt || modifiers.meta || self.editable().is_some() {
            return None;
        }
        if let Some(target) = self.focused() {
            let tag = self.dom(target.child.as_ref())?.get(target.slot)?.tag();
            if tag.is_some_and(|t| KEY_CONTROLS.iter().any(|c| t.eq_ignore_ascii_case(c))) {
                return None;
            }
        }
        Some(match key {
            "ArrowUp" => ScrollStep::Pixels(0.0, -ARROW_SCROLL),
            "ArrowDown" => ScrollStep::Pixels(0.0, ARROW_SCROLL),
            "ArrowLeft" => ScrollStep::Pixels(-ARROW_SCROLL, 0.0),
            "ArrowRight" => ScrollStep::Pixels(ARROW_SCROLL, 0.0),
            "PageUp" => ScrollStep::Pages(-PAGE_SCROLL),
            "PageDown" => ScrollStep::Pages(PAGE_SCROLL),
            " " if modifiers.shift => ScrollStep::Pages(-PAGE_SCROLL),
            " " => ScrollStep::Pages(PAGE_SCROLL),
            "Home" => ScrollStep::Pixels(0.0, f32::MIN),
            "End" => ScrollStep::Pixels(0.0, f32::MAX),
            _ => return None,
        })
    }

    pub(super) fn is_text_area(&self, target: &ElementRef) -> bool {
        self.dom(target.child.as_ref())
            .and_then(|dom| dom.get(target.slot)?.tag())
            .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"))
    }

    pub(super) fn is_text_field(&self, target: &ElementRef) -> bool {
        self.dom(target.child.as_ref())
            .and_then(|dom| dom.get_checked(target.slot, target.generation))
            .is_some_and(is_text_field)
    }

    /// Let the focused text field use `key`. Return `None` when no field uses it.
    fn press_in_field(&mut self, key: &str, modifiers: WireModifiers) -> Option<WireInputOutcome> {
        let target = self.focused().filter(|target| self.is_text_field(target))?;
        if self.step_by_line(&target, key, modifiers) {
            bump_version(self.frame);
            self.show_field_caret(&target);
            return Some(self.outcome(true));
        }
        let peeked = {
            let dom = self.dom(target.child.as_ref())?;
            peek_key(dom, target.slot, key, modifiers)
        };
        let change = peeked.map(|input_type| InputChange {
            input_type,
            ..InputChange::default()
        });
        if let Some(change) = &change
            && self.field_event(&target, true, change)
        {
            return Some(self.outcome(true));
        }
        let pressed = self.edit_dom(&target, |dom, slot| press_key(dom, slot, key, modifiers))?;
        match pressed.outcome {
            EditOutcome::Unused => return None,
            EditOutcome::Moved => bump_version(self.frame),
            EditOutcome::Changed => {
                bump_version(self.frame);
                self.field_event(&target, false, &change.unwrap_or_default());
            }
        }
        self.frame.keys.copied_text = pressed.copied_text;
        // Copying and selecting everything leave the text where it is.
        let is_shortcut = modifiers.ctrl || modifiers.meta;
        let stays = pressed.outcome == EditOutcome::Moved
            && is_shortcut
            && ["a", "c"].iter().any(|kept| key.eq_ignore_ascii_case(kept));
        if !stays {
            self.show_field_caret(&target);
        }
        Some(self.outcome(true))
    }

    /// Move the caret of a `<textarea>` along the lines that the user sees. Return whether `key`
    /// does that.
    fn step_by_line(&mut self, target: &ElementRef, key: &str, modifiers: WireModifiers) -> bool {
        let goal_x = self.frame.selecting.field_goal_x.take();
        let step = match key {
            "ArrowUp" => LineMove::Up,
            "ArrowDown" => LineMove::Down,
            "Home" => LineMove::Start,
            "End" => LineMove::End,
            "PageUp" => LineMove::PageUp,
            "PageDown" => LineMove::PageDown,
            _ => return false,
        };
        if modifiers.ctrl || modifiers.alt || modifiers.meta || !self.is_text_area(target) {
            return false;
        }
        self.frame.ensure_layout_fresh();
        let slot = target.slot;
        let found = self.read_document(target.child.as_ref(), |document| {
            document.field_step(slot, caret_offset(document.dom, slot)?, step, goal_x)
        });
        let Some((offset, x)) = found.flatten() else {
            return false;
        };
        self.edit_dom(target, |dom, slot| {
            move_caret(dom, slot, offset, modifiers.shift);
        });
        let keeps_x = !matches!(step, LineMove::Start | LineMove::End);
        self.frame.selecting.field_goal_x = keeps_x.then_some(x);
        true
    }

    /// Select the text of the field `target`, or put the caret at its end.
    pub(super) fn select_in_field(&mut self, target: &ElementRef, select_all: bool) {
        if self.is_text_field(target) {
            self.edit_dom(target, |dom, slot| select_field(dom, slot, select_all));
        }
    }

    /// Return the focused element when the user can type into it.
    fn editable(&self) -> Option<(ElementRef, EditableKind)> {
        let target = self.focused()?;
        let dom = self.dom(target.child.as_ref())?;
        let kind = editable_kind(dom, target.slot, target.generation)?;
        Some((target, kind))
    }

    fn edit_dom<T>(
        &mut self,
        target: &ElementRef,
        edit: impl FnOnce(&mut SlabDom, u32) -> T,
    ) -> Option<T> {
        let dom = document_dom_mut(self.frame, target.child.as_ref())?;
        Some(edit(dom, target.slot))
    }
}
