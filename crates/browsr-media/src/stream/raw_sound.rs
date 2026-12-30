//! Streams of bare MP3 and AAC frames, without a container.

use voxr::AudioPacketCodec;

use crate::error::MediaError;
use crate::sound::SoundCodec;

/// Kind of a bare stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RawFormat {
    Mp3,
    Adts,
}

/// Facts of one frame, read from its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    /// Whole length in bytes, with the header.
    len: usize,
    /// Bytes that the decoder does not take.
    skip: usize,
    samples: u32,
    rate: u32,
    channels: u8,
    /// AAC object type and rate index, for the decoder setup.
    aac: (u8, u8),
}

/// One frame for the decoder.
pub(super) struct RawFrame {
    pub(super) bytes: Vec<u8>,
    pub(super) duration_us: i64,
    /// Setup, when this frame needs another one than the frame before.
    pub(super) setup: Option<SoundCodec>,
}

/// Splits a bare stream into frames.
pub(super) struct RawParser {
    format: RawFormat,
    bytes: Vec<u8>,
    /// Bytes of a tag that did not arrive yet.
    skip: usize,
    /// Rate, channels, and AAC setup of the last frame.
    present: Option<(u32, u8, (u8, u8))>,
}

impl RawParser {
    pub(super) fn new(format: RawFormat) -> Self {
        Self {
            format,
            bytes: Vec::new(),
            skip: 0,
            present: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.bytes.clear();
        self.skip = 0;
    }

    pub(super) fn push(
        &mut self,
        bytes: &[u8],
        take: &mut dyn FnMut(RawFrame) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        self.bytes.extend_from_slice(bytes);
        let mut at = 0;
        loop {
            let drop = self.skip.min(self.bytes.len() - at);
            at += drop;
            self.skip -= drop;
            let rest = &self.bytes[at..];
            if rest.len() < 10 {
                break;
            }
            if rest.starts_with(b"ID3") {
                self.skip = 10 + id3_len(&rest[6..10]);
                continue;
            }
            let header = match self.format {
                RawFormat::Mp3 => mp3_header(rest),
                RawFormat::Adts => adts_header(rest),
            };
            let Some(header) = header else {
                // Search the next frame after a tag at the end of a file, or broken bytes.
                at += 1;
                continue;
            };
            if rest.len() < header.len {
                break;
            }
            let frame = rest[header.skip..header.len].to_vec();
            at += header.len;
            let facts = (header.rate, header.channels, header.aac);
            let changed = self.present.replace(facts) != Some(facts);
            take(RawFrame {
                bytes: frame,
                duration_us: i64::from(header.samples) * 1_000_000 / i64::from(header.rate),
                setup: changed.then(|| self.setup(header)).transpose()?,
            })?;
        }
        self.bytes.drain(..at);
        Ok(())
    }

    fn setup(&self, header: Header) -> Result<SoundCodec, MediaError> {
        let channels = u64::from(header.channels);
        match self.format {
            RawFormat::Mp3 => {
                SoundCodec::bare(AudioPacketCodec::Mp3, header.rate, channels, Vec::new())
            }
            RawFormat::Adts => {
                let (object, rate_index) = header.aac;
                let setup = vec![
                    object << 3 | rate_index >> 1,
                    rate_index << 7 | header.channels << 3,
                ];
                SoundCodec::bare(AudioPacketCodec::AacLc, header.rate, channels, setup)
            }
        }
    }
}

/// Length of an ID3 tag after its 10 byte header. Each byte holds 7 bits.
fn id3_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .fold(0, |len, byte| len << 7 | usize::from(byte & 0x7F))
}

fn mp3_header(bytes: &[u8]) -> Option<Header> {
    const KBPS_1: [u32; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const KBPS_2: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const RATES: [u32; 3] = [44_100, 48_000, 32_000];
    let &[sync, version, rates, mode, ..] = bytes else {
        return None;
    };
    // Layer III is 01.
    if sync != 0xFF || version & 0xE0 != 0xE0 || version >> 1 & 3 != 1 {
        return None;
    }
    let (halved, kbps, samples) = match version >> 3 & 3 {
        3 => (1, KBPS_1, 1152),
        2 => (2, KBPS_2, 576),
        0 => (4, KBPS_2, 576),
        _ => return None,
    };
    let kbps = *kbps.get(usize::from(rates >> 4).checked_sub(1)?)?;
    let rate = RATES.get(usize::from(rates >> 2 & 3))? / halved;
    let padding = u32::from(rates >> 1 & 1);
    Some(Header {
        len: (samples / 8 * kbps * 1000 / rate + padding) as usize,
        skip: 0,
        samples,
        rate,
        channels: if mode >> 6 == 3 { 1 } else { 2 },
        aac: (0, 0),
    })
}

fn adts_header(bytes: &[u8]) -> Option<Header> {
    const RATES: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let &[sync, flags, setup, more, len, last, blocks, ..] = bytes else {
        return None;
    };
    // The layer is always 00.
    if sync != 0xFF || flags & 0xF6 != 0xF0 {
        return None;
    }
    let skip = if flags & 1 == 1 { 7 } else { 9 };
    let rate_index = setup >> 2 & 15;
    let len = usize::from(more & 3) << 11 | usize::from(len) << 3 | usize::from(last) >> 5;
    if len <= skip {
        return None;
    }
    let channels = (setup & 1) << 2 | more >> 6;
    Some(Header {
        len,
        skip,
        samples: (u32::from(blocks & 3) + 1) * 1024,
        rate: *RATES.get(usize::from(rate_index))?,
        channels: if channels == 0 { 2 } else { channels },
        aac: ((setup >> 6) + 1, rate_index),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MP3: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tones.mp3"
    ));

    #[test]
    fn a_bare_mp3_stream_gives_the_same_frames_in_any_pieces() {
        let frames = |step: usize| {
            let mut parser = RawParser::new(RawFormat::Mp3);
            let (mut lens, mut setups, mut us) = (Vec::new(), 0, 0);
            for piece in MP3.chunks(step) {
                parser
                    .push(piece, &mut |frame| {
                        lens.push(frame.bytes.len());
                        setups += usize::from(frame.setup.is_some());
                        us += frame.duration_us;
                        Ok(())
                    })
                    .expect("frames");
            }
            (lens, setups, us)
        };
        let whole = frames(MP3.len());
        assert_eq!(whole.1, 1);
        assert!((1_900_000..2_300_000).contains(&whole.2), "{}", whole.2);
        assert_eq!(frames(1), whole);
        assert_eq!(frames(333), whole);
    }

    #[test]
    fn an_adts_header_names_its_frame() {
        // AAC-LC at 44.1 kHz, stereo, 100 bytes with the 7 byte header.
        let header = [0xFF, 0xF1, 0x50, 0x80, 0x0C, 0x9F, 0xFC, 0, 0, 0];
        let header = adts_header(&header).expect("header");
        assert_eq!((header.len, header.skip, header.rate), (100, 7, 44_100));
        assert_eq!((header.channels, header.aac), (2, (2, 4)));
        assert_eq!(adts_header(&[0xFF; 10]), None);
    }
}
