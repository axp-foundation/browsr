#![cfg(test)]

use crate::desktop::*;
use browsr_engine_core::CoreRenderer;
use browsr_host::{ActorContext, BrowserServerOptions, ExecOptions, SocketPairAdapter};
use browsr_ipc::FramedTransport;
use browsr_present::TcpSidebandClient;
#[cfg(target_os = "linux")]
use browsr_present::ViewerInputEvent;
use browsr_proto::ShellControlRequest;
use browsr_shell::send_control_request_endpoint;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub(super) const DESKTOP_BUILD_ID: &str = concat!("browsr-", env!("CARGO_PKG_VERSION"));

async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    task.abort();
    let _ = task.await;
}

/// Host thread on a temporary data directory, never on the profile of the current user.
struct TestHost {
    endpoints: DesktopLaunchEndpoints,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
    data_dir: PathBuf,
}

impl TestHost {
    fn start(tag: &str, transport: DesktopTransportConfig, target_url: String) -> Self {
        let data_dir =
            std::env::temp_dir().join(format!("axp-desktop-{tag}-{}", std::process::id()));
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let config = DesktopSessionConfig {
            transport,
            data_dir: data_dir.clone(),
            profile_id: "default".to_owned(),
            target_url,
            explicit_url: true,
            width: 320,
            height: 200,
            allow_loopback: true,
            allow_degraded_sandbox: false,
        };
        let thread = std::thread::spawn(move || run_host_thread(config, shutdown_rx, ready_tx));
        let endpoints = ready_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("host reports readiness within 30 s")
            .expect("host ready");
        Self {
            endpoints,
            shutdown_tx,
            thread: Some(thread),
            data_dir,
        }
    }

    fn stop(mut self) {
        let _ = self.shutdown_tx.send(true);
        let thread = self.thread.take().expect("host thread");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !thread.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(thread.is_finished(), "host thread ends within 10 s");
        thread.join().expect("host thread");
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&self.data_dir);
        if let Some(dir) = self.endpoints.temp_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

async fn spawn_fixture_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let html = if req.contains("GET /next ") {
                "<!doctype html><html><head><title>Next Page</title></head><body style='background:#00ff00'><input type='text' style='width:200px;height:40px'><div style='height:1200px'>next</div></body></html>"
            } else {
                "<!doctype html><html><head><title>Start Page</title></head><body style='background:#ff0000'><a href='/next' style='display:block;width:200px;height:60px'>go</a></body></html>"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    (addr, task)
}

/// Skip the blank images that the window gets before the page loads.
async fn recv_page_frame(
    client: &mut TcpSidebandClient,
    context: &str,
) -> (browsr_present::SidebandFrameMeta, Vec<u8>) {
    loop {
        let (meta, rgba) = recv_next_tcp_frame(client, context).await;
        if rgba.iter().any(|&byte| byte != 255) {
            return (meta, rgba);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_opens_before_a_slow_first_page() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut release = release_rx.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = release.wait_for(|open| *open).await;
                let html = "<!doctype html><body style='margin:0;background:#ff0000'></body>";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    html.len()
                );
                let _ = stream.write_all(format!("{head}{html}").as_bytes()).await;
            });
        }
    });

    // The host reports ready while the server still holds the page.
    let host = TestHost::start(
        "slow-first",
        DesktopTransportConfig::loopback_tcp(),
        format!("http://{addr}/"),
    );
    let sideband = host.endpoints.sideband_endpoint.clone().expect("sideband");
    #[cfg(target_os = "macos")]
    let browsr_shell::SidebandEndpoint::Tcp(sideband) = sideband;
    #[cfg(not(target_os = "macos"))]
    let sideband = match sideband {
        browsr_shell::SidebandEndpoint::Tcp(sideband) => sideband,
        other => panic!("expected tcp sideband endpoint, got {other:?}"),
    };
    let mut client =
        TcpSidebandClient::connect_authenticated(sideband, &host.endpoints.surface_token)
            .await
            .expect("connect viewer");
    let (_, blank) = recv_next_tcp_frame(&mut client, "blank page").await;
    assert!(blank.iter().all(|&byte| byte == 255));

    release_tx.send(true).expect("server runs");
    let (_, page) = recv_page_frame(&mut client, "loaded page").await;
    assert_eq!(page[..4], [255, 0, 0, 255]);
    host.stop();
    server.abort();
}

