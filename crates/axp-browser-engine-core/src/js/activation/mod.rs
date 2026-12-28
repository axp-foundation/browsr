//! Default actions of clicks, keys, and form submissions.
//!
//! Mouse input, agent actions, and scripts all go through this module, so a link or a form does
//! the same for each of them.

mod click;
mod encode;
mod focusable;
mod frame_nav;
mod gesture;
mod key_event;
mod save_link;
mod submit;
mod tab_stops;
#[cfg(test)]
mod tests;

pub(crate) use click::{
    LinkPlace, click_with_event, element_click, follow_link_in_tab, link_around, link_place,
};
pub(crate) use encode::FormEntry;
pub(crate) use focusable::{focusable_ancestor, is_focusable, is_tab_stop};
pub(crate) use frame_nav::{
    Target, base_url as target_base_url, find_target, first_base_attr, navigate_iframe_to,
    navigate_target, sandbox_allows,
};
pub(crate) use gesture::{Mouse, UserEvent, deliver};
pub(crate) use key_event::{KeyPhase, fires_keypress, single_char};
pub(crate) use submit::{
    form_entries, form_request_submit, form_submit, is_disabled, is_submit_button,
};
pub(crate) use tab_stops::{TabStops, next_radio};
