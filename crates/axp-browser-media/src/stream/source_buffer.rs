//! One `SourceBuffer`: parses what a page appends and keeps the frames of its tracks.

use axp_browser_ipc::{MAX_STREAM_RANGES, WireAppendRules, WireStreamInit, WireStreamState};
use containr::OwnedPacket;

use super::frames::{Frame, FrameStore};
use super::raw_sound::{RawFormat, RawFrame, RawParser};
use super::segments::{SegmentParser, Unit};
use super::setup::{Kind, Setup};
use crate::decode::Timeline;
use crate::demux_bridge::StreamingDemuxFormat;
use crate::error::MediaError;

/// Bytes that a track with pictures keeps.
const MAX_PICTURE_BYTES: usize = 150 * 1024 * 1024;
/// Bytes that a track with sound keeps.
const MAX_SOUND_BYTES: usize = 12 * 1024 * 1024;
/// Time before the playback position that stays, for a short jump back.
const KEEP_BEHIND_US: i64 = 3_000_000;
/// Length of a frame when the stream names none.
const DEFAULT_PICTURE_US: i64 = 40_000;
const DEFAULT_SOUND_US: i64 = 20_000;

enum Parser {
    Segments(Box<SegmentParser>),
    Raw(RawParser),
}

impl Parser {
    fn of_type(mime: &str) -> Result<Self, MediaError> {
        let base = mime.split(';').next().unwrap_or("").trim();
        Ok(match base.to_ascii_lowercase().as_str() {
            "video/mp4" | "audio/mp4" => Self::Segments(Box::new(SegmentParser::new(
                StreamingDemuxFormat::FragmentedMp4,
            ))),
            "video/webm" | "audio/webm" => {
                Self::Segments(Box::new(SegmentParser::new(StreamingDemuxFormat::WebM)))
            }
            "audio/mpeg" => Self::Raw(RawParser::new(RawFormat::Mp3)),
            "audio/aac" => Self::Raw(RawParser::new(RawFormat::Adts)),
            other => return Err(MediaError::Unsupported(format!("streams of type {other}"))),
        })
    }
}

/// One track with its frames.
pub(super) struct TrackBuffer {
    id: u32,
    kind: Kind,
    timeline: Timeline,
    setup: Setup,
    pub(super) frames: FrameStore,
    /// Decode time and length of the last frame of the present run.
    last: Option<(i64, i64)>,
    highest_end: Option<i64>,
    /// A frame without a length waits for the start of the next one.
    waiting: Option<Frame>,
    last_duration: Option<i64>,
}

impl TrackBuffer {
    fn new(id: u32, timeline: Timeline, setup: Setup) -> Self {
        Self {
            id,
            kind: setup.kind(),
            timeline,
            setup,
            frames: FrameStore::default(),
            last: None,
            highest_end: None,
            waiting: None,
            last_duration: None,
        }
    }

    fn start_run(&mut self) {
        self.last = None;
        self.highest_end = None;
        self.frames.close_run();
    }

    fn limit(&self) -> usize {
        match self.kind {
            Kind::Pictures => MAX_PICTURE_BYTES,
            Kind::Sound => MAX_SOUND_BYTES,
        }
    }

    fn default_duration(&self) -> i64 {
        self.last_duration.unwrap_or(match self.kind {
            Kind::Pictures => DEFAULT_PICTURE_US,
            Kind::Sound => DEFAULT_SOUND_US,
        })
    }
}

/// A `SourceBuffer`.
pub(super) struct SourceBuffer {
    parser: Parser,
    tracks: Vec<TrackBuffer>,
    rules: WireAppendRules,
    group_end: i64,
    init: Option<WireStreamInit>,
    /// Frames before this time can go.
    keep_from: i64,
    ended: bool,
}

const NO_RULES: WireAppendRules = WireAppendRules {
    offset_us: 0,
    from_us: 0,
    until_us: i64::MAX,
    sequence: false,
    group_start_us: None,
};

impl SourceBuffer {
    pub(super) fn new(mime: &str) -> Result<Self, MediaError> {
        Ok(Self {
            parser: Parser::of_type(mime)?,
            tracks: Vec::new(),
            rules: NO_RULES,
            group_end: 0,
            init: None,
            keep_from: 0,
            ended: false,
        })
    }

    /// Take data of another type from now on.
    pub(super) fn change_type(&mut self, mime: &str) -> Result<(), MediaError> {
        self.abort()?;
        self.parser = Parser::of_type(mime)?;
        Ok(())
    }

    pub(super) fn track(&self, kind: Kind) -> Option<&TrackBuffer> {
        self.tracks.iter().find(|track| track.kind == kind)
    }

    pub(super) fn is_ended(&self) -> bool {
        self.ended
    }

    pub(super) fn set_ended(&mut self, ended: bool) {
        self.ended = ended;
    }

