//! The loop of a media process: it decodes one file that only the host can read.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axp_browser_ipc::{
    HostToMedia, IpcError, MAX_MEDIA_PICTURE_BYTES, MAX_MEDIA_READ_BYTES, MAX_SOUND_BLOCK_FRAMES,
    MediaToHost, WireMediaInfo, WireMediaPicture, WireSoundBlock, WireSoundStart,
};

use crate::decode::VideoClip;
use crate::error::MediaError;
use crate::sound::SoundTrack;
use crate::stream::StreamMedia;

/// Longest side of a picture sent to the host.
const MAX_PICTURE_WIDTH: u32 = 1920;
/// Tallest picture sent to the host.
const MAX_PICTURE_HEIGHT: u32 = 1080;
/// Bytes that one read asks the host for.
const READ_AHEAD_BYTES: usize = 128 * 1024;

const _: () = assert!(READ_AHEAD_BYTES <= MAX_MEDIA_READ_BYTES);
const _: () = assert!(
    MAX_PICTURE_WIDTH as usize * MAX_PICTURE_HEIGHT as usize * 4 <= MAX_MEDIA_PICTURE_BYTES
);

/// Blocking connection of a media process to the host.
pub trait MediaLink {
    /// Wait for the next message of the host.
    fn recv(&mut self) -> Result<HostToMedia, IpcError>;
    /// Send one message to the host.
    fn send(&mut self, message: &MediaToHost) -> Result<(), IpcError>;
}

#[cfg(unix)]
impl MediaLink for axp_browser_ipc::SyncFramedTransport {
    fn recv(&mut self) -> Result<HostToMedia, IpcError> {
        self.recv_for_media()
    }

    fn send(&mut self, message: &MediaToHost) -> Result<(), IpcError> {
        self.send_from_media(message)
    }
}

/// The connection, shared by the pictures and the sound of the file.
type SharedLink<L> = Arc<Mutex<L>>;

fn locked<L>(link: &Mutex<L>) -> MutexGuard<'_, L> {
    link.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The media file, read through the host.
struct HostFile<L> {
    link: SharedLink<L>,
    len: u64,
    pos: u64,
    chunk: Vec<u8>,
    chunk_start: u64,
}

impl<L> Clone for HostFile<L> {
    fn clone(&self) -> Self {
        Self::new(&self.link, self.len)
    }
}

impl<L> HostFile<L> {
    /// The file from its start.
    fn new(link: &SharedLink<L>, len: u64) -> Self {
        Self {
            link: Arc::clone(link),
            len,
            pos: 0,
            chunk: Vec::new(),
            chunk_start: 0,
        }
    }
}

impl<L: MediaLink> HostFile<L> {
    fn fetch(&mut self) -> io::Result<()> {
        let left = self.len.saturating_sub(self.pos);
        let len = u32::try_from(left.min(READ_AHEAD_BYTES as u64)).unwrap_or(0);
        let mut link = locked(&self.link);
        link.send(&MediaToHost::ReadBytes {
            offset: self.pos,
            len,
        })
        .map_err(io::Error::other)?;
        match link.recv().map_err(io::Error::other)? {
            HostToMedia::Bytes { mut bytes } => {
                bytes.truncate(len as usize);
                self.chunk = bytes;
                self.chunk_start = self.pos;
                Ok(())
            }
            HostToMedia::ReadFailed => Err(io::Error::other("the media file did not load")),
            other => Err(io::Error::other(format!(
                "expected bytes of the media file, got {other:?}"
            ))),
        }
    }

    fn buffered(&self) -> &[u8] {
        self.pos
            .checked_sub(self.chunk_start)
            .and_then(|start| usize::try_from(start).ok())
            .and_then(|start| self.chunk.get(start..))
            .unwrap_or(&[])
    }
}

