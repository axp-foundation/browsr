//! Decoded sound of a file, piece by piece, with the time of each piece.

use std::io::{Read, Seek};

use voxr::{AudioPacketDecoder, AudioReader, AudioReaderOptions};

use super::codec::{SoundCodec, first_playable};
use crate::decode::{Demuxer, Timeline, unreadable};
use crate::error::MediaError;
use crate::stream::StreamFeed;

/// Decoded interleaved samples.
pub(crate) struct Piece {
    /// Time of the first frame on the page's timeline. Can be negative.
    pub(crate) at_us: i64,
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    pub(crate) layout: Option<u64>,
    pub(crate) samples: Vec<f32>,
}

/// What comes next.
pub(crate) enum NextSound {
    Piece(Piece),
    /// The page did not append the next sound yet.
    Missing,
    Over,
}

/// One encoded packet of a track.
pub(crate) struct Packet<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) at_us: i64,
    /// Time after which the track has padding only.
    pub(crate) end_us: i64,
    /// Padding at the end of the packet.
    pub(crate) padding_us: i64,
}

impl Packet<'_> {
    /// Decode the packet without its padding. `None` when nothing is left, or when it is broken.
    /// The gap plays as silence then.
    pub(crate) fn decode(&self, decoder: &mut AudioPacketDecoder) -> Option<Piece> {
        let sound = decoder.decode_packet(self.bytes, 0).ok()?;
        let mut samples = sound.samples;
        let keep = sound
            .frames
            .saturating_sub(frames_in(self.padding_us, sound.sample_rate))
            .min(frames_in(
                self.end_us.saturating_sub(self.at_us),
                sound.sample_rate,
            ));
        samples.truncate(keep.saturating_mul(usize::from(sound.channels)));
        (!samples.is_empty()).then_some(Piece {
            at_us: self.at_us,
            rate: sound.sample_rate,
            channels: sound.channels,
            layout: sound.layout,
            samples,
        })
    }
}

/// Source of decoded sound.
pub(super) enum Feed<R> {
    /// A track of an MP4 or Matroska file.
    Track(Box<TrackFeed<R>>),
    /// A sound file: MP3, WAV, Ogg, FLAC, AAC, AIFF, or CAF.
    File(Box<AudioReader<'static>>),
    /// Sound that a page appends.
    Stream(StreamFeed),
}

impl<R: Read + Seek + Send + Sync + Clone + 'static> Feed<R> {
    /// Open the sound of the file that `reader` holds, and its length in microseconds.
    pub(super) fn open(mut reader: R) -> Result<(Self, u64), MediaError> {
        let mut head = [0u8; 12];
        reader.read_exact(&mut head).map_err(unreadable)?;
        reader.rewind().map_err(unreadable)?;
        if head[4..8] == *b"ftyp" || head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
            let feed = TrackFeed::open(reader)?;
            let duration_us = feed.duration_us;
            return Ok((Self::Track(Box::new(feed)), duration_us));
        }
        let options = AudioReaderOptions {
            hint: None,
            play_aac_core: true,
        };
        let mut file = AudioReader::open(reader, options).map_err(unreadable)?;
        let frames = match file.frames() {
            Some(frames) => frames,
            None => file.measure().map_err(unreadable)?,
        };
        let duration_us = us_of(frames, file.sample_rate());
        Ok((Self::File(Box::new(file)), duration_us))
    }
}

impl<R: Read + Seek> Feed<R> {
    /// Continue at `time_us` or shortly before it.
    pub(super) fn seek(&mut self, time_us: u64) -> Result<(), MediaError> {
        match self {
            Self::Track(track) => {
                track.seek(i64::try_from(time_us).unwrap_or(i64::MAX));
                Ok(())
            }
            Self::File(file) => {
                let frame = u128::from(time_us) * u128::from(file.sample_rate()) / 1_000_000;
                file.seek(u64::try_from(frame).unwrap_or(u64::MAX))
                    .map_err(unreadable)
            }
            Self::Stream(stream) => {
                stream.seek(i64::try_from(time_us).unwrap_or(i64::MAX));
                Ok(())
            }
        }
    }

