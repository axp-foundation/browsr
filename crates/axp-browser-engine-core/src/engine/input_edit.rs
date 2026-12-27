//! Key and text input for the focused element.

use axp_browser_ipc::WireInputOutcome;

use crate::dom::SlabDom;
use crate::js::activation::{UserEvent, is_tab_stop};

use super::child_frames::document_dom_mut;
use super::ime::{
    append_text_to_contenteditable, insert_br_in_contenteditable, pop_char_from_contenteditable,
    record_ime_sequence, try_exec_command_on_selection,
};
use super::input_context::{ElementRef, InputContext, bump_version, restyle_for_interaction};
use super::input_helpers::{EditableKind, editable_kind, editable_value, limit_to_max_length};

impl InputContext<'_> {
    pub(super) fn text_input(&mut self, text: &str) -> WireInputOutcome {
        let filtered: String = text.chars().filter(|ch| !ch.is_control()).collect();
        let Some((target, kind)) = self.editable().filter(|_| !filtered.is_empty()) else {
            return self.outcome(false);
        };
        match kind {
            EditableKind::FormControl => {
                record_ime_sequence(self.frame, &filtered);
                self.edit_dom(&target, |dom, slot| {
                    let mut value = editable_value(dom, slot);
                    value.push_str(&limit_to_max_length(dom, slot, &value, &filtered));
                    dom.set_value(slot, value);
                });
                bump_version(self.frame);
            }
            EditableKind::ContentEditable => {
                if self
                    .send_event(&target, "beforeinput", true, None)
                    .prevented
                {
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
        self.send_event(&target, "input", false, None);
        self.outcome(true)
    }

    pub(super) fn key_down(&mut self, key: &str) -> WireInputOutcome {
        let target = self.key_target();
        self.record_activation(target.as_ref().and_then(|t| t.child.as_ref()));
        if let Some(target) = target {
            let sent = self.send_event(&target, "keydown", true, Some(key));
            // The key can press a button, follow a link, or submit a form.
            let navigates = matches!(key, "Enter" | " ") && self.frame.pending_navigation.is_some();
            if sent.prevented || navigates {
                return self.outcome(true);
            }
        }
        match key {
            "Backspace" => self.edit_key("delete", |dom, slot, kind| match kind {
                EditableKind::FormControl => {
                    let mut value = editable_value(dom, slot);
                    let changed = value.pop().is_some();
                    if changed {
                        dom.set_value(slot, value);
                    }
                    changed
                }
                EditableKind::ContentEditable => pop_char_from_contenteditable(dom, slot),
            }),
            "Delete" => self.edit_key("forwardDelete", |_, _, _| false),
            // The default action of `keydown` already submitted a form.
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
                if is_multiline {
                    let mut value = editable_value(dom, slot);
                    value.push_str(&limit_to_max_length(dom, slot, &value, "\n"));
                    dom.set_value(slot, value);
                }
                is_multiline
            }),
            "Tab" => self.tab(),
            _ => self.outcome(false),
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
        if is_rich
            && self
                .send_event(&target, "beforeinput", true, None)
                .prevented
        {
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
        self.send_event(&target, "input", false, None);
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

    /// Move the focus to the next element that the Tab key stops at.
    fn tab(&mut self) -> WireInputOutcome {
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
        let next = position.map_or(0, |index| (index + 1) % stops.len());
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
        if !self.send(&target, UserEvent::Focus).focus_moved {
            self.set_focus(Some(&target));
        }
        restyle_for_interaction(self.frame);
        self.outcome(true)
    }
}
