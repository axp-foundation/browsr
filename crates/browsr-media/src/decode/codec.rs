//! H.264 and VP9 bitstream decoders behind one push-and-pull interface.

use std::collections::BTreeSet;

use containr::{CodecConfig, Track};

use super::picture::YuvPicture;
use crate::error::MediaError;
use crate::video_frame::ColorMatrix;

/// Codec of a video track, with the data a new decoder needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VideoCodec {
    /// H.264 with its `avcC` record.
    H264(Vec<u8>),
    /// VP9. Its bitstream carries all decoder data.
    Vp9,
}

impl VideoCodec {
    /// Name the codec of `track`, or refuse a codec without a decoder.
    pub(crate) fn of_track(track: &Track) -> Result<Self, MediaError> {
        if let Some(matroska) = &track.matroska {
            return match (matroska.codec_id.as_str(), &matroska.codec_private) {
                ("V_VP9", _) => Ok(Self::Vp9),
                ("V_MPEG4/ISO/AVC", Some(avcc)) => Ok(Self::H264(avcc.clone())),
                (other, _) => Err(MediaError::UnsupportedCodec(other.to_owned())),
            };
        }
        let fourcc = track.codec().map(|code| code.to_string());
        match (fourcc.as_deref(), track.codec_config()) {
            (Some("vp09"), _) => Ok(Self::Vp9),
            (Some("avc1" | "avc3"), Some(CodecConfig::Avc(avcc))) => Ok(Self::H264(avcc.clone())),
            (other, _) => Err(MediaError::UnsupportedCodec(
                other.unwrap_or("no codec named").to_owned(),
            )),
        }
    }

    /// Create a decoder that waits for a key frame.
    pub(crate) fn decoder(&self) -> Result<PictureDecoder, MediaError> {
        match self {
            Self::H264(avcc) => Ok(PictureDecoder::H264 {
                decoder: Box::new(h264r::Decoder::from_avcc(avcc).map_err(broken)?),
                length_bytes: avcc.get(4).map_or(4, |byte| usize::from(byte & 3) + 1),
                times: Vec::new(),
                awaited: BTreeSet::new(),
            }),
            Self::Vp9 => Ok(PictureDecoder::Vp9(Box::default())),
        }
    }
}

/// A decoded picture and the time stamp of its packet, in track ticks.
pub(crate) struct TimedPicture {
    pub(crate) pts: i64,
    pub(crate) picture: YuvPicture,
}

/// A running decoder.
pub(crate) enum PictureDecoder {
    H264 {
        decoder: Box<h264r::Decoder>,
        /// Size of the length field before each unit of a packet.
        length_bytes: usize,
        /// Time stamp of every picture sent, by its decode number.
        times: Vec<i64>,
        /// Time stamps of pictures that the decoder still holds.
        awaited: BTreeSet<i64>,
    },
    Vp9(Box<rusty_vp9::Vp9Decoder>),
}

impl PictureDecoder {
    /// Decode one packet.
    pub(crate) fn send(&mut self, packet: &[u8], pts: i64) -> Result<(), MediaError> {
        match self {
            Self::H264 {
                decoder,
                length_bytes,
                times,
                awaited,
            } => {
                decoder.send(packet).map_err(broken)?;
                if holds_picture(packet, *length_bytes) {
                    times.push(pts);
                    awaited.insert(pts);
                }
                Ok(())
            }
            Self::Vp9(decoder) => decoder.push(packet, Some(pts)).map_err(broken),
        }
    }

    /// Mark the end of the packets, which releases every held picture.
    pub(crate) fn finish(&mut self) {
        match self {
            Self::H264 { decoder, .. } => decoder.flush(),
            Self::Vp9(decoder) => decoder.flush(),
        }
    }

    /// Smallest time stamp among the pictures that the decoder still holds.
    pub(crate) fn earliest_awaited(&self) -> Option<i64> {
        match self {
            Self::H264 { awaited, .. } => awaited.first().copied(),
            Self::Vp9(_) => None,
        }
    }

