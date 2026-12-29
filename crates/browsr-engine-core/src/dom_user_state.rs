//! Focus and mouse state of a document, for `:hover`, `:active`, and the `:focus` selectors.
//!
//! The renderer, painting, and scripts all read the state here, so they agree on it.

use crate::dom::SlabDom;

/// Live pointer and focus state used to match `:hover`, `:focus`, and `:active` pseudo-classes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InteractionState {
    /// Currently hovered DOM slot index, if any.
    pub hovered_slot: Option<u32>,
    /// Currently focused DOM slot index, if any.
    pub focused_slot: Option<u32>,
    /// Currently pressed/active DOM slot index, if any.
    pub active_slot: Option<u32>,
    /// Whether the focused element shows its focus. A text field always does.
    pub shows_focus: bool,
}

/// Slot and generation of an element.
pub(crate) type Node = (u32, u32);

/// What the user points at and works with in one document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct UserState {
    /// Element under the pointer.
    pub(crate) hovered: Option<Node>,
    /// Element with the focus.
    pub(crate) focused: Option<Node>,
    /// Element that the primary button went down on.
    pub(crate) pressed: Option<Node>,
    /// The last input of the user came from the mouse, not from the keyboard.
    pub(crate) uses_mouse: bool,
}

/// State of one document, with what follows from its past.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserStateLog {
    now: UserState,
    /// The focus came from the keyboard or a script, or the user pressed a key since.
    shows_focus: bool,
    epoch: u64,
}

impl SlabDom {
    /// Return the state for selector matching, without removed elements.
    pub(crate) fn interaction_state(&self) -> InteractionState {
        let live = |node: Option<Node>| {
            let (slot, generation) = node?;
            self.get_checked(slot, generation).map(|_| slot)
        };
        let now = &self.user_state.now;
        InteractionState {
            hovered_slot: live(now.hovered),
            focused_slot: live(now.focused),
            active_slot: live(now.pressed),
            shows_focus: self.user_state.shows_focus,
        }
    }

    /// Follow the user to `next`.
    pub(crate) fn set_user_state(&mut self, next: UserState) {
        let log = &mut self.user_state;
        let kept = log.shows_focus && log.now.focused == next.focused;
        let shows_focus = next.focused.is_some() && (kept || !next.uses_mouse);
        if log.now != next || log.shows_focus != shows_focus {
            log.epoch = log.epoch.wrapping_add(1);
        }
        (log.now, log.shows_focus) = (next, shows_focus);
    }

    /// Follow a script that moved the focus.
    pub(crate) fn set_focused_node(&mut self, focused: Option<Node>) {
        self.set_user_state(UserState {
            focused,
            ..self.user_state.now
        });
    }

    /// Return a number that changes with each change of the document or of its user state.
    pub(crate) fn computed_style_epoch(&self) -> u64 {
        // Both parts only grow.
        self.mutation_epoch().wrapping_add(self.user_state.epoch)
    }
}
