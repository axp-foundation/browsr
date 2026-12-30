//! Media that a page appends in pieces through a `MediaSource`.

mod boxes;
mod frames;
mod pictures;
mod raw_sound;
mod segments;
mod session;
mod setup;
mod sound_feed;
mod source_buffer;

pub(crate) use session::{SharedStream, StreamMedia};
pub(crate) use sound_feed::StreamFeed;

#[cfg(test)]
mod tests;
