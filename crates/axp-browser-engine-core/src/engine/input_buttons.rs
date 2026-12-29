//! Mouse buttons other than the primary one, and the menu that the user asks for.

use axp_browser_ipc::{WireInputFollowUp, WireInputOutcome};

use crate::js::activation::{Mouse, UserEvent};

use super::child_frames::{Target, body_slot, locate};
use super::input::element_of;
use super::input_context::{ElementRef, InputContext};

const MIDDLE: u8 = 1;
const RIGHT: u8 = 2;
const BACK: u8 = 3;
const FORWARD: u8 = 4;

/// Element under a press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PressedAt {
    /// Frame of the element. `None` is the page.
    frame_id: Option<u64>,
    slot: u32,
    generation: u32,
}

/// Mouse buttons that are down in one page.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MouseButtons {
    /// Cursor that the next outcome of an input reports.
    pub(super) cursor: Option<axp_browser_ipc::WireCursor>,
    /// Scroll bars that the mouse uses.
    pub(super) scroll_bars: super::scroll_bar_input::ScrollBarMouse,
    held: u8,
    /// The last input came from the mouse, not from the keyboard.
    pub(super) last_used: bool,
    /// Elements under the presses of the buttons after the primary one.
    pressed_at: [Option<PressedAt>; FORWARD as usize],
}

/// Return the bit of `button` in `MouseEvent.buttons`.
const fn bit(button: u8) -> u8 {
    match button {
        0 => 1,
        MIDDLE => 4,
        RIGHT => 2,
        BACK => 8,
        FORWARD => 16,
        _ => 0,
    }
}

impl MouseButtons {
    /// Return the buttons that are down, as in `MouseEvent.buttons`.
    pub(super) const fn held(&self) -> u8 {
        self.held
    }

    fn place(&mut self, button: u8) -> Option<&mut Option<PressedAt>> {
        self.pressed_at.get_mut(usize::from(button).checked_sub(1)?)
    }

    /// Record that `button` went down at `at`.
    pub(super) fn press(&mut self, button: u8, at: Option<PressedAt>) {
        self.held |= bit(button);
        if let Some(place) = self.place(button) {
            *place = at;
        }
    }

    /// Record that `button` went up. Return the element under its press.
    pub(super) fn release(&mut self, button: u8) -> Option<PressedAt> {
        self.held &= !bit(button);
        self.place(button)?.take()
    }
}

impl InputContext<'_> {
    /// Return the element at `(x, y)`, or the `<body>` where the page is empty.
    fn element_at(&mut self, x: u32, y: u32) -> Option<Target> {
        locate(self.frame, x, y).or_else(|| {
            let child = self.entry_document();
            let dom = self.dom(child.as_ref())?;
            let slot = body_slot(dom)?;
            Some(Target {
                generation: dom.get(slot)?.generation,
                child,
                slot,
                at: (x as f32, y as f32),
                scrollers: Vec::new(),
            })
        })
    }

    pub(super) fn other_button_down(&mut self, x: u32, y: u32, button: u8) -> WireInputOutcome {
        if bit(button) == 0 {
            return self.outcome(false);
        }
        self.frame.autofocus_done = true;
        let now = crate::js::monotonic_now_ms();
        self.frame.selecting.count_press(button, (x, y), now);
        let old_focus = self.focused();
        let Some(target) = self.element_at(x, y) else {
            return self.outcome(false);
        };
        self.record_activation(target.child.as_ref());
        let place = PressedAt {
            frame_id: target.child.as_ref().map(|child| child.frame_id),
            slot: target.slot,
            generation: target.generation,
        };
        self.frame.buttons.press(button, Some(place));
        self.press(&target, old_focus.as_ref(), button);
        self.end_drag();
        if self.focused() != old_focus {
            super::input_context::restyle_for_interaction(self.frame);
        }
        if button == RIGHT {
            return self.ask_for_menu(x, y);
        }
        self.outcome(true)
    }

    pub(super) fn other_button_up(&mut self, x: u32, y: u32, button: u8) -> WireInputOutcome {
        // The menu took the release, or the press was outside the page.
        let Some(pressed_at) = self.frame.buttons.release(button) else {
            return self.outcome(false);
        };
        let Some(target) = self.element_at(x, y) else {
            return self.outcome(false);
        };
        let is_same_frame =
            pressed_at.frame_id == target.child.as_ref().map(|child| child.frame_id);
        let down = is_same_frame.then_some((pressed_at.slot, pressed_at.generation));
        let mouse = Mouse {
            button: Some(button),
            ..self.mouse(target.at)
        };
        self.frame.pending_navigation = None;
        let sent = self.send(&element_of(&target), UserEvent::PointerUp { mouse, down });
        let mut outcome = self.outcome(true);
        outcome.follow_up = match button {
            BACK if !sent.prevented => Some(WireInputFollowUp::Back),
            FORWARD if !sent.prevented => Some(WireInputFollowUp::Forward),
            MIDDLE if !sent.prevented && self.takes_primary_selection(&element_of(&target)) => {
                Some(WireInputFollowUp::PasteSelected)
            }
            _ => None,
        };
        outcome
    }

    /// Offer the menu at `(x, y)` to the page. The browser shows its own when no listener cancels.
    fn ask_for_menu(&mut self, x: u32, y: u32) -> WireInputOutcome {
        // A listener of the press can change the page.
        let Some(target) = self.element_at(x, y) else {
            return self.outcome(true);
        };
        let mouse = Mouse {
            button: Some(RIGHT),
            ..self.mouse(target.at)
        };
        let element = element_of(&target);
        if self
            .send(&element, UserEvent::ContextMenu { mouse })
            .prevented
        {
            return self.outcome(true);
        }
        // The menu takes the release of the button.
        self.frame.buttons.release(RIGHT);
        self.show_menu(&element, (x as i32, y as i32))
    }

    /// Open the menu of the focused element, or of the page.
    pub(super) fn menu_by_key(&mut self) -> WireInputOutcome {
        let Some(element) = self.key_target() else {
            return self.outcome(false);
        };
        let Some((in_page, in_frame)) = self.menu_place(&element) else {
            return self.outcome(false);
        };
        let mouse = Mouse {
            button: Some(0),
            clicks: 0,
            ..self.mouse(in_frame)
        };
        if self
            .send(&element, UserEvent::ContextMenu { mouse })
            .prevented
        {
            return self.outcome(true);
        }
        self.show_menu(&element, (in_page.0 as i32, in_page.1 as i32))
    }

    fn show_menu(&mut self, element: &ElementRef, at: (i32, i32)) -> WireInputOutcome {
        let menu = self.menu_target(element, at);
        let mut outcome = self.outcome(true);
        outcome.follow_up = Some(WireInputFollowUp::Menu(Box::new(menu)));
        outcome
    }
}
