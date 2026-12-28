//! Key and text input for the focused element.

use axp_browser_ipc::{WireInputOutcome, WireModifiers};

use crate::dom::SlabDom;
use crate::js::activation::{KeyPhase, UserEvent, fires_keypress, is_tab_stop, single_char};

use super::child_frames::document_dom_mut;
use super::ime::{
    append_text_to_contenteditable, insert_br_in_contenteditable, pop_char_from_contenteditable,
    record_ime_sequence, try_exec_command_on_selection,
};
use super::input_context::{ElementRef, InputContext, bump_version, restyle_for_interaction};
use super::input_helpers::{EditableKind, editable_kind, is_text_field};
use super::input_scroll::ScrollStep;
use super::text_edit::{EditOutcome, copy_shortcut, insert_text, press_key, select_field};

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
}

impl InputContext<'_> {
    pub(super) fn text_input(&mut self, text: &str) -> WireInputOutcome {
        if self.frame.keys.drops_text {
            return self.outcome(false);
        }
        let Some((target, kind)) = self.editable() else {
            return self.outcome(false);
        };
        let keeps_lines = kind == EditableKind::FormControl && self.is_text_area(&target);
        let filtered: String = text
            .replace("\r\n", "\n")
            .chars()
            .filter(|ch| !ch.is_control() || (keeps_lines && matches!(ch, '\n' | '\t')))
            .collect();
        if filtered.is_empty() {
            return self.outcome(false);
        }
        match kind {
            EditableKind::FormControl => {
                record_ime_sequence(self.frame, &filtered);
                let changed = self.edit_dom(&target, |dom, slot| insert_text(dom, slot, &filtered));
                if changed != Some(true) {
                    return self.outcome(false);
                }
                bump_version(self.frame);
            }
            EditableKind::ContentEditable => {
                if self.send_event(&target, "beforeinput", true).prevented {
                    return self.outcome(true);
                }
                record_ime_sequence(self.frame, &filtered);
                if !self.exec_command(&target, "insertText", &filtered) {
                    self.edit_dom(&target, |dom, slot| {
                        append_text_to_contenteditable(dom, slot, &filtered);
                    });
                }
                restyle_for_interaction(self.frame);
            }
        }
        self.send_event(&target, "input", false);
        self.outcome(true)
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
        self.text_input(&text)
    }

    pub(super) fn key_down(&mut self, key: &str) -> WireInputOutcome {
        let target = self.key_target();
        self.record_activation(target.as_ref().and_then(|t| t.child.as_ref()));
        let modifiers = self.frame.keys.modifiers;
        let mut prevented =
            target.is_some_and(|t| self.send_key(&t, KeyPhase::Down, key).prevented);
        // A `keydown` listener can move the focus.
        if !prevented
            && fires_keypress(key, modifiers)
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
        if let Some(is_cut) = copy_shortcut(key, modifiers)
            && let Some(target) = self.key_target()
            && self.send(&target, UserEvent::Copy { is_cut }).prevented
        {
            restyle_for_interaction(self.frame);
            return self.outcome(true);
        }
        if let Some(outcome) = self.press_in_field(key, modifiers) {
            return outcome;
        }
        match key {
            "Backspace" => self.edit_key("delete", |dom, slot, _| {
                pop_char_from_contenteditable(dom, slot)
            }),
            "Delete" => self.edit_key("forwardDelete", |_, _, _| false),
            // The default action of `keypress` already submitted a form.
            "Enter" => self.edit_key("insertLineBreak", |dom, slot, kind| {
                let is_rich = kind == EditableKind::ContentEditable;
                if is_rich {
                    insert_br_in_contenteditable(dom, slot);
                    return true;
                }
                let is_multiline = dom
                    .get(slot)
                    .and_then(|n| n.tag())
                    .is_some_and(|t| t.eq_ignore_ascii_case("textarea"));
                is_multiline && insert_text(dom, slot, "\n")
            }),
            "Tab" => self.tab(modifiers.shift),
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

    fn is_text_area(&self, target: &ElementRef) -> bool {
        self.dom(target.child.as_ref())
            .and_then(|dom| dom.get(target.slot)?.tag())
            .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"))
    }

    fn is_text_field(&self, target: &ElementRef) -> bool {
        self.dom(target.child.as_ref())
            .and_then(|dom| dom.get_checked(target.slot, target.generation))
            .is_some_and(is_text_field)
    }

    /// Let the focused text field use `key`. Return `None` when no field uses it.
    fn press_in_field(&mut self, key: &str, modifiers: WireModifiers) -> Option<WireInputOutcome> {
        let target = self.focused().filter(|target| self.is_text_field(target))?;
        let pressed = self.edit_dom(&target, |dom, slot| press_key(dom, slot, key, modifiers))?;
        match pressed.outcome {
            EditOutcome::Unused => return None,
            EditOutcome::Moved => bump_version(self.frame),
            EditOutcome::Changed => {
                bump_version(self.frame);
                self.send_event(&target, "input", false);
            }
        }
        self.frame.keys.copied_text = pressed.copied_text;
        Some(self.outcome(true))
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

    /// Run `edit` for an editing key, or `command` when a rich text selection exists.
    fn edit_key(
        &mut self,
        command: &str,
        edit: impl FnOnce(&mut SlabDom, u32, EditableKind) -> bool,
    ) -> WireInputOutcome {
        let Some((target, kind)) = self.editable() else {
            return self.outcome(false);
        };
        let is_rich = kind == EditableKind::ContentEditable;
        if is_rich && self.send_event(&target, "beforeinput", true).prevented {
            return self.outcome(true);
        }
        let changed = (is_rich && self.exec_command(&target, command, ""))
            || self
                .edit_dom(&target, |dom, slot| edit(dom, slot, kind))
                .unwrap_or(false);
        if !changed {
            return self.outcome(false);
        }
        if is_rich {
            restyle_for_interaction(self.frame);
        } else {
            bump_version(self.frame);
        }
        self.send_event(&target, "input", false);
        self.outcome(true)
    }

    fn edit_dom<T>(
        &mut self,
        target: &ElementRef,
        edit: impl FnOnce(&mut SlabDom, u32) -> T,
    ) -> Option<T> {
        let dom = document_dom_mut(self.frame, target.child.as_ref())?;
        Some(edit(dom, target.slot))
    }

    /// Run an editing command on the selection of the page. An iframe has no selection here.
    fn exec_command(&mut self, target: &ElementRef, command: &str, value: &str) -> bool {
        if target.child.is_some() {
            return false;
        }
        let key = self.frame.storage_key();
        let local_storage = self.storage.entry(key).or_default();
        try_exec_command_on_selection(self.frame, command, value, self.fetch_cache, local_storage)
    }

    /// Move the focus to the next element that the Tab key stops at, or to the one before.
    fn tab(&mut self, backward: bool) -> WireInputOutcome {
        let current = self.focused();
        let child = current.as_ref().and_then(|c| c.child.clone());
        let stops: Vec<(u32, u32)> = self
            .dom(child.as_ref())
            .map(|dom| {
                dom.iter_slots()
                    .filter(|n| dom.is_connected(n.slot_index) && is_tab_stop(dom, n.slot_index))
                    .map(|n| (n.slot_index, n.generation))
                    .collect()
            })
            .unwrap_or_default();
        let position = current
            .as_ref()
            .and_then(|c| stops.iter().position(|s| *s == (c.slot, c.generation)));
        let next = match (position, backward) {
            (Some(index), false) => (index + 1) % stops.len(),
            (Some(index), true) => (index + stops.len() - 1) % stops.len(),
            (None, false) => 0,
            (None, true) => stops.len().saturating_sub(1),
        };
        let Some(&(slot, generation)) = stops.get(next) else {
            return self.outcome(false);
        };
        let target = ElementRef {
            child,
            slot,
            generation,
        };
        if current.as_ref() == Some(&target) {
            return self.outcome(false);
        }
        if !self.is_text_area(&target) {
            self.select_in_field(&target, true);
        }
        if !self.send(&target, UserEvent::Focus).focus_moved {
            self.set_focus(Some(&target));
        }
        restyle_for_interaction(self.frame);
        self.frame.history_scroll.cancel_restore();
        self.show_focused();
        self.outcome(true)
    }
}