async fn recv_next_tcp_frame(
    client: &mut TcpSidebandClient,
    context: &str,
) -> (browsr_present::SidebandFrameMeta, Vec<u8>) {
    let mut skipped_events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let packet = tokio::time::timeout_at(deadline, client.recv_packet())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{context}: timed out after 10s waiting for frame (skipped events: {skipped_events:?})"
                    )
                })
                .expect(context);
        match packet {
            browsr_present::TcpSidebandPacket::Frame(meta, rgba) => {
                return (meta, rgba);
            }
            browsr_present::TcpSidebandPacket::Event(ev) => {
                skipped_events.push(format!("{ev:?}"));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_tcp_transport_streams_live_devtools_and_control() {
    let (addr, http_task) = spawn_fixture_server().await;
    let host = TestHost::start(
        "tcp",
        DesktopTransportConfig::loopback_tcp(),
        format!("http://{addr}/start"),
    );
    let endpoints = &host.endpoints;
    #[allow(clippy::infallible_destructuring_match)]
    let sideband_addr = match endpoints
        .sideband_endpoint
        .clone()
        .expect("tcp sideband endpoint")
    {
        browsr_shell::SidebandEndpoint::Tcp(addr) => addr,
        #[cfg(target_os = "linux")]
        other => panic!("expected tcp sideband endpoint, got {other:?}"),
    };
    let control_endpoint = endpoints
        .control_endpoint
        .clone()
        .expect("tcp control endpoint");

    let mut client =
        TcpSidebandClient::connect_authenticated(sideband_addr, &endpoints.surface_token)
            .await
            .expect("connect tcp sideband");
    let (meta1, _rgba1) = recv_page_frame(&mut client, "initial frame").await;
    assert!(
        meta1.devtools.is_none(),
        "devtools snapshot must not be queried while devtools is closed"
    );

    let open_dt = ShellControlRequest {
        token: Some(endpoints.control_token.clone()),
        command: ShellControlCommand::SetDevToolsOpen { open: true },
    };
    send_control_request_endpoint(&control_endpoint, &open_dt).expect("open devtools ok");
    let (dt_frame_id, dt1) = loop {
        let (meta, _) = recv_next_tcp_frame(&mut client, "frame after open devtools").await;
        if let Some(devtools) = meta.devtools {
            break (meta.frame_id, devtools);
        }
    };
    assert_eq!(dt1.title, "Start Page");
    assert!(dt1.perf.dom_nodes > 0);
    assert!(!dt1.dom.is_empty());

    let req = ShellControlRequest {
        token: Some(endpoints.control_token.clone()),
        command: ShellControlCommand::Navigate {
            tab_id: 1,
            url: format!("http://{addr}/next"),
        },
    };
    send_control_request_endpoint(&control_endpoint, &req).expect("control ok");
    let (meta2, dt2) = {
        let mut last = None;
        let mut found = None;
        for _ in 0..8 {
            let (meta, _) = recv_next_tcp_frame(&mut client, "frame after navigate").await;
            let title = meta.devtools.as_ref().map(|d| d.title.clone());
            last = Some((meta.frame_id, title));
            if meta.frame_id > dt_frame_id
                && let Some(devtools) = meta.devtools.clone()
                && devtools.title == "Next Page"
            {
                found = Some((meta, devtools));
                break;
            }
        }
        found.unwrap_or_else(|| {
            panic!("expected live devtools frame for Next Page (frame_id > {dt_frame_id}), last={last:?}")
        })
    };
    assert!(meta2.frame_id > dt_frame_id);
    assert_eq!(dt2.title, "Next Page");
    assert!(dt2.perf.dom_nodes > 0);

    drop(client);
    host.stop();
    http_task.abort();
}

/// Process IDs of the sandboxed page processes started by this test process.
#[cfg(target_os = "linux")]
fn page_process_ids() -> Vec<String> {
    let parent = std::process::id().to_string();
    std::process::Command::new("pgrep")
        .args(["--parent", &parent, "--full", "renderer-child"])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn page_process_crash_is_reported_and_the_session_recovers() {
    let (addr, http_task) = spawn_fixture_server().await;
    let host = TestHost::start(
        "crash",
        DesktopTransportConfig::loopback_tcp(),
        format!("http://{addr}/start"),
    );
    let endpoints = &host.endpoints;
    let sideband_addr = match endpoints.sideband_endpoint.clone().expect("sideband") {
        browsr_shell::SidebandEndpoint::Tcp(addr) => addr,
        #[cfg(target_os = "linux")]
        other => panic!("expected tcp sideband endpoint, got {other:?}"),
    };
    let control_endpoint = endpoints.control_endpoint.clone().expect("control");
    let mut client =
        TcpSidebandClient::connect_authenticated(sideband_addr, &endpoints.surface_token)
            .await
            .expect("connect tcp sideband");
    let _ = recv_page_frame(&mut client, "initial frame").await;

    let pids = page_process_ids();
    assert_eq!(pids.len(), 1, "the page runs in one child process");
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &pids[0]])
        .status()
        .expect("run kill");
    assert!(killed.success());

    let crash = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let browsr_present::TcpSidebandPacket::Event(
                browsr_proto::HostEvent::RendererCrashed {
                    tab_id,
                    crash_count,
                    ..
                },
            ) = client.recv_packet().await.expect("packet")
            {
                break (tab_id, crash_count);
            }
        }
    })
    .await
    .expect("crash event within 10 s");
    assert_eq!(crash, (1, 1));

    let reload = ShellControlRequest {
        token: Some(endpoints.control_token.clone()),
        command: ShellControlCommand::Reload { tab_id: 1 },
    };
    send_control_request_endpoint(&control_endpoint, &reload).expect("reload");
    let _ = recv_next_tcp_frame(&mut client, "frame after reload").await;
    let recovered = page_process_ids();
    assert_eq!(recovered.len(), 1);
    assert_ne!(recovered, pids);

    drop(client);
    host.stop();
    assert!(page_process_ids().is_empty(), "no page process remains");
    http_task.abort();
}

