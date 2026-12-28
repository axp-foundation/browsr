//! Keyboard and pointer state that the window sends to the page.

use axp_browser_present::ViewerInputEvent;
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};

use crate::text_input::ClipboardBackend;

use super::is_primary_accel;

/// Largest text of one event in bytes.
const MAX_TEXT_CHUNK_BYTES: usize = 4096;

/// Input that the page of the window currently holds.
#[derive(Debug, Default)]
pub(crate) struct PageInputState {
    /// Keys that went down in the page. Only their releases go to the page.
    held: Vec<PhysicalKey>,
    pointer_inside: bool,
}

impl PageInputState {
    /// Send a key press to the page, with its text or the clipboard text of a paste shortcut.
    pub(crate) fn press(
        &mut self,
        modifiers: ModifiersState,
        event: &KeyEvent,
        clipboard: &mut dyn ClipboardBackend,
        out: &mut Vec<ViewerInputEvent>,
    ) {
        let Some(key) = page_key_name(&event.logical_key) else {
            return;
        };
        if !self.held.contains(&event.physical_key) {
            self.held.push(event.physical_key);
        }
        let is_paste =
            is_primary_accel(modifiers) && !modifiers.alt_key() && key.eq_ignore_ascii_case("v");
        out.push(modifiers_event(modifiers));
        out.push(ViewerInputEvent::KeyDown { key });
        if is_paste {
            if let Some(text) = clipboard.get_text() {
                push_pasted_text(&text, out);
            }
        } else if let Some(text) = event.text.as_ref().filter(|_| types_text(modifiers)) {
            push_text(text.chars().filter(|ch| !ch.is_control()), out);
        }
    }

    /// Send a key release to the page when the page got the press.
    pub(crate) fn release(
        &mut self,
        modifiers: ModifiersState,
        event: &KeyEvent,
        out: &mut Vec<ViewerInputEvent>,
    ) {
        let Some(index) = self.held.iter().position(|k| *k == event.physical_key) else {
            return;
        };
        self.held.swap_remove(index);
        if let Some(key) = page_key_name(&event.logical_key) {
            out.push(modifiers_event(modifiers));
            out.push(ViewerInputEvent::KeyUp { key });
        }
    }

    /// Send the pointer position. `None` means that the pointer is not over the page.
    pub(crate) fn pointer(&mut self, at: Option<(u32, u32)>, out: &mut Vec<ViewerInputEvent>) {
        let was_inside = std::mem::replace(&mut self.pointer_inside, at.is_some());
        match at {
            Some((x, y)) => out.push(ViewerInputEvent::PointerMove { x, y }),
            None if was_inside => out.push(ViewerInputEvent::PointerLeave),
            None => {}
        }
    }
}

/// Return whether a key types its character while `modifiers` are down.
///
/// Ctrl and Alt together are the AltGr key on Windows. Option types symbols on macOS.
fn types_text(modifiers: ModifiersState) -> bool {
    let (ctrl, alt) = (modifiers.control_key(), modifiers.alt_key());
    !modifiers.super_key() && (ctrl == alt || (alt && cfg!(target_os = "macos")))
}

/// Return the event that tells the page which modifier keys are down.
pub(crate) fn modifiers_event(modifiers: ModifiersState) -> ViewerInputEvent {
    ViewerInputEvent::Modifiers {
        ctrl: modifiers.control_key(),
        shift: modifiers.shift_key(),
        alt: modifiers.alt_key(),
        meta: modifiers.super_key(),
    }
}

/// Send clipboard text with its line breaks and tabs. The page drops them in one-line fields.
pub(crate) fn push_pasted_text(text: &str, out: &mut Vec<ViewerInputEvent>) {
    let text = text.replace("\r\n", "\n");
    let keeps = |ch: &char| !ch.is_control() || matches!(ch, '\n' | '\t');
    let parts = split_text(text.chars().filter(keeps));
    let last = parts.len().saturating_sub(1);
    out.extend(
        parts
            .into_iter()
            .enumerate()
            .map(|(index, text)| ViewerInputEvent::Paste {
                text,
                is_last: index == last,
            }),
    );
}

