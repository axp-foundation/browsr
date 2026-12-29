//! Tests of `MediaSource` against a host that this file plays.

use axp_browser_ipc::{
    WireAppendRules, WireMediaPicture, WireMediaSource, WireRealtimeCommand, WireRealtimeEvent,
    WireStreamInit, WireStreamState, WireStreamWork,
};

use crate::js::media_playback_tests::{Page, Turn};

const SETUP: &str = r#"
    var v = document.getElementById('v');
    var ms = new MediaSource();
    var sbLog = [];
    function watch(target, name, events) {
        events.forEach(function(type) {
            target.addEventListener(type, function(e) {
                sbLog.push(name + ':' + type + (e.target === target ? '' : '!'));
            });
        });
    }
    watch(ms, 'ms', ['sourceopen', 'sourceended', 'sourceclose']);
    watch(ms.sourceBuffers, 'all', ['addsourcebuffer', 'removesourcebuffer']);
    watch(ms.activeSourceBuffers, 'active', ['addsourcebuffer', 'removesourcebuffer']);
    var sb;
    ms.onsourceopen = function() {
        if (sb) return;
        sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d401e, mp4a.40.2"');
        watch(sb, 'sb', ['updatestart', 'update', 'updateend', 'error', 'abort']);
    };
    function nameOf(f) { try { f(); return 'none'; } catch (e) { return e.name; } }
    v.src = URL.createObjectURL(ms);
"#;

const INIT: WireStreamInit = WireStreamInit {
    duration_us: Some(20_000_000),
    picture_size: Some((640, 360)),
    has_audio: true,
};

impl Turn {
    fn works(&self) -> Vec<WireStreamWork> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                WireRealtimeCommand::MediaStream { order, .. } => Some(order.work.clone()),
                _ => None,
            })
            .collect()
    }
}

struct Stream {
    page: Page,
    player: u64,
}

