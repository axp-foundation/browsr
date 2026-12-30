//! Splits appended bytes into track data and packets.

use containr::{OwnedPacket, Track};

use super::boxes::{PieceKind, fragmented_duration_us, mp4_piece, webm_piece};
use crate::demux_bridge::{StreamingDemuxFormat, StreamingDemuxer};
use crate::error::MediaError;

/// Most bytes that one box or element takes in memory.
const MAX_PIECE_BYTES: usize = 32 * 1024 * 1024;
/// Most bytes of track data.
const MAX_INIT_BYTES: usize = 4 * 1024 * 1024;
/// Segment header without a size. An append can come from any part of the file, so the size
/// in the file says nothing about the end of the stream.
const OPEN_SEGMENT: [u8; 12] = [
    0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
];

/// What the bytes held.
pub(super) enum Unit {
    Init {
        tracks: Vec<Track>,
        duration_us: Option<u64>,
    },
    Packet(OwnedPacket),
}

/// Parser for the bytes of one MP4 or WebM `SourceBuffer`.
pub(super) struct SegmentParser {
    format: StreamingDemuxFormat,
    /// Start of a header that is not complete yet.
    head: Vec<u8>,
    /// Bytes of the present piece that did not arrive yet.
    body_left: u64,
    /// The present track data, to start a demuxer again.
    init: Vec<u8>,
    init_state: InitState,
    demuxer: Option<StreamingDemuxer>,
    announced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitState {
    Missing,
    Reading,
    /// The present piece ends the track data.
    LastPiece,
    Done,
}

impl SegmentParser {
    pub(super) fn new(format: StreamingDemuxFormat) -> Self {
        Self {
            format,
            head: Vec::new(),
            body_left: 0,
            init: Vec::new(),
            init_state: InitState::Missing,
            demuxer: None,
            announced: false,
        }
    }

    /// Forget a segment that arrived in part. The track data stays.
    pub(super) fn reset(&mut self) -> Result<(), MediaError> {
        self.head.clear();
        self.body_left = 0;
        if self.init_state != InitState::Done {
            self.init_state = InitState::Missing;
            self.demuxer = None;
            return Ok(());
        }
        let mut demuxer = StreamingDemuxer::new(self.format, MAX_PIECE_BYTES)?;
        demuxer.push_bytes(&self.init)?;
        self.demuxer = Some(demuxer);
        Ok(())
    }

    /// Parse `bytes` and give each result to `take`.
    pub(super) fn push(
        &mut self,
        mut bytes: &[u8],
        take: &mut dyn FnMut(Unit) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        while !bytes.is_empty() {
            if self.body_left > 0 {
                let count = usize::try_from(self.body_left)
                    .unwrap_or(usize::MAX)
                    .min(bytes.len());
                let (body, rest) = bytes.split_at(count);
                self.body_left -= count as u64;
                self.feed(body, take)?;
                self.end_piece();
                bytes = rest;
                continue;
            }
            self.head.push(bytes[0]);
            bytes = &bytes[1..];
            let piece = match self.format {
                StreamingDemuxFormat::FragmentedMp4 => mp4_piece(&self.head)?,
                StreamingDemuxFormat::WebM => webm_piece(&self.head)?,
            };
            if let Some(piece) = piece {
                let mut head = std::mem::take(&mut self.head);
                self.begin_piece(piece.kind)?;
                if piece.kind == PieceKind::Segment {
                    head = OPEN_SEGMENT.to_vec();
                }
                self.body_left = piece.body_len;
                self.feed(&head, take)?;
                self.end_piece();
            }
        }
        Ok(())
    }

    fn begin_piece(&mut self, kind: PieceKind) -> Result<(), MediaError> {
        let starts = kind == PieceKind::InitStart
            || (kind == PieceKind::Movie && self.init_state != InitState::Reading);
        if starts {
            self.demuxer = Some(StreamingDemuxer::new(self.format, MAX_PIECE_BYTES)?);
            self.init.clear();
            self.announced = false;
            self.init_state = InitState::Reading;
        }
        match kind {
            PieceKind::Movie => self.init_state = InitState::LastPiece,
            PieceKind::Media => match self.init_state {
                InitState::Missing => {
                    return Err(MediaError::InvalidState(
                        "media data without track data".to_owned(),
                    ));
                }
                _ => self.init_state = InitState::Done,
            },
            _ => {}
        }
        Ok(())
    }

    fn end_piece(&mut self) {
        if self.body_left == 0 && self.init_state == InitState::LastPiece {
            self.init_state = InitState::Done;
        }
    }

    fn feed(
        &mut self,
        bytes: &[u8],
        take: &mut dyn FnMut(Unit) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let Some(demuxer) = &mut self.demuxer else {
            // A stream can start with pieces that mean nothing, such as `styp` or `free`.
            return Ok(());
        };
        if matches!(self.init_state, InitState::Reading | InitState::LastPiece) {
            if self.init.len() + bytes.len() > MAX_INIT_BYTES {
                return Err(MediaError::ResourceLimit(format!(
                    "track data of more than {MAX_INIT_BYTES} bytes"
                )));
            }
            self.init.extend_from_slice(bytes);
        }
        demuxer.push_bytes(bytes)?;
        if !self.announced
            && let Some(tracks) = demuxer.tracks()
        {
            self.announced = true;
            let duration_us = match self.format {
                StreamingDemuxFormat::FragmentedMp4 => fragmented_duration_us(&self.init),
                StreamingDemuxFormat::WebM => demuxer.duration_us(),
            };
            take(Unit::Init {
                tracks: tracks.to_vec(),
                duration_us,
            })?;
        }
        while let Some(packet) = demuxer.pop_packet() {
            take(Unit::Packet(packet))?;
        }
        Ok(())
    }
}
