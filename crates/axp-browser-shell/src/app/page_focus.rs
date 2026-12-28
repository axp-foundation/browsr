//! Whether the page of the window has the keyboard focus.

use axp_browser_present::ViewerInputEvent;

use super::handler::ShellApp;
use crate::model::ShellState;

/// What the host knows about the page of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PageFocus {
    visible: bool,
    focused: bool,
}

impl Default for PageFocus {
    fn default() -> Self {
        Self {
            visible: true,
            focused: true,
        }
    }
}

/// Return whether a control of the browser window takes the keys.
fn control_takes_keys(state: &ShellState) -> bool {
    state.omnibox.focused
        || state.home_search.focused
        || state.find_bar.open
        || state.command_palette.open
        || state.profile_switcher.open
        || state.custom_rule_editor_focused
        || state.internal_page_filter_focused
}

/// Queue `next` before the input that waits, because that input belongs to the new state.
fn queue_change(sent: &mut PageFocus, next: PageFocus, pending: &mut Vec<ViewerInputEvent>) {
    if *sent == next {
        return;
    }
    *sent = next;
    pending.insert(
        0,
        ViewerInputEvent::PageFocus {
            visible: next.visible,
            focused: next.focused,
        },
    );
}

impl ShellApp {
    pub(super) fn queue_page_focus(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        let mut windows = self.windows.values();
        let next = PageFocus {
            visible: windows.clone().any(|ctx| !ctx.occluded),
            focused: windows.any(|ctx| ctx.focused) && !control_takes_keys(&self.state),
        };
        queue_change(&mut self.page_focus, next, &mut self.pending_inputs);
    }

    /// Tell the host when the page got or lost the keyboard focus.
    pub(super) fn sync_page_focus(&mut self) {
        let sent = self.page_focus;
        self.queue_page_focus();
        if self.page_focus != sent {
            self.flush_inputs_to_sideband();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_focus_goes_before_the_press_that_gave_it() {
        let press = ViewerInputEvent::PointerDown {
            x: 1,
            y: 2,
            button: 0,
        };
        let mut sent = PageFocus {
            visible: true,
            focused: false,
        };
        let mut pending = vec![press.clone()];
        queue_change(&mut sent, PageFocus::default(), &mut pending);
        queue_change(&mut sent, PageFocus::default(), &mut pending);
        let focus = ViewerInputEvent::PageFocus {
            visible: true,
            focused: true,
        };
        assert_eq!(pending, [focus, press]);
    }

    #[test]
    fn a_text_field_of_the_browser_takes_the_keys_of_the_page() {
        let mut state = ShellState::new("default", None);
        state.omnibox.focused = false;
        assert!(!control_takes_keys(&state));
        state.omnibox.focused = true;
        assert!(control_takes_keys(&state));
        state.omnibox.focused = false;
        state.find_bar.open = true;
        assert!(control_takes_keys(&state));
    }
}
