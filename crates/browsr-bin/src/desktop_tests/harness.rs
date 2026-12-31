#![cfg(test)]

use super::core::DESKTOP_BUILD_ID;
use crate::desktop::*;
use browsr_engine_core::CoreRenderer;
use browsr_host::{ActorContext, BrowserServerOptions, ExecOptions, SocketPairAdapter};
use browsr_ipc::FramedTransport;
use browsr_present::TcpSidebandClient;
use std::sync::Arc;
pub(super) struct CountingAdapter {
    pub(super) inner: SocketPairAdapter,
    tick_count: Arc<std::sync::atomic::AtomicUsize>,
    capture_count: Arc<std::sync::atomic::AtomicUsize>,
    fail_next_capture: Arc<std::sync::atomic::AtomicBool>,
    fail_next_ticks: Arc<std::sync::atomic::AtomicUsize>,
    tick_handler_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    delayed_ticks: Arc<std::sync::atomic::AtomicUsize>,
    nav_commit_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    viewport_call_count: Arc<std::sync::atomic::AtomicUsize>,
    fail_on_viewport_call: Arc<std::sync::atomic::AtomicUsize>,
}

impl browsr_host::EngineAdapter for CountingAdapter {
    async fn open_url(
        &self,
        tab_id: u64,
        url: &str,
    ) -> Result<browsr_host::NavigatedState, browsr_host::HostError> {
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
    async fn navigate_cancellable_in_profile(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        url: &str,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<browsr_host::NavigatedState>, browsr_host::HostError> {
        let res = browsr_host::EngineAdapter::navigate_cancellable_in_profile(
            &self.inner,
            tab_id,
            frame_id,
            profile_id,
            url,
            cancel,
        )
        .await?;
        if res.is_some() {
            let delay = self
                .nav_commit_delay_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
        }
        Ok(res)
    }
    async fn navigate_page_request(
        &self,
        tab_id: u64,
        frame_id: u64,
        profile_id: &str,
        request: &browsr_ipc::WireNavigation,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Option<browsr_host::NavigatedState>, browsr_host::HostError> {
        self.inner
            .navigate_page_request(tab_id, frame_id, profile_id, request, cancel)
            .await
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
    async fn set_page_size(&self, width: u32, height: u32) -> Result<(), browsr_host::HostError> {
        self.inner.set_page_size(width, height).await
    }
    async fn set_frame_viewport(
        &self,
        frame_id: u64,
        width: u32,
        height: u32,
    ) -> Result<(), browsr_host::HostError> {
        let n = self
            .viewport_call_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let fail_at = self
            .fail_on_viewport_call
            .load(std::sync::atomic::Ordering::SeqCst);
        if fail_at != 0 && n == fail_at {
            self.fail_on_viewport_call
                .store(0, std::sync::atomic::Ordering::SeqCst);
            return Err(browsr_host::HostError::RendererError {
                code: 97,
                message: format!("injected set_frame_viewport failure on call {n}"),
            });
        }
        self.inner.set_frame_viewport(frame_id, width, height).await
    }
    async fn set_page_zoom(
        &self,
        frame_id: u64,
        zoom_milli: u32,
    ) -> Result<(), browsr_host::HostError> {
        self.inner.set_page_zoom(frame_id, zoom_milli).await
    }
    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<browsr_host::CaptureResult, browsr_host::HostError> {
        self.capture_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self
            .fail_next_capture
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(browsr_host::HostError::RendererError {
                code: 99,
                message: "injected capture failure".to_owned(),
            });
        }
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
        self.tick_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self
            .fail_next_ticks
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |n| n.checked_sub(1),
            )
            .is_ok()
        {
            return Err(browsr_host::HostError::RendererError {
                code: 98,
                message: "injected tick failure".to_owned(),
            });
        }
        let out = browsr_host::EngineAdapter::tick_frame(
            &self.inner,
            frame_id,
            advance_ms,
            run_raf,
            document_epoch,
            attention,
        )
        .await?;
        let delay = self
            .tick_handler_delay_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        if delay > 0 && advance_ms > 0 {
            self.delayed_ticks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        Ok(out)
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
    async fn open_window_context(
        &self,
        tab_id: u64,
        opener_tab_id: Option<u64>,
        context: browsr_ipc::WireWindowContext,
    ) {
        self.inner
            .open_window_context(tab_id, opener_tab_id, context)
            .await;
    }
}

/// Test viewer wrapper that sends `AckFrame` after every received frame, matching `sideband_bridge.rs`.
///
/// Another task reads the packets, so a test can stop to wait in the middle of a frame.
pub(super) struct AckingViewerClient {
    packets: tokio::sync::mpsc::UnboundedReceiver<
        Result<browsr_present::TcpSidebandPacket, browsr_present::PresentError>,
    >,
    writer: browsr_present::TcpSidebandWriter,
}

impl AckingViewerClient {
    fn start(client: TcpSidebandClient) -> Self {
        let (mut reader, writer) = client.into_split();
        let (sender, packets) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let packet = reader.recv_packet().await;
                let ended = packet.is_err();
                if sender.send(packet).is_err() || ended {
                    return;
                }
            }
        });
        Self { packets, writer }
    }

    async fn recv_packet(
        &mut self,
    ) -> Result<browsr_present::TcpSidebandPacket, browsr_present::PresentError> {
        self.packets.recv().await.unwrap_or_else(|| {
            Err(browsr_present::PresentError::Io(
                "the window connection ended".to_owned(),
            ))
        })
    }

    pub(super) async fn recv_frame(
        &mut self,
    ) -> Result<(browsr_present::SidebandFrameMeta, Vec<u8>), browsr_present::PresentError> {
        let (meta, rgba) = loop {
            if let browsr_present::TcpSidebandPacket::Frame(meta, rgba) = self.recv_packet().await?
            {
                break (meta, rgba);
            }
        };
        self.writer
            .send_input(&ViewerInputEvent::AckFrame {
                frame_id: meta.frame_id,
            })
            .await?;
        Ok((meta, rgba))
    }

    pub(super) async fn send_input(
        &mut self,
        event: &ViewerInputEvent,
    ) -> Result<(), browsr_present::PresentError> {
        self.writer.send_input(event).await
    }

    pub(super) async fn click_at(
        &mut self,
        x: u32,
        y: u32,
    ) -> Result<(), browsr_present::PresentError> {
        self.send_input(&ViewerInputEvent::PointerDown { x, y, button: 0 })
            .await?;
        self.send_input(&ViewerInputEvent::PointerUp { x, y, button: 0 })
            .await
    }
}

pub(super) struct LiveDesktopHarness {
    pub(super) client: AckingViewerClient,
    pub(super) ctrl_tx: tokio::sync::mpsc::Sender<ShellControlCommand>,
    pub(super) _state: Arc<BrowserServerState<CountingAdapter>>,
    pub(super) tick_count: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) capture_count: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) fail_next_capture: Arc<std::sync::atomic::AtomicBool>,
    pub(super) fail_next_ticks: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) tick_handler_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    pub(super) delayed_ticks: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) nav_commit_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    pub(super) viewport_call_count: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) fail_on_viewport_call: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) shutdown_tx: tokio::sync::watch::Sender<bool>,
    pub(super) loop_task: tokio::task::JoinHandle<Result<(), String>>,
}

