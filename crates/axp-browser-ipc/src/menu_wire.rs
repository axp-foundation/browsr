//! `rkyv` + `bytecheck` wire types for the menu of a page and for its commands.

/// Largest address in bytes that a [`WireMenuTarget`] carries. A longer one is left out.
pub const MAX_MENU_URL_BYTES: usize = 16 * 1024;

/// Most characters of selected text that a [`WireMenuTarget`] carries.
pub const MAX_MENU_TEXT_CHARS: usize = 1000;

/// Editing command that acts on the focused field or on the selection.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireEditCommand {
    /// Take the last change back.
    Undo,
    /// Do the last undone change again.
    Redo,
    /// Copy the selection and remove it.
    Cut,
    /// Copy the selection.
    Copy,
    /// Remove the selection.
    Delete,
    /// Select everything in the field or in the page.
    SelectAll,
}

/// What the browser does after an input that no listener canceled.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireInputFollowUp {
    /// Show the menu of the browser.
    Menu(Box<WireMenuTarget>),
    /// Go to the page before this one.
    Back,
    /// Go to the page after this one.
    Forward,
    /// The user selected this text. A middle click pastes it on systems that have a primary
    /// selection.
    Selected(String),
    /// A middle click in an editable field asks for the text that the user selected last.
    PasteSelected,
    /// The Tab key moves the focus into an iframe that another process renders.
    TabInto {
        /// Frame of the iframe.
        frame_id: u64,
        /// The key goes to the element before, so the focus enters at the end.
        backward: bool,
    },
    /// The Tab key moves the focus out of this frame, into the page around it.
    TabOut {
        /// The key goes to the element before.
        backward: bool,
    },
}

/// Place in a page for which the user wants a menu.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub struct WireMenuTarget {
    /// Horizontal place in the viewport of the frame, in CSS pixels.
    pub x: i32,
    /// Vertical place in the viewport of the frame, in CSS pixels.
    pub y: i32,
    /// Address of the link around the place.
    pub link_url: Option<String>,
    /// Address of the image at the place.
    pub image_url: Option<String>,
    /// Start of the selected text, up to [`MAX_MENU_TEXT_CHARS`] characters.
    pub selected_text: String,
    /// State of the editable field at the place.
    pub field: Option<WireMenuField>,
}

/// State of an editable field for its menu.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub struct WireMenuField {
    /// The field has a change to take back.
    pub can_undo: bool,
    /// The field has an undone change.
    pub can_redo: bool,
    /// The user can remove the selected text.
    pub can_delete: bool,
    /// The user can copy the selected text. A password stays in its field.
    pub can_copy: bool,
}
