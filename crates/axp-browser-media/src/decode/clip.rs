//! A video file that gives the picture for any moment of its timeline.

use std::collections::BTreeMap;
use std::io::{Read, Seek};

use containr::{Packet, Track, TrackKind, mkv, mp4};

use super::codec::{PictureDecoder, TimedPicture, VideoCodec};
use super::picture::{RgbaPicture, YuvPicture};
use crate::error::MediaError;

/// Longest picture side that a [`VideoClip`] decodes.
pub const MAX_VIDEO_SIDE: u32 = 4096;
/// Most packets one video track holds: over nine hours at 30 pictures per second.
const MAX_PACKETS: usize = 1_000_000;
/// Restarts at a key frame without a new picture after which a clip reports an error.
const MAX_RESTARTS: u32 = 8;
/// Most pictures that wait for an earlier one. H.264 streams reorder at most 16.
const MAX_HELD_PICTURES: usize = 17;
/// Time that one picture stays on screen when the file names none.
const DEFAULT_PICTURE_US: i64 = 40_000;

/// Facts about an opened video file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipInfo {
    /// Length of the video in microseconds.
    pub duration_us: u64,
    /// Width on screen in pixels, with pixel shape and rotation applied.
    pub width: u32,
    /// Height on screen in pixels, with pixel shape and rotation applied.
    pub height: u32,
    /// `true` when the file also holds an audio track.
    pub has_audio: bool,
}

enum Demuxer<R> {
    Mp4(mp4::Demuxer<R>),
    Matroska(mkv::Demuxer<R>),
}

impl<R: Read + Seek> Demuxer<R> {
    fn open(mut reader: R) -> Result<Self, MediaError> {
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

    fn tracks(&self) -> &[Track] {
        match self {
            Self::Mp4(demuxer) => demuxer.tracks(),
            Self::Matroska(demuxer) => demuxer.tracks(),
        }
    }

    fn packets_of(&self, track: u32) -> Result<Vec<Packet>, MediaError> {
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
                "video track holds more than {MAX_PACKETS} packets"
            )));
        }
        Ok(packets)
    }

    fn read(&mut self, packet: &Packet, bytes: &mut Vec<u8>) -> Result<(), MediaError> {
        match self {
            Self::Mp4(demuxer) => demuxer.read_packet_into(packet, bytes),
            Self::Matroska(demuxer) => demuxer.read_packet_into(packet, bytes),
        }
        .map_err(unreadable)
    }
}

/// Converts track ticks to microseconds on the page's timeline.
#[derive(Clone, Copy)]
struct Timeline {
    num: i64,
    den: i64,
    /// Tick of the track that plays at `delay_us`.
    start: i64,
    /// Empty time before the first picture.
    delay_us: i64,
}

