//! Mouse buttons that the page holds, and the menu that the page asks for.

use std::time::{Duration, Instant};

use browsr_present::ViewerInputEvent;
use browsr_proto::PageMenu;
use browsr_ui::PixelRect;
use winit::event::{ElementState, MouseButton};
use winit::event_loop::{ActiveEventLoop, ControlFlow};

use super::handler::ShellApp;
use crate::app_events::{css_coord_u32, mouse_button_code, page_point};
use crate::app_input::push_pasted_text;
use crate::app_windows::{DirtyFlags, WindowCtx};

/// Time between two messages about a primary button that stays down.
const DRAG_STEP: Duration = Duration::from_millis(50);

/// Mouse buttons that went down in the page. Only their releases go to the page.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PageButtons {
    held: u32,
    /// When the page hears next that the primary button is still down.
    next_step: Option<Instant>,
}

impl PageButtons {
    pub(super) const fn any_down(self) -> bool {
        self.held != 0
    }

    fn bit(code: u8) -> u32 {
        1_u32.checked_shl(u32::from(code)).unwrap_or(0)
    }

    fn press(&mut self, code: u8) {
        self.held |= Self::bit(code);
    }

    /// Record a release. Return whether the button went down in the page.
    fn release(&mut self, code: u8) -> bool {
        let was_down = self.held & Self::bit(code) != 0;
        self.held &= !Self::bit(code);
        was_down
    }

    /// Return whether a step is due at `now`, and when the next one is. `None` is no drag.
    fn step(&mut self, now: Instant) -> Option<(bool, Instant)> {
        if self.held & Self::bit(0) == 0 {
            self.next_step = None;
            return None;
        }
        let is_due = self.next_step.is_some_and(|at| at <= now);
        let next = match self.next_step {
            Some(at) if !is_due => at,
            _ => now + DRAG_STEP,
        };
        self.next_step = Some(next);
        Some((is_due, next))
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
    /// Remember a button when the last input is its press in the page. Returns `true` if recorded.
    pub(super) fn note_page_press(&mut self, state: ElementState, button: MouseButton) -> bool {
        let is_press = matches!(
            self.pending_inputs.last(),
            Some(ViewerInputEvent::PointerDown { .. })
        ) || matches!(
            self.pending_inputs.last(),
            Some(ViewerInputEvent::TargetPane { event, .. })
                if matches!(event.as_ref(), ViewerInputEvent::PointerDown { .. })
        );
        if state == ElementState::Pressed && is_press {
            self.page_buttons.press(mouse_button_code(button));
            return true;
        }
        false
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
                let ev = match ctx.pane_input.captured_tab {
                    Some(cap_id) => {
                        let (x, y) = crate::shell::pane_presentation::pane_local_page_place(
                            layout, cap_id, page_size, at,
                        );
                        ViewerInputEvent::TargetPane {
                            tab_id: cap_id,
                            event: Box::new(ViewerInputEvent::PointerUp { x, y, button: code }),
                        }
                    }
                    None => {
                        let (x, y) = page_place(layout.content, page_size, at);
                        ViewerInputEvent::PointerUp { x, y, button: code }
                    }
                };
                self.pending_inputs.push(ev);
            }
            if !self.page_buttons.any_down() {
                ctx.pane_input.captured_tab = None;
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

    /// Tell the page at a steady pace that the primary button is still down, so that a selection
    /// scrolls while the pointer rests outside the page.
    pub(super) fn schedule_drag_step(&mut self, event_loop: &ActiveEventLoop) {
        let Some((is_due, next)) = self.page_buttons.step(Instant::now()) else {
            return;
        };
        if is_due && let Some(event) = self.drag_step() {
            self.pending_inputs.push(event);
            self.flush_inputs_to_sideband();
        }
        let is_sooner = match event_loop.control_flow() {
            ControlFlow::Poll => false,
            ControlFlow::Wait => true,
            ControlFlow::WaitUntil(at) => next < at,
        };
        if is_sooner {
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
        }
    }

    fn drag_step(&self) -> Option<ViewerInputEvent> {
        let ctx = self.windows.values().find(|ctx| ctx.focused)?;
        let layout = ctx.last_layout.as_ref()?;
        let (x, y) = ctx.last_pointer_phys;
        let at = ctx.transform.physical_to_css(x as f32, y as f32);
        let page_size = self.page_area.as_ref().map(|area| area.size());
        if let Some(cap_id) = ctx.pane_input.captured_tab {
            let (px, py) = crate::shell::pane_presentation::pane_signed_page_point(
                layout, cap_id, page_size, at,
            );
            return Some(ViewerInputEvent::TargetPane {
                tab_id: cap_id,
                event: Box::new(ViewerInputEvent::DragStep { x: px, y: py }),
            });
        }
        let (x, y) = page_point(layout.content, page_size, at);
        Some(ViewerInputEvent::DragStep {
            x: x as i32,
            y: y as i32,
        })
    }

    /// Put the text that the person copied or selected in a page on the system clipboard.
    pub(super) fn keep_copied_text(&mut self, text: &str, is_selection: bool) {
        let written = if is_selection {
            self.clipboard.write_selection(text)
        } else {
            self.clipboard.write_text(text)
        };
        if let Err(err) = written {
            eprintln!("browsr desktop: copy to the clipboard failed: {err}");
        }
    }

    /// Paste the text that the person selected last into the page.
    pub(super) fn paste_selection(&mut self) {
        match self.clipboard.read_selection() {
            Ok(Some(text)) => {
                push_pasted_text(&text, &mut self.pending_inputs);
                self.flush_inputs_to_sideband();
            }
            Ok(None) => {}
            Err(err) => eprintln!("browsr desktop: read the selection failed: {err}"),
        }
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
    fn a_held_primary_button_makes_steady_steps() {
        let start = Instant::now();
        let mut buttons = PageButtons::default();
        buttons.press(2);
        assert_eq!(buttons.step(start), None);
        buttons.press(0);
        assert_eq!(buttons.step(start), Some((false, start + DRAG_STEP)));
        let early = start + DRAG_STEP / 2;
        assert_eq!(buttons.step(early), Some((false, start + DRAG_STEP)));
        let due = start + DRAG_STEP;
        assert_eq!(buttons.step(due), Some((true, due + DRAG_STEP)));
        buttons.release(0);
        assert_eq!(buttons.step(due), None);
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
