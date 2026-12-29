//! The sound of a file, ready for the output of the host.

use std::io::{Read, Seek};

use voxr::resample::{StreamResampler, downmix_to_stereo};
use voxr::stretch::TempoStream;

use super::feed::{Feed, NextSound, Piece};
use crate::error::MediaError;
use crate::stream::{SharedStream, StreamFeed};

/// Sample rate of all sound blocks in Hz.
pub const SOUND_RATE: u32 = 48_000;
/// Interleaved channels of all sound blocks.
pub const SOUND_CHANNELS: u16 = 2;

const STEREO: usize = SOUND_CHANNELS as usize;
/// Speeds that play with sound.
const SPEEDS_MILLI: std::ops::RangeInclusive<u32> = 250..=4000;
/// Time by which packets can lie next to their place without a gap or a cut. Matroska time
/// stamps count whole milliseconds, and some writers round more.
const LOOSE_FIT_US: i64 = 40_000;
/// Frames of silence made at once.
const SILENCE_FRAMES: i64 = 4096;

/// Sound for the output, without gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundBlock {
    /// Interleaved stereo samples at [`SOUND_RATE`], already at the playback speed.
    pub samples: Vec<i16>,
    /// `true` when no sound follows this block.
    pub ended: bool,
}

/// The sound of a media file.
///
/// Output frame `n` after [`start`](Self::start) belongs to the time `from + n * speed` on the
/// page's timeline. Silence fills the parts of the file without sound.
pub struct SoundTrack<R> {
    feed: Feed<R>,
    duration_us: u64,
    /// Start of the present run.
    from_us: u64,
    speed_milli: u32,
    keep_pitch: bool,
    line: Option<Line>,
    /// Stereo sound that waits until the silence before it played, with the frames left of that
    /// silence. A file can declare a gap of any length.
    waiting: Option<(i64, Vec<f32>)>,
    ready: Vec<f32>,
    ended: bool,
}

/// Converters for sound of one rate.
struct Line {
    rate: u32,
    resampler: StreamResampler,
    /// `None` when speed changes the pitch, or at normal speed.
    tempo: Option<TempoStream<f32>>,
    /// Frame on the timeline, at `rate`, that the converters take next.
    next_frame: i64,
    /// Sound arrived since the start, so small shifts between packets mean nothing.
    settled: bool,
}

impl<R: Read + Seek + Send + Sync + Clone + 'static> SoundTrack<R> {
    /// Open the first sound track that has a decoder.
    pub fn open(reader: R) -> Result<Self, MediaError> {
        let (feed, duration_us) = Feed::open(reader)?;
        Ok(Self::new(feed, duration_us))
    }
}

impl<R: Read + Seek> SoundTrack<R> {
    /// The sound that a page appends to `stream`.
    pub(crate) fn of_stream(stream: SharedStream) -> Self {
        Self::new(Feed::Stream(StreamFeed::new(stream)), 0)
    }

    fn new(feed: Feed<R>, duration_us: u64) -> Self {
        Self {
            feed,
            duration_us,
            from_us: 0,
            speed_milli: 1000,
            keep_pitch: true,
            line: None,
            waiting: None,
            ready: Vec::new(),
            ended: false,
        }
    }

    /// Length of the sound in microseconds.
    #[must_use]
    pub fn duration_us(&self) -> u64 {
        self.duration_us
    }

    /// Begin at `from_us`, with 1000 thousandths as the normal speed.
    pub fn start(
        &mut self,
        from_us: u64,
        speed_milli: u32,
        keep_pitch: bool,
    ) -> Result<(), MediaError> {
        if !SPEEDS_MILLI.contains(&speed_milli) {
            return Err(MediaError::InvalidDuration {
                detail: format!("sound does not play at a speed of {speed_milli} thousandths"),
            });
        }
        self.from_us = from_us;
        self.speed_milli = speed_milli;
        self.keep_pitch = keep_pitch;
        self.line = None;
        self.waiting = None;
        self.ready.clear();
        self.ended = false;
        self.feed.seek(from_us)
    }

