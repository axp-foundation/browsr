//! Messages between the host and a media process, which decodes one media file.
//!
//! The host asks one thing at a time. While the process works on an answer it can ask for bytes
//! of the file, because only the host has network access.

use rkyv::rancor::Error as RkyvError;
use rkyv::util::AlignedVec;

use crate::aligned::AlignedBytes;
use crate::error::IpcError;
use crate::frame::MessageTag;
use crate::media_stream_wire::{WireStreamOrder, WireStreamState};
use crate::pixels::{CarriesPixels as _, attach_pixels};
use crate::transport::FramedTransport;

/// Most bytes of a media file that one [`HostToMedia::Bytes`] carries.
pub const MAX_MEDIA_READ_BYTES: usize = 512 * 1024;

/// Most bytes of one decoded RGBA picture.
pub const MAX_MEDIA_PICTURE_BYTES: usize = 1920 * 1088 * 4;

/// Most frames of one [`WireSoundBlock`]: half a second.
pub const MAX_SOUND_BLOCK_FRAMES: u32 = 24_000;

/// Position and speed of sound.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireSoundStart {
    /// Position on the timeline in microseconds.
    pub time_us: u64,
    /// Playback speed in thousandths.
    pub speed_milli: u32,
    /// `true` when another speed keeps the pitch.
    pub keep_pitch: bool,
}

/// Sound that follows the previous block without a gap.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireSoundBlock {
    /// Interleaved stereo samples at 48 kHz.
    pub samples: Vec<i16>,
    /// `true` when no sound follows.
    pub ended: bool,
}

impl WireSoundBlock {
    /// Check that the block holds whole frames within the limit.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.samples.len().is_multiple_of(2)
            && self.samples.len() / 2 <= MAX_SOUND_BLOCK_FRAMES as usize
    }
}

/// Message from the host to a media process.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum HostToMedia {
    /// Open the media file.
    Open {
        /// Byte length of the file.
        total_len: u64,
    },
    /// Answer to [`MediaToHost::ReadBytes`]. Empty at the end of the file.
    Bytes {
        /// Bytes that start at the requested offset. Fewer than asked is allowed.
        bytes: Vec<u8>,
    },
    /// The bytes that [`MediaToHost::ReadBytes`] asked for did not arrive.
    ReadFailed,
    /// Decode the picture on screen at `time_us`.
    Show {
        /// Position on the timeline in microseconds.
        time_us: u64,
        /// Largest useful picture width in pixels.
        max_width: u32,
        /// Largest useful picture height in pixels.
        max_height: u32,
    },
    /// Change a stream that the page appends. The first order starts the stream.
    Stream(WireStreamOrder),
    /// Decode the next sound.
    Sound {
        /// Jump to this position first. `None` goes on after the last block.
        start: Option<WireSoundStart>,
        /// Frames wanted, at most [`MAX_SOUND_BLOCK_FRAMES`].
        frames: u32,
    },
}

/// Message from a media process to the host.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum MediaToHost {
    /// The process needs bytes of the file before it can answer.
    ReadBytes {
        /// First byte.
        offset: u64,
        /// Most bytes to send, at most [`MAX_MEDIA_READ_BYTES`].
        len: u32,
    },
    /// Answer to [`HostToMedia::Open`].
    Opened(WireMediaInfo),
    /// Answer to [`HostToMedia::Show`].
    Picture(WireMediaPicture),
    /// Answer to [`HostToMedia::Show`] when the page did not append that part of its stream yet.
    NoPicture,
    /// Answer to [`HostToMedia::Stream`].
    Stream(WireStreamState),
    /// Answer to [`HostToMedia::Sound`].
    Sound(WireSoundBlock),
    /// Answer to [`HostToMedia::Sound`] when the sound of the file cannot play. Its pictures can.
    NoSound {
        /// Reason for logs.
        message: String,
    },
    /// The file cannot play.
    Failed {
        /// Reason for logs.
        message: String,
    },
}