#[cfg(target_os = "linux")]
async fn recv_next_unix_frame(
    client: &mut browsr_present::SidebandClient,
    context: &str,
) -> (browsr_present::SidebandFrameMeta, std::os::fd::OwnedFd) {
    let mut skipped_events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let packet = tokio::time::timeout_at(deadline, client.recv_packet())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{context}: timed out after 10s waiting for frame (skipped events: {skipped_events:?})"
                    )
                })
                .expect(context);
        match packet {
            browsr_present::SidebandReceivedPacket::Frame(meta, fd) => {
                return (meta, fd);
            }
            browsr_present::SidebandReceivedPacket::Event(ev) => {
                skipped_events.push(format!("{ev:?}"));
            }
        }
    }
}

#[cfg(target_os = "linux")]
const RED: [u8; 3] = [255, 0, 0];
#[cfg(target_os = "linux")]
const GREEN: [u8; 3] = [0, 255, 0];

/// Wait for a frame newer than `last_frame_id` of the page with `background`. Return its id.
#[cfg(target_os = "linux")]
async fn recv_frame_of_page(
    client: &mut browsr_present::SidebandClient,
    context: &str,
    background: [u8; 3],
    mut last_frame_id: u64,
) -> u64 {
    loop {
        let (meta, image) = recv_next_unix_frame(client, context).await;
        assert!(meta.frame_id > last_frame_id);
        last_frame_id = meta.frame_id;
        let size = usize::try_from(meta.byte_len).expect("image size");
        let image = browsr_ipc::SealedMemfdMap::from_fd(image, size).expect("image");
        if image.as_slice()[size - 4..].starts_with(&background) {
            return last_frame_id;
        }
    }
}

