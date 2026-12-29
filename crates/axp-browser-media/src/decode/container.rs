//! MP4 and Matroska files: their tracks, packets, and time stamps.

use std::io::{Read, Seek};

use containr::{Packet, Track, mkv, mp4};

use crate::error::MediaError;

/// Most packets that one track holds: over five hours of sound in packets of 20 ms.
const MAX_PACKETS: usize = 1_000_000;

pub(crate) enum Demuxer<R> {
    Mp4(mp4::Demuxer<R>),
    Matroska(mkv::Demuxer<R>),
}

impl<R: Read + Seek> Demuxer<R> {
    pub(crate) fn open(mut reader: R) -> Result<Self, MediaError> {
        let mut magic = [0u8; 4];
        reader.read_exact(&mut magic).map_err(unreadable)?;
        reader.rewind().map_err(unreadable)?;
        if magic == [0x1A, 0x45, 0xDF, 0xA3] {
            mkv::Demuxer::open(reader)
                .map(Self::Matroska)
                .map_err(unreadable)
        } else {
            mp4::Demuxer::open(reader)
                .map(Self::Mp4)
                .map_err(unreadable)
        }
    }

    pub(crate) fn tracks(&self) -> &[Track] {
        match self {
            Self::Mp4(demuxer) => demuxer.tracks(),
            Self::Matroska(demuxer) => demuxer.tracks(),
        }
    }

    pub(crate) fn packets_of(&self, track: u32) -> Result<Vec<Packet>, MediaError> {
        let packets: Result<Vec<Packet>, _> = match self {
            Self::Mp4(demuxer) => demuxer
                .track_packets(track)
                .map_err(unreadable)?
                .take(MAX_PACKETS + 1)
                .collect(),
            Self::Matroska(demuxer) => demuxer
                .track_packets(track)
                .map_err(unreadable)?
                .take(MAX_PACKETS + 1)
                .collect(),
        };
        let packets = packets.map_err(unreadable)?;
        if packets.len() > MAX_PACKETS {
            return Err(MediaError::ResourceLimit(format!(
                "a track holds more than {MAX_PACKETS} packets"
            )));
        }
        Ok(packets)
    }

    pub(crate) fn read(&mut self, packet: &Packet, bytes: &mut Vec<u8>) -> Result<(), MediaError> {
        match self {
            Self::Mp4(demuxer) => demuxer.read_packet_into(packet, bytes),
            Self::Matroska(demuxer) => demuxer.read_packet_into(packet, bytes),
        }
        .map_err(unreadable)
    }
}

/// Converts track ticks to microseconds on the page's timeline.
#[derive(Clone, Copy)]
pub(crate) struct Timeline {
    num: i64,
    den: i64,
    /// Tick of the track that plays at `delay_us`.
    start: i64,
    /// Empty time before the first picture.
    delay_us: i64,
}

impl Timeline {
    pub(crate) fn of(track: &Track) -> Self {
        let edits = &track.edit_list;
        let empty_ticks: u64 = edits
            .entries
            .iter()
            .take_while(|edit| edit.is_empty())
            .map(|edit| edit.segment_duration)
            .fold(0, u64::saturating_add);
        let scale = u128::from(edits.movie_timescale.max(1));
        let delay_us = u128::from(empty_ticks) * 1_000_000 / scale;
        Self {
            num: i64::from(track.timebase.num),
            den: i64::from(track.timebase.den.max(1)),
            start: edits
                .entries
                .iter()
                .find(|edit| !edit.is_empty())
                .map_or(0, |edit| edit.media_time),
            delay_us: i64::try_from(delay_us).unwrap_or(0),
        }
    }

    /// A timeline that counts microseconds.
    pub(crate) fn microseconds() -> Self {
        Self {
            num: 1,
            den: 1_000_000,
            start: 0,
            delay_us: 0,
        }
    }

    /// Time at which the edit list of `track` ends the track.
    pub(crate) fn end_us(self, track: &Track) -> Option<i64> {
        let edits = &track.edit_list;
        let ticks = edits
            .entries
            .iter()
            .map(|edit| edit.segment_duration)
            .fold(0, u64::saturating_add);
        let plays = edits.entries.iter().find(|edit| !edit.is_empty())?;
        let us = u128::from(ticks) * 1_000_000 / u128::from(edits.movie_timescale.max(1));
        // A length of 0 plays to the end of a file that is still written.
        i64::try_from(us)
            .ok()
            .filter(|_| plays.segment_duration > 0)
    }

    pub(crate) fn span_us(self, ticks: i64) -> i64 {
        let us = i128::from(ticks) * i128::from(self.num) * 1_000_000 / i128::from(self.den);
        i64::try_from(us).unwrap_or(i64::MAX / 4)
    }

    pub(crate) fn us(self, tick: i64) -> i64 {
        self.span_us(tick.saturating_sub(self.start))
            .saturating_add(self.delay_us)
    }
}

pub(crate) fn unreadable(err: impl std::fmt::Display) -> MediaError {
    MediaError::InvalidFormat(err.to_string())
}
