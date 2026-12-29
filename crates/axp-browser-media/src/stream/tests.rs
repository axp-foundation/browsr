use std::io::Cursor;

use axp_browser_ipc::{
    WireAppendRules, WireSoundStart, WireStreamOrder, WireStreamState, WireStreamWork,
};

use super::StreamMedia;

/// Red, blue, lime, and white for a second each, with a tone of 1000 Hz.
const AV_MP4: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/stream_av.mp4"
));
const AV_WEBM: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/stream_av.webm"
));
const V_MP4: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/stream_v.mp4"
));
const A_MP4: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/stream_a.mp4"
));
/// Yellow, at twice the size.
const BIG_MP4: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/stream_big.mp4"
));
const MP3: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/tones.mp3"
));

const RULES: WireAppendRules = WireAppendRules {
    offset_us: 0,
    from_us: 0,
    until_us: i64::MAX,
    sequence: false,
    group_start_us: None,
};

struct Stream(StreamMedia<Cursor<&'static [u8]>>);

impl Stream {
    fn new(mimes: &[&str]) -> Self {
        let stream = Self(StreamMedia::new());
        for (buffer, mime) in mimes.iter().enumerate() {
            let added = stream.order(
                buffer as u32,
                WireStreamWork::Add {
                    mime: (*mime).to_owned(),
                },
            );
            assert_eq!(added.error, None);
        }
        stream
    }

    fn order(&self, buffer: u32, work: WireStreamWork) -> WireStreamState {
        let state = self.0.follow(WireStreamOrder { buffer, work });
        assert!(state.is_consistent());
        state
    }

    fn append(&self, buffer: u32, bytes: &[u8], rules: WireAppendRules) -> WireStreamState {
        let state = self.order(
            buffer,
            WireStreamWork::Append {
                bytes: bytes.to_vec(),
                rules: Some(rules),
                play_us: 0,
            },
        );
        assert_eq!(state.error, None);
        state
    }

    fn end(&self, buffer: u32) -> WireStreamState {
        self.order(buffer, WireStreamWork::End { ended: true })
    }

    /// Start and color of the picture at `ms`.
    fn color(&mut self, ms: u64) -> Option<(u64, char)> {
        let shown = self.0.show(ms * 1000, (640, 480)).expect("show")?;
        let middle = (shown.height / 2 * shown.width + shown.width / 2) as usize * 4;
        let px = &shown.rgba[middle..middle + 3];
        let color = match (px[0] > 128, px[1] > 128, px[2] > 128) {
            (true, false, false) => 'r',
            (false, false, true) => 'b',
            (false, true, false) => 'g',
            (true, true, true) => 'w',
            (true, true, false) => 'y',
            _ => panic!("unexpected color {px:?} at {ms}"),
        };
        Some((shown.start_us / 1000, color))
    }

    fn sound(&mut self, start_ms: Option<u64>, frames: usize) -> (Vec<i16>, bool) {
        let start = start_ms.map(|ms| WireSoundStart {
            time_us: ms * 1000,
            speed_milli: 1000,
            keep_pitch: true,
        });
        let block = self.0.sound(start, frames).expect("sound");
        (block.samples, block.ended)
    }
}

/// Ends of the track data and of each fragment.
fn mp4_cuts(bytes: &[u8]) -> Vec<usize> {
    let (mut at, mut cuts) = (0, Vec::new());
    while let Some(head) = bytes.get(at..at + 8) {
        at += u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if matches!(&head[4..], b"moov" | b"mdat") {
            cuts.push(at);
        }
    }
    cuts
}

fn ms(ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    ranges.iter().map(|(a, b)| (a / 1000, b / 1000)).collect()
}

#[test]
fn a_stream_with_both_tracks_plays_in_order() {
    // The first picture of the MP4 is at 0.2 s, because nothing names the delay of its encoder.
    for (mime, bytes, first) in [
        ("video/mp4; codecs=\"avc1.64000A, mp4a.40.2\"", AV_MP4, 200),
        ("video/webm; codecs=\"vp9, opus\"", AV_WEBM, 0),
    ] {
        for step in [bytes.len(), 1000, 7] {
            let mut stream = Stream::new(&[mime]);
            let mut init = None;
            let mut state = None;
            for piece in bytes.chunks(step) {
                let next = stream.append(0, piece, RULES);
                init = next.init.or(init);
                state = Some(next);
            }
            let init = init.expect("track data");
            assert_eq!((init.picture_size, init.has_audio), (Some((64, 48)), true));
            let ranges = ms(&state.expect("state").ranges);
            assert_eq!(ranges.len(), 1, "{ranges:?}");
            assert_eq!(ranges[0].0, first);
            assert!(
                (first + 3_900..=first + 4_050).contains(&ranges[0].1),
                "{ranges:?}"
            );
            assert_eq!(stream.color(0), Some((first, 'r')));
            for tenth in 0..40 {
                let color = ['r', 'b', 'g', 'w'][tenth / 10];
                let start = first + tenth as u64 * 100;
                assert_eq!(stream.color(start + 50), Some((start, color)), "{mime}");
            }
            let (samples, ended) = stream.sound(Some(1_000), 48_000);
            assert_eq!((samples.len(), ended), (96_000, false));
            let loud = samples.iter().filter(|s| s.abs() > 1_000).count();
            assert!(loud > 60_000, "{loud}");
        }
    }
}

#[test]
fn pictures_wait_for_data_and_go_on_when_it_arrives() {
    let mut stream = Stream::new(&["video/mp4"]);
    let cuts = mp4_cuts(V_MP4);
    assert_eq!(stream.color(0), None);
    stream.append(0, &V_MP4[..cuts[1]], RULES);
    assert_eq!(stream.color(1_150), Some((1_100, 'r')));
    assert_eq!(stream.color(2_500), None);
    // The third second arrives before the second one.
    let state = stream.append(0, &V_MP4[cuts[2]..cuts[3]], RULES);
    assert_eq!(ms(&state.ranges), [(200, 1_200), (2_200, 3_200)]);
    assert_eq!(stream.color(1_700), None);
    assert_eq!(stream.color(2_500), Some((2_500, 'g')));
    let state = stream.append(0, &V_MP4[cuts[1]..cuts[2]], RULES);
    assert_eq!(ms(&state.ranges), [(200, 3_200)]);
    assert_eq!(stream.color(1_700), Some((1_700, 'b')));
    assert_eq!(stream.color(3_150), Some((3_100, 'g')));
    assert_eq!(stream.color(9_000), None);
    stream.end(0);
    assert_eq!(stream.color(9_000), Some((3_100, 'g')));
}

#[test]
fn a_frame_that_arrives_late_in_its_group_still_shows() {
    let mut stream = Stream::new(&["video/webm"]);
    let mut shown = Vec::new();
    for piece in AV_WEBM.chunks(300) {
        stream.append(0, piece, RULES);
        let next = shown.last().map_or(0, |(start, _)| start + 100);
        shown.extend(
            stream
                .color(next)
                .filter(|picture| shown.last() != Some(picture)),
        );
    }
    assert!(shown.len() > 30, "{shown:?}");
    assert!(shown.is_sorted_by(|a, b| a.0 < b.0), "{shown:?}");
}

#[test]
fn another_quality_replaces_a_part() {
    let mut stream = Stream::new(&["video/mp4"]);
    stream.append(0, V_MP4, RULES);
    assert_eq!(stream.color(1_100), Some((1_100, 'r')));
    let cuts = mp4_cuts(BIG_MP4);
    let init = stream.append(0, &BIG_MP4[..cuts[0]], RULES).init;
    assert_eq!(init.and_then(|init| init.picture_size), Some((128, 96)));
    // Seconds 1 to 3 of the large one, moved to the group starts of the small one.
    let moved = WireAppendRules {
        offset_us: 200_000,
        ..RULES
    };
    let state = stream.append(0, &BIG_MP4[cuts[1]..cuts[3]], moved);
    assert_eq!(ms(&state.ranges), [(200, 4_200)]);
    for tenth in 11..42 {
        let expected = match tenth {
            ..12 => 'r',
            12..32 => 'y',
            _ => 'w',
        };
        let start = tenth * 100;
        assert_eq!(stream.color(start + 50), Some((start, expected)));
    }
    let natural = |stream: &mut Stream, ms: u64| {
        let shown = stream.0.show(ms * 1000, (640, 480)).expect("show");
        shown.map(|shown| (shown.natural_width, shown.natural_height))
    };
    assert_eq!(natural(&mut stream, 2_000), Some((128, 96)));
    assert_eq!(natural(&mut stream, 500), Some((64, 48)));
}

#[test]
fn removed_parts_are_gone_up_to_the_next_group() {
    let mut stream = Stream::new(&["video/mp4", "audio/mp4"]);
    stream.append(0, V_MP4, RULES);
    let sound = stream.append(1, A_MP4, RULES);
    let work = WireStreamWork::Remove {
        from_us: 1_500_000,
        until_us: 1_600_000,
    };
    let state = stream.order(0, work);
    // The frames of 1.6 s to 2.2 s need the ones that went.
    assert_eq!(ms(&state.ranges)[1], (2_200, 4_200));
    assert!(ms(&state.ranges)[0].1 <= 1_500, "{:?}", state.ranges);
    assert_eq!(stream.color(1_800), None);
    assert_eq!(stream.color(2_300), Some((2_300, 'g')));
    let longer = WireStreamWork::Remove {
        from_us: 1_500_000,
        until_us: 2_500_000,
    };
    let state = stream.order(1, longer);
    let all = |state: &WireStreamState| state.ranges.iter().map(|(a, b)| b - a).sum::<u64>();
    let gone = all(&sound) - all(&state);
    assert!(
        (960_000..=1_040_000).contains(&gone),
        "{gone} {:?} {:?}",
        sound.ranges,
        state.ranges
    );
    assert!(state.bytes < sound.bytes);
    let everything = WireStreamWork::Remove {
        from_us: 0,
        until_us: i64::MAX,
    };
    let state = stream.order(0, everything);
    assert_eq!((state.bytes, state.ranges.len()), (0, 0));
}

#[test]
fn a_new_segment_can_start_after_an_abort() {
    let mut stream = Stream::new(&["video/mp4"]);
    let cuts = mp4_cuts(V_MP4);
    stream.append(0, &V_MP4[..cuts[1] + 50], RULES);
    let state = stream.order(0, WireStreamWork::Abort);
    assert_eq!(state.error, None);
    let state = stream.append(0, &V_MP4[cuts[2]..cuts[4]], RULES);
    assert_eq!(ms(&state.ranges), [(200, 1_200), (2_200, 4_200)]);
    assert_eq!(stream.color(3_500), Some((3_500, 'w')));
    let mut webm = Stream::new(&["video/webm"]);
    webm.append(0, &AV_WEBM[..AV_WEBM.len() / 2], RULES);
    assert_eq!(webm.order(0, WireStreamWork::Abort).error, None);
    // The last cluster has sound only.
    let cluster = AV_WEBM
        .windows(4)
        .enumerate()
        .filter(|(_, id)| *id == [0x1F, 0x43, 0xB6, 0x75])
        .map(|(at, _)| at)
        .nth(3);
    webm.append(0, &AV_WEBM[cluster.expect("cluster")..], RULES);
    assert_eq!(webm.color(3_950), Some((3_900, 'w')));
}

#[test]
fn the_append_window_cuts_and_a_sequence_ignores_the_time_stamps() {
    let mut stream = Stream::new(&["video/mp4", "video/mp4"]);
    let window = WireAppendRules {
        from_us: 1_000_000,
        until_us: 2_700_000,
        ..RULES
    };
    let state = stream.append(0, V_MP4, window);
    let ranges = ms(&state.ranges);
    // The group at 1.2 s is the first whole one. Its frames up to 2.7 s fit.
    assert_eq!((ranges.len(), ranges[0].0), (1, 1_200), "{ranges:?}");
    assert!(ranges[0].1 <= 2_700, "{ranges:?}");
    assert_eq!(stream.color(1_300), Some((1_300, 'b')));

    let cuts = mp4_cuts(V_MP4);
    let sequence = WireAppendRules {
        sequence: true,
        group_start_us: Some(0),
        ..RULES
    };
    let state = stream.append(1, &V_MP4[..cuts[0]], sequence);
    assert_eq!(state.offset_us, 0);
    let state = stream.append(1, &V_MP4[cuts[2]..cuts[3]], sequence);
    assert_eq!(ms(&state.ranges), [(0, 1_000)]);
    assert_eq!(state.offset_us, -2_200_000);
    let next = WireAppendRules {
        offset_us: state.offset_us,
        group_start_us: None,
        ..sequence
    };
    let state = stream.append(1, &V_MP4[cuts[0]..cuts[1]], next);
    assert_eq!(ms(&state.ranges), [(0, 2_000)]);
}

#[test]
fn sound_waits_for_data_and_ends_with_the_stream() {
    let mut stream = Stream::new(&["audio/mp4"]);
    let cuts = mp4_cuts(A_MP4);
    stream.append(0, &A_MP4[..cuts[1]], RULES);
    let (first, ended) = stream.sound(Some(500), 96_000);
    assert!(!ended && first.len() < 2 * 30_000, "{}", first.len());
    assert_eq!(stream.sound(None, 4_800), (Vec::new(), false));
    stream.append(0, &A_MP4[cuts[1]..], RULES);
    stream.end(0);
    let mut rest = Vec::new();
    loop {
        let (samples, ended) = stream.sound(None, 9_600);
        rest.extend(samples);
        if ended {
            break;
        }
    }
    let frames = (first.len() + rest.len()) / 2;
    assert!((177_000..179_000).contains(&frames), "{frames}");
    // No step where the two parts meet.
    let all: Vec<i16> = [first, rest].concat();
    let quiet = all[960..all.len() - 9_600]
        .chunks(960)
        .filter(|part| part.iter().all(|s| s.abs() < 1_000))
        .count();
    assert_eq!(quiet, 0);
}

#[test]
fn played_parts_make_room_and_the_type_can_change() {
    let mut stream = Stream::new(&["video/webm"]);
    let full = stream.append(0, AV_WEBM, RULES).bytes;
    let shrink = |room| WireStreamWork::Shrink {
        play_us: 5_100_000,
        room,
    };
    let kept = stream.order(0, shrink(0));
    assert_eq!(ms(&kept.ranges)[0].0, 0, "nothing needs space");
    assert!(kept.bytes < full, "{} {full}", kept.bytes);
    let state = stream.order(0, shrink(u64::MAX));
    assert_eq!(state.bytes, kept.bytes);
    assert!(
        (1_950..=2_100).contains(&ms(&state.ranges)[0].0),
        "{:?}",
        state.ranges
    );
    assert_eq!(stream.color(2_100), Some((2_100, 'g')));

    let mime = "video/mp4".to_owned();
    assert_eq!(stream.order(0, WireStreamWork::Change { mime }).error, None);
    let window = WireAppendRules {
        until_us: 1_300_000,
        ..RULES
    };
    stream.append(0, AV_MP4, window);
    assert_eq!(stream.color(250), Some((200, 'r')));
    assert_eq!(stream.color(3_950), Some((3_900, 'w')));
}

#[test]
fn a_bare_mp3_stream_plays() {
    let mut stream = Stream::new(&["audio/mpeg"]);
    let sequence = WireAppendRules {
        sequence: true,
        ..RULES
    };
    let mut last = Vec::new();
    for piece in MP3.chunks(1_000) {
        last = stream.append(0, piece, sequence).ranges;
    }
    assert_eq!((last.len(), last[0].0), (1, 0));
    assert!((1_950_000..2_200_000).contains(&last[0].1), "{last:?}");
    let (samples, _) = stream.sound(Some(200), 9_600);
    assert!(samples.iter().any(|s| s.abs() > 3_000));
}

#[test]
fn broken_bytes_give_errors_and_keep_the_stream() {
    let append = |bytes: Vec<u8>| WireStreamWork::Append {
        bytes,
        rules: Some(RULES),
        play_us: 0,
    };
    let unknown = StreamMedia::<Cursor<&[u8]>>::new();
    let work = WireStreamWork::Add {
        mime: "video/x-flv".to_owned(),
    };
    assert!(
        unknown
            .follow(WireStreamOrder { buffer: 0, work })
            .error
            .is_some()
    );
    for (mime, bytes) in [("video/mp4", AV_MP4), ("video/webm", AV_WEBM)] {
        let noise = Stream::new(&[mime]).order(0, append(vec![0; 64]));
        assert!(noise.error.is_some());
        for at in (0..bytes.len()).step_by(211) {
            let mut stream = Stream::new(&[mime]);
            let mut flipped = bytes.to_vec();
            flipped[at] ^= 0xFF;
            let _ = stream.order(0, append(flipped));
            for time in [0, 1_500_000, 3_900_000] {
                let _ = stream.0.show(time, (64, 48));
            }
            let _ = stream.sound(Some(0), 48_000);
        }
    }
}
