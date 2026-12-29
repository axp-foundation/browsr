//! Media commands and pictures between the host, the page, and its iframes.

use axp_browser_ipc::{
    RendererToHost, WireMediaInfo, WireMediaPicture, WireRealtimeCommand, WireRealtimeEvent,
};

use super::CoreRenderer;
use super::iframe_input_tests::attach_agent_doc;

const VIDEO: &str = r#"<!doctype html><body style="margin:0"><video src="https://m.example/v.mp4" autoplay muted style="display:block;width:20px;height:10px"></video></body>"#;

fn open(renderer: &mut CoreRenderer, html: &str) -> u64 {
    match renderer
        .open_url(1, "https://a.example/top", Some(html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    }
}

fn tick(renderer: &mut CoreRenderer, fid: u64) -> (Vec<WireRealtimeCommand>, Option<u64>) {
    match renderer.tick_frame(fid, 10).expect("tick") {
        RendererToHost::TickFrameResult {
            realtime_commands,
            next_due_ms,
            ..
        } => (realtime_commands, next_due_ms),
        other => panic!("unexpected: {other:?}"),
    }
}

/// Answer the commands of the page like a host until it shows a picture of one green pixel.
fn play_first_picture(renderer: &mut CoreRenderer, fid: u64) -> u64 {
    let (commands, _) = tick(renderer, fid);
    let [WireRealtimeCommand::MediaOpen { player_id, .. }] = commands[..] else {
        panic!("expected one player, got {commands:?}");
    };
    let opened = WireRealtimeEvent::MediaOpened {
        player_id,
        info: WireMediaInfo {
            duration_us: 1_000_000,
            width: 200,
            height: 100,
            has_audio: false,
        },
    };
    renderer.handle_realtime_event(fid, opened).expect("event");
    let (commands, _) = tick(renderer, fid);
    assert!(
        matches!(commands[..], [WireRealtimeCommand::MediaShow { player_id: id, time_us: 0, .. }] if id == player_id),
        "{commands:?}"
    );
    let picture = WireRealtimeEvent::MediaPicture {
        player_id,
        picture: WireMediaPicture {
            start_us: 0,
            next_us: Some(500_000),
            natural_width: 200,
            natural_height: 100,
            width: 1,
            height: 1,
            rgba: vec![0, 200, 0, 255],
        },
    };
    renderer.handle_realtime_event(fid, picture).expect("event");
    let (_, due) = tick(renderer, fid);
    assert!(due.is_some(), "a playing video needs further turns");
    player_id
}

fn pixel(renderer: &mut CoreRenderer, fid: u64, x: usize, y: usize) -> [u8; 4] {
    match renderer.capture(fid, 1440, 900).expect("capture") {
        RendererToHost::CaptureFrame { width, rgba, .. } => {
            let at = (y * width as usize + x) * 4;
            rgba[at..at + 4].try_into().expect("pixel")
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn a_video_of_the_page_shows_its_pictures() {
    let mut renderer = CoreRenderer::new();
    let fid = open(&mut renderer, VIDEO);
    play_first_picture(&mut renderer, fid);
    assert_eq!(pixel(&mut renderer, fid, 10, 5), [0, 200, 0, 255]);
}

#[test]
fn a_video_of_an_iframe_agent_shows_its_pictures_and_ends_with_the_iframe() {
    let mut renderer = CoreRenderer::new();
    let fid = open(
        &mut renderer,
        r#"<!doctype html><body style="margin:0"><iframe style="width:20px;height:10px;border:0;display:block"></iframe></body>"#,
    );
    let (_, child) = attach_agent_doc(&mut renderer, fid, VIDEO);
    let player = play_first_picture(&mut renderer, fid);
    assert_eq!(pixel(&mut renderer, fid, 10, 5), [0, 200, 0, 255]);
    let frame = renderer.frames.get_mut(&fid).expect("frame");
    frame.agent_pool.detach_frame(child);
    let (commands, _) = tick(&mut renderer, fid);
    assert_eq!(
        commands,
        [WireRealtimeCommand::MediaClose { player_id: player }]
    );
}

#[test]
fn a_video_out_of_view_asks_for_pictures_again_when_it_comes_into_view() {
    let mut renderer = CoreRenderer::new();
    let html = VIDEO.replace("display:block", "display:block;margin-top:5000px");
    let fid = open(&mut renderer, &html);
    let player = play_first_picture(&mut renderer, fid);
    let asked = |renderer: &mut CoreRenderer, scroll_y: f32, ticks: usize| {
        let frame = renderer.frames.get_mut(&fid).expect("frame");
        frame.viewport.scroll_y = scroll_y;
        frame.layout_dirty = true;
        renderer.capture(fid, 1440, 900).expect("capture");
        (0..ticks)
            .flat_map(|_| tick(renderer, fid).0)
            .filter(|command| {
                matches!(command, WireRealtimeCommand::MediaShow { player_id, .. } if *player_id == player)
            })
            .count()
    };
    // The page asks for the second picture before its layout exists. The answer uses it up.
    let _ = asked(&mut renderer, 0.0, 1);
    let picture = WireRealtimeEvent::MediaPicture {
        player_id: player,
        picture: WireMediaPicture {
            start_us: 1,
            next_us: Some(2),
            natural_width: 200,
            natural_height: 100,
            width: 1,
            height: 1,
            rgba: vec![0, 0, 200, 255],
        },
    };
    renderer.handle_realtime_event(fid, picture).expect("event");
    assert_eq!(asked(&mut renderer, 0.0, 5), 0, "nobody sees the video");
    assert_eq!(asked(&mut renderer, 4900.0, 5), 1, "the video is on screen");
}