fn push_text(text: impl Iterator<Item = char>, out: &mut Vec<ViewerInputEvent>) {
    let parts = split_text(text);
    out.extend(
        parts
            .into_iter()
            .map(|text| ViewerInputEvent::TextInput { text }),
    );
}

/// Split `text` into parts that fit into one message.
fn split_text(text: impl Iterator<Item = char>) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    for ch in text {
        if part.len() + ch.len_utf8() > MAX_TEXT_CHUNK_BYTES {
            parts.push(std::mem::take(&mut part));
        }
        part.push(ch);
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

/// Return the `KeyboardEvent.key` value of `key`. Return `None` for keys that pages do not get.
fn page_key_name(key: &Key) -> Option<String> {
    let named = match key {
        Key::Character(text) => return Some(text.to_string()),
        Key::Named(named) => named,
        _ => return None,
    };
    let name = match named {
        NamedKey::Space => " ",
        NamedKey::Enter => "Enter",
        NamedKey::Escape => "Escape",
        NamedKey::Backspace => "Backspace",
        NamedKey::Delete => "Delete",
        NamedKey::Insert => "Insert",
        NamedKey::Tab => "Tab",
        NamedKey::ArrowUp => "ArrowUp",
        NamedKey::ArrowDown => "ArrowDown",
        NamedKey::ArrowLeft => "ArrowLeft",
        NamedKey::ArrowRight => "ArrowRight",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        NamedKey::Shift => "Shift",
        NamedKey::Control => "Control",
        NamedKey::Alt => "Alt",
        NamedKey::AltGraph => "AltGraph",
        NamedKey::Super | NamedKey::Meta => "Meta",
        NamedKey::CapsLock => "CapsLock",
        NamedKey::ContextMenu => "ContextMenu",
        NamedKey::Pause => "Pause",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        _ => return None,
    };
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_space_bar_and_editing_keys_have_page_names() {
        for (key, name) in [
            (NamedKey::Space, " "),
            (NamedKey::Delete, "Delete"),
            (NamedKey::PageDown, "PageDown"),
            (NamedKey::Super, "Meta"),
        ] {
            assert_eq!(page_key_name(&Key::Named(key)).as_deref(), Some(name));
        }
        assert_eq!(page_key_name(&Key::Dead(None)), None);
    }

    #[test]
    fn shortcuts_type_no_character() {
        let (ctrl, alt) = (ModifiersState::CONTROL, ModifiersState::ALT);
        assert!(types_text(ModifiersState::empty()));
        assert!(types_text(ModifiersState::SHIFT));
        assert!(types_text(ctrl | alt), "AltGr");
        assert!(!types_text(ctrl));
        assert!(!types_text(ctrl | ModifiersState::SHIFT));
        assert!(!types_text(ModifiersState::SUPER));
        assert_eq!(types_text(alt), cfg!(target_os = "macos"));
    }

    #[test]
    fn long_pasted_text_is_split_and_keeps_its_lines() {
        let mut out = Vec::new();
        push_pasted_text(&format!("a\u{7}\r\n{}", "é".repeat(3000)), &mut out);
        let texts: Vec<&str> = out
            .iter()
            .map(|e| match e {
                ViewerInputEvent::Paste { text, .. } => text.as_str(),
                other => panic!("unexpected event: {other:?}"),
            })
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(texts.iter().all(|t| t.len() <= MAX_TEXT_CHUNK_BYTES));
        assert_eq!(texts.concat(), format!("a\n{}", "é".repeat(3000)));
        let ends: Vec<bool> = out
            .iter()
            .map(|e| matches!(e, ViewerInputEvent::Paste { is_last: true, .. }))
            .collect();
        assert_eq!(ends, [false, true]);
    }

    #[test]
    fn the_page_learns_once_that_the_pointer_left() {
        let mut state = PageInputState::default();
        let mut out = Vec::new();
        state.pointer(None, &mut out);
        state.pointer(Some((3, 4)), &mut out);
        state.pointer(None, &mut out);
        state.pointer(None, &mut out);
        assert_eq!(
            out,
            [
                ViewerInputEvent::PointerMove { x: 3, y: 4 },
                ViewerInputEvent::PointerLeave
            ]
        );
    }
}