impl Timeline {
    fn of(track: &Track) -> Self {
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

    fn span_us(self, ticks: i64) -> i64 {
        let us = i128::from(ticks) * i128::from(self.num) * 1_000_000 / i128::from(self.den);
        i64::try_from(us).unwrap_or(i64::MAX / 4)
    }

    fn us(self, tick: i64) -> i64 {
        self.span_us(tick.saturating_sub(self.start))
            .saturating_add(self.delay_us)
    }
}

/// A video file opened for playback.
///
/// The clip keeps two decoded pictures: the one on screen and the one after it.
pub struct VideoClip<R> {
    demuxer: Demuxer<R>,
    codec: VideoCodec,
    decoder: PictureDecoder,
    packets: Vec<Packet>,
    /// For each packet, the smallest time stamp among it and all later packets.
    earliest_from: Vec<i64>,
    timeline: Timeline,
    info: ClipInfo,
    quarter_turns: u8,
    /// Index of the next packet to decode.
    next: usize,
    /// Packets with an earlier time stamp need pictures from before the last jump.
    skip_before: i64,
    finished: bool,
    restarts: u32,
    /// Decoded pictures that wait for an earlier one, by time stamp.
    held: BTreeMap<i64, YuvPicture>,
    current: Option<TimedPicture>,
    upcoming: Option<TimedPicture>,
    packet_bytes: Vec<u8>,
}

impl<R: Read + Seek> VideoClip<R> {
    /// Read the file index and prepare a decoder for the first video track.
    pub fn open(reader: R) -> Result<Self, MediaError> {
        let demuxer = Demuxer::open(reader)?;
        let tracks = demuxer.tracks();
        let track = tracks
            .iter()
            .find(|track| track.kind == TrackKind::Video)
            .ok_or_else(|| MediaError::Unsupported("file without a video track".to_owned()))?;
        let codec = VideoCodec::of_track(track)?;
        let decoder = codec.decoder()?;
        let timeline = Timeline::of(track);
        let quarter_turns = quarter_turns(&track.matrix);
        let (width, height) = display_size(track, quarter_turns)?;
        let has_audio = tracks.iter().any(|track| track.kind == TrackKind::Audio);
        let packets = demuxer.packets_of(track.id)?;
        let end_us = packets.iter().map(|packet| {
            let ticks = packet.duration.and_then(|d| i64::try_from(d).ok());
            timeline.us(packet.pts).saturating_add(match ticks {
                Some(ticks) if ticks > 0 => timeline.span_us(ticks),
                _ => DEFAULT_PICTURE_US,
            })
        });
        let duration_us = end_us
            .max()
            .and_then(|us| u64::try_from(us).ok())
            .ok_or_else(|| MediaError::InvalidFormat("video track without packets".to_owned()))?;
        let mut earliest_from: Vec<i64> = packets.iter().map(|packet| packet.pts).collect();
        for index in (1..earliest_from.len()).rev() {
            earliest_from[index - 1] = earliest_from[index - 1].min(earliest_from[index]);
        }
        Ok(Self {
            demuxer,
            codec,
            decoder,
            packets,
            earliest_from,
            timeline,
            info: ClipInfo {
                duration_us,
                width,
                height,
                has_audio,
            },
            quarter_turns,
            next: 0,
            skip_before: i64::MIN,
            finished: false,
            restarts: 0,
            held: BTreeMap::new(),
            current: None,
            upcoming: None,
            packet_bytes: Vec::new(),
        })
    }

    /// Facts read from the file index.
    #[must_use]
    pub fn info(&self) -> ClipInfo {
        self.info
    }

    /// Move to `time_us` and return the start time of the picture on screen then.
    pub fn show(&mut self, time_us: u64) -> Result<u64, MediaError> {
        let target = i64::try_from(time_us).unwrap_or(i64::MAX);
        self.jump_if_shorter(target)?;
        loop {
            if self.upcoming.is_none() {
                self.upcoming = self.decode_next()?;
            }
            let due = self.upcoming.as_ref().is_some_and(|picture| {
                self.current.is_none() || self.timeline.us(picture.pts) <= target
            });
            if !due {
                break;
            }
            self.current = self.upcoming.take();
        }
        let shown = self
            .current
            .as_ref()
            .ok_or_else(|| MediaError::InvalidFormat("video without a picture".to_owned()))?;
        Ok(u64::try_from(self.timeline.us(shown.pts)).unwrap_or(0))
    }

    /// Start time of the picture after the one on screen. `None` at the end of the file.
    #[must_use]
    pub fn next_change_us(&self) -> Option<u64> {
        let picture = self.upcoming.as_ref()?;
        u64::try_from(self.timeline.us(picture.pts)).ok()
    }

    /// Convert the picture on screen to RGBA, no larger than `max_width` x `max_height`.
    pub fn render(&self, max_width: u32, max_height: u32) -> Result<RgbaPicture, MediaError> {
        let shown = self
            .current
            .as_ref()
            .ok_or_else(|| MediaError::InvalidState("no picture on screen yet".to_owned()))?;
        let (width, height) = fit_within(
            (self.info.width, self.info.height),
            (max_width.max(1), max_height.max(1)),
        );
        let (width, height) = unturned((width, height), self.quarter_turns);
        shown.picture.to_rgba(width, height, self.quarter_turns)
    }

    /// Restart from a key frame when that is the only or the shorter way to `target`.
    fn jump_if_shorter(&mut self, target: i64) -> Result<(), MediaError> {
        let backwards = self
            .current
            .as_ref()
            .is_some_and(|picture| self.timeline.us(picture.pts) > target);
        let key = self
            .packets
            .iter()
            .rposition(|packet| packet.sync && self.timeline.us(packet.pts) <= target)
            .unwrap_or(0);
        if !backwards && key <= self.next {
            return Ok(());
        }
        self.restart_at(key)?;
        self.restarts = 0;
        self.current = None;
        self.upcoming = None;
        Ok(())
    }