impl Stream {
    /// A page with an open source and one buffer.
    fn new() -> Self {
        let mut page = Page::new(r#"<video id="v" muted></video>"#);
        page.eval(SETUP);
        assert_eq!(page.eval("ms.readyState"), "open");
        let turn = page.turn(0.0);
        let [(player, WireMediaSource::Stream)] = turn.opens()[..] else {
            panic!("expected a stream player, got {:?}", turn.commands);
        };
        let mut stream = Self { page, player };
        let works = stream.page.turn(1.0).works();
        let works = if works.is_empty() {
            turn.works()
        } else {
            works
        };
        assert!(
            matches!(&works[..], [WireStreamWork::Add { mime }] if mime.contains("avc1")),
            "{works:?}"
        );
        stream.answer(&[], None);
        assert_eq!(stream.log(), "ms:sourceopen all:addsourcebuffer");
        stream
    }

    fn log(&mut self) -> String {
        self.page.eval("sbLog.splice(0).join(' ')")
    }

    fn state(ranges_ms: &[(u64, u64)], init: Option<WireStreamInit>) -> WireStreamState {
        WireStreamState {
            buffer: 1,
            error: None,
            init,
            ranges: ranges_ms
                .iter()
                .map(|(a, b)| (a * 1000, b * 1000))
                .collect(),
            bytes: 100,
            offset_us: 0,
        }
    }

    fn deliver(&mut self, state: WireStreamState) {
        self.page.deliver(WireRealtimeEvent::MediaStream {
            player_id: self.player,
            state,
        });
    }

    fn answer(&mut self, ranges_ms: &[(u64, u64)], init: Option<WireStreamInit>) {
        self.deliver(Self::state(ranges_ms, init));
        self.page.turn(1.0);
    }

    fn append(&mut self, ranges_ms: &[(u64, u64)], init: Option<WireStreamInit>) -> Turn {
        self.page.eval("sb.appendBuffer(new Uint8Array([1, 2, 3]))");
        let works = self.page.turn(1.0).works();
        assert!(
            matches!(&works[..], [WireStreamWork::Append { bytes, .. }] if bytes == &[1, 2, 3]),
            "{works:?}"
        );
        self.deliver(Self::state(ranges_ms, init));
        self.page.turn(1.0)
    }

    fn picture(&mut self, start_ms: u64, natural: (u32, u32)) {
        self.page.deliver(WireRealtimeEvent::MediaPicture {
            player_id: self.player,
            picture: WireMediaPicture {
                start_us: start_ms * 1000,
                next_us: Some((start_ms + 100) * 1000),
                natural_width: natural.0,
                natural_height: natural.1,
                width: 1,
                height: 1,
                rgba: vec![7, 7, 7, 255],
            },
        });
    }

    /// Run for `ms` with a decoder that answers at once. Return the starts of the pictures asked.
    fn run(&mut self, ms: u64) -> Vec<u64> {
        let mut asked = Vec::new();
        for _ in 0..ms / 10 {
            let turn = self.page.turn(10.0);
            for show in &turn.output.shows {
                let start = show.time_us / 100_000 * 100;
                asked.push(start);
                self.picture(start, (640, 360));
            }
        }
        asked
    }
}

#[test]
fn the_interfaces_look_like_the_standard() {
    let mut page = Page::new(r#"<video id="v"></video>"#);
    let checks = page.eval(
        r#"
        var ms = new MediaSource();
        [ms instanceof EventTarget, ms.readyState, isNaN(ms.duration), ms.sourceBuffers.length,
         ms.sourceBuffers === ms.sourceBuffers, ms.sourceBuffers instanceof SourceBufferList,
         MediaSource.isTypeSupported('video/mp4; codecs="avc1.640028"'),
         MediaSource.isTypeSupported('video/webm; codecs="vp09.00.51.08"; width=640'),
         MediaSource.isTypeSupported('audio/webm; codecs="opus"'),
         MediaSource.isTypeSupported('audio/mpeg'),
         MediaSource.isTypeSupported('video/mp4; codecs="av01.0.05M.08"'),
         MediaSource.isTypeSupported('audio/ogg; codecs="opus"'),
         MediaSource.isTypeSupported(''),
         Object.prototype.toString.call(ms), typeof ms.onsourceopen].join()
        "#,
    );
    assert_eq!(
        checks,
        "true,closed,true,0,true,true,true,true,true,true,false,false,false,[object MediaSource],object"
    );
    let errors = page.eval(
        r#"
        function nameOf(f) { try { f(); return 'none'; } catch (e) { return e.name; } }
        [nameOf(function() { new SourceBuffer(); }),
         nameOf(function() { ms.addSourceBuffer(''); }),
         nameOf(function() { ms.addSourceBuffer('video/x-flv'); }),
         nameOf(function() { ms.addSourceBuffer('video/mp4'); }),
         nameOf(function() { ms.endOfStream(); }),
         nameOf(function() { ms.duration = 5; }),
         nameOf(function() { ms.duration = -1; }),
         nameOf(function() { URL.createObjectURL({}); })].join()
        "#,
    );
    assert_eq!(
        errors,
        "TypeError,TypeError,NotSupportedError,InvalidStateError,InvalidStateError,\
         InvalidStateError,TypeError,TypeError"
    );
}

#[test]
fn an_append_updates_the_element_and_plays() {
    let mut stream = Stream::new();
    stream.page.take_log();
    stream
        .page
        .eval("var result = ''; v.play().then(function() { result = 'plays'; });");
    let busy = stream.page.eval(
        "sb.appendBuffer(new Uint8Array([1])); [sb.updating, \
         nameOf(function() { sb.appendBuffer(new Uint8Array(1)); }), \
         nameOf(function() { sb.remove(0, 1); }), nameOf(function() { ms.endOfStream(); }), \
         nameOf(function() { sb.timestampOffset = 1; })].join()",
    );
    assert_eq!(
        busy,
        "true,InvalidStateError,InvalidStateError,InvalidStateError,InvalidStateError"
    );
    stream.page.turn(1.0);
    assert_eq!(stream.log(), "sb:updatestart");
    stream.answer(&[(0, 1000)], Some(INIT));
    assert_eq!(
        stream.log(),
        "active:addsourcebuffer sb:update sb:updateend"
    );
    assert_eq!(
        stream.page.eval(
            "[sb.updating, ms.duration, v.duration, v.readyState, v.videoWidth, \
             sb.buffered.end(0), v.buffered.end(0), v.seekable.end(0)].join()"
        ),
        "false,20,20,1,640,1,1,20"
    );
    // The first request went out in the turn that brought the size.
    stream.picture(0, (640, 360));
    stream.page.turn(0.0);
    assert_eq!(stream.page.eval("[result, v.readyState].join()"), "plays,4");
    assert_eq!(
        stream.page.take_log(),
        "v:play v:waiting v:durationchange v:loadedmetadata v:loadeddata v:canplay \
         v:canplaythrough v:playing"
    );
}

#[test]
fn playback_stops_at_the_end_of_the_data_and_goes_on_with_more() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.page.eval("v.play()");
    stream.picture(0, (640, 360));
    let asked = stream.run(1000);
    assert_eq!(asked, [100, 200, 300, 400]);
    assert_eq!(
        stream
            .page
            .eval("[v.currentTime, v.readyState, v.paused].join()"),
        "0.5,2,false"
    );
    stream.page.take_log();
    // A little more data is not enough to go on.
    let turn = stream.append(&[(0, 600)], None);
    assert_eq!(turn.output.shows[0].time_us, 500_000);
    stream.picture(500, (640, 360));
    assert!(stream.run(100).is_empty());
    assert_eq!(stream.page.eval("v.currentTime"), "0.5");
    stream.append(&[(0, 1000)], None);
    stream.run(300);
    let time: f64 = stream.page.eval("v.currentTime").parse().unwrap();
    assert!((0.7..0.85).contains(&time), "{time}");
    assert_eq!(
        stream.page.take_log(),
        "v:canplay v:canplaythrough v:playing"
    );
    let turn = {
        stream.page.eval("ms.endOfStream()");
        stream.page.turn(1.0)
    };
    assert_eq!(turn.works(), [WireStreamWork::End { ended: true }]);
    assert_eq!(stream.log().split(' ').next_back(), Some("ms:sourceended"));
    stream.run(500);
    assert_eq!(
        stream
            .page
            .eval("[v.currentTime, v.ended, v.duration, ms.readyState].join()"),
        "1,true,1,ended"
    );
    // New data opens the stream again.
    stream.page.eval("sb.appendBuffer(new Uint8Array(1))");
    let works = stream.page.turn(1.0).works();
    assert_eq!(works[0], WireStreamWork::End { ended: false });
    assert_eq!(stream.page.eval("ms.readyState"), "open");
}

#[test]
fn a_seek_waits_for_data() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.page.eval("v.play()");
    stream.picture(0, (640, 360));
    stream.run(100);
    stream.page.take_log();
    stream.page.eval("v.currentTime = 10");
    assert!(stream.run(200).is_empty(), "no data is there to decode");
    assert_eq!(
        stream
            .page
            .eval("[v.currentTime, v.seeking, v.readyState].join()"),
        "10,true,1"
    );
    stream.append(&[(0, 500), (9_900, 12_000)], None);
    // The request may already be on its way when the data goes again.
    stream.page.deliver(WireRealtimeEvent::MediaNoPicture {
        player_id: stream.player,
    });
    assert!(stream.run(100).is_empty(), "the stream said it has nothing");
    let turn = stream.append(&[(0, 500), (9_900, 13_000)], None);
    assert_eq!(turn.output.shows.len(), 1, "new data makes it ask again");
    stream.picture(10_000, (1280, 720));
    stream.page.turn(1.0);
    assert_eq!(
        stream.page.take_log(),
        "v:seeking v:waiting v:seeked v:canplay v:canplaythrough v:playing"
    );
    // The stream changed its quality.
    assert_eq!(
        stream.page.eval("[v.videoWidth, v.videoHeight].join()"),
        "1280,720"
    );
}

