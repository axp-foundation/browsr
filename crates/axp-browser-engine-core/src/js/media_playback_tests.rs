//! Tests of media elements against a host that this file plays.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use axp_browser_ipc::{
    WireMediaInfo, WireMediaPicture, WireMediaSound, WireMediaSource, WireRealtimeCommand,
    WireRealtimeEvent,
};
use ecmar::Realm;

use crate::dom::parse_html_chunked;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::element::ElementHandle;
use crate::js::media_playback::{deliver_media_event, run_media_turn, take_media_output};
use crate::js::media_state::MediaTurnOutput;
use crate::js::media_types::can_play_mime;
use crate::js::{FetchCacheMap, JsLimits};

const LOG_EVENTS: &str = r#"
    var log = [];
    ['loadstart','durationchange','loadedmetadata','loadeddata','canplay','canplaythrough','play',
     'playing','pause','ended','error','emptied','abort','seeking','seeked','waiting','volumechange']
        .forEach(function(name) {
            document.addEventListener(name, function(e) {
                log.push((e.target.id || e.target.tagName.toLowerCase()) + ':' + name);
            }, true);
        });
"#;

pub(crate) struct Page {
    pub(crate) state: Rc<RefCell<DomBridgeState>>,
    realm: Realm,
    now_ms: f64,
}

pub(crate) struct Turn {
    pub(crate) output: MediaTurnOutput,
    pub(crate) commands: Vec<WireRealtimeCommand>,
}

impl Page {
    pub(crate) fn new(body: &str) -> Self {
        let dom = parse_html_chunked(&format!("<!doctype html><html><body>{body}</body></html>"));
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/watch/".to_owned()),
            FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        let mut page = Self {
            state,
            realm,
            now_ms: 0.0,
        };
        page.eval(LOG_EVENTS);
        page
    }

    pub(crate) fn eval(&mut self, js: &str) -> String {
        let value = self.realm.eval(js).unwrap();
        self.realm.drain_microtasks().unwrap();
        self.realm.format_value(value)
    }

    pub(crate) fn vm(&self) -> &ecmar::Vm {
        self.realm.vm()
    }

    pub(crate) fn node_count(&self) -> usize {
        self.state.borrow().dom.len()
    }

    pub(crate) fn last_node(&self, tag: &str) -> Option<ElementHandle> {
        let state = self.state.borrow();
        let node = state
            .dom
            .iter_slots()
            .filter(|n| n.tag() == Some(tag))
            .last()?;
        Some(ElementHandle {
            slot: node.slot_index,
            generation: node.generation,
            doc_id: None,
        })
    }

    /// Send an event as the engine does.
    pub(crate) fn send_event(&mut self, target: &ElementHandle, event_type: &str) {
        let event = crate::js::activation::UserEvent::Event {
            event_type: event_type.to_owned(),
            bubbles: false,
            cancelable: false,
            key: None,
        };
        crate::js::activation::deliver(self.realm.vm_mut(), target.clone(), &event).unwrap();
        self.realm.drain_microtasks().unwrap();
    }

    /// Drop every element that nothing refers to.
    pub(crate) fn collect_garbage(&mut self) {
        let _ = self.realm.collect_garbage();
        crate::js::dom_node_budget::reclaim_dead_detached_dom_nodes(self.realm.vm_mut());
    }

    /// Run the tasks that wait, without a media turn.
    pub(crate) fn run_tasks(&mut self) {
        crate::js::web_apis::drain_timers(self.realm.vm_mut(), Some(0), None).unwrap();
        self.realm.drain_microtasks().unwrap();
    }

    pub(crate) fn turn(&mut self, advance_ms: f64) -> Turn {
        self.now_ms += advance_ms;
        self.state
            .borrow_mut()
            .set_virtual_elapsed_ms(Some(self.now_ms));
        run_media_turn(self.realm.vm_mut()).unwrap();
        self.realm.drain_microtasks().unwrap();
        let (output, commands) = take_media_output(self.realm.vm_mut(), 100);
        Turn { output, commands }
    }

    pub(crate) fn deliver(&mut self, event: WireRealtimeEvent) {
        deliver_media_event(self.realm.vm_mut(), event).unwrap();
        self.realm.drain_microtasks().unwrap();
    }

