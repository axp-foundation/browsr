//! Sound of media files as 48 kHz stereo, from any position and at any playback speed.

mod codec;
mod feed;
mod track;

pub(crate) use codec::{SoundCodec, first_playable};
pub(crate) use feed::{NextSound, Packet};
pub use track::{SOUND_CHANNELS, SOUND_RATE, SoundBlock, SoundTrack};

#[cfg(test)]
mod tests;
