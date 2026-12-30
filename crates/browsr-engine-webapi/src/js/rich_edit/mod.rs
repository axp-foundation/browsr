//! Editing of `contenteditable` elements, by the user and with `execCommand`.

mod blocks;
mod command;
#[cfg(test)]
mod command_tests;
mod delete;
mod format;
mod input_event;
mod insert;
mod query;
mod spaces;
#[cfg(test)]
mod tests;
mod tree;
mod undo;

pub use command::EditCommand;
pub(crate) use command::{cut_selection, edit_by_user, exec_edit};
pub use delete::Amount;
pub use format::{Format, Style};
pub use input_event::InputChange;
pub(crate) use input_event::fire_field_input;
pub(crate) use query::{
    command_named, document_query_command_state, document_query_command_value, is_edit_command,
    is_enabled,
};
pub use tree::editing_host;
