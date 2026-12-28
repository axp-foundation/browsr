//! Mouse cursor of a page for the window.

use axp_browser_ipc::WireCursor;
use axp_browser_proto::CursorKind;

/// Return the window message for the cursor that a renderer reports.
#[must_use]
pub const fn cursor_kind(cursor: WireCursor) -> CursorKind {
    match cursor {
        WireCursor::Default => CursorKind::Default,
        WireCursor::Pointer => CursorKind::Pointer,
        WireCursor::Text => CursorKind::Text,
        WireCursor::Crosshair => CursorKind::Crosshair,
        WireCursor::Move => CursorKind::Move,
        WireCursor::Grab => CursorKind::Grab,
        WireCursor::Grabbing => CursorKind::Grabbing,
        WireCursor::NotAllowed => CursorKind::NotAllowed,
        WireCursor::Wait => CursorKind::Wait,
        WireCursor::Progress => CursorKind::Progress,
        WireCursor::Help => CursorKind::Help,
        WireCursor::ColResize => CursorKind::ColResize,
        WireCursor::RowResize => CursorKind::RowResize,
        WireCursor::EwResize => CursorKind::EwResize,
        WireCursor::NsResize => CursorKind::NsResize,
        WireCursor::NeswResize => CursorKind::NeswResize,
        WireCursor::NwseResize => CursorKind::NwseResize,
        WireCursor::ZoomIn => CursorKind::ZoomIn,
        WireCursor::ZoomOut => CursorKind::ZoomOut,
        WireCursor::Copy => CursorKind::Copy,
        WireCursor::Alias => CursorKind::Alias,
        WireCursor::ContextMenu => CursorKind::ContextMenu,
        WireCursor::None => CursorKind::None,
        WireCursor::Cell => CursorKind::Cell,
        WireCursor::VerticalText => CursorKind::VerticalText,
        WireCursor::NoDrop => CursorKind::NoDrop,
        WireCursor::AllScroll => CursorKind::AllScroll,
        WireCursor::NResize => CursorKind::NResize,
        WireCursor::EResize => CursorKind::EResize,
        WireCursor::SResize => CursorKind::SResize,
        WireCursor::WResize => CursorKind::WResize,
        WireCursor::NeResize => CursorKind::NeResize,
        WireCursor::NwResize => CursorKind::NwResize,
        WireCursor::SeResize => CursorKind::SeResize,
        WireCursor::SwResize => CursorKind::SwResize,
    }
}
