//! `rkyv` + `bytecheck` wire type for the mouse cursor of a page.

/// Mouse cursor that a page shows. The names are those of the CSS property `cursor`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub enum WireCursor {
    /// Standard platform arrow cursor.
    #[default]
    Default,
    /// Pointing hand cursor for links and interactive controls.
    Pointer,
    /// Text selection I-beam cursor.
    Text,
    /// Precision crosshair cursor.
    Crosshair,
    /// Omnidirectional move cursor.
    Move,
    /// Open hand cursor indicating draggable content.
    Grab,
    /// Closed hand cursor during an active drag.
    Grabbing,
    /// Prohibited action cursor.
    NotAllowed,
    /// Busy wait cursor.
    Wait,
    /// Background activity progress cursor.
    Progress,
    /// Contextual help cursor.
    Help,
    /// Column divider resize cursor.
    ColResize,
    /// Row divider resize cursor.
    RowResize,
    /// Horizontal east-west resize cursor.
    EwResize,
    /// Vertical north-south resize cursor.
    NsResize,
    /// Diagonal northeast-southwest resize cursor.
    NeswResize,
    /// Diagonal northwest-southeast resize cursor.
    NwseResize,
    /// Magnifying glass zoom-in cursor.
    ZoomIn,
    /// Magnifying glass zoom-out cursor.
    ZoomOut,
    /// Copy drag-and-drop cursor.
    Copy,
    /// Alias or shortcut drag-and-drop cursor.
    Alias,
    /// Context menu available cursor.
    ContextMenu,
    /// Hidden cursor.
    None,
    /// Spreadsheet cell selection cursor.
    Cell,
    /// I-beam for vertical text.
    VerticalText,
    /// Drop target that takes nothing.
    NoDrop,
    /// Scrolling in every direction.
    AllScroll,
    /// North edge resize cursor.
    NResize,
    /// East edge resize cursor.
    EResize,
    /// South edge resize cursor.
    SResize,
    /// West edge resize cursor.
    WResize,
    /// North-east corner resize cursor.
    NeResize,
    /// North-west corner resize cursor.
    NwResize,
    /// South-east corner resize cursor.
    SeResize,
    /// South-west corner resize cursor.
    SwResize,
}
