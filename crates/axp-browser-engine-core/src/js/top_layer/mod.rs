//! Scripted dialogs and popovers, and what the user does to close them.

mod autofocus;
mod dialog;
mod dismiss;
mod events;
mod invoker;
mod popover;

pub(crate) use dialog::install_dialog_proto;
pub(crate) use dismiss::{close_by_escape, note_user_gesture, pointer_pressed, pointer_released};
pub(crate) use invoker::{install_invoker_props, press_popover_button, run_invoker_command};
pub(crate) use popover::install_popover_members;
