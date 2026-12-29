//! Decoded sound of a stream, piece by piece.

use std::sync::Arc;

use voxr::AudioPacketDecoder;

use super::session::SharedStream;
use super::setup::{Kind, Setup};
use crate::decode::unreadable;
use crate::error::MediaError;
use crate::sound::{NextSound, Packet, SoundCodec};

/// The sound track of a stream.
pub(crate) struct StreamFeed {
    stream: SharedStream,
    /// End of the last packet.
    at_us: i64,
    decoder: Option<(Arc<SoundCodec>, AudioPacketDecoder)>,
}

impl StreamFeed {
    pub(crate) fn new(stream: SharedStream) -> Self {
        Self {
            stream,
            at_us: 0,
            decoder: None,
        }
    }

    /// Continue at `time_us`, with the packets before it that the decoder needs.
    pub(crate) fn seek(&mut self, time_us: i64) {
        self.decoder = None;
        self.at_us = time_us;
        let stream = self.stream.locked();
        let Some((frames, _)) = stream.frames(Kind::Sound) else {
            return;
        };
        let Some(key) = frames.group_at(time_us) else {
            return;
        };
        let preroll = match frames.group(key).map(|group| &group.setup) {
            Some(Setup::Sound(codec)) => codec.preroll_us + codec.priming_us,
            _ => 0,
        };
        let start = frames
            .ranges()
            .iter()
            .find(|(start, end)| (*start..=*end).contains(&key))
            .map_or(key, |range| range.0);
        self.at_us = frames
            .group_at(time_us.saturating_sub(preroll).max(start))
            .unwrap_or(key);
    }

    /// Decode the next packet.
    pub(crate) fn next(&mut self) -> Result<NextSound, MediaError> {
        let stream = self.stream.locked();
        let Some((frames, ended)) = stream.frames(Kind::Sound) else {
            return Ok(NextSound::Missing);
        };
        loop {
            // Rounded time stamps can overlap by a little.
            let from = self.at_us.saturating_sub(1_000);
            let next = frames
                .group_start_from(from)
                .filter(|key| *key <= self.at_us.saturating_add(frames.tolerance()))
                .and_then(|key| frames.group(key));
            let Some((group, frame)) = next.and_then(|group| Some((group, group.frames.first()?)))
            else {
                return Ok(if ended && frames.ends_by(self.at_us) {
                    NextSound::Over
                } else {
                    NextSound::Missing
                });
            };
            self.at_us = frame.end().max(self.at_us.saturating_add(1_001));
            let Setup::Sound(codec) = &group.setup else {
                return Ok(NextSound::Missing);
            };
            if self
                .decoder
                .as_ref()
                .is_none_or(|(present, _)| !Arc::ptr_eq(present, codec))
            {
                let decoder = AudioPacketDecoder::new(codec.config.clone()).map_err(unreadable)?;
                self.decoder = Some((Arc::clone(codec), decoder));
            }
            let Some((codec, decoder)) = &mut self.decoder else {
                return Ok(NextSound::Missing);
            };
            let packet = Packet {
                bytes: &frame.bytes,
                at_us: frame.pts.saturating_sub(codec.priming_us),
                end_us: i64::MAX,
                padding_us: frame.padding,
            };
            if let Some(piece) = packet.decode(decoder) {
                return Ok(NextSound::Piece(piece));
            }
        }
    }
}
