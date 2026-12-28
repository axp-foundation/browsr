//! Mouse buttons that the page holds, and the menu that the page asks for.

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::PageMenu;
use axp_browser_ui::PixelRect;
use winit::event::{ElementState, MouseButton};

use super::handler::ShellApp;
use crate::app_events::{css_coord_u32, mouse_button_code, page_point};
use crate::app_windows::{DirtyFlags, WindowCtx};

/// Mouse buttons that went down in the page. Only their releases go to the page.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PageButtons(u32);

impl PageButtons {
    pub(super) const fn any_down(self) -> bool {
        self.0 != 0
    }

    fn bit(code: u8) -> u32 {
        1_u32.checked_shl(u32::from(code)).unwrap_or(0)
    }

    fn press(&mut self, code: u8) {
        self.0 |= Self::bit(code);
    }

    /// Record a release. Return whether the button went down in the page.
    fn release(&mut self, code: u8) -> bool {
        let was_down = self.0 & Self::bit(code) != 0;
        self.0 &= !Self::bit(code);
        was_down
    }
}

/// Return the nearest place in the page to `at` in the window.
pub(super) fn page_place(
    content: PixelRect,
    page_size: Option<(u32, u32)>,
    at: (f32, f32),
) -> (u32, u32) {
    let (width, height) = page_size.unwrap_or((content.width, content.height));
    let (x, y) = page_point(content, page_size, at);
    (
        css_coord_u32(x).min(width.saturating_sub(1)),
        css_coord_u32(y).min(height.saturating_sub(1)),
    )
}

/// Return the place in the window of `(x, y)` in the page.
fn window_place(
    content: PixelRect,
    page_size: Option<(u32, u32)>,
    (x, y): (i32, i32),
) -> (f32, f32) {
    let (width, height) = page_size.unwrap_or((content.width, content.height));
    let convert = |at: i32, start: u32, size: u32, page: u32| {
        let inside = (at as f32 * size as f32 / page.max(1) as f32).clamp(0.0, size as f32);
        start as f32 + inside
    };
    (
        convert(x, content.x, content.width, width),
        convert(y, content.y, content.height, height),
    )
}

impl ShellApp {
    /// Remember a button when the last input is its press in the page.
    pub(super) fn note_page_press(&mut self, state: ElementState, button: MouseButton) {
        let is_press = matches!(
            self.pending_inputs.last(),
            Some(ViewerInputEvent::PointerDown { .. })
        );
        if state == ElementState::Pressed && is_press {
            self.page_buttons.press(mouse_button_code(button));
        }
    }

    /// Send the release of a button that went down in the page, wherever the pointer is now.
    ///
    /// The history buttons act on the tab when they went down outside the page. Return whether the
    /// release needs nothing more.
    pub(super) fn release_over_page(
        &mut self,
        ctx: &mut WindowCtx,
        button: MouseButton,
        at: (f32, f32),
    ) -> bool {
        let code = mouse_button_code(button);
        if self.page_buttons.release(code) {
            let page_size = self.page_area.as_ref().map(|area| area.size());
            if let Some(layout) = ctx.last_layout.as_ref() {
                let (x, y) = page_place(layout.content, page_size, at);
                let button = code;
                self.pending_inputs
                    .push(ViewerInputEvent::PointerUp { x, y, button });
            }
            if ctx.interaction.update_press_from_hit_map(at, false) {
                ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
            }
            return true;
        }
        let command = match button {
            MouseButton::Back => self.state.back_command(),
            MouseButton::Forward => self.state.forward_command(),
            _ => return false,
        };
        if let Some(command) = command.filter(|_| !self.state.modal_dialog.is_open()) {
            self.send_control_command(command);
        }
        true
    }

    /// Show the menu for a place in the page.
    pub(super) fn show_page_menu(&mut self, menu: &PageMenu) {
        let page_size = self.page_area.as_ref().map(|area| area.size());
        let in_use = self.windows.values().find(|ctx| ctx.focused);
        let Some(layout) = in_use
            .or_else(|| self.windows.values().next())
            .and_then(|ctx| ctx.last_layout.as_ref())
        else {
            return;
        };
        let at = window_place(layout.content, page_size, (menu.x, menu.y));
        self.state.context_menu.viewport = Some((layout.window_w, layout.window_h));
        self.state.open_page_menu(menu, at);
        for ctx in self.windows.values_mut() {
            ctx.interaction.sync_from_state(&self.state);
            ctx.mark_dirty_and_schedule(
                DirtyFlags::CHROME
                    .union(DirtyFlags::OVERLAY)
                    .union(DirtyFlags::A11Y),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: PixelRect = PixelRect {
        x: 240,
        y: 96,
        width: 1000,
        height: 600,
    };

    #[test]
    fn a_page_gets_only_the_releases_of_its_own_presses() {
        let mut buttons = PageButtons::default();
        assert!(!buttons.release(0));
        buttons.press(0);
        buttons.press(2);
        assert!(buttons.release(0) && buttons.any_down());
        assert!(buttons.release(2) && !buttons.any_down());
        assert!(!buttons.release(2));
    }

    #[test]
    fn a_drag_outside_the_page_stays_at_its_edge() {
        assert_eq!(page_place(CONTENT, None, (10.0, 5000.0)), (0, 599));
        assert_eq!(page_place(CONTENT, None, (250.0, 100.0)), (10, 4));
    }

    #[test]
    fn a_menu_opens_at_its_place_in_the_window() {
        assert_eq!(window_place(CONTENT, None, (10, 4)), (250.0, 100.0));
        let half = Some((500, 300));
        assert_eq!(window_place(CONTENT, half, (10, 4)), (260.0, 104.0));
        assert_eq!(window_place(CONTENT, None, (-5, 9000)), (240.0, 696.0));
    }
}