/// Facts about an opened media file.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireMediaInfo {
    /// Length in microseconds.
    pub duration_us: u64,
    /// Width on screen in pixels. 0 when the file has no pictures.
    pub width: u32,
    /// Height on screen in pixels. 0 when the file has no pictures.
    pub height: u32,
    /// `true` when the file holds sound that plays.
    pub has_audio: bool,
}

/// One decoded picture.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireMediaPicture {
    /// Time at which the picture appears, in microseconds.
    pub start_us: u64,
    /// Time at which the next picture appears. `None` for the last one.
    pub next_us: Option<u64>,
    /// Width of the video on screen in pixels, before scaling.
    pub natural_width: u32,
    /// Height of the video on screen in pixels, before scaling.
    pub natural_height: u32,
    /// Width of `rgba` in pixels.
    pub width: u32,
    /// Height of `rgba` in pixels.
    pub height: u32,
    /// Pixels as RGBA, four bytes each, without padding.
    pub rgba: Vec<u8>,
}

impl WireMediaPicture {
    /// Check that the pixel data fits the size and the size fits the limit.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        let pixels = u64::from(self.width) * u64::from(self.height);
        pixels > 0
            && pixels.saturating_mul(4) <= MAX_MEDIA_PICTURE_BYTES as u64
            && self.rgba.len() as u64 == pixels * 4
    }
}

fn codec_error(err: RkyvError) -> IpcError {
    IpcError::Codec(err.to_string())
}

impl HostToMedia {
    /// Encode for one frame.
    pub fn encode(&self) -> Result<AlignedVec, IpcError> {
        rkyv::to_bytes::<RkyvError>(self).map_err(codec_error)
    }

    /// Check and decode one frame.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        let aligned = AlignedBytes::new(bytes)?;
        let archived =
            rkyv::access::<ArchivedHostToMedia, RkyvError>(&aligned).map_err(codec_error)?;
        rkyv::deserialize::<Self, RkyvError>(archived).map_err(codec_error)
    }
}

impl MediaToHost {
    /// Encode for one frame.
    pub fn encode(&self) -> Result<AlignedVec, IpcError> {
        rkyv::to_bytes::<RkyvError>(self).map_err(codec_error)
    }

    /// Check and decode one frame.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        Self::decode_with_pixels(bytes, None)
    }

    /// Check and decode one frame whose picture came in a frame of its own.
    pub(crate) fn decode_with_pixels(
        bytes: &[u8],
        pixels: Option<Vec<u8>>,
    ) -> Result<Self, IpcError> {
        let aligned = AlignedBytes::new(bytes)?;
        let archived =
            rkyv::access::<ArchivedMediaToHost, RkyvError>(&aligned).map_err(codec_error)?;
        let message = rkyv::deserialize::<Self, RkyvError>(archived).map_err(codec_error)?;
        let message = attach_pixels(message, pixels)?;
        match &message {
            Self::Picture(picture) if !picture.is_consistent() => Err(IpcError::Codec(format!(
                "media picture of {}x{} pixels with {} bytes",
                picture.width,
                picture.height,
                picture.rgba.len()
            ))),
            Self::Sound(block) if !block.is_consistent() => Err(IpcError::Codec(format!(
                "sound block with {} samples",
                block.samples.len()
            ))),
            Self::Stream(state) if !state.is_consistent() => Err(IpcError::Codec(format!(
                "stream buffer {} with {} ranges out of order",
                state.buffer,
                state.ranges.len()
            ))),
            _ => Ok(message),
        }
    }
}

impl FramedTransport {
    /// Send one message to a media process.
    pub async fn send_to_media(&mut self, message: &HostToMedia) -> Result<(), IpcError> {
        self.send_frame(MessageTag::HostCommand, &message.encode()?)
            .await
    }

    /// Receive and check one message from a media process.
    pub async fn recv_from_media(&mut self) -> Result<MediaToHost, IpcError> {
        let (payload, pixels) = self.recv_message(MessageTag::RendererReply).await?;
        MediaToHost::decode_with_pixels(&payload, pixels)
    }

