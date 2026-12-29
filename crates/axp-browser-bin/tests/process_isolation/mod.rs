//! Renderer process selection, cancellation and crash recovery with real child processes.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axp_browser_host::{ChildRendererConfig, EngineAdapter, MultiProcessEngine, NavigatedState};
use axp_browser_ipc::WireObservation;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Loopback site. `/to-localhost` redirects to another origin and `/slow` never answers.
/// `/with-iframe` embeds a page from the `localhost` origin.
/// `/card` has a red card field and a green PIN field, and `/card-iframe` also embeds it.
/// `/char/<hex>` shows one character. `/size` shows its size, and `/size-iframe` shows the size of such a page in a half-width iframe.
struct Site {
    port: u16,
    slow_requested: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Site {
    async fn start() -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let slow_requested = Arc::new(Notify::new());
        let notify = Arc::clone(&slow_requested);
        let task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let notify = Arc::clone(&notify);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("/");
                    if path == "/slow" {
                        notify.notify_one();
                        std::future::pending::<()>().await;
                    }
                    let _ = sock.write_all(respond(path, port).as_bytes()).await;
                });
            }
        });
        Ok(Self {
            port,
            slow_requested,
            task,
        })
    }

    fn numeric(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn named(&self, path: &str) -> String {
        format!("http://localhost:{}{path}", self.port)
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn respond(path: &str, port: u16) -> String {
    if path == "/to-localhost" {
        return format!(
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/landed\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let iframe = if path.starts_with("/card") {
        let child = if path == "/card-iframe" {
            format!(
                r#"<iframe src="http://localhost:{port}/card" width="300" height="300"></iframe>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"<style>input {{ display: block; width: 160px; height: 30px; border: 0 }}</style>
            <input autocomplete="cc-number" value="4111"
              style="background: #f00; transform: rotate(90deg); margin: 80px 0">
            <input value="1234" style="background: #0f0; -webkit-text-security: disc">{child}"#
        )
    } else if let Some(code) = path.strip_prefix("/char/") {
        format!(
            r#"<style>h1 {{ visibility: hidden }}</style>
            <p style="font-size: 60px">&#x{code};</p>"#
        )
    } else if path == "/size" {
        r#"<p id="size"></p><script>
        function show() {
          var size = innerWidth + 'x' + innerHeight;
          document.getElementById('size').textContent = size;
          if (parent !== window) parent.postMessage(size, '*');
        }
        show();
        addEventListener('resize', show);
        </script>"#
            .to_owned()
    } else if path == "/size-iframe" {
        format!(
            r#"<style>body {{ margin: 0 }} iframe {{ border: 0; width: 50%; height: 100px }}</style>
            <p id="size"></p><script>
            addEventListener('message', function (e) {{
              document.getElementById('size').textContent = e.data;
            }});
            </script><iframe src="http://localhost:{port}/size"></iframe>"#
        )
    } else if path == "/with-iframe" {
        format!(
            r#"<iframe src="http://localhost:{port}/framed" width="300" height="100"></iframe>"#
        )
    } else {
        String::new()
    };
    let body = format!("<!doctype html><html><body><h1>page {path}</h1>{iframe}</body></html>");
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn config() -> ChildRendererConfig {
    ChildRendererConfig {
        binary: PathBuf::from(env!("CARGO_BIN_EXE_axp-browser")),
        sandbox: false,
        allow_degraded_sandbox: false,
        allow_jit: false,
        open_timeout: Duration::from_secs(10),
        allow_loopback: true,
        proxy_url: None,
        browser_headers: false,
    }
}

fn engine() -> MultiProcessEngine {
    MultiProcessEngine::new(config())
}

async fn pid(engine: &MultiProcessEngine, frame_id: u64) -> TestResult<u32> {
    engine
        .process_pid_for_frame(frame_id)
        .await
        .ok_or_else(|| format!("frame {frame_id} has no live process").into())
}

async fn heading(engine: &MultiProcessEngine, frame_id: u64) -> TestResult<String> {
    let WireObservation::Patch(patch) = engine.observe(frame_id, None, 64).await? else {
        return Err("expected a full observation".into());
    };
    let labels: Vec<String> = patch.nodes.into_iter().map(|node| node.label).collect();
    Ok(labels.join("|"))
}

async fn user_navigate(
    engine: &MultiProcessEngine,
    nav: &NavigatedState,
    url: &str,
) -> TestResult<NavigatedState> {
    let (_keep, cancel) = watch::channel(false);
    engine
        .navigate_cancellable_in_profile(nav.tab_id, nav.frame_id, "default", url, cancel)
        .await?
        .ok_or_else(|| "navigation was cancelled".into())
}

#[tokio::test(flavor = "multi_thread")]
async fn user_navigation_to_another_origin_changes_the_process() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let first = engine.open_url(1, &site.numeric("/one")).await?;
    let first_pid = pid(&engine, first.frame_id).await?;

    let same = user_navigate(&engine, &first, &site.numeric("/two")).await?;
    assert_eq!(pid(&engine, same.frame_id).await?, first_pid);

    let other = user_navigate(&engine, &first, &site.named("/three")).await?;
    assert_eq!(
        other.frame_id, first.frame_id,
        "the host frame ID is stable"
    );
    assert_ne!(pid(&engine, other.frame_id).await?, first_pid);
    assert!(heading(&engine, other.frame_id).await?.contains("/three"));
    assert_eq!(
        engine.active_process_count().await,
        1,
        "the process of the old origin ends"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn redirect_commits_in_the_process_of_the_final_origin() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let reference = engine.open_url(1, &site.named("/reference")).await?;
    let opened = engine.open_url(2, &site.numeric("/to-localhost")).await?;
    assert_eq!(opened.url, site.named("/landed"));
    let final_pid = pid(&engine, reference.frame_id).await?;
    assert_eq!(pid(&engine, opened.frame_id).await?, final_pid);

    let third = engine.open_url(3, &site.numeric("/start")).await?;
    assert_ne!(pid(&engine, third.frame_id).await?, final_pid);
    let moved = user_navigate(&engine, &third, &site.numeric("/to-localhost")).await?;
    assert_eq!(pid(&engine, moved.frame_id).await?, final_pid);
    assert_eq!(engine.active_process_count().await, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_navigation_keeps_the_current_document() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let nav = engine.open_url(1, &site.numeric("/stay")).await?;
    let before = pid(&engine, nav.frame_id).await?;
    let (stop, cancel) = watch::channel(false);
    let url = site.named("/slow");
    let (result, ()) = tokio::join!(
        engine.navigate_cancellable_in_profile(1, nav.frame_id, "default", &url, cancel),
        async {
            site.slow_requested.notified().await;
            let _ = stop.send(true);
        }
    );
    assert!(result?.is_none());
    assert_eq!(pid(&engine, nav.frame_id).await?, before);
    assert!(heading(&engine, nav.frame_id).await?.contains("/stay"));
    assert_eq!(engine.active_process_count().await, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn crashed_frames_are_reported_once_and_recover_on_navigation() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let one = engine.open_url(1, &site.numeric("/one")).await?;
    let two = engine.open_url(2, &site.numeric("/two")).await?;
    let old_pid = pid(&engine, one.frame_id).await?;
    assert_eq!(pid(&engine, two.frame_id).await?, old_pid);
    assert!(engine.take_crashed_frames().await.is_empty());

    let killed = std::process::Command::new("kill")
        .args(["-KILL", &old_pid.to_string()])
        .status()?;
    assert!(killed.success());
    let mut crashes = Vec::new();
    for _ in 0..100 {
        crashes.extend(engine.take_crashed_frames().await);
        if crashes.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let tabs: Vec<u64> = crashes.iter().map(|crash| crash.tab_id).collect();
    assert_eq!(tabs, [1, 2]);
    assert!(engine.take_crashed_frames().await.is_empty());

    let back = user_navigate(&engine, &one, &site.numeric("/one")).await?;
    assert_eq!(back.frame_id, one.frame_id);
    assert_ne!(pid(&engine, one.frame_id).await?, old_pid);
    assert!(heading(&engine, one.frame_id).await?.contains("/one"));
    assert!(
        engine.observe(two.frame_id, None, 64).await.is_err(),
        "a crashed tab never shows the document of another tab"
    );

    let second = user_navigate(&engine, &two, &site.numeric("/two")).await?;
    assert!(heading(&engine, second.frame_id).await?.contains("/two"));
    assert!(heading(&engine, one.frame_id).await?.contains("/one"));
    Ok(())
}

/// Count the live renderer processes started by this test process.
fn renderer_processes() -> usize {
    let parent = std::process::id().to_string();
    std::process::Command::new("pgrep")
        .args(["--parent", &parent, "--full", "renderer-child"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).lines().count())
        .unwrap_or(0)
}

async fn wait_for_renderer_processes(expected: usize) -> usize {
    let mut count = renderer_processes();
    for _ in 0..200 {
        if count == expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        count = renderer_processes();
    }
    count
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_site_iframe_gets_its_own_process_that_ends_with_its_page() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let nav = engine.open_url(1, &site.numeric("/with-iframe")).await?;
    assert_eq!(wait_for_renderer_processes(2).await, 2);

    let plain = user_navigate(&engine, &nav, &site.numeric("/plain")).await?;
    assert!(heading(&engine, plain.frame_id).await?.contains("/plain"));
    assert_eq!(
        wait_for_renderer_processes(1).await,
        1,
        "the iframe process ends when its page is replaced"
    );

    user_navigate(&engine, &nav, &site.numeric("/with-iframe")).await?;
    assert_eq!(wait_for_renderer_processes(2).await, 2);
    engine.close(1).await?;
    assert_eq!(wait_for_renderer_processes(0).await, 0);

    engine.open_url(2, &site.numeric("/with-iframe")).await?;
    assert_eq!(wait_for_renderer_processes(2).await, 2);
    drop(engine);
    assert_eq!(wait_for_renderer_processes(0).await, 0);
    Ok(())
}

/// Run the page until it shows `expected`. Return `expected`, else the last text of the page.
async fn wait_for_size(
    engine: &MultiProcessEngine,
    frame_id: u64,
    expected: &str,
) -> TestResult<String> {
    let mut text = String::new();
    for _ in 0..200 {
        engine.tick_frame(frame_id, 16, true, None, None).await?;
        text = heading(engine, frame_id).await?;
        if text.contains(expected) {
            return Ok(expected.to_owned());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(text)
}

#[tokio::test(flavor = "multi_thread")]
async fn every_page_process_gets_the_page_size() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    let open = engine.open_url(1, &site.numeric("/size")).await?;
    assert_eq!(
        wait_for_size(&engine, open.frame_id, "1280x720").await?,
        "1280x720"
    );
    engine.set_page_size(900, 600).await?;
    assert_eq!(
        wait_for_size(&engine, open.frame_id, "900x600").await?,
        "900x600"
    );

    let later = engine.open_url(2, &site.named("/size")).await?;
    assert_ne!(
        pid(&engine, later.frame_id).await?,
        pid(&engine, open.frame_id).await?
    );
    assert_eq!(
        wait_for_size(&engine, later.frame_id, "900x600").await?,
        "900x600"
    );

    let old_pid = pid(&engine, open.frame_id).await?;
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &old_pid.to_string()])
        .status()?;
    assert!(killed.success());
    for _ in 0..100 {
        if !engine.take_crashed_frames().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let back = user_navigate(&engine, &open, &site.numeric("/size")).await?;
    assert_ne!(pid(&engine, back.frame_id).await?, old_pid);
    assert_eq!(
        wait_for_size(&engine, back.frame_id, "900x600").await?,
        "900x600"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cross_site_iframe_follows_the_size_of_its_box() -> TestResult {
    let site = Site::start().await?;
    let engine = engine();
    engine.set_page_size(1000, 600).await?;
    let nav = engine.open_url(1, &site.numeric("/size-iframe")).await?;
    assert_eq!(wait_for_renderer_processes(2).await, 2);
    assert_eq!(
        wait_for_size(&engine, nav.frame_id, "500x100").await?,
        "500x100"
    );
    engine.set_page_size(800, 600).await?;
    assert_eq!(
        wait_for_size(&engine, nav.frame_id, "400x100").await?,
        "400x100"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_images_never_show_sensitive_fields_also_in_cross_site_iframes() -> TestResult {
    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    let count = |rgba: &[u8], color: [u8; 4]| rgba.chunks(4).filter(|px| *px == color).count();
    let site = Site::start().await?;
    let engine = engine();

    let single = engine.open_url(1, &site.numeric("/card")).await?;
    let alone = engine.capture(single.frame_id, 1280, 720).await?;
    let nav = engine.open_url(2, &site.numeric("/card-iframe")).await?;
    assert_eq!(wait_for_renderer_processes(2).await, 2);
    let mut human = engine.capture(nav.frame_id, 1280, 720).await?;
    for _ in 0..200 {
        if count(&human.rgba, RED) > count(&alone.rgba, RED) {
            break;
        }
        engine
            .tick_frame(nav.frame_id, 16, true, None, None)
            .await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        human = engine.capture(nav.frame_id, 1280, 720).await?;
    }
    assert!(
        count(&alone.rgba, RED) > 0,
        "the person sees the card field"
    );
    assert!(
        count(&human.rgba, RED) > count(&alone.rgba, RED),
        "the person sees the card field of the iframe"
    );
    assert_eq!(count(&human.rgba, GREEN), 0, "a PIN is never plain text");
    assert!(human.sensitive_rects.len() > alone.sensitive_rects.len());

    let agent = engine.capture_redacted(nav.frame_id, 1280, 720).await?;
    assert_eq!(count(&agent.rgba, RED), 0);
    assert_eq!(count(&agent.rgba, GREEN), 0);
    Ok(())
}

/// The sandbox denies every file access, and a page still shows text in the fonts of the system.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn sandboxed_page_uses_the_fonts_of_the_system() -> TestResult {
    let fonts = axp_browser_engine_core::SystemFontFallback::discover();
    let has_chinese = fonts.entries().iter().any(|e| {
        let name = e.path.to_string_lossy().to_ascii_lowercase();
        name.contains("cjk") || name.contains("droidsansfallback")
    });
    if !has_chinese {
        eprintln!("skipping sandboxed_page_uses_the_fonts_of_the_system: no Chinese font");
        return Ok(());
    }
    let site = Site::start().await?;
    let engine = MultiProcessEngine::new(ChildRendererConfig {
        sandbox: true,
        ..config()
    });
    let mut images = Vec::new();
    for (tab_id, code) in [(1, "4e2d"), (2, "6587")] {
        let nav = match engine
            .open_url(tab_id, &site.numeric(&format!("/char/{code}")))
            .await
        {
            Ok(nav) => nav,
            Err(err) if crate::is_explicit_userns_eperm(&err) => {
                eprintln!("skipping sandboxed_page_uses_the_fonts_of_the_system: {err}");
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        images.push(engine.capture(nav.frame_id, 300, 300).await?.rgba);
    }
    assert!(
        images[0] != images[1],
        "both characters show the same box for a missing glyph"
    );
    Ok(())
}
