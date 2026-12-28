//! Mouse cursor of the page in the window.

use axp_browser_proto::CursorKind;
use winit::window::CursorIcon;

/// Map a protocol [`CursorKind`] reported by `HostEvent::CursorChanged` to a `winit` [`CursorIcon`].
#[must_use]
pub fn cursor_kind_to_icon(kind: CursorKind) -> CursorIcon {
    match kind {
        CursorKind::Default | CursorKind::None => CursorIcon::Default,
        CursorKind::Pointer => CursorIcon::Pointer,
        CursorKind::Text => CursorIcon::Text,
        CursorKind::Crosshair => CursorIcon::Crosshair,
        CursorKind::Move => CursorIcon::Move,
        CursorKind::Grab => CursorIcon::Grab,
        CursorKind::Grabbing => CursorIcon::Grabbing,
        CursorKind::NotAllowed => CursorIcon::NotAllowed,
        CursorKind::Wait => CursorIcon::Wait,
        CursorKind::Progress => CursorIcon::Progress,
        CursorKind::Help => CursorIcon::Help,
        CursorKind::ColResize => CursorIcon::ColResize,
        CursorKind::RowResize => CursorIcon::RowResize,
        CursorKind::EwResize => CursorIcon::EwResize,
        CursorKind::NsResize => CursorIcon::NsResize,
        CursorKind::NeswResize => CursorIcon::NeswResize,
        CursorKind::NwseResize => CursorIcon::NwseResize,
        CursorKind::ZoomIn => CursorIcon::ZoomIn,
        CursorKind::ZoomOut => CursorIcon::ZoomOut,
        CursorKind::Copy => CursorIcon::Copy,
        CursorKind::Alias => CursorIcon::Alias,
        CursorKind::ContextMenu => CursorIcon::ContextMenu,
        CursorKind::Cell => CursorIcon::Cell,
        CursorKind::VerticalText => CursorIcon::VerticalText,
        CursorKind::NoDrop => CursorIcon::NoDrop,
        CursorKind::AllScroll => CursorIcon::AllScroll,
        CursorKind::NResize => CursorIcon::NResize,
        CursorKind::EResize => CursorIcon::EResize,
        CursorKind::SResize => CursorIcon::SResize,
        CursorKind::WResize => CursorIcon::WResize,
        CursorKind::NeResize => CursorIcon::NeResize,
        CursorKind::NwResize => CursorIcon::NwResize,
        CursorKind::SeResize => CursorIcon::SeResize,
        CursorKind::SwResize => CursorIcon::SwResize,
    }
}