#[cfg(target_os = "linux")]
async fn exercise_history_commands(
    client: &mut browsr_present::SidebandClient,
    ctrl_path: &std::path::Path,
    ctrl_token: &str,
    start_url: String,
    mut last_frame_id: u64,
) {
    for (cmd, background) in [
        (ShellControlCommand::Back { tab_id: 1 }, RED),
        (ShellControlCommand::Forward { tab_id: 1 }, GREEN),
        (ShellControlCommand::Reload { tab_id: 1 }, GREEN),
        (
            ShellControlCommand::Navigate {
                tab_id: 1,
                url: start_url,
            },
            RED,
        ),
    ] {
        let req = ShellControlRequest {
            token: Some(ctrl_token.to_owned()),
            command: cmd,
        };
        let resp = browsr_host::send_shell_control_request(ctrl_path, &req)
            .await
            .expect("control ok");
        assert!(resp.ok);
        // A command that comes too early cancels the page load of the one before.
        last_frame_id =
            recv_frame_of_page(client, "frame after control", background, last_frame_id).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_sideband_and_control_forward_input_and_history() {
    let (addr, http_task) = spawn_fixture_server().await;
    let host = TestHost::start(
        "unix",
        DesktopTransportConfig::platform_default(),
        format!("http://{addr}/start"),
    );
    let endpoints = &host.endpoints;
    let sideband_path = endpoints
        .sideband_socket
        .clone()
        .expect("unix sideband socket");
    let ctrl_path = endpoints
        .control_socket
        .clone()
        .expect("unix control socket");

    let stream = tokio::net::UnixStream::connect(&sideband_path)
        .await
        .expect("connect sideband socket");
    let mut client =
        browsr_present::SidebandClient::connect_authenticated(stream, &endpoints.surface_token)
            .await
            .expect("connect sideband");
    // The first image is blank, because the window opens before the page loads.
    let _ = recv_next_unix_frame(&mut client, "blank page").await;
    let (meta1, _rgba1) = recv_next_unix_frame(&mut client, "initial frame").await;
    assert!(meta1.devtools.is_none());

    client
        .send_input(&ViewerInputEvent::PointerDown {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("pointer down");
    let (meta2, _) = recv_next_unix_frame(&mut client, "frame after down").await;
    assert!(meta2.frame_id > meta1.frame_id);

    client
        .send_input(&ViewerInputEvent::PointerUp {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("pointer up");
    let next_page =
        recv_frame_of_page(&mut client, "frame after link click", GREEN, meta2.frame_id).await;

    client
        .send_input(&ViewerInputEvent::Wheel { dx: 0.0, dy: 80.0 })
        .await
        .expect("wheel");
    let (meta4, _) = recv_next_unix_frame(&mut client, "frame after wheel").await;
    assert!(meta4.frame_id > next_page);

    exercise_history_commands(
        &mut client,
        &ctrl_path,
        &endpoints.control_token,
        format!("http://{addr}/start"),
        meta4.frame_id,
    )
    .await;

    drop(client);
    host.stop();
    http_task.abort();
}

async fn serve_nav_routes(
    routes: Arc<Vec<(&'static str, String)>>,
    hits: Arc<std::sync::atomic::AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            let hits = Arc::clone(&hits);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let body = routes
                    .iter()
                    .find(|(p, _)| *p == path)
                    .map_or("<html><body>404</body></html>", |(_, b)| b.as_str());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), task)
}

async fn make_host_state(
    allow_loopback: bool,
) -> (
    Arc<BrowserServerState<SocketPairAdapter>>,
    tokio::task::JoinHandle<()>,
) {
    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
    });
    let adapter = if allow_loopback {
        SocketPairAdapter::connect_loopback(host_tx, DESKTOP_BUILD_ID)
            .await
            .expect("connect loopback")
    } else {
        SocketPairAdapter::connect(host_tx, DESKTOP_BUILD_ID)
            .await
            .expect("connect public")
    };
    let state = Arc::new(
        BrowserServerState::with_options(Arc::new(adapter), BrowserServerOptions::default())
            .expect("state"),
    );
    (state, task)
}

#[tokio::test]
async fn script_nav_redirect_on_load_and_replace_history() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![
            (
                "/start",
                r#"<!doctype html><html><body><script>location.href = "/target";</script></body></html>"#.to_owned(),
            ),
            (
                "/replace-start",
                r#"<!doctype html><html><body><script>location.replace("/replaced");</script></body></html>"#.to_owned(),
            ),
            (
                "/target",
                r#"<!doctype html><html><body><p>landed</p></body></html>"#.to_owned(),
            ),
            (
                "/replaced",
                r#"<!doctype html><html><body><p>replaced</p></body></html>"#.to_owned(),
            ),
        ]);
    let (base, srv) = serve_nav_routes(routes, hits).await;
    let (state, mut rtask) = make_host_state(true).await;

    let tab1 = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/start"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /start");
    assert_eq!(tab1.url, format!("{base}/target"));

    let tab2 = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/replace-start"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /replace-start");
    assert_eq!(tab2.url, format!("{base}/replaced"));
    assert!(
        state
            .commands()
            .go_back(&ActorContext::Human, tab2.tab_id, &ExecOptions::default())
            .await
            .is_err(),
        "location.replace must not add a back history entry"
    );
    srv.abort();
    shutdown_renderer(&mut rtask).await;
}