    /// Take a decoded picture, in no fixed order. `None` asks for another packet.
    pub(crate) fn receive(&mut self) -> Result<Option<TimedPicture>, MediaError> {
        match self {
            Self::H264 {
                decoder,
                times,
                awaited,
                ..
            } => {
                let Some(frame) = decoder.receive() else {
                    return Ok(None);
                };
                let pts = usize::try_from(frame.pts)
                    .ok()
                    .and_then(|number| times.get(number).copied())
                    .ok_or_else(|| {
                        MediaError::InvalidFormat("H.264 picture without a packet".to_owned())
                    })?;
                awaited.remove(&pts);
                Ok(Some(TimedPicture {
                    pts,
                    picture: from_h264(frame),
                }))
            }
            Self::Vp9(decoder) => receive_vp9(decoder),
        }
    }
}

fn receive_vp9(decoder: &mut rusty_vp9::Vp9Decoder) -> Result<Option<TimedPicture>, MediaError> {
    // `Again` also reports a decoded hidden frame, and a packet holds at most eight frames.
    for _ in 0..8 {
        match decoder.next_frame() {
            Ok(frame) => {
                return Ok(Some(TimedPicture {
                    pts: frame.pts.unwrap_or(0),
                    picture: from_vp9(frame)?,
                }));
            }
            Err(rusty_vp9::Error::Again) => {}
            Err(rusty_vp9::Error::Eof) => return Ok(None),
            Err(err) => return Err(broken(err)),
        }
    }
    Ok(None)
}

/// Report whether a length-prefixed H.264 packet holds picture data.
fn holds_picture(packet: &[u8], length_bytes: usize) -> bool {
    let mut rest = packet;
    while let Some((length, units)) = rest.split_at_checked(length_bytes) {
        let length = length
            .iter()
            .fold(0usize, |n, byte| (n << 8) | usize::from(*byte));
        if units.first().is_some_and(|byte| matches!(byte & 31, 1 | 5)) {
            return true;
        }
        rest = units.get(length..).unwrap_or_default();
    }
    false
}

fn from_h264(frame: h264r::Frame) -> YuvPicture {
    let (width, height) = (frame.width as usize, frame.height as usize);
    YuvPicture {
        width,
        height,
        y: frame.y,
        y_stride: frame.coded_width,
        u: frame.u,
        v: frame.v,
        chroma_width: width.div_ceil(2),
        chroma_height: height.div_ceil(2),
        chroma_stride: frame.coded_width / 2,
        matrix: match frame.color.matrix {
            1 => Some(ColorMatrix::Bt709),
            5 | 6 => Some(ColorMatrix::Bt601),
            _ => None,
        },
        full_range: frame.color.full_range,
    }
}

fn from_vp9(frame: rusty_vp9::DecodedFrame) -> Result<YuvPicture, MediaError> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let mut strides = frame.strides.iter().copied();
    let mut planes = frame.planes.into_iter().map(|plane| {
        if frame.bit_depth > 8 {
            narrowed(&plane, frame.bit_depth)
        } else {
            plane
        }
    });
    let (Some(y), Some(u), Some(v)) = (planes.next(), planes.next(), planes.next()) else {
        return Err(MediaError::InvalidFormat(
            "VP9 picture without three planes".to_owned(),
        ));
    };
    let bytes_per_sample = if frame.bit_depth > 8 { 2 } else { 1 };
    Ok(YuvPicture {
        width,
        height,
        y,
        y_stride: strides.next().unwrap_or(0) / bytes_per_sample,
        u,
        v,
        chroma_width: width.div_ceil(1 << frame.subsampling_x.min(1)),
        chroma_height: height.div_ceil(1 << frame.subsampling_y.min(1)),
        chroma_stride: strides.next().unwrap_or(0) / bytes_per_sample,
        matrix: None,
        full_range: false,
    })
}

/// Reduce little-endian 16-bit samples of `bit_depth` bits to 8 bits.
fn narrowed(plane: &[u8], bit_depth: u32) -> Vec<u8> {
    let shift = bit_depth.saturating_sub(8).min(8);
    plane
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (u16::from_le_bytes([pair[0], pair[1]]) >> shift).min(255) as u8)
        .collect()
}

fn broken(err: impl std::fmt::Display) -> MediaError {
    MediaError::InvalidFormat(err.to_string())
}