    fn opened(&mut self, player_id: u64, has_audio: bool) {
        self.deliver(WireRealtimeEvent::MediaOpened {
            player_id,
            info: WireMediaInfo {
                duration_us: 1_000_000,
                width: 640,
                height: 360,
                has_audio,
            },
        });
    }

    fn picture(&mut self, player_id: u64, start_us: u64) {
        self.deliver(WireRealtimeEvent::MediaPicture {
            player_id,
            picture: WireMediaPicture {
                start_us,
                next_us: (start_us < 900_000).then_some(start_us + 100_000),
                natural_width: 640,
                natural_height: 360,
                width: 1,
                height: 1,
                rgba: vec![7, 7, 7, 255],
            },
        });
    }

    fn failed(&mut self, player_id: u64, network: bool) {
        self.deliver(WireRealtimeEvent::MediaFailed {
            player_id,
            network,
            message: "broken".to_owned(),
        });
    }

    pub(crate) fn take_log(&mut self) -> String {
        self.eval("log.splice(0).join(' ')")
    }
}

impl Turn {
    pub(crate) fn opens(&self) -> Vec<(u64, WireMediaSource)> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                WireRealtimeCommand::MediaOpen { player_id, source } => {
                    Some((*player_id, source.clone()))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn closes(&self) -> Vec<u64> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                WireRealtimeCommand::MediaClose { player_id } => Some(*player_id),
                _ => None,
            })
            .collect()
    }

    fn only_open(&self) -> (u64, String) {
        match self.opens().as_slice() {
            [(id, WireMediaSource::Url(url))] => (*id, url.clone()),
            other => panic!("expected one address, got {other:?}"),
        }
    }
}

