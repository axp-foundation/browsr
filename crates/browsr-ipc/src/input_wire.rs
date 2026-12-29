//! `rkyv` + `bytecheck` wire types for interactive user input forwarding.

use crate::cursor_wire::WireCursor;
use crate::menu_wire::{WireEditCommand, WireInputFollowUp};
use crate::navigation_wire::WireNavigation;

/// Modifier keys that the user holds down.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub struct WireModifiers {
    /// Control key.
    pub ctrl: bool,
    /// Shift key.
    pub shift: bool,
    /// Alt or Option key.
    pub alt: bool,
    /// Command, Windows, or Super key.
    pub meta: bool,
}

/// Interactive input event forwarded from the host shell to a renderer frame.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireInputEvent {
    /// Pointer moved inside the frame viewport.
    PointerMove {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
    },
    /// Pointer button pressed inside the frame viewport.
    PointerDown {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
        /// Button index (`0` = primary/left).
        button: u8,
    },
    /// Pointer button released inside the frame viewport.
    PointerUp {
        /// Horizontal viewport coordinate in CSS pixels.
        x: u32,
        /// Vertical viewport coordinate in CSS pixels.
        y: u32,
        /// Button index (`0` = primary/left).
        button: u8,
    },
    /// Time passed while the primary button is down. A selection scrolls what it leaves.
    DragStep {
        /// Horizontal place in CSS pixels. It can be outside the frame viewport.
        x: i32,
        /// Vertical place in CSS pixels. It can be outside the frame viewport.
        y: i32,
    },
    /// Scroll wheel delta in CSS pixels.
    Wheel {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
    },
    /// Named or character key press.
    KeyDown {
        /// Key identifier (for example `"Enter"`, `"Backspace"`, `"Tab"`).
        key: String,
    },
    /// Committed text or IME input payload.
    TextInput {
        /// Text string to insert into the focused control.
        text: String,
    },
    /// One part of a text that the user pastes.
    Paste {
        /// The next part of the text.
        text: String,
        /// The text is complete with this part.
        is_last: bool,
    },
    /// The Tab key brings the focus from a frame of another process into this one.
    Tab {
        /// Iframe of this page that the focus comes from. `None` is the page around this frame.
        from: Option<u64>,
        /// The key goes to the element before.
        backward: bool,
    },
    /// The user moved the focus to a frame of another process.
    Blur,
    /// The pointer left the frame viewport.
    PointerLeave,
    /// Named or character key release.
    KeyUp {
        /// Key identifier, as in [`WireInputEvent::KeyDown`].
        key: String,
    },
    /// The page got or lost the keyboard focus. Scripts learn it before the next event.
    PageFocus {
        /// Keys go to the page.
        focused: bool,
    },
    /// Modifier keys that apply to the pointer and key events after this one.
    Modifiers(WireModifiers),
    /// The user chose an editing command in a menu of the browser.
    Edit(WireEditCommand),
}

/// Largest text in bytes that a page can copy. A larger text is not copied.
pub const MAX_COPIED_TEXT_BYTES: usize = 1024 * 1024;

/// Result returned by a renderer after handling a [`WireInputEvent`].
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireInputOutcome {
    /// `true` when the input changed DOM, focus, scroll, or requested navigation.
    pub applied: bool,
    /// Navigation that the input caused by a link, form, or script.
    pub navigation: Option<WireNavigation>,
    /// Renderer mutation sequence after handling the event.
    pub mutation_seq: u64,
    /// Renderer projection cursor after handling the event.
    pub cursor: u64,
    /// Text that a copy or cut key took from a text field.
    pub copied_text: Option<String>,
    /// What the browser does next, because no listener canceled the input.
    pub follow_up: Option<WireInputFollowUp>,
    /// Cursor for the place under the mouse, when the input can change it.
    pub pointer: Option<WireCursor>,
}