#[tokio::test]
async fn script_nav_redirect_from_timer() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![
            (
                "/timer",
                r#"<!doctype html><html><body><script>setTimeout(function(){ location.href = "/after-timer"; }, 10);</script></body></html>"#.to_owned(),
            ),
            (
                "/after-timer",
                r#"<!doctype html><html><body><p>done</p></body></html>"#.to_owned(),
            ),
        ]);
    let (base, srv) = serve_nav_routes(routes, hits).await;
    let (state, mut rtask) = make_host_state(true).await;

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/timer"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /timer");
    assert_eq!(tab.url, format!("{base}/timer"));

    let tick = state
        .commands()
        .tick_tab_turn(&ActorContext::Human, tab.tab_id, 20)
        .await
        .expect("tick_tab_turn");
    assert_eq!(
        tick.navigated.as_ref().map(|n| n.url.as_str()),
        Some(format!("{base}/after-timer").as_str())
    );
    let idle = state
        .commands()
        .tick_tab_turn(&ActorContext::Human, tab.tab_id, 20)
        .await
        .expect("idle tick");
    assert!(
        !idle.has_pending_work,
        "idle page must report no pending work"
    );

    srv.abort();
    shutdown_renderer(&mut rtask).await;
}

#[tokio::test]
async fn script_nav_agent_click_keeps_agent_permissions() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![
            (
                "/btn",
                r#"<!doctype html><html><body style="margin:0"><div id="go" style="width:120px;height:60px" onclick="location.href='/agent-dest'">Go</div></body></html>"#.to_owned(),
            ),
            (
                "/agent-dest",
                r#"<!doctype html><html><body><p>agent ok</p></body></html>"#.to_owned(),
            ),
        ]);
    let (base, srv) = serve_nav_routes(routes, hits).await;
    let (state, mut rtask) = make_host_state(true).await;

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/btn"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /btn");
    let agent = ActorContext::Agent { session_id: 42 };
    let down = browsr_ipc::WireInputEvent::PointerDown {
        x: 20,
        y: 20,
        button: 0,
    };
    let up = browsr_ipc::WireInputEvent::PointerUp {
        x: 20,
        y: 20,
        button: 0,
    };

    // Under human takeover, agent click must be denied (never escalated to Human).
    state
        .mutate_tab(tab.tab_id, |t| {
            let _ = t.arbiter.request_human_control();
            t.arbiter.finish_takeover();
        })
        .await
        .expect("human takeover");
    let denied = state
        .commands()
        .send_input(&agent, tab.tab_id, up.clone(), &ExecOptions::default())
        .await;
    assert!(
        denied.is_err(),
        "agent during human control must be rejected"
    );

    // Release human control, then agent click triggers script redirect under agent actor.
    state
        .mutate_tab(tab.tab_id, |t| {
            let _ = t.arbiter.release_human_control(false);
        })
        .await
        .expect("release human control");
    let _ = state
        .commands()
        .send_input(&agent, tab.tab_id, down, &ExecOptions::default())
        .await
        .expect("agent pointer down");
    let out = state
        .commands()
        .send_input(&agent, tab.tab_id, up, &ExecOptions::default())
        .await
        .expect("agent pointer up");
    assert_eq!(
        out.navigation.as_ref().map(|n| n.url.as_str()),
        Some(format!("{base}/agent-dest").as_str())
    );
    let after = state.get_tab(tab.tab_id).await.expect("tab");
    assert_eq!(after.url, format!("{base}/agent-dest"));

    srv.abort();
    shutdown_renderer(&mut rtask).await;
}