    /// Continue with a new decoder at the key frame `packets[key]`.
    fn restart_at(&mut self, key: usize) -> Result<(), MediaError> {
        self.decoder = self.codec.decoder()?;
        self.next = key;
        self.skip_before = self.packets.get(key).map_or(i64::MIN, |packet| packet.pts);
        self.finished = false;
        self.held.clear();
        Ok(())
    }

    /// Decode until the next picture in time order is known.
    fn decode_next(&mut self) -> Result<Option<TimedPicture>, MediaError> {
        loop {
            if let Err(err) = self.collect_pictures() {
                self.skip_broken(err)?;
            }
            if let Some(picture) = self.take_held() {
                return Ok(Some(picture));
            }
            if self.finished {
                return Ok(None);
            }
            let Some(packet) = self.packets.get(self.next).copied() else {
                self.decoder.finish();
                self.finished = true;
                continue;
            };
            self.next += 1;
            if packet.pts < self.skip_before {
                continue;
            }
            self.demuxer.read(&packet, &mut self.packet_bytes)?;
            if let Err(err) = self.decoder.send(&self.packet_bytes, packet.pts) {
                self.skip_broken(err)?;
            }
        }
    }

    fn collect_pictures(&mut self) -> Result<(), MediaError> {
        while let Some(picture) = self.decoder.receive()? {
            self.restarts = 0;
            self.held.insert(picture.pts, picture.picture);
        }
        Ok(())
    }

    /// Take the earliest held picture once no earlier one can follow.
    fn take_held(&mut self) -> Option<TimedPicture> {
        let earliest = *self.held.first_key_value()?.0;
        let awaited = self.decoder.earliest_awaited();
        let unread = self.earliest_from.get(self.next).copied();
        let is_next = [awaited, unread]
            .into_iter()
            .flatten()
            .all(|other| earliest < other);
        if !is_next && !self.finished && self.held.len() < MAX_HELD_PICTURES {
            return None;
        }
        let (pts, picture) = self.held.pop_first()?;
        Some(TimedPicture { pts, picture })
    }

