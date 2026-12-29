//! All buffers of one `MediaSource`.

use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axp_browser_ipc::{
    WireMediaPicture, WireSoundBlock, WireSoundStart, WireStreamOrder, WireStreamState,
    WireStreamWork,
};

use super::frames::FrameStore;
use super::pictures::StreamPictures;
use super::setup::Kind;
use super::source_buffer::SourceBuffer;
use crate::error::MediaError;
use crate::sound::SoundTrack;

/// Most buffers of one stream.
const MAX_BUFFERS: usize = 16;

/// Frames that a page appended.
#[derive(Default)]
pub(crate) struct MediaStream {
    buffers: BTreeMap<u32, SourceBuffer>,
}

/// A stream that its pictures and its sound share.
#[derive(Clone, Default)]
pub(crate) struct SharedStream(Arc<Mutex<MediaStream>>);

impl SharedStream {
    pub(crate) fn locked(&self) -> MutexGuard<'_, MediaStream> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl MediaStream {
    /// Do what the page asks. An error goes into the answer, because the stream goes on.
    pub(crate) fn follow(&mut self, order: WireStreamOrder) -> WireStreamState {
        let buffer = order.buffer;
        let result = self.work(buffer, order.work);
        let error = result.err().map(|err| err.to_string());
        match self.buffers.get_mut(&buffer) {
            Some(present) => present.state(buffer, error),
            None => WireStreamState {
                buffer,
                error,
                init: None,
                ranges: Vec::new(),
                bytes: 0,
                offset_us: 0,
            },
        }
    }

    fn work(&mut self, buffer: u32, work: WireStreamWork) -> Result<(), MediaError> {
        if let WireStreamWork::Add { mime } = &work {
            if self.buffers.len() >= MAX_BUFFERS {
                return Err(MediaError::ResourceLimit(format!(
                    "a stream has at most {MAX_BUFFERS} buffers"
                )));
            }
            self.buffers.insert(buffer, SourceBuffer::new(mime)?);
            return Ok(());
        }
        let present = self
            .buffers
            .get_mut(&buffer)
            .ok_or_else(|| MediaError::InvalidState(format!("no stream buffer {buffer}")))?;
        match work {
            WireStreamWork::Add { .. } => {}
            WireStreamWork::Change { mime } => present.change_type(&mime)?,
            WireStreamWork::Drop => {
                self.buffers.remove(&buffer);
            }
            WireStreamWork::Append {
                bytes,
                rules,
                play_us,
            } => present.append(&bytes, rules, play_us)?,
            WireStreamWork::Abort => present.abort()?,
            WireStreamWork::Remove { from_us, until_us } => present.remove(from_us, until_us),
            WireStreamWork::Shrink { play_us, room } => {
                present.shrink(play_us, usize::try_from(room).unwrap_or(usize::MAX));
            }
            WireStreamWork::End { ended } => present.set_ended(ended),
        }
        Ok(())
    }

    /// Frames of the first track of `kind`, and whether the track is complete.
    pub(super) fn frames(&self, kind: Kind) -> Option<(&FrameStore, bool)> {
        self.buffers
            .values()
            .find_map(|buffer| Some((&buffer.track(kind)?.frames, buffer.is_ended())))
    }
}

/// Playback of a stream. `R` is the kind of file that other sound comes from.
pub(crate) struct StreamMedia<R> {
    stream: SharedStream,
    pictures: StreamPictures,
    sound: SoundTrack<R>,
}

impl<R: Read + Seek> StreamMedia<R> {
    pub(crate) fn new() -> Self {
        let stream = SharedStream::default();
        Self {
            pictures: StreamPictures::default(),
            sound: SoundTrack::of_stream(stream.clone()),
            stream,
        }
    }

    pub(crate) fn follow(&self, order: WireStreamOrder) -> WireStreamState {
        self.stream.locked().follow(order)
    }

    /// Picture at `time_us`, or `None` when the page did not append it yet.
    pub(crate) fn show(
        &mut self,
        time_us: u64,
        bounds: (u32, u32),
    ) -> Result<Option<WireMediaPicture>, MediaError> {
        let stream = self.stream.locked();
        let Some((frames, ended)) = stream.frames(Kind::Pictures) else {
            return Ok(None);
        };
        let shown = self.pictures.show(frames, ended, time_us, bounds)?;
        Ok(shown.map(|shown| WireMediaPicture {
            start_us: shown.start_us,
            next_us: shown.next_us,
            natural_width: shown.natural.0,
            natural_height: shown.natural.1,
            width: shown.picture.width,
            height: shown.picture.height,
            rgba: shown.picture.rgba,
        }))
    }

    pub(crate) fn sound(
        &mut self,
        start: Option<WireSoundStart>,
        frames: usize,
    ) -> Result<WireSoundBlock, MediaError> {
        if let Some(start) = start {
            self.sound
                .start(start.time_us, start.speed_milli, start.keep_pitch)?;
        }
        let block = self.sound.read(frames)?;
        Ok(WireSoundBlock {
            samples: block.samples,
            ended: block.ended,
        })
    }
}