#[tokio::test]
async fn script_nav_unrelated_click_after_rejected_redirect() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![(
            "/reject",
            r#"<!doctype html><html><body style="margin:0"><div id="plain" style="width:120px;height:60px">plain</div><script>location.href = "http://127.0.0.1:1/unreachable";</script></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_nav_routes(routes, hits).await;
    let (state, mut rtask) = make_host_state(true).await;

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/reject"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /reject");
    assert_eq!(tab.url, format!("{base}/reject"));

    let _ = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("down");
    let up = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("up");
    assert_eq!(
        up.navigation, None,
        "unrelated click must never reopen a previously rejected script redirect"
    );
    assert_eq!(
        state.get_tab(tab.tab_id).await.expect("tab").url,
        format!("{base}/reject")
    );

    srv.abort();
    shutdown_renderer(&mut rtask).await;
}

#[tokio::test]
async fn script_nav_redirect_loop_capped_and_reset_by_user_click() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![
            (
                "/a",
                r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px" onclick="location.href='/after-click'">A</div><script>location.href = "/b";</script></body></html>"#.to_owned(),
            ),
            (
                "/b",
                r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px" onclick="location.href='/after-click'">B</div><script>location.href = "/a";</script></body></html>"#.to_owned(),
            ),
            (
                "/after-click",
                r#"<!doctype html><html><body><p>reset ok</p></body></html>"#.to_owned(),
            ),
        ]);
    let (base, srv) = serve_nav_routes(routes, Arc::clone(&hits)).await;
    let (state, mut rtask) = make_host_state(true).await;

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/a"),
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab /a");
    let count = hits.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        count <= 21,
        "redirect loop must stop at 20-redirect cap (got {count} hits)"
    );

    // A real user click resets the redirect counter and navigates cleanly.
    let _ = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("down");
    let _ = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("up");
    assert_eq!(
        state.get_tab(tab.tab_id).await.expect("tab").url,
        format!("{base}/after-click")
    );

    srv.abort();
    shutdown_renderer(&mut rtask).await;
}

struct PublicSeedAdapter {
    inner: SocketPairAdapter,
    seed_url: String,
    seed_html: String,
}