impl<L: MediaLink> Read for HostFile<L> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        if self.buffered().is_empty() {
            self.fetch()?;
        }
        let ready = self.buffered();
        let count = ready.len().min(out.len());
        out[..count].copy_from_slice(&ready[..count]);
        self.pos += count as u64;
        Ok(count)
    }
}

impl<L: MediaLink> Seek for HostFile<L> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        };
        self.pos = target.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            )
        })?;
        Ok(self.pos)
    }
}

/// Answer the host until it closes `link`.
///
/// A file that cannot play is reported to the host and ends the loop without an error.
pub fn serve_media<L: MediaLink + Send + 'static>(link: L) -> Result<(), IpcError> {
    let link = Arc::new(Mutex::new(link));
    let mut media: Option<Media<L>> = None;
    let mut stream: Option<StreamMedia<HostFile<L>>> = None;
    loop {
        let request = match locked(&link).recv() {
            Ok(request) => request,
            Err(IpcError::TransportClosed) => return Ok(()),
            Err(err) => return Err(err),
        };
        let answer = match request {
            HostToMedia::Open { total_len } => {
                Media::open(HostFile::new(&link, total_len)).map(|(opened, info)| {
                    media = Some(opened);
                    MediaToHost::Opened(info)
                })
            }
            HostToMedia::Stream(order) => Ok(MediaToHost::Stream(
                stream.get_or_insert_with(StreamMedia::new).follow(order),
            )),
            HostToMedia::Show {
                time_us,
                max_width,
                max_height,
            } if stream.is_some() => stream
                .as_mut()
                .map_or(Ok(None), |stream| {
                    stream.show(time_us, picture_bounds(max_width, max_height))
                })
                .map(|picture| picture.map_or(MediaToHost::NoPicture, MediaToHost::Picture)),
            HostToMedia::Show {
                time_us,
                max_width,
                max_height,
            } => media
                .as_mut()
                .and_then(|media| media.clip.as_mut())
                .ok_or_else(|| MediaError::InvalidState("no video is open".to_owned()))
                .and_then(|clip| show(clip, time_us, max_width, max_height))
                .map(MediaToHost::Picture),
            HostToMedia::Sound { start, frames } => {
                let frames = frames.min(MAX_SOUND_BLOCK_FRAMES) as usize;
                let block = match (&mut stream, &mut media) {
                    (Some(stream), _) => stream.sound(start, frames),
                    (None, Some(media)) => media.sound(start, frames),
                    (None, None) => {
                        Err(MediaError::InvalidState("no media file is open".to_owned()))
                    }
                };
                Ok(match block {
                    Ok(block) => MediaToHost::Sound(block),
                    Err(err) => MediaToHost::NoSound {
                        message: err.to_string(),
                    },
                })
            }
            HostToMedia::Bytes { .. } | HostToMedia::ReadFailed => Err(MediaError::InvalidState(
                "bytes arrived that nothing asked for".to_owned(),
            )),
        };
        match answer {
            Ok(message) => locked(&link).send(&message)?,
            Err(err) => {
                return locked(&link).send(&MediaToHost::Failed {
                    message: err.to_string(),
                });
            }
        }
    }
}

type Clip<L> = VideoClip<HostFile<L>>;

/// An opened file.
struct Media<L> {
    file: HostFile<L>,
    /// `None` for a file without pictures.
    clip: Option<Clip<L>>,
    /// Opened with the first request for sound, because many videos play muted.
    sound: Option<SoundTrack<HostFile<L>>>,
}

