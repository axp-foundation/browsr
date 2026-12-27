//! Remaining standard members for `Element`, `HTMLElement`, `HTMLInputElement`,
//! `HTMLFormElement`, `HTMLSelectElement`, `HTMLTableElement`, `navigator`, and `window`.

mod element_std;
mod form_submit_std;
mod form_table_std;
mod html_element_std;
mod install;
mod nav_window_std;

pub(in crate::js::dom_extras) use element_std::{el_scroll_by, el_scroll_to};
pub(crate) use html_element_std::form_associated_value;
pub(crate) use install::install_std_members_apis;
pub(crate) use nav_window_std::make_toggle_event;