#[test]
fn a_page_without_scripts_starts_a_muted_video_by_itself() {
    let mut page = Page::new(r#"<video id="v" src="hero.mp4" autoplay muted loop></video>"#);
    let (id, url) = page.turn(0.0).only_open();
    assert_eq!(url, "https://example.com/watch/hero.mp4");
    assert_eq!(
        page.eval("[v.videoWidth, v.readyState, v.networkState].join()"),
        "0,0,2"
    );

    page.opened(id, true);
    let turn = page.turn(5.0);
    assert_eq!(turn.output.shows.len(), 1);
    assert_eq!(turn.output.shows[0].natural, (640, 360));
    assert_eq!(
        page.eval("[v.videoWidth, v.videoHeight, v.duration].join()"),
        "640,360,1"
    );
    page.picture(id, 0);
    let turn = page.turn(5.0);
    assert!(turn.output.boxes.iter().any(|b| b.picture.is_some()));
    assert_eq!(page.eval("v.paused"), "false");
    assert_eq!(
        page.take_log(),
        "v:loadstart v:durationchange v:loadedmetadata v:loadeddata v:canplay v:canplaythrough \
         v:play v:playing"
    );
    let natural = page
        .state
        .borrow()
        .dom
        .iter_slots()
        .find_map(|n| n.natural_size);
    assert_eq!(natural, Some((640, 360)));
}

#[test]
fn a_video_with_sound_waits_for_the_user() {
    let mut page = Page::new(r#"<video id="v" src="a.mp4" autoplay></video>"#);
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, true);
    page.turn(5.0);
    page.picture(id, 0);
    page.turn(5.0);
    assert_eq!(page.eval("v.paused"), "true");
    page.eval("v.muted = true; v.play();");
    page.turn(5.0);
    assert_eq!(page.eval("v.paused"), "false");
}

#[test]
fn a_video_without_a_sound_track_starts_by_itself() {
    let mut page = Page::new(r#"<video id="v" src="a.webm" autoplay></video>"#);
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, false);
    page.turn(5.0);
    page.picture(id, 0);
    page.turn(5.0);
    assert_eq!(page.eval("v.paused"), "false");
}

#[test]
fn sources_are_tried_in_order() {
    let mut page = Page::new(
        r#"<video id="v" muted>
            <source id="a" src="a.ogv" type="video/ogg">
            <source id="b" src="b.webm" type="video/webm; codecs=vp9">
            <source id="c" src="c.mp4">
        </video>"#,
    );
    page.eval("var result = ''; v.play().catch(function(e) { result = e.name; });");
    let (first, url) = page.turn(0.0).only_open();
    assert_eq!(url, "https://example.com/watch/b.webm");
    page.failed(first, true);
    let (second, url) = page.turn(5.0).only_open();
    assert_eq!(url, "https://example.com/watch/c.mp4");
    assert_eq!(page.eval("result"), "");
    page.failed(second, false);
    page.turn(5.0);
    assert_eq!(
        page.eval("result + v.networkState + v.error"),
        "NotSupportedError3null"
    );
    let log = page.take_log();
    assert!(log.contains("b:error") && log.contains("c:error"), "{log}");
    assert!(!log.contains("v:error"), "{log}");
}

#[test]
fn a_broken_file_reports_its_error() {
    let mut page = Page::new(r#"<video id="v" src="gone.mp4" muted></video>"#);
    page.eval("var result = ''; v.play().catch(function(e) { result = e.name; });");
    let (id, _) = page.turn(0.0).only_open();
    page.failed(id, true);
    page.turn(5.0);
    assert_eq!(
        page.eval("[v.error.code, v.networkState, result].join()"),
        "4,3,NotSupportedError"
    );
    assert!(page.take_log().contains("v:error"));
    // A new address starts over.
    page.eval("v.src = 'next.mp4';");
    let (id, url) = page.turn(5.0).only_open();
    assert_eq!(url, "https://example.com/watch/next.mp4");
    assert_eq!(page.eval("v.error"), "null");
    page.opened(id, false);
    page.failed(id, true);
    assert_eq!(page.eval("v.error.code"), "2");
}

#[test]
fn play_resolves_when_the_first_picture_arrives() {
    let mut page = Page::new(r#"<video id="v" src="a.mp4" muted preload="none"></video>"#);
    assert!(page.turn(0.0).commands.is_empty());
    page.eval("var result = 'waits'; v.play().then(function() { result = 'plays'; });");
    let (id, _) = page.turn(5.0).only_open();
    page.opened(id, false);
    page.turn(5.0);
    assert_eq!(page.eval("result"), "waits");
    page.picture(id, 0);
    assert_eq!(page.eval("result"), "plays");
    page.turn(0.0);
    page.turn(250.0);
    assert_eq!(page.eval("v.currentTime"), "0.25");
}

#[test]
fn pause_and_a_new_load_reject_a_waiting_play() {
    let mut page = Page::new(r#"<video id="v" src="a.mp4" muted></video>"#);
    page.eval("var r = []; function p() { v.play().catch(function(e) { r.push(e.name); }); }");
    page.eval("p(); v.pause();");
    assert_eq!(page.eval("r.join()"), "AbortError");
    page.eval("p(); v.load();");
    assert_eq!(page.eval("r.join()"), "AbortError,AbortError");
    let turn = page.turn(0.0);
    // The first player ends when the element loads again.
    assert_eq!(turn.opens().len(), 2);
    assert_eq!(turn.closes(), [turn.opens()[0].0]);
}

#[test]
fn a_seek_shows_the_picture_of_the_new_time() {
    let mut page = Page::new(r#"<video id="v" src="a.mp4"></video>"#);
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, false);
    page.turn(5.0);
    page.picture(id, 0);
    page.turn(5.0);
    page.take_log();
    page.eval("v.currentTime = 0.5;");
    assert_eq!(page.eval("v.seeking"), "true");
    // The picture after the first one was already on its way.
    let turn = page.turn(5.0);
    assert!(turn.output.shows.is_empty());
    page.picture(id, 100_000);
    let turn = page.turn(5.0);
    assert_eq!(turn.output.shows[0].time_us, 500_000);
    page.picture(id, 500_000);
    let turn = page.turn(5.0);
    assert!(turn.output.boxes.iter().any(|b| b.picture.is_some()));
    assert_eq!(page.eval("v.seeking + ',' + v.currentTime"), "false,0.5");
    assert_eq!(page.take_log(), "v:seeking v:seeked");
}

#[test]
fn a_removed_video_pauses_and_its_player_ends_with_the_element() {
    let mut page =
        Page::new(r#"<div id="d"><video id="v" src="a.mp4" autoplay muted></video></div>"#);
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, false);
    page.turn(5.0);
    page.picture(id, 0);
    page.turn(5.0);
    page.eval("var kept = v; kept.remove();");
    page.turn(5.0);
    assert_eq!(page.eval("kept.paused"), "true");
    page.eval("d.appendChild(kept); kept.play();");
    page.turn(5.0);
    assert_eq!(page.eval("kept.paused"), "false");
}

#[test]
fn inline_files_travel_as_bytes() {
    let mut page = Page::new(
        r#"<video id="v" src="data:video/mp4;base64,AQID"></video><video id="w"></video>"#,
    );
    page.eval(
        "w.src = URL.createObjectURL(new Blob([new Uint8Array([4, 5])], {type:'video/mp4'}));",
    );
    let opens: Vec<_> = page.turn(0.0).opens().into_iter().map(|(_, s)| s).collect();
    assert!(
        opens.contains(&WireMediaSource::Bytes(vec![1, 2, 3])),
        "{opens:?}"
    );
    assert!(
        opens.contains(&WireMediaSource::Bytes(vec![4, 5])),
        "{opens:?}"
    );
}

#[test]
fn many_paused_videos_share_few_decoders() {
    let body: String = (0..10)
        .map(|i| format!(r#"<video id="v{i}" src="{i}.mp4" muted></video>"#))
        .collect();
    let mut page = Page::new(&body);
    let opens = page.turn(0.0).opens();
    assert_eq!(opens.len(), 10);
    for (id, _) in &opens {
        page.opened(*id, false);
    }
    page.turn(5.0);
    for (id, _) in &opens {
        page.picture(*id, 0);
    }
    page.turn(5.0);
    for (id, _) in &opens {
        page.picture(*id, 100_000);
    }
    let closed = page.turn(5.0).closes();
    assert_eq!(closed.len(), 4);
    assert!(page.turn(5.0).commands.is_empty());
    page.eval("v9.play();");
    assert_eq!(
        page.turn(5.0).only_open().1,
        "https://example.com/watch/9.mp4"
    );
}

impl Turn {
    fn sounds(&self) -> Vec<Option<WireMediaSound>> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                WireRealtimeCommand::MediaSound { sound, .. } => Some(*sound),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn sound_follows_play_volume_speed_and_pause() {
    let mut page = Page::new(r#"<audio id="a" src="song.mp3" muted></audio>"#);
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, true);
    let ready = page.turn(5.0);
    assert!(ready.output.shows.is_empty() && ready.sounds().is_empty());
    assert_eq!(page.eval("a.readyState"), "4");
    page.eval("a.play();");
    assert!(page.turn(5.0).sounds().is_empty(), "muted");
    page.eval("a.pause();");
    page.turn(5.0);
    page.eval("a.play(); a.muted = false;");
    let [Some(start)] = page.turn(5.0).sounds()[..] else {
        panic!("one start expected");
    };
    assert!(start.clock_waits && start.volume_milli == 1000);
    let waiting = page.eval("a.currentTime");
    page.turn(200.0);
    assert_eq!(page.eval("a.currentTime"), waiting);
    page.deliver(WireRealtimeEvent::MediaSound {
        player_id: id,
        run: start.run,
        time_us: start.start.map(|start| start.time_us),
    });
    page.turn(100.0);
    assert_ne!(page.eval("a.currentTime"), waiting);

    page.eval("a.volume = 0.25; a.playbackRate = 1.5; a.preservesPitch = false;");
    let [Some(faster)] = page.turn(5.0).sounds()[..] else {
        panic!("one change expected");
    };
    let from = faster.start.expect("a new start");
    assert_eq!((from.speed_milli, from.keep_pitch), (1500, false));
    assert_eq!((faster.volume_milli, faster.clock_waits), (250, false));
    page.eval("a.pause();");
    assert_eq!(page.turn(5.0).sounds(), [None]);
}

#[test]
fn volume_and_speed_refuse_values_out_of_range() {
    let mut page = Page::new(r#"<video id="v"></video>"#);
    for (js, answer) in [
        ("v.volume = 1.5", "IndexSizeError"),
        ("v.volume = NaN", "TypeError"),
        ("v.playbackRate = 17", "NotSupportedError"),
        ("v.playbackRate = -1", "NotSupportedError"),
        ("v.playbackRate = 0", "ok"),
        ("v.playbackRate = 16", "ok"),
        ("v.defaultPlaybackRate = 0.01", "NotSupportedError"),
    ] {
        let js = format!(
            "(function() {{ try {{ {js}; return 'ok'; }} catch (e) {{ return e.name; }} }})()"
        );
        assert_eq!(page.eval(&js), answer, "{js}");
    }
    assert_eq!(
        page.eval("[v.volume, v.playbackRate, v.preservesPitch].join()"),
        "1,16,true"
    );
}

#[test]
fn only_playable_types_are_promised() {
    for (mime, answer) in [
        ("video/mp4", "maybe"),
        ("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"", "probably"),
        ("video/mp4; codecs=\"avc1.640028\"", "probably"),
        ("video/mp4; codecs=\"avc1.6E0028\"", ""),
        ("video/mp4; codecs=\"hvc1.1.6.L93.B0\"", ""),
        ("video/mp4; codecs=\"mp4a.40.2\"", "probably"),
        ("video/mp4; codecs=\"avc1.640028, ac-3\"", ""),
        ("video/webm; codecs=vp9", "probably"),
        ("video/webm; codecs=\"vp09.00.10.08\"", "probably"),
        ("video/webm; codecs=\"vp09.02.10.10\"", ""),
        ("video/webm; codecs=vp8", ""),
        ("video/ogg", ""),
        ("audio/mpeg", "probably"),
        ("audio/mp4; codecs=\"mp4a.40.5\"", "probably"),
        ("audio/mp4; codecs=\"avc1.640028\"", ""),
        ("audio/ogg; codecs=opus", "probably"),
        ("audio/ogg; codecs=speex", ""),
        ("audio/wav", "maybe"),
        ("audio/webm; codecs=\"vorbis\"", "probably"),
    ] {
        assert_eq!(can_play_mime(mime), answer, "{mime}");
    }
}

#[test]
fn frame_callbacks_and_quality_tell_about_each_picture() {
    let mut page = Page::new(r#"<video id="v" src="a.mp4"></video>"#);
    page.eval(
        r#"
        var frames = [];
        function next(now, facts) {
            frames.push(facts.mediaTime + '/' + facts.presentedFrames + '/' + facts.width);
            v.requestVideoFrameCallback(next);
        }
        v.requestVideoFrameCallback(next);
        v.cancelVideoFrameCallback(v.requestVideoFrameCallback(() => frames.push('cancelled')));
        "#,
    );
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, false);
    page.turn(5.0);
    page.picture(id, 0);
    page.turn(5.0);
    page.eval("v.play();");
    page.turn(5.0);
    page.picture(id, 100_000);
    page.turn(100.0);
    // The decoder is late: two pictures never reach the screen.
    page.picture(id, 400_000);
    page.turn(300.0);
    assert_eq!(page.eval("frames.join()"), "0/1/640,0.1/2/640,0.4/3/640");
    let quality = page.eval(
        "var q = v.getVideoPlaybackQuality(); [q.totalVideoFrames, q.droppedVideoFrames].join()",
    );
    assert_eq!(quality, "5,2");
    assert_eq!(
        page.eval("typeof new Audio().requestVideoFrameCallback"),
        "undefined"
    );
}

#[test]
fn a_new_audio_plays_to_its_end_without_a_reference() {
    let mut page = Page::new("");
    let facts = page.eval(
        "var a = new Audio(); [a instanceof HTMLAudioElement, a.preload, a.src === '',
          Audio.prototype === HTMLAudioElement.prototype].join()",
    );
    assert_eq!(facts, "true,auto,true,true");
    page.eval(
        r#"
        a = null;
        (() => {
            const sound = new Audio('ping.mp3');
            sound.addEventListener('ended', () => log.push('end of ' + sound.src));
            sound.muted = true;
            sound.play();
        })();
        "#,
    );
    page.collect_garbage();
    let (id, _) = page.turn(0.0).only_open();
    page.opened(id, true);
    page.collect_garbage();
    page.turn(5.0);
    page.collect_garbage();
    page.turn(600.0);
    page.collect_garbage();
    page.turn(600.0);
    page.turn(5.0);
    assert_eq!(page.take_log(), "end of https://example.com/watch/ping.mp3");
    // Nothing holds the element after its end.
    page.collect_garbage();
    assert_eq!(page.turn(5.0).closes(), [id]);
}
