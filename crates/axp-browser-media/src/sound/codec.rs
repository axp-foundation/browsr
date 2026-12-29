//! Decoder setup for the sound tracks of MP4 and Matroska files.

use containr::{CodecConfig, Track, TrackKind};
use voxr::{AudioPacketCodec, AudioPacketConfig};

use crate::error::MediaError;

/// Setup of a decoder, with the timing rules of its codec.
#[derive(Debug, Clone)]
pub(crate) struct SoundCodec {
    pub(crate) config: AudioPacketConfig,
    /// Sound before a position that the decoder needs to get that position right.
    pub(crate) preroll_us: i64,
    /// Time stamps of the track run ahead of its sound by this much.
    pub(crate) priming_us: i64,
}

/// Preroll of lossy codecs. Opus asks for 80 ms. MP3 packets use data of the nine before them.
const LOSSY_PREROLL_US: i64 = 260_000;
/// Rate at which Opus always decodes.
const OPUS_RATE: u32 = 48_000;

/// The first sound track that has a decoder.
pub(crate) fn first_playable(tracks: &[Track]) -> Option<&Track> {
    tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio)
        .find(|track| SoundCodec::of_track(track).is_ok())
}

impl SoundCodec {
    /// Name the codec of `track`, or refuse a codec without a decoder.
    pub(crate) fn of_track(track: &Track) -> Result<Self, MediaError> {
        if track.matroska.is_some() {
            Self::of_matroska(track)
        } else {
            Self::of_mp4(track)
        }
    }

    fn new(codec: AudioPacketCodec, rate: u32, channels: u64, extradata: Vec<u8>) -> Self {
        let lossless = !matches!(
            codec,
            AudioPacketCodec::Opus
                | AudioPacketCodec::AacLc
                | AudioPacketCodec::Vorbis
                | AudioPacketCodec::Mp3
        );
        Self {
            config: AudioPacketConfig {
                codec,
                sample_rate: rate,
                channels: u16::try_from(channels).unwrap_or(0),
                channel_layout: None,
                extradata,
            },
            preroll_us: if lossless { 0 } else { LOSSY_PREROLL_US },
            priming_us: 0,
        }
    }

    /// Setup for a stream without a container.
    pub(crate) fn bare(
        codec: AudioPacketCodec,
        rate: u32,
        channels: u64,
        extradata: Vec<u8>,
    ) -> Result<Self, MediaError> {
        Self::new(codec, rate, channels, extradata).checked("bare frames")
    }

    fn of_mp4(track: &Track) -> Result<Self, MediaError> {
        let entry = track.sample_entry().ok_or_else(|| unsupported("none"))?;
        let name = entry.fourcc.to_string();
        let audio = entry.audio.as_ref().ok_or_else(|| unsupported(&name))?;
        let (rate, channels) = (audio.sample_rate, u64::from(audio.channels));
        let codec = match (name.as_str(), &entry.codec_config) {
            ("mp4a", Some(CodecConfig::Esds(esds))) => {
                let (object, setup) = read_esds(esds).ok_or_else(|| unsupported(&name))?;
                match object {
                    0x40 | 0x66..=0x68 => aac(setup.ok_or_else(|| unsupported(&name))?, channels)?,
                    0x69 | 0x6B => Self::new(AudioPacketCodec::Mp3, rate, channels, Vec::new()),
                    _ => return Err(unsupported(&format!("mp4a.{object:02x}"))),
                }
            }
            (".mp3", _) => Self::new(AudioPacketCodec::Mp3, rate, channels, Vec::new()),
            ("Opus", Some(CodecConfig::Opus(dops))) => {
                let channels = u64::from(*dops.get(1).ok_or_else(|| unsupported(&name))?);
                let mut codec = opus(channels);
                // An edit list skips the priming. Without one, the header names it.
                if track.edit_list.entries.is_empty()
                    && let Some(&[high, low]) = dops.get(2..4)
                {
                    codec.priming_us = priming_us(u16::from_be_bytes([high, low]));
                }
                codec
            }
            ("fLaC", _) => {
                // The box holds 4 bytes of version and flags, then a block with a 4 byte header.
                let info = payload_after(&entry.raw, b"dfLa", 8, FLAC_INFO_BYTES)
                    .ok_or_else(|| unsupported(&name))?;
                Self::new(AudioPacketCodec::Flac, rate, channels, info)
            }
            ("alac", _) => {
                let cookie =
                    payload_after(&entry.raw, b"alac", 4, 24).ok_or_else(|| unsupported(&name))?;
                Self::new(AudioPacketCodec::Alac, rate, channels, cookie)
            }
            ("sowt", _) => Self::new(AudioPacketCodec::PcmS16Le, rate, channels, Vec::new()),
            _ => return Err(unsupported(&name)),
        };
        codec.checked(&name)
    }

