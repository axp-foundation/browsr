//! Focus and mouse state of the user, copied into the documents that the user works with.

use axp_browser_ipc::WireInputEvent;

use crate::dom_user_state::UserState;

use super::child_frames::ChildElement;
use super::frame_state::FrameState;
use super::input_context::restyle_for_interaction;

/// Keys that change nothing on their own.
const MODIFIER_KEYS: [&str; 7] = [
    "Shift", "Control", "Alt", "AltGraph", "Meta", "CapsLock", "Fn",
];

impl FrameState {
    /// Tell each document which of its elements have the focus and the mouse.
    ///
    /// Scripts and styles read the state from the document.
    pub(super) fn sync_user_state(&mut self) {
        let uses_mouse = self.buttons.last_used;
        self.dom.set_user_state(UserState {
            hovered: self.hovered_slot,
            focused: self.focused_slot,
            pressed: self.pointer_down_slot,
            uses_mouse,
        });
        let input = self.child_input;
        let state_of = |frame_id: u64| {
            let inside = |element: Option<ChildElement>| {
                element
                    .filter(|element| element.frame_id == frame_id)
                    .map(|element| (element.slot, element.generation))
            };
            UserState {
                hovered: inside(input.hovered),
                focused: inside(input.focused),
                pressed: inside(input.pressed),
                uses_mouse,
            }
        };
        for (doc_id, doc) in &mut self.child_frames {
            if let Some(frame_id) = self.frame_tree.frame_id_for_doc(Some(*doc_id)) {
                doc.dom.set_user_state(state_of(frame_id));
            }
        }
        for (_, agent) in self.agent_pool.iter_mut() {
            for (frame_id, doc) in &mut agent.docs {
                doc.dom.set_user_state(state_of(*frame_id));
            }
        }
    }

    /// Remember whether the user works with the mouse or the keyboard.
    ///
    /// A focus that the mouse moved shows no ring until the user presses a key.
    pub(super) fn note_input_device(&mut self, event: &WireInputEvent) {
        let held = self.keys.modifiers;
        let uses_mouse = match event {
            WireInputEvent::PointerDown { .. } => true,
            WireInputEvent::Tab { .. } => false,
            WireInputEvent::KeyDown { key } => {
                if MODIFIER_KEYS.contains(&key.as_str()) || held.ctrl || held.alt || held.meta {
                    return;
                }
                false
            }
            _ => return,
        };
        // The focus of now keeps its ring, or its lack of one, when the mouse comes next.
        self.sync_user_state();
        let had_mouse = std::mem::replace(&mut self.buttons.last_used, uses_mouse);
        let has_focus = self.focused_slot.is_some() || self.child_input.focused.is_some();
        if had_mouse && !uses_mouse && has_focus {
            restyle_for_interaction(self);
        }
    }
}
