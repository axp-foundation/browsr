//! Decoder setup of the tracks in a stream.

use std::sync::Arc;

use containr::{Track, TrackKind};

use crate::decode::{VideoCodec, display_size, quarter_turns};
use crate::error::MediaError;
use crate::sound::SoundCodec;

/// How to decode and show the pictures of a track.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PictureSetup {
    pub(super) codec: VideoCodec,
    /// Size on screen in pixels.
    pub(super) size: (u32, u32),
    pub(super) quarter_turns: u8,
}

/// Setup of one track. All frames after an init segment share it.
#[derive(Debug, Clone)]
pub(super) enum Setup {
    Pictures(Arc<PictureSetup>),
    Sound(Arc<SoundCodec>),
}

/// Kind of a track that plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Pictures,
    Sound,
}

impl Setup {
    /// `None` for a track that is neither picture nor sound.
    pub(super) fn of_track(track: &Track) -> Result<Option<Self>, MediaError> {
        match track.kind {
            TrackKind::Video => {
                let quarter_turns = quarter_turns(&track.matrix);
                Ok(Some(Self::Pictures(Arc::new(PictureSetup {
                    codec: VideoCodec::of_track(track)?,
                    size: display_size(track, quarter_turns)?,
                    quarter_turns,
                }))))
            }
            TrackKind::Audio => Ok(Some(Self::Sound(Arc::new(SoundCodec::of_track(track)?)))),
            _ => Ok(None),
        }
    }

    pub(super) fn kind(&self) -> Kind {
        match self {
            Self::Pictures(_) => Kind::Pictures,
            Self::Sound(_) => Kind::Sound,
        }
    }
}
