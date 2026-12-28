//! Key events with the fields that pages read: `key`, `code`, `keyCode`, and the modifier keys.

use axp_browser_ipc::WireModifiers;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::click::run_key_action;
use crate::js::ecmar_rt::{js_bool, js_null, js_num, js_str, set_prop};
use crate::js::element::ElementHandle;
use crate::js::event_ctors::{build_event_object_with_proto, event_proto_by_name};
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::top_layer::{close_by_escape, note_user_gesture};

/// Step of one key stroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyPhase {
    /// The key goes down.
    Down,
    /// The key produces a character. The default action of Enter and Space belongs to this step.
    Press,
    /// The key goes up.
    Up,
}

impl KeyPhase {
    /// Return the name of the event.
    pub(crate) const fn event_type(self) -> &'static str {
        match self {
            Self::Down => "keydown",
            Self::Press => "keypress",
            Self::Up => "keyup",
        }
    }
}

/// Return the only character of `key`. Named keys such as `"Tab"` have none.
pub(crate) fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    chars.next().filter(|_| chars.next().is_none())
}

/// Return whether `key` fires `keypress` while `modifiers` are down.
pub(crate) fn fires_keypress(key: &str, modifiers: WireModifiers) -> bool {
    let is_shortcut = modifiers.ctrl || modifiers.alt || modifiers.meta;
    key == "Enter" || (single_char(key).is_some() && !is_shortcut)
}

/// Fire the event of `phase` on `target`, then its default action. Return whether a listener
/// canceled the event.
pub(super) fn deliver_key(
    vm: &mut Vm,
    target: &ElementHandle,
    phase: KeyPhase,
    key: &str,
    modifiers: WireModifiers,
) -> EcmaResult<bool> {
    if phase == KeyPhase::Down && key != "Escape" {
        note_user_gesture(vm);
    }
    let event = make_key_event(vm, phase, key, modifiers)?;
    let proceed =
        dispatch_event_args_on_handle(vm, target.clone(), &[JsValue::from_handle(event)])?;
    if !vm.is_truthy(proceed) {
        return Ok(true);
    }
    if phase == KeyPhase::Down && key == "Escape" {
        close_by_escape(vm, target.doc_id)?;
    }
    if phase == KeyPhase::Press {
        run_key_action(vm, target, key, modifiers)?;
    }
    Ok(false)
}

/// Set the modifier key fields of a mouse or key event.
pub(super) fn set_modifiers(
    vm: &mut Vm,
    event: Handle,
    modifiers: WireModifiers,
) -> EcmaResult<()> {
    for (name, down) in [
        ("ctrlKey", modifiers.ctrl),
        ("shiftKey", modifiers.shift),
        ("altKey", modifiers.alt),
        ("metaKey", modifiers.meta),
    ] {
        set_prop(vm, event, name, js_bool(down))?;
    }
    Ok(())
}

fn make_key_event(
    vm: &mut Vm,
    phase: KeyPhase,
    key: &str,
    modifiers: WireModifiers,
) -> EcmaResult<Handle> {
    let proto = event_proto_by_name(vm, "KeyboardEvent").or_else(|| vm.object_proto());
    let kind = phase.event_type();
    let event = build_event_object_with_proto(vm, proto, kind, true, true, Some(key), js_null())?;
    set_prop(vm, event, "composed", js_bool(true))?;
    let (code, virtual_code) = physical_key(key);
    let code = js_str(vm, &code)?;
    set_prop(vm, event, "code", code)?;
    let char_code = match (phase, key) {
        (KeyPhase::Press, "Enter") => 13,
        (KeyPhase::Press, _) => single_char(key).map_or(0, u32::from),
        _ => 0,
    };
    let key_code = if phase == KeyPhase::Press {
        char_code
    } else {
        virtual_code
    };
    for (name, value) in [
        ("keyCode", key_code),
        ("which", key_code),
        ("charCode", char_code),
        ("location", 0),
        ("detail", 0),
    ] {
        set_prop(vm, event, name, js_num(f64::from(value)))?;
    }
    for name in ["repeat", "isComposing"] {
        set_prop(vm, event, name, js_bool(false))?;
    }
    set_modifiers(vm, event, modifiers)?;
    Ok(event)
}