impl<L: MediaLink + Send + 'static> Media<L> {
    fn open(file: HostFile<L>) -> Result<(Self, WireMediaInfo), MediaError> {
        let video_error = match VideoClip::open(file.clone()) {
            Ok(clip) => {
                let info = clip.info();
                let info = WireMediaInfo {
                    duration_us: info.duration_us,
                    width: info.width,
                    height: info.height,
                    has_audio: info.has_audio,
                };
                let media = Self {
                    file,
                    clip: Some(clip),
                    sound: None,
                };
                return Ok((media, info));
            }
            Err(err) => err,
        };
        // A file whose pictures do not play can still play its sound.
        let sound = SoundTrack::open(file.clone()).map_err(|sound_error| match video_error {
            MediaError::UnsupportedCodec(_) => video_error,
            _ => sound_error,
        })?;
        let info = WireMediaInfo {
            duration_us: sound.duration_us(),
            width: 0,
            height: 0,
            has_audio: true,
        };
        let media = Self {
            file,
            clip: None,
            sound: Some(sound),
        };
        Ok((media, info))
    }

    fn sound(
        &mut self,
        start: Option<WireSoundStart>,
        frames: usize,
    ) -> Result<WireSoundBlock, MediaError> {
        let track = match &mut self.sound {
            Some(track) => track,
            None => self.sound.insert(SoundTrack::open(self.file.clone())?),
        };
        if let Some(start) = start {
            track.start(start.time_us, start.speed_milli, start.keep_pitch)?;
        }
        let block = track.read(frames)?;
        Ok(WireSoundBlock {
            samples: block.samples,
            ended: block.ended,
        })
    }
}

fn picture_bounds(max_width: u32, max_height: u32) -> (u32, u32) {
    (
        max_width.min(MAX_PICTURE_WIDTH),
        max_height.min(MAX_PICTURE_HEIGHT),
    )
}