impl LiveDesktopHarness {
    pub(super) fn arm_fail_nth_viewport_call(&self, offset_from_now: usize) {
        let current = self
            .viewport_call_count
            .load(std::sync::atomic::Ordering::SeqCst);
        self.fail_on_viewport_call.store(
            current + offset_from_now,
            std::sync::atomic::Ordering::SeqCst,
        );
    }
}

fn spawn_harness_stream_loop(
    listener: BoundSidebandListener,
    ctrl_rx: tokio::sync::mpsc::Receiver<ShellControlCommand>,
    downloads: DesktopDownloads,
    token: String,
    state_bg: Arc<BrowserServerState<CountingAdapter>>,
    renderer_task: tokio::task::JoinHandle<()>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<Result<(), String>> {
    tokio::spawn(async move {
        let mut renderer = RendererWatch::Task(Some(renderer_task));
        let mut crashes = CrashLog::new(std::env::temp_dir().join("axp-desktop-harness-crashes"));
        let res = stream_frames_to_viewer(
            listener,
            ctrl_rx,
            downloads,
            None,
            "default",
            &token,
            &state_bg,
            &mut renderer,
            &mut crashes,
            320,
            200,
            shutdown_rx,
        )
        .await;
        renderer.shutdown().await;
        res
    })
}

async fn connect_harness_renderer() -> (SocketPairAdapter, tokio::task::JoinHandle<()>) {
    let (host_tx, renderer_tx) = FramedTransport::pair().expect("pair");
    let mut renderer = CoreRenderer::new();
    let renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, DESKTOP_BUILD_ID).await;
    });
    let adapter = SocketPairAdapter::connect_loopback(host_tx, DESKTOP_BUILD_ID)
        .await
        .expect("connect loopback");
    (adapter, renderer_task)
}