#[test]
fn the_rules_of_an_append_reach_the_host() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.page.eval(
        "sb.mode = 'sequence'; sb.timestampOffset = 2.5; sb.appendWindowEnd = 9; \
         sb.appendWindowStart = 1; sb.appendBuffer(new DataView(new ArrayBuffer(13 << 20)))",
    );
    let works = stream.page.turn(1.0).works();
    let [
        WireStreamWork::Append { bytes, rules, .. },
        WireStreamWork::Append {
            bytes: rest,
            rules: None,
            ..
        },
    ] = &works[..]
    else {
        panic!("expected two pieces, got {}", works.len());
    };
    assert_eq!((bytes.len(), rest.len()), (12 << 20, 1 << 20));
    let expected = WireAppendRules {
        offset_us: 2_500_000,
        from_us: 1_000_000,
        until_us: 9_000_000,
        sequence: true,
        group_start_us: Some(2_500_000),
    };
    assert_eq!(*rules, Some(expected));
    let answer = WireStreamState {
        offset_us: 700_000,
        ..Stream::state(&[(0, 500)], None)
    };
    stream.deliver(answer.clone());
    assert_eq!(stream.page.eval("sb.updating"), "true");
    stream.deliver(answer);
    assert_eq!(
        stream.page.eval("[sb.updating, sb.timestampOffset].join()"),
        "false,0.7"
    );
}