fn show<L: MediaLink>(
    clip: &mut Clip<L>,
    time_us: u64,
    max_width: u32,
    max_height: u32,
) -> Result<WireMediaPicture, MediaError> {
    let start_us = clip.show(time_us)?;
    let bounds = picture_bounds(max_width, max_height);
    let picture = clip.render(bounds.0, bounds.1)?;
    let info = clip.info();
    Ok(WireMediaPicture {
        start_us,
        next_us: clip.next_change_us(),
        natural_width: info.width,
        natural_height: info.height,
        width: picture.width,
        height: picture.height,
        rgba: picture.rgba,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    const MP4: &[u8] = include_bytes!("../tests/fixtures/red_then_blue.mp4");

    /// Host that serves `file` and asks `script`.
    struct ScriptedHost {
        file: Vec<u8>,
        script: VecDeque<HostToMedia>,
        reads: VecDeque<HostToMedia>,
        answers: Arc<Mutex<Vec<MediaToHost>>>,
        refuse_reads: bool,
    }

    impl MediaLink for ScriptedHost {
        fn recv(&mut self) -> Result<HostToMedia, IpcError> {
            self.reads
                .pop_front()
                .or_else(|| self.script.pop_front())
                .ok_or(IpcError::TransportClosed)
        }

        fn send(&mut self, message: &MediaToHost) -> Result<(), IpcError> {
            let MediaToHost::ReadBytes { offset, len } = message else {
                locked(&self.answers).push(message.clone());
                return Ok(());
            };
            let start = usize::try_from(*offset).expect("offset");
            // The host gives less than asked at the edge of its own blocks.
            let end = (start + (*len as usize).min(1000)).min(self.file.len());
            self.reads.push_back(if self.refuse_reads {
                HostToMedia::ReadFailed
            } else {
                HostToMedia::Bytes {
                    bytes: self.file[start..end].to_vec(),
                }
            });
            Ok(())
        }
    }

    fn run(file: &[u8], refuse_reads: bool, script: Vec<HostToMedia>) -> Vec<MediaToHost> {
        let answers = Arc::new(Mutex::new(Vec::new()));
        serve_media(ScriptedHost {
            file: file.to_vec(),
            script: script.into(),
            reads: VecDeque::new(),
            answers: Arc::clone(&answers),
            refuse_reads,
        })
        .expect("serve");
        std::mem::take(&mut *locked(&answers))
    }

    fn show_at(time_us: u64) -> HostToMedia {
        HostToMedia::Show {
            time_us,
            max_width: 32,
            max_height: 32,
        }
    }

    #[test]
    fn opens_and_shows_a_file_read_in_small_pieces() {
        let total_len = MP4.len() as u64;
        let answers = run(
            MP4,
            false,
            vec![
                HostToMedia::Open { total_len },
                show_at(0),
                show_at(1_550_000),
            ],
        );
        let [
            MediaToHost::Opened(info),
            MediaToHost::Picture(first),
            MediaToHost::Picture(second),
        ] = &answers[..]
        else {
            panic!("unexpected answers: {} of them", answers.len());
        };
        assert_eq!((info.width, info.height), (64, 48));
        assert_eq!((first.width, first.height), (32, 24));
        assert_eq!((first.start_us, first.next_us), (0, Some(100_000)));
        assert!(first.rgba[0] > 200 && first.rgba[2] < 60);
        assert_eq!(second.start_us, 1_500_000);
        assert!(second.rgba[2] > 200 && second.rgba[0] < 60);
        assert!(first.is_consistent() && second.is_consistent());
    }

    fn sound(start: Option<u64>) -> HostToMedia {
        HostToMedia::Sound {
            start: start.map(|time_us| WireSoundStart {
                time_us,
                speed_milli: 1000,
                keep_pitch: true,
            }),
            frames: 4_800,
        }
    }

    #[test]
    fn sound_and_pictures_of_one_file_play_side_by_side() {
        let file = include_bytes!("../tests/fixtures/red_then_blue_tones.mp4");
        let answers = run(
            file,
            false,
            vec![
                HostToMedia::Open {
                    total_len: file.len() as u64,
                },
                show_at(0),
                sound(Some(1_200_000)),
                show_at(1_550_000),
                sound(None),
            ],
        );
        let [
            MediaToHost::Opened(info),
            MediaToHost::Picture(_),
            MediaToHost::Sound(first),
            MediaToHost::Picture(blue),
            MediaToHost::Sound(second),
        ] = &answers[..]
        else {
            panic!("unexpected answers: {} of them", answers.len());
        };
        assert!(info.has_audio && info.width == 64);
        assert!(blue.rgba[2] > 200);
        for block in [first, second] {
            assert_eq!(block.samples.len(), 9_600);
            assert!(!block.ended && block.samples.iter().any(|sample| *sample > 10_000));
        }
    }

    #[test]
    fn a_sound_file_opens_without_pictures() {
        let file = include_bytes!("../tests/fixtures/tones.mp3");
        let total_len = file.len() as u64;
        let answers = run(
            file,
            false,
            vec![HostToMedia::Open { total_len }, sound(Some(0)), show_at(0)],
        );
        let [
            MediaToHost::Opened(info),
            MediaToHost::Sound(_),
            MediaToHost::Failed { .. },
        ] = &answers[..]
        else {
            panic!("unexpected answers: {} of them", answers.len());
        };
        assert_eq!((info.width, info.height, info.has_audio), (0, 0, true));
    }

    #[test]
    fn a_video_without_sound_says_so_and_goes_on() {
        let total_len = MP4.len() as u64;
        let answers = run(
            MP4,
            false,
            vec![HostToMedia::Open { total_len }, sound(Some(0)), show_at(0)],
        );
        assert!(matches!(
            &answers[..],
            [
                MediaToHost::Opened(WireMediaInfo {
                    has_audio: false,
                    ..
                }),
                MediaToHost::NoSound { .. },
                MediaToHost::Picture(_)
            ]
        ));
    }

    #[test]
    fn files_that_cannot_play_end_with_one_answer() {
        let open = |total_len| HostToMedia::Open { total_len };
        for answers in [
            run(b"<!doctype html>", false, vec![open(15), show_at(0)]),
            run(MP4, true, vec![open(MP4.len() as u64), show_at(0)]),
            run(MP4, false, vec![show_at(0)]),
        ] {
            assert!(
                matches!(&answers[..], [MediaToHost::Failed { .. }]),
                "{answers:?}"
            );
        }
    }
}