    pub(super) fn append(
        &mut self,
        bytes: &[u8],
        rules: Option<WireAppendRules>,
        play_us: u64,
    ) -> Result<(), MediaError> {
        if let Some(rules) = rules {
            let starts_sequence = rules.sequence && !self.rules.sequence;
            self.rules = WireAppendRules {
                group_start_us: rules
                    .group_start_us
                    .or(self.rules.group_start_us)
                    .or(starts_sequence.then_some(self.group_end)),
                ..rules
            };
        }
        self.shrink(play_us, bytes.len());
        let mut parser = std::mem::replace(
            &mut self.parser,
            Parser::Raw(RawParser::new(RawFormat::Mp3)),
        );
        let result = match &mut parser {
            Parser::Segments(segments) => segments.push(bytes, &mut |unit| self.take_unit(unit)),
            Parser::Raw(raw) => raw.push(bytes, &mut |frame| self.take_raw(frame)),
        };
        self.parser = parser;
        self.flush_waiting();
        self.shrink(play_us, 0);
        result
    }

    /// Forget a segment that arrived in part.
    pub(super) fn abort(&mut self) -> Result<(), MediaError> {
        self.flush_waiting();
        for track in &mut self.tracks {
            track.start_run();
        }
        if self.rules.sequence {
            self.rules.group_start_us = Some(self.group_end);
        }
        match &mut self.parser {
            Parser::Segments(segments) => segments.reset(),
            Parser::Raw(raw) => {
                raw.reset();
                Ok(())
            }
        }
    }

    pub(super) fn remove(&mut self, from: i64, until: i64) {
        for track in &mut self.tracks {
            // The frames after the end need the ones before it, up to the next that does not.
            let end = track.frames.group_start_from(until).unwrap_or(i64::MAX);
            track.frames.remove(from, end);
        }
    }

    /// Drop frames that played already until `room` more bytes fit.
    pub(super) fn shrink(&mut self, play_us: u64, room: usize) {
        let play = i64::try_from(play_us).unwrap_or(i64::MAX);
        self.keep_from = play.saturating_sub(KEEP_BEHIND_US);
        for track in &mut self.tracks {
            let limit = track.limit().saturating_sub(room);
            track.frames.shrink(limit, self.keep_from);
        }
    }

    pub(super) fn state(&mut self, buffer: u32, error: Option<String>) -> WireStreamState {
        let bytes: usize = self
            .tracks
            .iter()
            .map(|track| track.frames.bytes_from(self.keep_from))
            .sum();
        WireStreamState {
            buffer,
            error,
            init: self.init.take(),
            ranges: self.ranges(),
            bytes: bytes as u64,
            offset_us: self.rules.offset_us,
        }
    }

    /// Parts of the timeline for which every track has frames.
    fn ranges(&self) -> Vec<(u64, u64)> {
        let mut tracks: Vec<Vec<(i64, i64)>> = self
            .tracks
            .iter()
            .map(|track| track.frames.ranges())
            .collect();
        if self.ended {
            let highest = tracks.iter().flatten().map(|range| range.1).max();
            for last in tracks.iter_mut().filter_map(|ranges| ranges.last_mut()) {
                last.1 = highest.unwrap_or(last.1);
            }
        }
        let common = tracks
            .into_iter()
            .reduce(|one, two| {
                one.iter()
                    .flat_map(|a| two.iter().map(move |b| (a.0.max(b.0), a.1.min(b.1))))
                    .filter(|(start, end)| start < end)
                    .collect()
            })
            .unwrap_or_default();
        let us = |time: i64| u64::try_from(time).unwrap_or(0);
        common
            .into_iter()
            .map(|(start, end)| (us(start), us(end)))
            .filter(|(start, end)| start < end)
            .take(MAX_STREAM_RANGES)
            .collect()
    }

    fn take_unit(&mut self, unit: Unit) -> Result<(), MediaError> {
        match unit {
            Unit::Init {
                tracks,
                duration_us,
            } => {
                self.flush_waiting();
                let mut found: Vec<(u32, Timeline, Setup)> = Vec::new();
                for track in &tracks {
                    if let Some(setup) = Setup::of_track(track)?
                        && found
                            .iter()
                            .all(|(_, _, other)| other.kind() != setup.kind())
                    {
                        found.push((track.id, Timeline::of(track), setup));
                    }
                }
                self.take_setups(found, duration_us)
            }
            Unit::Packet(packet) => {
                self.take_packet(packet);
                Ok(())
            }
        }
    }

    fn take_raw(&mut self, raw: RawFrame) -> Result<(), MediaError> {
        if let Some(setup) = raw.setup {
            let setup = Setup::Sound(std::sync::Arc::new(setup));
            self.take_setups(vec![(0, Timeline::microseconds(), setup)], None)?;
        }
        // The frames have no time stamps, so each one follows the last.
        let start = self
            .tracks
            .first()
            .and_then(|track| track.last)
            .map_or(0, |(dts, duration)| dts + duration - self.rules.offset_us);
        let frame = Frame {
            pts: start,
            dts: start,
            duration: raw.duration_us,
            sync: true,
            padding: 0,
            bytes: raw.bytes,
        };
        self.place(0, frame);
        Ok(())
    }