    /// Receive and check one message from the host.
    pub async fn recv_for_media(&mut self) -> Result<HostToMedia, IpcError> {
        let (header, payload) = self.recv_frame().await?;
        expect(MessageTag::HostCommand, header.tag)?;
        HostToMedia::decode_checked(&payload)
    }

    /// Send one message to the host.
    pub async fn send_from_media(&mut self, message: &MediaToHost) -> Result<(), IpcError> {
        if let Some((message, pixels)) = message.split_pixels() {
            self.send_frame(MessageTag::Pixels, pixels).await?;
            let payload = message.encode()?;
            return self.send_frame(MessageTag::RendererReply, &payload).await;
        }
        self.send_frame(MessageTag::RendererReply, &message.encode()?)
            .await
    }
}

#[cfg(unix)]
impl crate::sync_transport::SyncFramedTransport {
    /// Receive and check one message from the host.
    pub fn recv_for_media(&mut self) -> Result<HostToMedia, IpcError> {
        let (header, payload) = self.recv_frame()?;
        expect(MessageTag::HostCommand, header.tag)?;
        HostToMedia::decode_checked(&payload)
    }

    /// Send one message to the host.
    pub fn send_from_media(&mut self, message: &MediaToHost) -> Result<(), IpcError> {
        if let Some((message, pixels)) = message.split_pixels() {
            self.send_frame(MessageTag::Pixels, pixels)?;
            return self.send_frame(MessageTag::RendererReply, &message.encode()?);
        }
        self.send_frame(MessageTag::RendererReply, &message.encode()?)
    }
}

fn expect(expected: MessageTag, actual: MessageTag) -> Result<(), IpcError> {
    if expected == actual {
        return Ok(());
    }
    Err(IpcError::UnexpectedTag {
        expected: expected as u32,
        actual: actual as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, len: usize) -> MediaToHost {
        MediaToHost::Picture(WireMediaPicture {
            start_us: 40_000,
            next_us: Some(80_000),
            natural_width: width,
            natural_height: height,
            width,
            height,
            rgba: vec![7; len],
        })
    }

    #[test]
    fn messages_survive_the_wire() {
        for message in [
            HostToMedia::Open { total_len: 9 },
            HostToMedia::Bytes {
                bytes: vec![1, 2, 3],
            },
            HostToMedia::ReadFailed,
            HostToMedia::Show {
                time_us: 5,
                max_width: 640,
                max_height: 360,
            },
            HostToMedia::Sound {
                start: Some(WireSoundStart {
                    time_us: 7,
                    speed_milli: 1500,
                    keep_pitch: true,
                }),
                frames: 4800,
            },
        ] {
            let bytes = message.encode().expect("encode");
            assert_eq!(HostToMedia::decode_checked(&bytes), Ok(message));
        }
        let shown = picture(4, 2, 32);
        let bytes = shown.encode().expect("encode");
        assert_eq!(MediaToHost::decode_checked(&bytes), Ok(shown));
    }

    #[test]
    fn sound_survives_the_wire_and_a_wrong_block_is_refused() {
        let sound = |len| {
            MediaToHost::Sound(WireSoundBlock {
                samples: vec![-5; len],
                ended: false,
            })
        };
        for (len, fits) in [
            (0, true),
            (960, true),
            (961, false),
            (MAX_SOUND_BLOCK_FRAMES as usize * 2 + 2, false),
        ] {
            let bytes = sound(len).encode().expect("encode");
            let got = MediaToHost::decode_checked(&bytes);
            assert_eq!(got.ok(), fits.then(|| sound(len)));
        }
    }

    #[test]
    fn a_picture_with_a_wrong_size_is_refused() {
        for bad in [
            picture(4, 2, 31),
            picture(0, 0, 0),
            picture(u32::MAX, u32::MAX, 4),
            picture(4096, 4096, 16),
        ] {
            let bytes = bad.encode().expect("encode");
            assert!(MediaToHost::decode_checked(&bytes).is_err());
        }
        assert!(MediaToHost::decode_checked(&[0xFF; 24]).is_err());
    }
}
