//! The loop of a media process: it decodes one file that only the host can read.

use std::cell::RefCell;
use std::io::{self, Read, Seek, SeekFrom};
use std::rc::Rc;

use axp_browser_ipc::{
    HostToMedia, IpcError, MAX_MEDIA_PICTURE_BYTES, MAX_MEDIA_READ_BYTES, MediaToHost,
    WireMediaInfo, WireMediaPicture,
};

use crate::decode::VideoClip;
use crate::error::MediaError;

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

/// The media file, read through the host.
struct HostFile<L> {
    link: Rc<RefCell<L>>,
    len: u64,
    pos: u64,
    chunk: Vec<u8>,
    chunk_start: u64,
}

impl<L: MediaLink> HostFile<L> {
    fn fetch(&mut self) -> io::Result<()> {
        let left = self.len.saturating_sub(self.pos);
        let len = u32::try_from(left.min(READ_AHEAD_BYTES as u64)).unwrap_or(0);
        let mut link = self.link.borrow_mut();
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
pub fn serve_media(link: impl MediaLink) -> Result<(), IpcError> {
    let link = Rc::new(RefCell::new(link));
    let mut clip = None;
    loop {
        let request = match link.borrow_mut().recv() {
            Ok(request) => request,
            Err(IpcError::TransportClosed) => return Ok(()),
            Err(err) => return Err(err),
        };
        let answer = match request {
            HostToMedia::Open { total_len } => open(&link, total_len).map(|(opened, info)| {
                clip = Some(opened);
                MediaToHost::Opened(info)
            }),
            HostToMedia::Show {
                time_us,
                max_width,
                max_height,
            } => clip
                .as_mut()
                .ok_or_else(|| MediaError::InvalidState("no media file is open".to_owned()))
                .and_then(|clip| show(clip, time_us, max_width, max_height))
                .map(MediaToHost::Picture),
            HostToMedia::Bytes { .. } | HostToMedia::ReadFailed => Err(MediaError::InvalidState(
                "bytes arrived that nothing asked for".to_owned(),
            )),
        };
        match answer {
            Ok(message) => link.borrow_mut().send(&message)?,
            Err(err) => {
                return link.borrow_mut().send(&MediaToHost::Failed {
                    message: err.to_string(),
                });
            }
        }
    }
}

type Clip<L> = VideoClip<HostFile<L>>;

fn open<L: MediaLink>(
    link: &Rc<RefCell<L>>,
    len: u64,
) -> Result<(Clip<L>, WireMediaInfo), MediaError> {
    let clip = VideoClip::open(HostFile {
        link: Rc::clone(link),
        len,
        pos: 0,
        chunk: Vec::new(),
        chunk_start: 0,
    })?;
    let info = clip.info();
    let info = WireMediaInfo {
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        has_audio: info.has_audio,
    };
    Ok((clip, info))
}

fn show<L: MediaLink>(
    clip: &mut Clip<L>,
    time_us: u64,
    max_width: u32,
    max_height: u32,
) -> Result<WireMediaPicture, MediaError> {
    let start_us = clip.show(time_us)?;
    let picture = clip.render(
        max_width.min(MAX_PICTURE_WIDTH),
        max_height.min(MAX_PICTURE_HEIGHT),
    )?;
    Ok(WireMediaPicture {
        start_us,
        next_us: clip.next_change_us(),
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
        answers: Rc<RefCell<Vec<MediaToHost>>>,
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
                self.answers.borrow_mut().push(message.clone());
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
        let answers = Rc::new(RefCell::new(Vec::new()));
        serve_media(ScriptedHost {
            file: file.to_vec(),
            script: script.into(),
            reads: VecDeque::new(),
            answers: Rc::clone(&answers),
            refuse_reads,
        })
        .expect("serve");
        answers.take()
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
