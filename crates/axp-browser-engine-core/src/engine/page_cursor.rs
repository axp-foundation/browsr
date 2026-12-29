//! Mouse cursor for the place under the pointer.

use axp_browser_ipc::WireCursor;

use crate::css::Cursor;
use crate::js::activation::link_around;

use super::child_frames::{Target, locate};
use super::input::element_of;
use super::input_context::InputContext;

/// Return the cursor that a page asks for. `None` leaves the choice to the browser.
const fn wire_cursor(cursor: Cursor) -> Option<WireCursor> {
    Some(match cursor {
        Cursor::Auto => return None,
        Cursor::Default => WireCursor::Default,
        Cursor::Pointer => WireCursor::Pointer,
        Cursor::Text => WireCursor::Text,
        Cursor::Crosshair => WireCursor::Crosshair,
        Cursor::Move => WireCursor::Move,
        Cursor::Grab => WireCursor::Grab,
        Cursor::Grabbing => WireCursor::Grabbing,
        Cursor::NotAllowed => WireCursor::NotAllowed,
        Cursor::Wait => WireCursor::Wait,
        Cursor::Progress => WireCursor::Progress,
        Cursor::Help => WireCursor::Help,
        Cursor::ColResize => WireCursor::ColResize,
        Cursor::RowResize => WireCursor::RowResize,
        Cursor::EwResize => WireCursor::EwResize,
        Cursor::NsResize => WireCursor::NsResize,
        Cursor::NeswResize => WireCursor::NeswResize,
        Cursor::NwseResize => WireCursor::NwseResize,
        Cursor::ZoomIn => WireCursor::ZoomIn,
        Cursor::ZoomOut => WireCursor::ZoomOut,
        Cursor::Copy => WireCursor::Copy,
        Cursor::Alias => WireCursor::Alias,
        Cursor::ContextMenu => WireCursor::ContextMenu,
        Cursor::None => WireCursor::None,
        Cursor::Cell => WireCursor::Cell,
        Cursor::VerticalText => WireCursor::VerticalText,
        Cursor::NoDrop => WireCursor::NoDrop,
        Cursor::AllScroll => WireCursor::AllScroll,
        Cursor::NResize => WireCursor::NResize,
        Cursor::EResize => WireCursor::EResize,
        Cursor::SResize => WireCursor::SResize,
        Cursor::WResize => WireCursor::WResize,
        Cursor::NeResize => WireCursor::NeResize,
        Cursor::NwResize => WireCursor::NwResize,
        Cursor::SeResize => WireCursor::SeResize,
        Cursor::SwResize => WireCursor::SwResize,
    })
}

impl InputContext<'_> {
    /// Choose the cursor for the last place of the pointer.
    pub(super) fn follow_pointer(&mut self) {
        let Some((x, y)) = self.frame.last_pointer_xy else {
            return;
        };
        let target = locate(self.frame, x, y);
        self.show_cursor(target.as_ref());
    }

    /// Choose the cursor for `target`. The host gets it with the outcome of the input.
    pub(super) fn show_cursor(&mut self, target: Option<&Target>) {
        let cursor = if self.hover_scroll_bar(target) {
            WireCursor::Default
        } else {
            target.map_or(WireCursor::Default, |target| self.cursor_at(target))
        };
        self.frame.buttons.cursor = Some(cursor);
    }

    fn cursor_at(&self, target: &Target) -> WireCursor {
        let element = element_of(target);
        let (asked, is_text) = self.cursor_context(target);
        if let Some(cursor) = wire_cursor(asked) {
            return cursor;
        }
        let Some(dom) = self.dom(target.child.as_ref()) else {
            return WireCursor::Default;
        };
        if self.is_selecting() || self.is_text_field(&element) || self.editor(&element).is_some() {
            return WireCursor::Text;
        }
        if link_around(dom, target.slot).is_some() {
            return WireCursor::Pointer;
        }
        if is_text {
            WireCursor::Text
        } else {
            WireCursor::Default
        }
    }
}