    fn take_setups(
        &mut self,
        found: Vec<(u32, Timeline, Setup)>,
        duration_us: Option<u64>,
    ) -> Result<(), MediaError> {
        if found.is_empty() {
            return Err(MediaError::Unsupported(
                "a stream without pictures and sound".to_owned(),
            ));
        }
        let same = self.tracks.len() == found.len()
            && found
                .iter()
                .all(|(_, _, setup)| self.track(setup.kind()).is_some());
        if !self.tracks.is_empty() && !same {
            return Err(MediaError::InvalidFormat(
                "new track data with other kinds of tracks".to_owned(),
            ));
        }
        let mut init = WireStreamInit {
            duration_us,
            picture_size: None,
            has_audio: false,
        };
        for (id, timeline, setup) in found {
            match &setup {
                Setup::Pictures(pictures) => init.picture_size = Some(pictures.size),
                Setup::Sound(_) => init.has_audio = true,
            }
            let present = self
                .tracks
                .iter_mut()
                .find(|track| track.kind == setup.kind());
            match present {
                Some(track) => {
                    (track.id, track.timeline, track.setup) = (id, timeline, setup);
                    // The first frame for a new decoder must decode alone.
                    track.frames.close_run();
                }
                None => self.tracks.push(TrackBuffer::new(id, timeline, setup)),
            }
        }
        self.init = Some(init);
        Ok(())
    }

    fn take_packet(&mut self, packet: OwnedPacket) {
        let OwnedPacket { packet, data } = packet;
        let Some(index) = self
            .tracks
            .iter()
            .position(|track| track.id == packet.track_id)
        else {
            return;
        };
        let track = &mut self.tracks[index];
        let pts = track.timeline.us(packet.pts);
        let duration = packet
            .duration
            .and_then(|ticks| i64::try_from(ticks).ok())
            .filter(|ticks| *ticks > 0)
            .map(|ticks| track.timeline.span_us(ticks));
        let frame = Frame {
            pts,
            dts: packet.dts.map_or(pts, |dts| track.timeline.us(dts)),
            duration: duration.unwrap_or(0),
            sync: packet.sync || track.kind == Kind::Sound,
            padding: packet.discard_padding.unwrap_or(0).max(0) / 1000,
            bytes: data,
        };
        if let Some(mut waiting) = track.waiting.take() {
            let gap = frame.pts - waiting.pts;
            waiting.duration = if gap > 0 && gap < 1_000_000 {
                gap
            } else {
                track.default_duration()
            };
            self.place(index, waiting);
        }
        if duration.is_some() {
            self.place(index, frame);
        } else {
            self.tracks[index].waiting = Some(frame);
        }
    }

    fn flush_waiting(&mut self) {
        for index in 0..self.tracks.len() {
            let track = &mut self.tracks[index];
            if let Some(mut frame) = track.waiting.take() {
                frame.duration = track.default_duration();
                self.place(index, frame);
            }
        }
    }

    /// Give `frame` its place on the timeline, as the steps of "coded frame processing" say.
    fn place(&mut self, index: usize, mut frame: Frame) {
        let (pts, dts) = (frame.pts, frame.dts);
        self.tracks[index].last_duration = Some(frame.duration);
        // A jump starts a new run. The second round has no last frame any more.
        for _ in 0..2 {
            if self.rules.sequence
                && let Some(start) = self.rules.group_start_us.take()
            {
                self.rules.offset_us = start.saturating_sub(pts);
                self.group_end = start;
                for track in &mut self.tracks {
                    track.start_run();
                }
            }
            frame.pts = pts.saturating_add(self.rules.offset_us);
            frame.dts = dts.saturating_add(self.rules.offset_us);
            let jumps = self.tracks[index].last.is_some_and(|(last, duration)| {
                frame.dts < last || frame.dts - last > duration.saturating_mul(2).max(100_000)
            });
            if !jumps {
                break;
            }
            for track in &mut self.tracks {
                track.start_run();
            }
            if self.rules.sequence {
                self.rules.group_start_us = Some(self.group_end);
            } else {
                self.group_end = frame.pts;
            }
        }
        let track = &mut self.tracks[index];
        // Sound can lie over the start of the window, because its decoder needs that frame.
        let outside = match track.kind {
            Kind::Sound => frame.end() <= self.rules.from_us || frame.pts >= self.rules.until_us,
            Kind::Pictures => {
                // Time stamps and the window are rounded on their own.
                frame.pts < self.rules.from_us.saturating_sub(1_000)
                    || frame.end().saturating_sub(1_000) > self.rules.until_us
            }
        };
        if outside {
            track.frames.close_run();
            return;
        }
        if track.highest_end.is_none_or(|end| end <= frame.pts) {
            track.frames.remove(frame.pts, frame.end());
        }
        let (decodes_at, duration, end) = (frame.dts, frame.duration, frame.end());
        if track.frames.add(frame, &track.setup) {
            track.last = Some((decodes_at, duration));
            track.highest_end = Some(track.highest_end.map_or(end, |other| other.max(end)));
            self.group_end = self.group_end.max(end);
        }
    }
}