    /// Decode the next piece.
    pub(super) fn next(&mut self) -> Result<NextSound, MediaError> {
        let piece = match self {
            Self::Stream(stream) => return stream.next(),
            Self::Track(track) => track.next()?,
            Self::File(file) => {
                let at_us = i64::try_from(us_of(file.position(), file.sample_rate()));
                let mut samples = Vec::new();
                let frames = file.read(&mut samples).map_err(unreadable)?;
                (frames > 0).then(|| Piece {
                    at_us: at_us.unwrap_or(i64::MAX),
                    rate: file.sample_rate(),
                    channels: file.channels(),
                    layout: file.layout(),
                    samples,
                })
            }
        };
        Ok(piece.map_or(NextSound::Over, NextSound::Piece))
    }
}

fn us_of(frames: u64, rate: u32) -> u64 {
    let us = u128::from(frames) * 1_000_000 / u128::from(rate.max(1));
    u64::try_from(us).unwrap_or(u64::MAX)
}

/// The sound track of an MP4 or Matroska file.
pub(super) struct TrackFeed<R> {
    demuxer: Demuxer<R>,
    packets: Vec<containr::Packet>,
    timeline: Timeline,
    codec: SoundCodec,
    decoder: AudioPacketDecoder,
    /// Index of the next packet to decode.
    next: usize,
    /// Time after which the file has padding only.
    end_us: i64,
    duration_us: u64,
    bytes: Vec<u8>,
}

impl<R: Read + Seek> TrackFeed<R> {
    fn open(reader: R) -> Result<Self, MediaError> {
        let demuxer = Demuxer::open(reader)?;
        let track = first_playable(demuxer.tracks())
            .ok_or_else(|| MediaError::Unsupported("file without a sound track".to_owned()))?;
        let codec = SoundCodec::of_track(track)?;
        let decoder = AudioPacketDecoder::new(codec.config.clone()).map_err(unreadable)?;
        let timeline = Timeline::of(track);
        let end_us = timeline.end_us(track).unwrap_or(i64::MAX);
        let packets = demuxer.packets_of(track.id)?;
        let last = packets
            .last()
            .ok_or_else(|| MediaError::InvalidFormat("sound track without packets".to_owned()))?;
        let ticks = last.duration.and_then(|ticks| i64::try_from(ticks).ok());
        let last_us = timeline
            .us(last.pts)
            .saturating_add(timeline.span_us(ticks.unwrap_or(0)))
            .saturating_sub(codec.priming_us)
            .saturating_sub(last.discard_padding.unwrap_or(0).max(0) / 1000);
        Ok(Self {
            duration_us: u64::try_from(last_us.min(end_us)).unwrap_or(0),
            demuxer,
            packets,
            timeline,
            codec,
            decoder,
            next: 0,
            end_us,
            bytes: Vec::new(),
        })
    }

    fn time_of(&self, packet: &containr::Packet) -> i64 {
        self.timeline
            .us(packet.pts)
            .saturating_sub(self.codec.priming_us)
    }

    fn seek(&mut self, time_us: i64) {
        let start = time_us.saturating_sub(self.codec.preroll_us);
        let after = self
            .packets
            .partition_point(|packet| self.time_of(packet) <= start);
        self.next = after.saturating_sub(1);
        self.decoder.reset();
    }

    fn next(&mut self) -> Result<Option<Piece>, MediaError> {
        while let Some(packet) = self.packets.get(self.next).copied() {
            let at_us = self.time_of(&packet);
            if at_us >= self.end_us {
                break;
            }
            self.next += 1;
            self.demuxer.read(&packet, &mut self.bytes)?;
            let piece = Packet {
                bytes: &self.bytes,
                at_us,
                end_us: self.end_us,
                padding_us: packet.discard_padding.unwrap_or(0) / 1000,
            }
            .decode(&mut self.decoder);
            if piece.is_some() {
                return Ok(piece);
            }
        }
        Ok(None)
    }
}

/// Frames at `rate` in `span_us`, rounded.
fn frames_in(span_us: i64, rate: u32) -> usize {
    let frames = (i128::from(span_us.max(0)) * i128::from(rate) + 500_000) / 1_000_000;
    usize::try_from(frames).unwrap_or(usize::MAX)
}