    fn of_matroska(track: &Track) -> Result<Self, MediaError> {
        let track = track.matroska.as_ref().ok_or_else(|| unsupported("none"))?;
        let name = track.codec_id.as_str();
        let audio = track.audio.as_ref().ok_or_else(|| unsupported(name))?;
        // The cast saturates, and the check below refuses a rate of 0.
        let rate = audio.sampling_frequency.round() as u32;
        let channels = audio.channels;
        let setup = track.codec_private.as_deref();
        let private = || setup.ok_or_else(|| unsupported(name));
        let mut codec = match (name, audio.bit_depth) {
            ("A_OPUS", _) => opus(channels),
            ("A_VORBIS", _) => {
                let setup = vorbis_setup(private()?).ok_or_else(|| unsupported(name))?;
                Self::new(AudioPacketCodec::Vorbis, rate, channels, setup)
            }
            ("A_FLAC", _) => {
                // `fLaC`, then a block with a header of 4 bytes.
                let info = payload_after(private()?, b"fLaC", 4, FLAC_INFO_BYTES)
                    .ok_or_else(|| unsupported(name))?;
                Self::new(AudioPacketCodec::Flac, rate, channels, info)
            }
            ("A_MPEG/L3", _) => Self::new(AudioPacketCodec::Mp3, rate, channels, Vec::new()),
            ("A_PCM/INT/LIT", Some(16)) => {
                Self::new(AudioPacketCodec::PcmS16Le, rate, channels, Vec::new())
            }
            ("A_PCM/INT/LIT", Some(24)) => {
                Self::new(AudioPacketCodec::PcmS24Le, rate, channels, Vec::new())
            }
            ("A_PCM/INT/LIT", Some(32)) => {
                Self::new(AudioPacketCodec::PcmS32Le, rate, channels, Vec::new())
            }
            ("A_PCM/FLOAT/IEEE", Some(32)) => {
                Self::new(AudioPacketCodec::PcmF32Le, rate, channels, Vec::new())
            }
            (name, _) if name.starts_with("A_AAC") => aac(private()?, channels)?,
            _ => return Err(unsupported(name)),
        };
        codec.priming_us = i64::try_from(track.codec_delay / 1000).unwrap_or(0);
        codec.checked(name)
    }

    /// Refuse a setup that no decoder starts with.
    fn checked(self, name: &str) -> Result<Self, MediaError> {
        voxr::AudioPacketDecoder::new(self.config.clone())
            .map(|_| self)
            .map_err(|err| MediaError::UnsupportedCodec(format!("{name}: {err}")))
    }
}

/// Bytes of the FLAC block that describes a stream.
const FLAC_INFO_BYTES: usize = 34;

fn unsupported(codec: &str) -> MediaError {
    MediaError::UnsupportedCodec(codec.to_owned())
}

fn priming_us(frames: u16) -> i64 {
    i64::from(frames) * 1_000_000 / i64::from(OPUS_RATE)
}