    /// Continue after a broken packet at the next key frame. Pictures up to there build on the
    /// broken one.
    fn skip_broken(&mut self, err: MediaError) -> Result<(), MediaError> {
        self.restarts += 1;
        let key = (self.next..self.packets.len()).find(|index| self.packets[*index].sync);
        match key {
            Some(key) if self.restarts <= MAX_RESTARTS => self.restart_at(key),
            None if self.current.is_some() => {
                self.next = self.packets.len();
                self.finished = true;
                Ok(())
            }
            _ => Err(err),
        }
    }
}

/// Clockwise quarter turns that the MP4 display matrix asks for.
fn quarter_turns(matrix: &[i32; 9]) -> u8 {
    match (
        matrix[0].signum(),
        matrix[1].signum(),
        matrix[3].signum(),
        matrix[4].signum(),
    ) {
        (0, 1, -1, 0) => 1,
        (-1, 0, 0, -1) => 2,
        (0, -1, 1, 0) => 3,
        _ => 0,
    }
}

fn unturned(size: (u32, u32), quarter_turns: u8) -> (u32, u32) {
    if quarter_turns % 2 == 1 {
        (size.1, size.0)
    } else {
        size
    }
}

fn display_size(track: &Track, quarter_turns: u8) -> Result<(u32, u32), MediaError> {
    let (coded, shape) = if let Some(video) = track.matroska.as_ref().and_then(|m| m.video.as_ref())
    {
        let coded = (video.pixel_width, video.pixel_height);
        let shown = video.display_width.zip(video.display_height);
        let shape = shown.map_or((1, 1), |(w, h)| {
            (w.saturating_mul(coded.1), h.saturating_mul(coded.0))
        });
        (coded, shape)
    } else if let Some(video) = track.video() {
        let shape = video.pixel_aspect.map_or((1, 1), |aspect| {
            (u64::from(aspect.h_spacing), u64::from(aspect.v_spacing))
        });
        ((u64::from(video.width), u64::from(video.height)), shape)
    } else {
        return Err(MediaError::InvalidFormat(
            "video track without a picture size".to_owned(),
        ));
    };
    let limit = u64::from(MAX_VIDEO_SIDE);
    if coded.0 == 0 || coded.1 == 0 || coded.0 > limit || coded.1 > limit {
        return Err(MediaError::ResourceLimit(format!(
            "video of {}x{} pixels, the limit is {MAX_VIDEO_SIDE} per side",
            coded.0, coded.1
        )));
    }
    let shaped = if shape.0 == 0 || shape.1 == 0 {
        coded.0
    } else {
        let width = u128::from(coded.0) * u128::from(shape.0) / u128::from(shape.1);
        u64::try_from(width).unwrap_or(limit).clamp(1, limit)
    };
    Ok(unturned((shaped as u32, coded.1 as u32), quarter_turns))
}

/// Shrink `size` to fit `bounds` with its shape kept. A picture is never enlarged.
fn fit_within(size: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let scale = (f64::from(bounds.0) / f64::from(size.0))
        .min(f64::from(bounds.1) / f64::from(size.1))
        .min(1.0);
    let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (scaled(size.0), scaled(size.1))
}

fn unreadable(err: impl std::fmt::Display) -> MediaError {
    MediaError::InvalidFormat(err.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const MP4: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/red_then_blue.mp4"
    ));
    const WEBM: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/red_then_blue.webm"
    ));

    fn color_at(clip: &mut VideoClip<Cursor<&[u8]>>, time_us: u64) -> (u64, char) {
        let start = clip.show(time_us).expect("show");
        let picture = clip.render(640, 480).expect("render");
        assert_eq!((picture.width, picture.height), (64, 48));
        let px = &picture.rgba[(24 * 64 + 32) * 4..][..4];
        let color = match (px[0] > 200, px[2] > 200) {
            (true, false) => 'r',
            (false, true) => 'b',
            _ => panic!("unexpected color {px:?} at {time_us}"),
        };
        (start, color)
    }

    #[test]
    fn plays_h264_and_vp9_in_time_order() {
        for bytes in [MP4, WEBM] {
            let mut clip = VideoClip::open(Cursor::new(bytes)).expect("open");
            let info = clip.info();
            assert_eq!((info.width, info.height, info.has_audio), (64, 48, false));
            assert!((1_990_000..=2_010_000).contains(&info.duration_us));
            for step in 0..20u64 {
                let expected = if step < 10 { 'r' } else { 'b' };
                let shown = color_at(&mut clip, step * 100_000 + 50_000);
                assert_eq!(shown, (step * 100_000, expected));
            }
            assert_eq!(clip.next_change_us(), None);
        }
    }

    #[test]
    fn seeks_forward_backward_and_past_the_end() {
        for bytes in [MP4, WEBM] {
            let mut clip = VideoClip::open(Cursor::new(bytes)).expect("open");
            assert_eq!(color_at(&mut clip, 1_500_000), (1_500_000, 'b'));
            assert_eq!(clip.next_change_us(), Some(1_600_000));
            assert_eq!(color_at(&mut clip, 0), (0, 'r'));
            assert_eq!(color_at(&mut clip, 9_000_000), (1_900_000, 'b'));
            assert_eq!(color_at(&mut clip, 750_000), (700_000, 'r'));
        }
    }

    #[test]
    fn renders_no_larger_than_asked() {
        let mut clip = VideoClip::open(Cursor::new(MP4)).expect("open");
        clip.show(0).expect("show");
        let small = clip.render(32, 480).expect("render");
        assert_eq!((small.width, small.height), (32, 24));
    }

    #[test]
    fn broken_files_give_errors() {
        assert!(VideoClip::open(Cursor::new(&b""[..])).is_err());
        assert!(VideoClip::open(Cursor::new(&b"<!doctype html>"[..])).is_err());
        for bytes in [MP4, WEBM] {
            for cut in (0..bytes.len()).step_by(37) {
                if let Ok(mut clip) = VideoClip::open(Cursor::new(&bytes[..cut])) {
                    let _ = clip.show(1_900_000);
                }
                let mut flipped = bytes.to_vec();
                flipped[cut] ^= 0xFF;
                if let Ok(mut clip) = VideoClip::open(Cursor::new(&flipped[..])) {
                    let _ = clip.show(1_900_000);
                    let _ = clip.render(64, 48);
                }
            }
        }
    }
}
