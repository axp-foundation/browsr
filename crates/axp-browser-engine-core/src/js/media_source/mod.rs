//! Media Source Extensions: `MediaSource`, `SourceBuffer`, and `SourceBufferList`.
//!
//! The page keeps the script state. The media process of the element keeps the frames, so each
//! change of a buffer is an order to the host that gets an answer.

mod buffer;
mod events;
mod host;
mod install;
mod list;
mod source;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use events::{dispatch_source_events, has_source_events};
pub(crate) use host::{attach_element, detach_element, element_failed, receive_stream_state};
pub(crate) use install::{
    install_media_source_api, is_source_url, url_create_object_url, url_revoke_object_url,
};
