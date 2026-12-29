//! Menu that the browser shows for a place in a page.

use serde::{Deserialize, Serialize};

/// Editing command for the focused field or the selection of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageEditCommand {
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

/// Place in a page for which the user wants a menu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMenu {
    /// Horizontal place in the page area, in CSS pixels.
    pub x: i32,
    /// Vertical place in the page area, in CSS pixels.
    pub y: i32,
    /// Address of the link around the place.
    pub link_url: Option<String>,
    /// Address of the image at the place.
    pub image_url: Option<String>,
    /// Start of the selected text.
    pub selected_text: String,
    /// State of the editable field at the place.
    pub field: Option<PageMenuField>,
}

/// State of an editable field for its menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMenuField {
    /// The field has a change to take back.
    pub can_undo: bool,
    /// The field has an undone change.
    pub can_redo: bool,
    /// The user can remove the selected text.
    pub can_delete: bool,
    /// The user can copy the selected text.
    pub can_copy: bool,
}