#[test]
fn abort_and_remove_end_as_the_standard_says() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.log();
    stream.page.eval(
        "sb.appendBuffer(new Uint8Array(1)); sb.abort(); sb.appendBuffer(new Uint8Array(2));",
    );
    let works = stream.page.turn(1.0).works();
    assert!(
        matches!(
            works[..],
            [
                WireStreamWork::Append { .. },
                WireStreamWork::Abort,
                WireStreamWork::Append { .. }
            ]
        ),
        "{works:?}"
    );
    assert_eq!(
        stream.log(),
        "sb:updatestart sb:abort sb:updateend sb:updatestart"
    );
    stream.answer(&[(0, 500)], None);
    stream.answer(&[(0, 500)], None);
    assert_eq!(stream.page.eval("sb.updating"), "true");
    stream.answer(&[(0, 900)], None);
    assert_eq!(stream.log(), "sb:update sb:updateend");

    stream.page.eval("sb.remove(0.2, Infinity)");
    assert_eq!(
        stream.page.eval("nameOf(function() { sb.abort(); })"),
        "InvalidStateError"
    );
    let works = stream.page.turn(1.0).works();
    assert_eq!(
        works,
        [WireStreamWork::Remove {
            from_us: 200_000,
            until_us: i64::MAX
        }]
    );
    stream.answer(&[(0, 200)], None);
    assert_eq!(stream.log(), "sb:updatestart sb:update sb:updateend");

    stream.page.eval("ms.removeSourceBuffer(sb)");
    let works = stream.page.turn(1.0).works();
    assert_eq!(works, [WireStreamWork::Drop]);
    assert_eq!(
        stream.page.eval(
            "[ms.sourceBuffers.length, ms.sourceBuffers[0], \
             nameOf(function() { sb.appendBuffer(new Uint8Array(1)); }), \
             nameOf(function() { ms.removeSourceBuffer(sb); })].join()"
        ),
        "0,,InvalidStateError,NotFoundError"
    );
    assert_eq!(
        stream.log(),
        "active:removesourcebuffer all:removesourcebuffer"
    );
}

#[test]
fn a_full_buffer_and_broken_data_give_errors() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.page.eval("sb.appendBuffer(new Uint8Array(1))");
    stream.page.turn(1.0);
    let full = WireStreamState {
        bytes: 150 << 20,
        ..Stream::state(&[(0, 500)], None)
    };
    stream.deliver(full);
    let again = "nameOf(function() { sb.appendBuffer(new Uint8Array(1)); })";
    assert_eq!(stream.page.eval(again), "QuotaExceededError");
    assert_eq!(stream.page.eval(again), "QuotaExceededError");
    let works = stream.page.turn(1.0).works();
    assert_eq!(
        works,
        [WireStreamWork::Shrink {
            play_us: 0,
            room: 1
        }]
    );
    stream.answer(&[(0, 500)], None);
    stream.log();

    stream.page.eval("sb.appendBuffer(new Uint8Array(1))");
    stream.page.turn(1.0);
    let broken = WireStreamState {
        error: Some("no such box".to_owned()),
        ..Stream::state(&[(0, 500)], None)
    };
    stream.deliver(broken);
    stream.page.turn(1.0);
    assert_eq!(
        stream.log(),
        "sb:updatestart sb:error sb:updateend ms:sourceended"
    );
    assert_eq!(
        stream
            .page
            .eval("[v.error.code, v.error.message, sb.updating, ms.readyState].join()"),
        "3,no such box,false,ended"
    );
}

#[test]
fn a_new_source_closes_the_old_one() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.log();
    // One source plays in one element only.
    stream.page.eval("var other = document.createElement('video'); document.body.appendChild(other); other.src = v.src;");
    stream.page.turn(1.0);
    assert_eq!(stream.page.eval("other.error.code"), "4");
    stream.page.eval("v.src = ''");
    let turn = stream.page.turn(1.0);
    assert_eq!(turn.closes(), [stream.player]);
    assert_eq!(
        stream.log(),
        "active:removesourcebuffer all:removesourcebuffer ms:sourceclose"
    );
    assert_eq!(
        stream
            .page
            .eval("[ms.readyState, isNaN(ms.duration), ms.sourceBuffers.length].join()"),
        "closed,true,0"
    );
}

#[test]
fn a_dead_media_process_ends_the_stream() {
    let mut stream = Stream::new();
    stream.append(&[(0, 500)], Some(INIT));
    stream.page.eval("sb.appendBuffer(new Uint8Array(1))");
    stream.log();
    stream.page.deliver(WireRealtimeEvent::MediaFailed {
        player_id: stream.player,
        network: false,
        message: "gone".to_owned(),
    });
    stream.page.turn(1.0);
    assert_eq!(
        stream.page.eval(
            "[v.error.code, sb.updating, ms.readyState, \
             nameOf(function() { sb.appendBuffer(new Uint8Array(1)); })].join()"
        ),
        "3,false,ended,InvalidStateError"
    );
}