pub(super) async fn spawn_live_desktop_harness(start_url: &str) -> LiveDesktopHarness {
    let (inner, renderer_task) = connect_harness_renderer().await;
    let tick_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let capture_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fail_next_capture = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_next_ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tick_handler_delay_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let delayed_ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let nav_commit_delay_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let viewport_call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fail_on_viewport_call = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let adapter = Arc::new(CountingAdapter {
        inner,
        tick_count: Arc::clone(&tick_count),
        capture_count: Arc::clone(&capture_count),
        fail_next_capture: Arc::clone(&fail_next_capture),
        fail_next_ticks: Arc::clone(&fail_next_ticks),
        tick_handler_delay_ms: Arc::clone(&tick_handler_delay_ms),
        delayed_ticks: Arc::clone(&delayed_ticks),
        nav_commit_delay_ms: Arc::clone(&nav_commit_delay_ms),
        viewport_call_count: Arc::clone(&viewport_call_count),
        fail_on_viewport_call: Arc::clone(&fail_on_viewport_call),
    });
    let state = Arc::new(
        BrowserServerState::with_options(adapter, BrowserServerOptions::default()).expect("state"),
    );
    state
        .commands()
        .resize_page_area(320, 200)
        .await
        .expect("page area");
    state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            start_url,
            &ExecOptions::default(),
        )
        .await
        .expect("create_tab");

    let (listener, _ctrl_srv, endpoints) =
        bind_desktop_endpoints(DesktopTransportConfig::loopback_tcp())
            .await
            .expect("bind");
    #[allow(clippy::infallible_destructuring_match)]
    let sideband_addr = match endpoints.sideband_endpoint.clone().expect("tcp endpoint") {
        browsr_shell::SidebandEndpoint::Tcp(a) => a,
        #[cfg(target_os = "linux")]
        other => panic!("expected tcp, got {other:?}"),
    };
    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(32);
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let downloads = desktop_downloads::create_host_backed_downloads(state.download_manager());
    let loop_task = spawn_harness_stream_loop(
        listener,
        ctrl_rx,
        downloads,
        endpoints.surface_token.clone(),
        Arc::clone(&state),
        renderer_task,
        shutdown_rx,
    );

    let client = AckingViewerClient::start(
        TcpSidebandClient::connect_authenticated(sideband_addr, &endpoints.surface_token)
            .await
            .expect("connect viewer"),
    );
    LiveDesktopHarness {
        client,
        ctrl_tx,
        _state: state,
        tick_count,
        capture_count,
        fail_next_capture,
        fail_next_ticks,
        tick_handler_delay_ms,
        delayed_ticks,
        nav_commit_delay_ms,
        viewport_call_count,
        fail_on_viewport_call,
        shutdown_tx,
        loop_task,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_page_blocks_neither_the_window_nor_its_tabs() {
    let page = "<!doctype html><body style='height:2000px'><script>setInterval(function(){}, 5)</script></body>";
    let routes = Arc::new(vec![("/busy", 0, page.to_owned())]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/busy")).await;
    let _ = h.client.recv_frame().await.expect("first image");
    let busy = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab");

    let hour_ms = 3_600_000;
    h.tick_handler_delay_ms
        .store(hour_ms, std::sync::atomic::Ordering::SeqCst);
    let ten_seconds = Duration::from_secs(10);
    tokio::time::timeout(ten_seconds, async {
        while h.delayed_ticks.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the page starts its long turn");

    // More input than every queue on the way holds.
    tokio::time::timeout(ten_seconds, async {
        for step in 0..20_000 {
            h.client
                .send_input(&ViewerInputEvent::PointerMove { x: step, y: 1 })
                .await
                .expect("window stays connected");
            h.client
                .send_input(&ViewerInputEvent::Wheel { dx: 0.0, dy: 1.0 })
                .await
                .expect("window stays connected");
        }
    })
    .await
    .expect("the host reads input while the page is busy");

    for command in [
        ShellControlCommand::CreateTab {
            url: Some("about:blank".to_owned()),
        },
        ShellControlCommand::CloseTab { tab_id: busy },
    ] {
        h.ctrl_tx.send(command).await.expect("host runs");
    }
    tokio::time::timeout(ten_seconds, async {
        loop {
            let tabs = h._state.list_snapshots();
            if tabs.len() == 1 && tabs[0].tab_id != busy {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the busy tab closes at once");
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_shows_a_tab_that_a_page_opens_and_returns_when_it_closes() {
    let page = |color: &str, script: &str| {
        format!(
            "<!doctype html><body style='margin:0;background:{color}' onclick=\"{script}\">\
                 <div style='height:200px'></div></body>"
        )
    };
    let routes = Arc::new(vec![
        ("/opener", 0, page("#ff0000", "window.open('/popup')")),
        ("/popup", 0, page("#00ff00", "window.close()")),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/opener")).await;
    for color in [[255, 0, 0], [0, 255, 0], [255, 0, 0]] {
        let shown = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (_, rgba) = h.client.recv_frame().await.expect("image");
                if rgba[..3] == color {
                    break;
                }
            }
        });
        shown.await.unwrap_or_else(|_| {
            panic!(
                "the window shows a page of color {color:?}, tabs: {:?}",
                h._state.list_snapshots()
            )
        });
        for event in [
            ViewerInputEvent::PointerDown {
                x: 20,
                y: 20,
                button: 0,
            },
            ViewerInputEvent::PointerUp {
                x: 20,
                y: 20,
                button: 0,
            },
        ] {
            h.client.send_input(&event).await.expect("click");
        }
    }
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_page_text_reaches_the_window_in_parts() {
    let text = "é\n".repeat(10_000);
    let page = format!(
        "<!doctype html><body style='margin:0'><textarea style='width:200px;height:100px'>\
             {text}</textarea></body>"
    );
    let (base, srv) = serve_delayed_routes(Arc::new(vec![("/copy", 0, page)])).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/copy")).await;
    let _ = h.client.recv_frame().await.expect("first image");
    h.client.click_at(20, 20).await.expect("click");
    let control = ViewerInputEvent::Modifiers {
        ctrl: true,
        shift: false,
        alt: false,
        meta: false,
    };
    h.client.send_input(&control).await.expect("control key");
    for key in ["a", "c"] {
        let key = key.to_owned();
        let event = ViewerInputEvent::KeyDown { key };
        h.client.send_input(&event).await.expect("key");
    }
    let copied =
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut copied, mut parts) = (String::new(), 0);
            loop {
                let packet = h.client.recv_packet().await.expect("packet");
                if let browsr_present::TcpSidebandPacket::Event(
                    browsr_proto::HostEvent::TextCopied { text, is_last, .. },
                ) = packet
                {
                    copied.push_str(&text);
                    parts += 1;
                    if is_last {
                        break (copied, parts);
                    }
                }
            }
        });
    let (copied, parts) = copied.await.expect("the window gets the text");
    assert!(copied == text, "got {} bytes", copied.len());
    assert_eq!(parts, 3);
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copy_button_reaches_the_clipboard_of_the_window() {
    let page = "<!doctype html><body style='margin:0'>\
             <button style='width:200px;height:100px'>Copy</button><script>\
             const copy = text => navigator.clipboard.writeText(text);\
             copy('without a click').catch(() => {});\
             onclick = () => setTimeout(() => copy('late text'), 50);</script></body>";
    let routes = Arc::new(vec![("/button", 0, page.to_owned())]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/button")).await;
    let _ = h.client.recv_frame().await.expect("first image");
    h.client.click_at(20, 20).await.expect("click");
    let copied = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let packet = h.client.recv_packet().await.expect("packet");
            if let browsr_present::TcpSidebandPacket::Event(browsr_proto::HostEvent::TextCopied {
                text,
                ..
            }) = packet
            {
                break text;
            }
        }
    });
    let copied = copied.await.expect("the window gets the text");
    assert_eq!(copied, "late text");
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_right_click_asks_the_window_for_the_menu_of_the_place() {
    let page = "<!doctype html><body style='margin:0'><a href='/next' \
             style='display:block;height:100px'>Next</a><script>\
             oncontextmenu = e => { if (e.clientX > 100) e.preventDefault(); };</script></body>";
    let routes = Arc::new(vec![("/links", 0, page.to_owned())]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/links")).await;
    let _ = h.client.recv_frame().await.expect("first image");
    // The page shows its own menu for the first press.
    for x in [150, 20] {
        let press = ViewerInputEvent::PointerDown {
            x,
            y: 20,
            button: 2,
        };
        h.client.send_input(&press).await.expect("press");
    }
    let menu = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let packet = h.client.recv_packet().await.expect("packet");
            if let browsr_present::TcpSidebandPacket::Event(
                browsr_proto::HostEvent::PageMenuRequested { menu, .. },
            ) = packet
            {
                break menu;
            }
        }
    });
    let menu = menu.await.expect("the window gets the menu");
    assert_eq!((menu.x, menu.y), (20, 20));
    assert_eq!(menu.link_url, Some(format!("{base}/next")));
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_gets_the_selection_and_a_middle_click_asks_for_it() {
    use browsr_proto::HostEvent;
    let page = "<!doctype html><body style='margin:0'><p style='margin:0;height:50px'>\
             word</p><input style='margin:0;width:200px;height:40px'></body>";
    let routes = Arc::new(vec![("/", 0, page.to_owned())]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&base).await;
    let _ = h.client.recv_frame().await.expect("first image");
    for (y, button) in [(8, 0), (8, 0), (70, 1)] {
        let press = ViewerInputEvent::PointerDown { x: 9, y, button };
        h.client.send_input(&press).await.expect("press");
        let release = ViewerInputEvent::PointerUp { x: 9, y, button };
        h.client.send_input(&release).await.expect("release");
    }
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        let mut selected = None;
        loop {
            let packet = h.client.recv_packet().await.expect("packet");
            match packet {
                browsr_present::TcpSidebandPacket::Event(HostEvent::TextCopied {
                    text,
                    is_last: true,
                    is_selection: true,
                }) => selected = Some(text),
                browsr_present::TcpSidebandPacket::Event(HostEvent::SelectionPasteRequested {
                    tab_id,
                }) => break (selected, tab_id),
                _ => {}
            }
        }
    });
    let found = found.await.expect("the window gets both events");
    assert_eq!(found, (Some("word".to_owned()), 1));
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    h.loop_task.await.expect("join").expect("session");
    srv.abort();
}

/// Serve a page that is one large button of a form. Count the forms that arrive.
async fn serve_form(sent: Arc<std::sync::atomic::AtomicUsize>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let len = stream.read(&mut request).await.unwrap_or(0);
            if request[..len].starts_with(b"POST ") {
                sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let body = "<!doctype html><body style='margin:0'><form method=post>\
                            <button style='width:200px;height:100px'>Buy</button></form>";
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    base
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_asks_before_a_reload_sends_a_form_again() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    async fn wait_for(sent: &AtomicUsize, count: usize) {
        let arrived = tokio::time::timeout(Duration::from_secs(10), async {
            while sent.load(Ordering::SeqCst) != count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        arrived.await.expect("the form arrives");
    }
    let sent = Arc::new(AtomicUsize::new(0));
    let base = serve_form(Arc::clone(&sent)).await;
    let mut h = spawn_live_desktop_harness(&base).await;
    let _ = h.client.recv_frame().await.expect("first image");
    h.client.click_at(20, 20).await.expect("click");
    wait_for(&sent, 1).await;
    // The answer must be the page of the tab before the reload.
    while h._state.get_tab(1).await.expect("tab").document_epoch < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let reload = ShellControlCommand::Reload { tab_id: 1 };
    h.ctrl_tx.send(reload).await.expect("reload");
    let question = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let packet = h.client.recv_packet().await.expect("packet");
            if let browsr_present::TcpSidebandPacket::Event(
                browsr_proto::HostEvent::FormResendNeeded {
                    tab_id,
                    delta,
                    form,
                },
            ) = packet
            {
                break (tab_id, delta, form);
            }
        }
    });
    let (tab_id, delta, form) = question.await.expect("the window gets the question");
    assert_eq!((tab_id, delta), (1, 0));
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    let resend = ShellControlCommand::ResendForm {
        tab_id,
        delta,
        form,
    };
    assert!(crate::desktop_settings::is_allowed_desktop_control_command(
        &resend
    ));
    h.ctrl_tx.send(resend).await.expect("resend");
    wait_for(&sent, 2).await;
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
}

pub(super) async fn serve_delayed_routes(
    routes: Arc<Vec<(&'static str, u64, String)>>,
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
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (delay_ms, body) = routes.iter().find(|(p, _, _)| *p == path).map_or(
                    (0, "<html><body>404</body></html>".to_owned()),
                    |(_, d, b)| (*d, b.clone()),
                );
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_single_set_timeout_delivers_updated_frame_to_viewer() {
    let routes = Arc::new(vec![(
            "/once",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#fff"><div id="box" style="width:160px;height:120px;background:#111;color:#fff">before</div><script>setTimeout(function(){ var b = document.getElementById('box'); b.textContent = 'after'; b.style.background = '#e11'; }, 40);</script></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/once")).await;

    let (m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
    assert_eq!(m1.frame_id, 1);
    let (m2, rgba2) = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
        .await
        .expect("timeout waiting for setTimeout frame")
        .expect("updated frame");
    assert!(m2.frame_id > m1.frame_id);
    assert_ne!(
        rgba1, rgba2,
        "viewer must receive updated pixels from final setTimeout"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_resizes_lay_the_page_out_once_at_the_last_size() {
    let routes = Arc::new(vec![(
            "/size",
            0,
            r#"<!doctype html><html><body><p id="log">start</p><script>addEventListener('resize', function(){ document.getElementById('log').textContent += ' ' + innerWidth + 'x' + innerHeight; });</script></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/size")).await;
    let (first, _) = h.client.recv_frame().await.expect("initial frame");
    assert_eq!((first.width, first.height), (320, 200));

    for (width, height) in [(330, 210), (360, 240), (400, 300)] {
        h.client
            .send_input(&ViewerInputEvent::PageResize {
                width,
                height,
                scale: 1.5,
                window_width: 640,
                window_height: 480,
            })
            .await
            .expect("resize");
    }
    let (second, _) = tokio::time::timeout(Duration::from_secs(3), h.client.recv_frame())
        .await
        .expect("timeout waiting for the resized page")
        .expect("resized frame");
    assert_eq!((second.width, second.height), (600, 450));
    assert_eq!(h._state.commands().page_area().expect("area"), (400, 300));
    let frame_id = h._state.list_snapshots()[0].root_frame_id;

    let mut log = None;
    for _ in 0..100 {
        log = h
            ._state
            .adapter()
            .inner
            .query_selector_text(frame_id, "#log")
            .await
            .expect("query")
            .text;
        if log.as_deref() != Some("start") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(log.as_deref(), Some("start 400x300"));

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_learn_which_tab_is_in_front_and_whether_keys_reach_it() {
    let page = "<!doctype html><p id=log></p><script>\
            const log = t => { document.getElementById('log').textContent += t + ';'; };\
            const state = () => document.visibilityState + ' ' + document.hasFocus();\
            log(state());\
            addEventListener('focus', () => log('focus'));\
            addEventListener('blur', () => log('blur'));\
            document.addEventListener('visibilitychange', () => log(state()));</script>";
    let routes = Arc::new(vec![
        ("/one", 0, page.to_owned()),
        ("/two", 0, page.to_owned()),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/one")).await;
    h.client.recv_frame().await.expect("initial frame");
    let first = h._state.list_snapshots()[0].tab_id;
    let state = Arc::clone(&h._state);
    // The log of the tab `tab_id`, when it reads `expected` within the time limit.
    let logged = async |tab_id: u64, expected: &str| {
        let mut log = String::new();
        for _ in 0..150 {
            let frame_id = state.get_tab(tab_id).await.expect("tab").root_frame_id;
            let inner = &state.adapter().inner;
            let query = inner.query_selector_text(frame_id, "#log").await;
            log = query.expect("query").text.unwrap_or_default();
            if log == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(log, expected, "log of tab {tab_id}");
    };
    logged(first, "visible true;").await;

    for focused in [false, true] {
        let focus = ViewerInputEvent::PageFocus {
            visible: true,
            focused,
        };
        h.client.send_input(&focus).await.expect("focus");
        let expected = ["visible true;blur;", "visible true;blur;focus;"];
        logged(first, expected[usize::from(focused)]).await;
    }

    let url = Some(format!("{base}/two"));
    let create = ShellControlCommand::CreateTab { url };
    h.ctrl_tx.send(create).await.expect("new tab");
    let left = "visible true;blur;focus;blur;hidden false;";
    logged(first, left).await;
    let tabs = state.list_snapshots();
    let second = tabs.iter().map(|tab| tab.tab_id).max().expect("tab");
    assert_ne!(second, first);
    logged(second, "visible true;").await;

    let activate = ShellControlCommand::ActivateTab { tab_id: first };
    h.ctrl_tx.send(activate).await.expect("first tab");
    logged(second, "visible true;blur;hidden false;").await;
    logged(first, &format!("{left}visible true;focus;")).await;

    let covered = ViewerInputEvent::PageFocus {
        visible: false,
        focused: false,
    };
    h.client.send_input(&covered).await.expect("covered");
    logged(
        first,
        &format!("{left}visible true;focus;blur;hidden false;"),
    )
    .await;

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_60s_timer_does_not_poll_in_first_second() {
    let routes = Arc::new(vec![(
            "/long",
            0,
            r#"<!doctype html><html><body><p>wait</p><script>setTimeout(function(){ document.body.textContent = 'late'; }, 60000);</script></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/long")).await;

    let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
    let captures = h.capture_count.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        ticks <= 2,
        "60s timer must run <= 2 turns in first second, got {ticks}"
    );
    assert!(
        captures <= 1,
        "60s timer must capture <= 1 frame in first second, got {captures}"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_idle_page_zero_turns_after_settle() {
    let routes = Arc::new(vec![(
        "/idle",
        0,
        r#"<!doctype html><html><body><p>static idle page</p></body></html>"#.to_owned(),
    )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/idle")).await;

    let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let settled_ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(350)).await;
    let later_ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        settled_ticks, later_ticks,
        "idle page must run 0 turns after settling (settled={settled_ticks}, later={later_ticks})"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}