/// Return the `code` and the legacy `keyCode` of `key` on a US keyboard.
fn physical_key(key: &str) -> (String, u32) {
    if let Some(ch) = single_char(key) {
        return physical_char(ch);
    }
    let (code, value) = match key {
        "Backspace" => (key, 8),
        "Tab" => (key, 9),
        "Enter" => (key, 13),
        "Shift" => ("ShiftLeft", 16),
        "Control" => ("ControlLeft", 17),
        "Alt" => ("AltLeft", 18),
        "Pause" => (key, 19),
        "CapsLock" => (key, 20),
        "Escape" => (key, 27),
        "PageUp" => (key, 33),
        "PageDown" => (key, 34),
        "End" => (key, 35),
        "Home" => (key, 36),
        "ArrowLeft" => (key, 37),
        "ArrowUp" => (key, 38),
        "ArrowRight" => (key, 39),
        "ArrowDown" => (key, 40),
        "Insert" => (key, 45),
        "Delete" => (key, 46),
        "Meta" => ("MetaLeft", 91),
        "ContextMenu" => (key, 93),
        _ => {
            let number = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok());
            return match number.filter(|n| (1..=24).contains(n)) {
                Some(n) => (key.to_owned(), 111 + n),
                None => (String::new(), 0),
            };
        }
    };
    (code.to_owned(), value)
}

fn physical_char(ch: char) -> (String, u32) {
    if ch.is_ascii_alphabetic() {
        let upper = ch.to_ascii_uppercase();
        return (format!("Key{upper}"), u32::from(upper));
    }
    if ch.is_ascii_digit() {
        return (format!("Digit{ch}"), u32::from(ch));
    }
    if let Some(digit) = ")!@#$%^&*(".chars().position(|c| c == ch) {
        return (format!("Digit{digit}"), 48 + digit as u32);
    }
    let (code, value) = match ch {
        ' ' => ("Space", 32),
        ';' | ':' => ("Semicolon", 186),
        '=' | '+' => ("Equal", 187),
        ',' | '<' => ("Comma", 188),
        '-' | '_' => ("Minus", 189),
        '.' | '>' => ("Period", 190),
        '/' | '?' => ("Slash", 191),
        '`' | '~' => ("Backquote", 192),
        '[' | '{' => ("BracketLeft", 219),
        '\\' | '|' => ("Backslash", 220),
        ']' | '}' => ("BracketRight", 221),
        '\'' | '"' => ("Quote", 222),
        _ => ("", 0),
    };
    (code.to_owned(), value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_codes_of_a_us_keyboard() {
        let cases = [
            ("a", "KeyA", 65),
            ("Z", "KeyZ", 90),
            ("7", "Digit7", 55),
            ("@", "Digit2", 50),
            (" ", "Space", 32),
            ("Enter", "Enter", 13),
            ("F5", "F5", 116),
            ("Shift", "ShiftLeft", 16),
            (".", "Period", 190),
            ("é", "", 0),
        ];
        for (key, code, value) in cases {
            assert_eq!(physical_key(key), (code.to_owned(), value), "{key}");
        }
    }

    #[test]
    fn shortcuts_and_named_keys_fire_no_keypress() {
        let none = WireModifiers::default();
        let ctrl = WireModifiers { ctrl: true, ..none };
        assert!(fires_keypress("a", none));
        assert!(fires_keypress(" ", none));
        assert!(fires_keypress("Enter", ctrl));
        assert!(!fires_keypress("a", ctrl));
        assert!(!fires_keypress("Tab", none));
    }
}
