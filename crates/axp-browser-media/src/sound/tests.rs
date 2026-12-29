//! Every fixture holds 440 Hz for half a second, half a second of silence, then 880 Hz for one
//! second. The right channel is half as loud as the left.

use std::io::Cursor;

use super::*;

const RATE: usize = SOUND_RATE as usize;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).expect("fixture")
}

fn open(name: &str) -> SoundTrack<Cursor<Vec<u8>>> {
    SoundTrack::open(Cursor::new(fixture(name))).expect(name)
}

/// The rest of the track, read in blocks, as one channel.
fn rest(track: &mut SoundTrack<Cursor<Vec<u8>>>, channel: usize) -> Vec<f32> {
    let mut out = Vec::new();
    loop {
        let block = track.read(4_800).expect("block");
        assert!(block.ended || block.samples.len() == 9_600);
        out.extend(
            block
                .samples
                .as_chunks::<2>()
                .0
                .iter()
                .map(|frame| f32::from(frame[channel]) / f32::from(i16::MAX)),
        );
        if block.ended {
            return out;
        }
    }
}

fn level(samples: &[f32]) -> f32 {
    let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
    (sum / samples.len() as f32).sqrt()
}

/// Frequency by counting the waves.
fn pitch(samples: &[f32]) -> f32 {
    let rises = samples
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    rises as f32 * SOUND_RATE as f32 / samples.len() as f32
}

/// Frame at which the second tone begins, searched after `from`.
fn onset(samples: &[f32], from: usize) -> usize {
    from + samples[from..]
        .iter()
        .position(|sample| sample.abs() > 0.2)
        .expect("tone")
}

const ALL: [&str; 13] = [
    "tones_aac.m4a",
    "tones_he_core.m4a",
    "tones_alac.m4a",
    "tones_opus.webm",
    "tones_opus.mp4",
    "tones_vorbis.webm",
    "tones_flac.mkv",
    "tones_flac.mp4",
    "tones_mp3.mkv",
    "tones.mp3",
    "tones.ogg",
    "tones.wav",
    "red_then_blue_tones.mp4",
];

#[test]
fn every_format_plays_at_the_right_time_pitch_and_level() {
    for name in ALL {
        let mut track = open(name);
        let length = track.duration_us();
        assert!(length.abs_diff(2_000_000) < 60_000, "{name}: {length} us");
        track.start(0, 1000, true).expect("start");
        let left = rest(&mut track, 0);
        assert!(
            left.len().abs_diff(2 * RATE) < RATE / 16,
            "{name}: {}",
            left.len()
        );
        let first = &left[RATE / 10..RATE * 4 / 10];
        let second = &left[RATE * 12 / 10..RATE * 18 / 10];
        assert!(
            (pitch(first) - 440.0).abs() < 8.0,
            "{name}: {}",
            pitch(first)
        );
        assert!(
            (pitch(second) - 880.0).abs() < 8.0,
            "{name}: {}",
            pitch(second)
        );
        assert!(
            (level(second) - 0.354).abs() < 0.04,
            "{name}: {}",
            level(second)
        );
        let gap = level(&left[RATE * 6 / 10..RATE * 9 / 10]);
        assert!(gap < 0.01, "{name}: {gap}");
        let start = onset(&left, RATE * 8 / 10);
        assert!(start.abs_diff(RATE) < RATE / 200, "{name}: tone at {start}");
        track.start(0, 1000, true).expect("start again");
        let right = rest(&mut track, 1);
        let half = level(&right[RATE * 12 / 10..RATE * 18 / 10]);
        assert!((half - 0.177).abs() < 0.03, "{name}: {half}");
    }
}

#[test]
fn a_seek_lands_on_the_same_samples() {
    for name in ALL {
        let mut track = open(name);
        track.start(0, 1000, true).expect("start");
        let whole = rest(&mut track, 0);
        for from_ms in [1_250u64, 400, 0, 900] {
            track.start(from_ms * 1000, 1000, true).expect("seek");
            let got = rest(&mut track, 0);
            let at = from_ms as usize * RATE / 1000;
            assert!(got.len().abs_diff(whole.len() - at) < RATE / 500, "{name}");
            let onset_at = onset(&got, (RATE * 8 / 10usize).saturating_sub(at));
            let want = RATE.saturating_sub(at);
            assert!(onset_at.abs_diff(want) < RATE / 200, "{name}: {from_ms}");
            // The first samples are already the tone, not a decoder that warms up.
            if from_ms == 1_250 {
                let begin = level(&got[RATE / 100..RATE / 20]);
                assert!((begin - 0.354).abs() < 0.04, "{name}: {begin}");
            }
        }
    }
}

#[test]
fn speed_keeps_or_moves_the_pitch() {
    for name in ["tones_aac.m4a", "tones_opus.webm", "tones.mp3"] {
        let mut track = open(name);
        for (speed, keep, want) in [
            (2000, true, 880.0),
            (2000, false, 1760.0),
            (500, true, 880.0),
            (500, false, 440.0),
            (4000, true, 880.0),
            (250, true, 880.0),
        ] {
            track.start(1_000_000, speed, keep).expect("start");
            let got = rest(&mut track, 0);
            let want_len = RATE * 1000 / speed as usize;
            let off = got.len().abs_diff(want_len);
            assert!(
                off < want_len / 8 + 1_000,
                "{name} at {speed}: {off} frames off"
            );
            let heard = pitch(&got[want_len / 4..want_len * 3 / 4]);
            assert!(
                (heard - want).abs() < want * 0.03,
                "{name} at {speed}: {heard} Hz"
            );
        }
        assert!(track.start(0, 200, true).is_err());
        assert!(track.start(0, 4001, true).is_err());
    }
}

#[test]
fn a_start_after_the_end_gives_an_ended_block() {
    for name in ALL {
        let mut track = open(name);
        track.start(60_000_000, 1000, true).expect("start");
        let block = track.read(480).expect("block");
        assert!(block.ended && block.samples.is_empty(), "{name}");
    }
}

#[test]
fn files_without_sound_or_cut_short_do_not_crash() {
    assert!(SoundTrack::open(Cursor::new(fixture("red_then_blue.mp4"))).is_err());
    assert!(SoundTrack::open(Cursor::new(b"<!doctype html>".to_vec())).is_err());
    for name in [
        "tones_opus.webm",
        "tones_vorbis.webm",
        "tones.mp3",
        "tones_flac.mkv",
    ] {
        let bytes = fixture(name);
        for cut in (0..bytes.len()).step_by(bytes.len() / 23) {
            if let Ok(mut track) = SoundTrack::open(Cursor::new(bytes[..cut].to_vec())) {
                for _ in 0..40 {
                    match track.read(4_800) {
                        Ok(block) if !block.ended => {}
                        _ => break,
                    }
                }
            }
        }
    }
}
