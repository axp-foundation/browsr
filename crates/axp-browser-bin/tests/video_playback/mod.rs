//! Videos in pages: real renderer and decoder processes, a real HTTP server, checked in pixels.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, BrowserServerState, ChildRendererConfig,
    EngineAdapter as _, ExecOptions, OopifProcessPoolBridge, spawn_headless_live_loop,
    spawn_renderer_child,
};
use axp_browser_net::CookieJar;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Read a test video of the media crate: two seconds, 64x48, first red and then blue.
fn video(extension: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../axp-browser-media/tests/fixtures/red_then_blue")
        .with_extension(extension);
    std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

const VIDEO_STYLE: &str = "display:block;width:64px;height:48px";

/// Serve `pages`, and the two videos with byte ranges. Count the range requests.
async fn serve(pages: Vec<(&'static str, String)>, ranges: Arc<AtomicUsize>) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let pages = Arc::new(pages);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, Arc::clone(&pages), Arc::clone(&ranges)));
        }
    });
    port
}

async fn answer(
    mut stream: TcpStream,
    pages: Arc<Vec<(&'static str, String)>>,
    ranges: Arc<AtomicUsize>,
) {
    let mut buf = vec![0u8; 16_384];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (mime, body) = match path.as_str() {
        "/v.mp4" => ("video/mp4", video("mp4")),
        "/v.webm" => ("video/webm", video("webm")),
        _ => {
            match pages.iter().find(|(name, _)| *name == path) {
                Some((_, html)) => ("text/html", html.clone().into_bytes()),
                None => {
                    let _ = stream
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                    return;
                }
            }
        }
    };
    let range = request
        .lines()
        .find_map(|line| line.strip_prefix("range: bytes="))
        .and_then(|range| range.trim().split_once('-'))
        .and_then(|(start, end)| {
            let start: usize = start.parse().ok()?;
            let end = end.parse().map_or(body.len(), |end: usize| end + 1);
            Some((start, end.min(body.len())))
        });
    let (status, part) = match range {
        Some((start, end)) if start < end => {
            ranges.fetch_add(1, Ordering::Relaxed);
            (
                format!(
                    "206 Partial Content\r\nContent-Range: bytes {start}-{}/{}",
                    end - 1,
                    body.len()
                ),
                &body[start..end],
            )
        }
        _ => ("200 OK".to_owned(), &body[..]),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        part.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(part).await;
}

fn page(body: &str) -> String {
    format!("<!doctype html><body style=\"margin:0;background:#fff\">{body}</body>")
}

fn renderer_config() -> ChildRendererConfig {
    ChildRendererConfig {
        binary: std::path::PathBuf::from(env!("CARGO_BIN_EXE_axp-browser")),
        sandbox: true,
        allow_degraded_sandbox: false,
        allow_jit: false,
        open_timeout: Duration::from_secs(10),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    }
}

/// Color name of a pixel. Video colors are not exact.
fn color_of(pixel: &[u8]) -> char {
    match pixel {
        [r, g, b, _] if *r > 150 && *g < 90 && *b < 90 => 'r',
        [r, g, b, _] if *b > 150 && *g < 90 && *r < 90 => 'b',
        [r, g, b, _] if *r > 230 && *g > 230 && *b > 230 => '.',
        _ => '?',
    }
}

/// Open `url` and collect the colors at `points` until each showed red and then blue again and
/// again, or the time is over. Return the sequence of different colors for each point.
async fn watch_points(url: &str, points: &[(usize, usize)], want: &str) -> Vec<String> {
    let config = renderer_config();
    let cookie_jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
    let bridge = Arc::new(OopifProcessPoolBridge::new(
        "default",
        config.clone(),
        cookie_jar,
        None,
    ));
    let (adapter, mut process) = spawn_renderer_child(&config).await.expect("renderer");
    let adapter = Arc::new(adapter.with_oopif_bridge(Arc::clone(&bridge)));
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    let tab = state
        .commands()
        .create_tab(&ActorContext::Human, 1, None, url, &ExecOptions::default())
        .await
        .expect("tab");
    let (stop, stopped) = watch::channel(false);
    let live_loop = spawn_headless_live_loop(Arc::clone(&state), stopped);
    let mut seen = vec![String::new(); points.len()];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline && !seen.iter().all(|s| s.contains(want)) {
        if let Ok(frame) = state.adapter().capture(tab.frame_id, 1280, 720).await {
            for (point, seen) in points.iter().zip(&mut seen) {
                let at = (point.1 * frame.width as usize + point.0) * 4;
                let color = frame.rgba.get(at..at + 4).map_or('!', color_of);
                if !seen.ends_with(color) {
                    seen.push(color);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    let _ = stop.send(true);
    let _ = live_loop.await;
    bridge.terminate_all().await;
    let _ = process.kill_now();
    seen
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_video_plays_in_a_loop_without_any_script() {
    let ranges = Arc::new(AtomicUsize::new(0));
    let body = page(&format!(
        r#"<video src="/v.mp4" autoplay muted loop style="{VIDEO_STYLE}"></video>
           <video autoplay muted loop style="{VIDEO_STYLE}"><source src="/v.ogv" type="video/ogg"><source src="/v.webm" type="video/webm"></video>"#
    ));
    let port = serve(vec![("/", body)], Arc::clone(&ranges)).await;
    let url = format!("http://127.0.0.1:{port}/");
    let seen = watch_points(&url, &[(32, 24), (32, 72)], "rbrb").await;
    assert!(seen.iter().all(|s| s.contains("rbrb")), "{seen:?}");
    assert!(ranges.load(Ordering::Relaxed) >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn videos_play_in_every_kind_of_iframe() {
    let ranges = Arc::new(AtomicUsize::new(0));
    let video =
        format!(r#"<video src="/v.mp4" autoplay muted loop style="{VIDEO_STYLE}"></video>"#);
    let child = page(&video);
    let other = serve(vec![("/child", child.clone())], Arc::clone(&ranges)).await;
    let frame = |src: &str| {
        format!(
            r#"<iframe src="{src}" style="display:block;border:0;width:64px;height:48px"></iframe>"#
        )
    };
    // The same slot numbers appear in each document.
    let body = page(&format!(
        "{}{}{}{}",
        frame("/child"),
        frame(&format!("http://127.0.0.1:{other}/child")),
        frame(&format!("http://localhost:{other}/child")),
        frame("/empty"),
    ));
    let empty = page(&format!(r#"<div style="{VIDEO_STYLE}"></div>"#));
    let port = serve(
        vec![("/", body), ("/child", child), ("/empty", empty)],
        ranges,
    )
    .await;
    let url = format!("http://127.0.0.1:{port}/");
    let points = [(32, 24), (32, 72), (32, 120)];
    let seen = watch_points(&url, &points, "rb").await;
    assert!(seen.iter().all(|s| s.contains("rb")), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_script_controls_a_video() {
    let ranges = Arc::new(AtomicUsize::new(0));
    // Blue appears only after the seek, green never means an error of the script.
    let body = page(&format!(
        r#"<video id="v" src="/v.mp4" muted style="{VIDEO_STYLE}"></video>
           <div id="d" style="width:64px;height:48px;background:#fff"></div>
           <script>
             v.addEventListener('loadeddata', function() {{
               setTimeout(function() {{ v.currentTime = 1.5; }}, 700);
             }});
             v.addEventListener('seeked', function() {{
               v.play().then(function() {{ d.style.background = '#e00'; }});
             }});
             v.addEventListener('ended', function() {{ d.style.background = '#00e'; }});
           </script>"#
    ));
    let port = serve(vec![("/", body)], ranges).await;
    let url = format!("http://127.0.0.1:{port}/");
    let seen = watch_points(&url, &[(32, 24), (32, 72)], "rb").await;
    assert!(seen.iter().all(|s| s.contains("rb")), "{seen:?}");
}