/// Opus setup without priming, which the track's time stamps cover.
fn opus(channels: u64) -> SoundCodec {
    let mut head = b"OpusHead\x01".to_vec();
    head.push(u8::try_from(channels).unwrap_or(0));
    head.extend_from_slice(&[0, 0]);
    head.extend_from_slice(&OPUS_RATE.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    SoundCodec::new(AudioPacketCodec::Opus, OPUS_RATE, channels, head)
}

/// Setup for the plain AAC core of a stream. HE-AAC then plays without its upper frequencies.
fn aac(setup: &[u8], channels: u64) -> Result<SoundCodec, MediaError> {
    const RATES: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let (Some(&first), Some(&second)) = (setup.first(), setup.get(1)) else {
        return Err(unsupported("mp4a without a setup"));
    };
    let object = first >> 3;
    let rate_index = (first & 7) << 1 | second >> 7;
    let layout = second >> 3 & 15;
    // 2 is plain AAC, 5 and 29 name an HE-AAC stream around it.
    let Some(&rate) = RATES
        .get(usize::from(rate_index))
        .filter(|_| matches!(object, 2 | 5 | 29))
    else {
        return Err(unsupported(&format!("mp4a.40.{object}")));
    };
    let channels = match layout {
        0 => channels,
        7 => 8,
        count => u64::from(count),
    };
    // A layout of 0 describes its channels in the rest of the setup.
    let setup = if layout == 0 {
        setup.to_vec()
    } else {
        vec![2 << 3 | rate_index >> 1, rate_index << 7 | layout << 3]
    };
    Ok(SoundCodec::new(
        AudioPacketCodec::AacLc,
        rate,
        channels,
        setup,
    ))
}

/// `len` bytes that start `skip` bytes after the last `name` in `bytes`.
fn payload_after(bytes: &[u8], name: &[u8; 4], skip: usize, len: usize) -> Option<Vec<u8>> {
    let at = bytes.windows(4).rposition(|window| window == name)? + 4 + skip;
    bytes.get(at..at.checked_add(len)?).map(<[u8]>::to_vec)
}

/// Object type and decoder setup of an `esds` box.
fn read_esds(bytes: &[u8]) -> Option<(u8, Option<&[u8]>)> {
    // Version and flags.
    let mut rest = bytes.get(4..)?;
    loop {
        let (tag, body, after) = descriptor(rest)?;
        rest = match tag {
            // An elementary stream: its number, flags, and what the flags announce.
            3 => {
                let flags = *body.get(2)?;
                let mut skip = 3;
                if flags & 0x80 != 0 {
                    skip += 2;
                }
                if flags & 0x40 != 0 {
                    skip += 1 + usize::from(*body.get(skip)?);
                }
                if flags & 0x20 != 0 {
                    skip += 2;
                }
                body.get(skip..)?
            }
            4 => {
                let setup = body
                    .get(13..)
                    .and_then(descriptor)
                    .filter(|(tag, ..)| *tag == 5)
                    .map(|(_, setup, _)| setup);
                return Some((*body.first()?, setup));
            }
            _ => after,
        };
    }
}

/// Split the first descriptor off `bytes`: its tag, its body, and the rest.
fn descriptor(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *bytes.first()?;
    let mut len = 0usize;
    for at in 1..5 {
        let byte = *bytes.get(at)?;
        len = len << 7 | usize::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            let body = bytes.get(at + 1..)?;
            // Some files declare more than the box holds.
            let (body, rest) = body.split_at(len.min(body.len()));
            return Some((tag, body, rest));
        }
    }
    None
}

/// The first and third of the three Vorbis headers, as the decoder takes them.
fn vorbis_setup(private: &[u8]) -> Option<Vec<u8>> {
    if *private.first()? != 2 {
        return None;
    }
    let mut at = 1;
    let mut lens = [0usize; 2];
    for len in &mut lens {
        loop {
            let byte = *private.get(at)?;
            at += 1;
            *len += usize::from(byte);
            if byte < 255 {
                break;
            }
        }
    }
    let first = private.get(at..at.checked_add(lens[0])?)?;
    let third = private.get(at.checked_add(lens[0])?.checked_add(lens[1])?..)?;
    Some([first, third].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_esds_box_names_its_object_type_and_setup() {
        let mut esds = vec![0, 0, 0, 0, 3, 0x80, 0x80, 0x80, 0x22, 0, 1, 0];
        esds.extend_from_slice(&[4, 0x14, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        esds.extend_from_slice(&[5, 2, 0x12, 0x10, 6, 1, 2]);
        assert_eq!(read_esds(&esds), Some((0x40, Some(&[0x12, 0x10][..]))));
        for cut in 0..esds.len() {
            let _ = read_esds(&esds[..cut]);
        }
    }

    #[test]
    fn an_he_aac_setup_gives_its_core() {
        // Object type 5 at 22.05 kHz with an extension to 44.1 kHz, stereo.
        let codec = aac(&[0x2B, 0x92, 0x08, 0x00], 2).expect("core");
        assert_eq!(codec.config.sample_rate, 22_050);
        assert_eq!(codec.config.channels, 2);
        assert_eq!(codec.config.extradata, [0x13, 0x90]);
        assert!(aac(&[0x0A, 0x10], 2).is_err());
        assert!(aac(&[0x12], 2).is_err());
    }

    #[test]
    fn vorbis_headers_lose_the_comment() {
        let mut private = vec![2, 3, 255, 1];
        private.extend_from_slice(b"one");
        private.extend(std::iter::repeat_n(b'-', 256));
        private.extend_from_slice(b"three");
        assert_eq!(vorbis_setup(&private).as_deref(), Some(&b"onethree"[..]));
        assert_eq!(vorbis_setup(&[2, 255]), None);
        assert_eq!(vorbis_setup(&[1, 0]), None);
    }
}