    /// Give the next `frames` frames. The last block has fewer, and so has one that waits for the
    /// page to append more.
    pub fn read(&mut self, frames: usize) -> Result<SoundBlock, MediaError> {
        while self.ready.len() < frames * STEREO && !self.ended {
            if self.play_waiting()? {
                continue;
            }
            match self.feed.next()? {
                NextSound::Piece(piece) => self.take(piece)?,
                NextSound::Missing => break,
                NextSound::Over => {
                    self.ended = true;
                    self.finish_line()?;
                }
            }
        }
        let count = self.ready.len().min(frames * STEREO);
        let samples = self
            .ready
            .drain(..count)
            .map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16)
            .collect();
        Ok(SoundBlock {
            samples,
            ended: self.ended && self.ready.is_empty(),
        })
    }

    /// Bring one piece to its place on the timeline.
    fn take(&mut self, piece: Piece) -> Result<(), MediaError> {
        if self
            .line
            .as_ref()
            .is_some_and(|line| line.rate != piece.rate)
        {
            self.finish_line()?;
        }
        let stereo = downmix_to_stereo(&piece.samples, piece.channels, piece.layout)
            .map_err(converter_error)?;
        let line = match &mut self.line {
            Some(line) => line,
            None => self.line.insert(Line::new(
                piece.rate,
                self.from_us,
                self.speed_milli,
                self.keep_pitch,
            )?),
        };
        let place = frame_at(piece.at_us, piece.rate);
        let shift = place.saturating_sub(line.next_frame);
        let loose = LOOSE_FIT_US * i64::from(piece.rate) / 1_000_000;
        if line.settled && shift.abs() <= loose {
            return line.push(&stereo, &mut self.ready);
        }
        if shift < 0 {
            let cut = usize::try_from(shift.unsigned_abs())
                .unwrap_or(usize::MAX)
                .saturating_mul(STEREO);
            return match stereo.get(cut..) {
                Some(rest) if !rest.is_empty() => {
                    line.settled = true;
                    line.push(rest, &mut self.ready)
                }
                _ => Ok(()),
            };
        }
        line.settled = true;
        self.waiting = Some((shift, stereo));
        Ok(())
    }

    /// Play a piece of the silence, or the sound after it. `false` when nothing waits.
    fn play_waiting(&mut self) -> Result<bool, MediaError> {
        let (Some((gap, stereo)), Some(line)) = (&mut self.waiting, &mut self.line) else {
            return Ok(false);
        };
        let count = (*gap).min(SILENCE_FRAMES);
        if count > 0 {
            *gap -= count;
            let samples = usize::try_from(count).unwrap_or(0) * STEREO;
            line.push(&vec![0.0; samples], &mut self.ready)?;
        } else {
            line.push(stereo, &mut self.ready)?;
            self.waiting = None;
        }
        Ok(true)
    }

    fn finish_line(&mut self) -> Result<(), MediaError> {
        let Some(mut line) = self.line.take() else {
            return Ok(());
        };
        line.finish(&mut self.ready)?;
        let us = i128::from(line.next_frame.max(0)) * 1_000_000 / i128::from(line.rate.max(1));
        self.from_us = u64::try_from(us).unwrap_or(u64::MAX);
        Ok(())
    }
}

fn frame_at(time_us: i64, rate: u32) -> i64 {
    let frames = (i128::from(time_us) * i128::from(rate) + 500_000).div_euclid(1_000_000);
    i64::try_from(frames).unwrap_or(i64::MAX)
}

fn converter_error(err: voxr::Error) -> MediaError {
    MediaError::InvalidFormat(err.to_string())
}

impl Line {
    fn new(
        rate: u32,
        from_us: u64,
        speed_milli: u32,
        keep_pitch: bool,
    ) -> Result<Self, MediaError> {
        let tempo = (keep_pitch && speed_milli != 1000)
            .then(|| TempoStream::new(SOUND_CHANNELS, SOUND_RATE, f64::from(speed_milli) / 1000.0))
            .transpose()
            .map_err(converter_error)?;
        // Sound recorded at a higher rate plays faster and higher.
        let source_rate = if keep_pitch {
            rate
        } else {
            let scaled = u64::from(rate) * u64::from(speed_milli) / 1000;
            u32::try_from(scaled).unwrap_or(u32::MAX)
        };
        Ok(Self {
            rate,
            resampler: StreamResampler::new(source_rate, SOUND_RATE, SOUND_CHANNELS)
                .map_err(converter_error)?,
            tempo,
            next_frame: frame_at(i64::try_from(from_us).unwrap_or(i64::MAX), rate),
            settled: false,
        })
    }

    fn push(&mut self, stereo: &[f32], out: &mut Vec<f32>) -> Result<(), MediaError> {
        self.next_frame = self
            .next_frame
            .saturating_add(i64::try_from(stereo.len() / STEREO).unwrap_or(i64::MAX));
        let Some(tempo) = &mut self.tempo else {
            return self.resampler.process(stereo, out).map_err(converter_error);
        };
        let mut resampled = Vec::new();
        self.resampler
            .process(stereo, &mut resampled)
            .and_then(|()| tempo.process(&resampled, out))
            .map_err(converter_error)
    }

    fn finish(&mut self, out: &mut Vec<f32>) -> Result<(), MediaError> {
        let Some(tempo) = &mut self.tempo else {
            return self.resampler.finish(out).map_err(converter_error);
        };
        let mut resampled = Vec::new();
        self.resampler
            .finish(&mut resampled)
            .and_then(|()| tempo.process(&resampled, out))
            .and_then(|()| tempo.finish(out))
            .map_err(converter_error)
    }
}