impl browsr_host::EngineAdapter for PublicSeedAdapter {
    async fn open_url(
        &self,
        tab_id: u64,
        url: &str,
    ) -> Result<browsr_host::NavigatedState, browsr_host::HostError> {
        if url == self.seed_url {
            return self
                .inner
                .open_url_with_html(tab_id, url, &self.seed_html)
                .await;
        }
        self.inner.open_url(tab_id, url).await
    }
    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<browsr_host::NavigatedState, browsr_host::HostError> {
        self.inner.navigate(tab_id, frame_id, url).await
    }
    async fn watermark(
        &self,
        frame_id: u64,
    ) -> Result<browsr_host::WatermarkState, browsr_host::HostError> {
        self.inner.watermark(frame_id).await
    }
    async fn wait_settled(
        &self,
        frame_id: u64,
        quiet_window_ms: u64,
        max_wait_ms: u64,
    ) -> Result<browsr_host::SettledState, browsr_host::HostError> {
        self.inner
            .wait_settled(frame_id, quiet_window_ms, max_wait_ms)
            .await
    }
    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<browsr_ipc::WireObservation, browsr_host::HostError> {
        self.inner.observe(frame_id, since_cursor, max_nodes).await
    }
    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<browsr_ipc::WireNodeRef>, browsr_host::HostError> {
        self.inner.find(frame_id, query, limit).await
    }
    async fn act(
        &self,
        request: browsr_host::ActRequest,
    ) -> Result<browsr_host::ActionResult, browsr_host::HostError> {
        self.inner.act(request).await
    }
    async fn send_input(
        &self,
        frame_id: u64,
        event: browsr_ipc::WireInputEvent,
    ) -> Result<browsr_host::InputResult, browsr_host::HostError> {
        self.inner.send_input(frame_id, event).await
    }
    async fn push_control_generation(
        &self,
        control_generation: u64,
    ) -> Result<u64, browsr_host::HostError> {
        self.inner.push_control_generation(control_generation).await
    }
    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<browsr_host::CaptureResult, browsr_host::HostError> {
        self.inner.capture(frame_id, max_width, max_height).await
    }
    async fn query_devtools(
        &self,
        frame_id: u64,
    ) -> Result<browsr_proto::DevToolsSnapshot, browsr_host::HostError> {
        self.inner.query_devtools(frame_id).await
    }
    async fn close(&self, tab_id: u64) -> Result<(), browsr_host::HostError> {
        self.inner.close(tab_id).await
    }
    async fn tick_frame(
        &self,
        frame_id: u64,
        advance_ms: u64,
        run_raf: bool,
        document_epoch: Option<u64>,
        attention: Option<browsr_ipc::WirePageAttention>,
    ) -> Result<browsr_host::FrameTickResult, browsr_host::HostError> {
        browsr_host::EngineAdapter::tick_frame(
            &self.inner,
            frame_id,
            advance_ms,
            run_raf,
            document_epoch,
            attention,
        )
        .await
    }
    async fn fetch_and_push_subresources(
        &self,
        frame_id: u64,
        hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<u64, browsr_host::HostError> {
        browsr_host::EngineAdapter::fetch_and_push_subresources(&self.inner, frame_id, hints).await
    }
    async fn drain_frame_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<browsr_ipc::WireSubresourceHint>,
    ) -> Result<(u64, Option<browsr_ipc::WireNavigation>), browsr_host::HostError> {
        browsr_host::EngineAdapter::drain_frame_subresources(&self.inner, frame_id, initial_hints)
            .await
    }
}

#[tokio::test]
async fn script_nav_public_page_to_loopback_blocked_by_ssrf() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let routes = Arc::new(vec![(
        "/secret",
        r#"<!doctype html><html><body><p>loopback secret</p></body></html>"#.to_owned(),
    )]);
    let (loopback_base, srv) = serve_nav_routes(routes, Arc::clone(&hits)).await;
    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let mut rtask = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
    });
    // Default PublicOnly adapter (allow_loopback = false): blocks loopback & private IPs.
    let inner = SocketPairAdapter::connect(host_tx, DESKTOP_BUILD_ID)
        .await
        .expect("connect public");
    let public_url = "https://public.example/page".to_owned();
    let seed_html = format!(
        r#"<!doctype html><html><body style="margin:0"><div style="width:120px;height:60px">pub</div><script>location.href = "{loopback_base}/secret";</script></body></html>"#
    );
    let adapter = Arc::new(PublicSeedAdapter {
        inner,
        seed_url: public_url.clone(),
        seed_html,
    });
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );

    let tab = state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &public_url,
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab public page");
    assert_eq!(
        tab.url, public_url,
        "public page script redirect to loopback must be blocked"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "loopback server must receive zero requests under PublicOnly policy"
    );

    // Unrelated click must not retry the blocked loopback redirect.
    let _ = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("down");
    let up = state
        .commands()
        .send_human_input(
            tab.tab_id,
            browsr_ipc::WireInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            },
        )
        .await
        .expect("up");
    assert_eq!(up.navigation, None);
    assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);

    srv.abort();
    shutdown_renderer(&mut rtask).await;
}
