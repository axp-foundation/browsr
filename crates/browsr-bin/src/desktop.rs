//! Live desktop shell launcher pairing an optional host sideband with `browsr-shell`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use browsr_host::{
    BrowserServerState, EngineAdapter, LiveBgEvent, LiveTabScheduler, TabFrameUpdate,
};
use browsr_present::{ViewerInputEvent, validate_canvas_budget};
use browsr_proto::{HostEvent, ShellControlCommand, state_snapshot_bounded};
use browsr_shell::{ShellLaunchConfig, run_desktop_shell};

use crate::desktop_control::{DesktopControlCtx, handle_desktop_control, load_sleeping_tab};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_page_area::{PageArea, WindowPageSize};
use crate::desktop_pages::{PageReport, PageWorkers, ViewerInput};
use crate::desktop_session::{
    CrashLog, DesktopSessionConfig, RendererWatch, end_tabs, start_desktop_session,
};
use crate::desktop_settings::{
    DesktopControlState, DesktopExtraSettings, PageTitle, enrich_tabs_snapshot_json,
    resolve_default_tab_url,
};
use crate::desktop_transport::{
    BoundSidebandListener, DesktopLaunchEndpoints, DesktopSidebandSession, DesktopTransportConfig,
    bind_desktop_endpoints, spawn_control_accept_task,
};

pub(crate) const DESKTOP_WINDOW_ID: u64 = 1;

const TABS_URI: &str = "state://browser/tabs";

/// Run the `browsr desktop` command.
pub fn run_desktop(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
) -> ExitCode {
    run_desktop_with_transport_override(
        profile,
        url,
        width,
        height,
        allow_loopback,
        allow_degraded_sandbox,
        None,
    )
}

pub(crate) fn run_desktop_with_transport_override(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    transport_override: Option<String>,
) -> ExitCode {
    crate::panic_hook::install_host_panic_hook(crate::panic_hook::default_crashes_dir(None));
    let transport = match DesktopTransportConfig::resolve(transport_override.as_deref()) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("browsr desktop: {err}");
            return ExitCode::from(2);
        }
    };
    run_desktop_with_transport(
        profile,
        url,
        width,
        height,
        allow_loopback,
        allow_degraded_sandbox,
        transport,
    )
}

struct HostSessionGuard {
    dir: Option<PathBuf>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for HostSessionGuard {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn run_desktop_with_transport(
    profile: String,
    url: Option<String>,
    width: u32,
    height: u32,
    allow_loopback: bool,
    allow_degraded_sandbox: bool,
    transport: DesktopTransportConfig,
) -> ExitCode {
    let _ = browsr_ipc::set_current_process_app_user_model_id("org.mlrust.browsr");
    if let Err(err) = validate_canvas_budget(width, height) {
        eprintln!("browsr desktop: {err}");
        return ExitCode::from(2);
    }

    let browser_dir = desktop_downloads::default_desktop_data_dir();
    let (layout, settings) =
        desktop_downloads::load_desktop_profile_and_settings(&browser_dir, &profile);
    let data_dir = layout.map(|layout| layout.profile_dir);
    let explicit_url = url.is_some();
    let target_url = url.unwrap_or_else(|| resolve_default_tab_url(&settings));
    let initial_handoff_url = explicit_url.then_some(target_url.as_str());
    let (_instance_guard, url_dispatcher) =
        match crate::desktop_handoff::init_single_instance_and_macos_events(
            &profile,
            data_dir.as_deref(),
            initial_handoff_url,
        ) {
            Ok(crate::desktop_handoff::DesktopInstanceState::HandedOff) => {
                return ExitCode::SUCCESS;
            }
            Ok(crate::desktop_handoff::DesktopInstanceState::Primary { _guard, dispatcher }) => {
                (Some(_guard), Some(dispatcher))
            }
            Err(err) => {
                eprintln!("browsr desktop: single-instance init warning: {err}");
                (None, None)
            }
        };

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<DesktopLaunchEndpoints, String>>();
    let session = DesktopSessionConfig {
        transport,
        data_dir: browser_dir,
        profile_id: profile.clone(),
        target_url: target_url.clone(),
        explicit_url,
        width,
        height,
        allow_loopback,
        allow_degraded_sandbox,
    };

    let thread = match std::thread::Builder::new()
        .name("axp-desktop-host".to_owned())
        .spawn(move || run_host_thread(session, shutdown_rx, ready_tx))
    {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("browsr desktop: failed to spawn host thread: {err}");
            return ExitCode::FAILURE;
        }
    };

    let endpoints = match ready_rx.recv() {
        Ok(Ok(ep)) => ep,
        Ok(Err(err)) => {
            let _ = thread.join();
            eprintln!("browsr desktop: host startup failed: {err}");
            return ExitCode::FAILURE;
        }
        Err(_) => {
            let _ = thread.join();
            eprintln!("browsr desktop: host thread exited before ready");
            return ExitCode::FAILURE;
        }
    };

    let _guard = HostSessionGuard {
        dir: endpoints.temp_dir.clone(),
        shutdown_tx,
        thread: Some(thread),
    };
    if let Some(dispatcher) = url_dispatcher {
        dispatcher.arm(&endpoints);
    }

    let config = ShellLaunchConfig {
        profile,
        initial_url: Some(target_url),
        width,
        height,
        sideband_socket: endpoints.sideband_socket,
        sideband_endpoint: endpoints.sideband_endpoint,
        surface_token: Some(endpoints.surface_token),
        control_socket: endpoints.control_socket,
        control_endpoint: endpoints.control_endpoint,
        control_token: Some(endpoints.control_token),
        data_dir,
    };
    match run_desktop_shell(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("desktop shell error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_host_thread(
    config: DesktopSessionConfig,
    shutdown: tokio::sync::watch::Receiver<bool>,
    ready_tx: std::sync::mpsc::Sender<Result<DesktopLaunchEndpoints, String>>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("host runtime init failed: {err}")));
            return;
        }
    };

    let join = runtime.spawn(host_session_loop(config, shutdown, ready_tx));
    match runtime.block_on(join) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => eprintln!("browsr desktop host error: {err}"),
        Err(err) => eprintln!("browsr desktop host panicked: {err}"),
    }
    runtime.shutdown_timeout(Duration::from_millis(200));
}

pub(crate) async fn active_tab_frame<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Option<(u64, u64, String)> {
    let tab_id = state.active_tab_id(DESKTOP_WINDOW_ID)?;
    let tab = state.get_tab(tab_id).await.ok()?;
    Some((tab.tab_id, tab.root_frame_id, tab.url))
}

async fn host_session_loop(
    config: DesktopSessionConfig,
    shutdown: tokio::sync::watch::Receiver<bool>,
    ready_tx: std::sync::mpsc::Sender<Result<DesktopLaunchEndpoints, String>>,
) -> Result<(), String> {
    let bound = bind_desktop_endpoints(config.transport).await;
    let (listener, control_server, endpoints) = match bound {
        Ok(bound) => bound,
        Err(err) => {
            let _ = ready_tx.send(Err(err.clone()));
            return Err(err);
        }
    };
    let surface_token = endpoints.surface_token.clone();
    let mut session = match Box::pin(start_desktop_session(&config)).await {
        Ok(session) => session,
        Err(err) => {
            let _ = ready_tx.send(Err(err.clone()));
            return Err(err);
        }
    };

    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(32);
    let ctrl_task = spawn_control_accept_task(control_server, ctrl_tx);

    let _ = ready_tx.send(Ok(endpoints));

    let res = Box::pin(stream_frames_to_viewer(
        listener,
        ctrl_rx,
        session.downloads,
        session.profile_dir.as_deref(),
        &config.profile_id,
        &surface_token,
        &session.state,
        &mut session.renderer,
        &mut session.crashes,
        config.width,
        config.height,
        shutdown,
    ))
    .await;

    ctrl_task.abort();
    let _ = ctrl_task.await;
    let extra = DesktopExtraSettings::from_host_state(&session.state);
    end_tabs(&session.state, &extra).await;
    drop(session.state);
    session.renderer.shutdown().await;
    res
}

async fn wait_for_shutdown(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    let _ = shutdown.changed().await;
}

async fn accept_viewer(
    listener: BoundSidebandListener,
    surface_token: &str,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<Option<DesktopSidebandSession>, String> {
    if *shutdown.borrow() {
        return Ok(None);
    }
    match listener {
        #[cfg(target_os = "linux")]
        BoundSidebandListener::Unix {
            listener,
            expected_uid,
        } => {
            let stream = tokio::select! {
                biased;
                () = wait_for_shutdown(shutdown) => return Ok(None),
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(err) => return Err(format!("sideband accept failed: {err}")),
                },
            };
            let server = browsr_present::SidebandServer::authenticate_viewer(
                stream,
                surface_token,
                expected_uid,
            )
            .await
            .map_err(|err| format!("sideband viewer auth failed: {err}"))?;
            Ok(Some(DesktopSidebandSession::Unix(server)))
        }
        BoundSidebandListener::Tcp(server) => {
            let session = tokio::select! {
                biased;
                () = wait_for_shutdown(shutdown) => return Ok(None),
                res = server.accept_authenticated(surface_token) => match res {
                    Ok(s) => s,
                    Err(err) => return Err(format!("tcp sideband auth failed: {err}")),
                },
            };
            Ok(Some(DesktopSidebandSession::Tcp(session)))
        }
    }
}

async fn prepare_window_ui<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    width: u32,
    height: u32,
) -> Result<(u32, u32), String> {
    state.set_measured_viewport(width, height, true);
    let page = state.commands().page_area().map_err(|e| e.to_string())?;
    state.set_ui_window_id(DESKTOP_WINDOW_ID);
    let profiles = state.commands().list_profiles().await;
    let rows = profiles.into_iter().map(|p| browsr_ui::ProfileRowInput {
        id: p.profile_id.clone(),
        name: p.profile_id,
    });
    state.set_ui_profile_rows(rows.collect());
    Ok(page)
}

#[allow(clippy::too_many_arguments)]
async fn stream_frames_to_viewer<A: EngineAdapter + 'static>(
    listener: BoundSidebandListener,
    mut ctrl_rx: tokio::sync::mpsc::Receiver<ShellControlCommand>,
    mut downloads: DesktopDownloads,
    profile_dir: Option<&std::path::Path>,
    profile_id: &str,
    surface_token: &str,
    state: &Arc<BrowserServerState<A>>,
    renderer: &mut RendererWatch,
    crashes: &mut CrashLog,
    width: u32,
    height: u32,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let Some(server) = accept_viewer(listener, surface_token, &mut shutdown).await? else {
        return Ok(());
    };

    let page = prepare_window_ui(state, width, height).await?;
    let (reader, writer) = server.into_split();
    let mut input = ViewerInput::start(reader);
    let area = PageArea::new(page);
    let mut session = WindowSession {
        state,
        pages: PageWorkers::new(Arc::clone(state), writer, area.image()),
        scheduler: LiveTabScheduler::new(Arc::clone(state), Some(DESKTOP_WINDOW_ID)),
        area,
        titles: HashMap::new(),
        control_state: DesktopControlState::from_host_state(state, profile_dir),
        profile_id,
        apply_update_on_restart: false,
        shown_tab: None,
        form_questions: HashMap::new(),
    };
    let wake = session.scheduler.wake_signal();
    let mut downloads_open = true;
    session.show_first_page().await;

    loop {
        let turn_at = session.scheduler.next_deadline();
        let resize_at = session.area.deadline();
        session.ask_about_form().await?;
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => break,
            failure = renderer.next_failure() => {
                session.report_page_process_failure(crashes, failure).await?;
            }
            event = input.next() => {
                let Some(event) = event else { break; };
                session.handle_input(event);
            }
            report = session.pages.next_report() => {
                if !handle_page_report(&mut session, report, &downloads, crashes).await? {
                    break;
                }
            }
            (show, held) = session.area.finished() => session.finish_resize(show, held).await,
            () = async { match resize_at { Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await, None => std::future::pending().await } } => {
                let held = session.area.run_due(state);
                session.send_input(held);
            }
            event = downloads.event_rx.recv(), if downloads_open => {
                downloads_open = handle_download_event(&mut session, event).await?;
            }
            command = ctrl_rx.recv() => {
                let Some(command) = command else { break; };
                session.handle_command(command, &downloads, crashes).await;
            }
            Some(event) = session.scheduler.recv_bg_event() => {
                session.handle_page_event(event).await?;
            }
            woken = next_turn(turn_at, wake.as_deref()) => session.run_turns(woken).await,
        }
    }
    let apply_update = session.apply_update_on_restart;
    desktop_downloads::apply_pending_update_if_staged(apply_update, profile_dir).await;
    Ok(())
}

async fn handle_download_event<A: EngineAdapter + 'static>(
    session: &mut WindowSession<'_, A>,
    event: Option<HostEvent>,
) -> Result<bool, String> {
    let Some(event) = event else {
        return Ok(false);
    };
    session.forward_event(event).await?;
    Ok(true)
}

async fn handle_page_report<A: EngineAdapter + 'static>(
    session: &mut WindowSession<'_, A>,
    report: PageReport,
    downloads: &DesktopDownloads,
    crashes: &mut CrashLog,
) -> Result<bool, String> {
    if let PageReport::WindowGone(err) = report {
        eprintln!("browsr desktop: window output ended: {err}");
        return Ok(false);
    }
    session.handle_report(report, downloads, crashes).await?;
    Ok(true)
}

/// State of one open window. No method waits for a page.
struct WindowSession<'a, A: EngineAdapter + 'static> {
    state: &'a Arc<BrowserServerState<A>>,
    pages: PageWorkers<A>,
    scheduler: LiveTabScheduler<A>,
    area: PageArea,
    titles: HashMap<u64, PageTitle>,
    control_state: DesktopControlState,
    profile_id: &'a str,
    apply_update_on_restart: bool,
    shown_tab: Option<u64>,
    form_questions: HashMap<u64, HostEvent>,
}

impl<A: EngineAdapter + 'static> WindowSession<'_, A> {
    fn active_tab(&self) -> Option<u64> {
        self.state.active_tab_id(DESKTOP_WINDOW_ID)
    }

    /// Show the active tab when a page changed which one that is.
    fn follow_active_tab(&mut self) {
        let active = self.active_tab();
        if self.shown_tab != active {
            self.shown_tab = active;
            if let Some(tab_id) = active {
                self.pages.show(tab_id);
            }
        }
    }

    fn is_visible_tab(&self, tab_id: u64) -> bool {
        self.visible_tab_ids().contains(&tab_id)
    }

    fn visible_tab_ids(&self) -> Vec<u64> {
        self.state
            .ui_split_tree_for_window(DESKTOP_WINDOW_ID)
            .map_or_else(
                || self.active_tab().into_iter().collect(),
                |t| t.leaf_tab_ids(),
            )
    }

    async fn show_first_page(&mut self) {
        self.shown_tab = self.active_tab();
        self.sync_tabs().await;
        if let Some(id) = self.active_tab() {
            load_sleeping_tab(self.state, &mut self.scheduler, id).await;
        }
        let res = self
            .state
            .sync_window_pane_viewports(DESKTOP_WINDOW_ID)
            .await;
        if let Err(e) = res {
            eprintln!("browsr desktop: sync_window_pane_viewports: {e}");
        }
        for id in self.visible_tab_ids() {
            self.pages.show(id);
        }
    }

    async fn sync_tabs(&mut self) {
        self.scheduler.sync_tabs().await;
        self.pages.retain_open();
        for tab_id in self.visible_tab_ids() {
            if let Ok(tab) = self.state.get_tab(tab_id).await {
                self.scheduler.mark_rendered(tab_id, tab.mutation_seq);
            }
        }
        self.follow_active_tab();
    }

    fn handle_input(&mut self, event: ViewerInputEvent) {
        if let ViewerInputEvent::FocusPane { tab_id } = event {
            let _ = self
                .state
                .set_active_tab_for_window(DESKTOP_WINDOW_ID, tab_id);
            return;
        }
        if let ViewerInputEvent::PageResize {
            width,
            height,
            scale,
            window_width,
            window_height,
        } = event
        {
            self.area.queue(WindowPageSize {
                page: (width, height),
                scale,
                window: (window_width, window_height),
            });
            return;
        }
        if let ViewerInputEvent::PageFocus { visible, focused } = event {
            if let Err(err) = self.state.commands().set_page_focus(visible, focused) {
                eprintln!("browsr desktop: page focus not stored: {err}");
            }
            self.scheduler.follow_page_focus();
        }
        // Input that follows a resize belongs to the resized page.
        let ready = self.area.admit(self.state, event);
        self.send_input(ready);
    }

    fn send_input(&mut self, events: impl IntoIterator<Item = ViewerInputEvent>) {
        let active = self.active_tab();
        for event in events {
            if let ViewerInputEvent::TargetPane { tab_id, event } = event {
                self.pages.input(tab_id, *event);
            } else if let Some(tab_id) = active {
                self.pages.input(tab_id, event);
            }
        }
    }

    async fn finish_resize(&mut self, show: bool, held: Vec<ViewerInputEvent>) {
        if show {
            self.pages.set_image_size(self.area.image());
            self.scheduler.sync_tabs().await;
            for id in self.visible_tab_ids() {
                self.pages.show(id);
            }
        }
        self.send_input(held);
    }

    async fn handle_report(
        &mut self,
        report: PageReport,
        downloads: &DesktopDownloads,
        crashes: &CrashLog,
    ) -> Result<(), String> {
        match report {
            PageReport::InputDone { tab_id } => {
                self.sync_tabs().await;
                self.scheduler.wake_tab(tab_id);
            }
            PageReport::Navigate { tab_id, request } => {
                self.scheduler.spawn_user_navigation(tab_id, request);
            }
            PageReport::Step { tab_id, forward } => {
                let command = if forward {
                    ShellControlCommand::Forward { tab_id }
                } else {
                    ShellControlCommand::Back { tab_id }
                };
                self.handle_command(command, downloads, crashes).await;
            }
            PageReport::Title { tab_id, title } => {
                if self.titles.get(&tab_id) != Some(&title) {
                    self.titles.insert(tab_id, title);
                    self.send_tabs(self.state.revision()).await?;
                }
            }
            PageReport::OpenTab { url } => {
                let command = ShellControlCommand::CreateTab { url: Some(url) };
                self.handle_command(command, downloads, crashes).await;
            }
            PageReport::WindowGone(_) => {}
        }
        Ok(())
    }

    async fn handle_command(
        &mut self,
        command: ShellControlCommand,
        downloads: &DesktopDownloads,
        crashes: &CrashLog,
    ) {
        Box::pin(handle_desktop_control(
            command,
            DesktopControlCtx {
                profile_id: self.profile_id,
                crashes_dir: crashes.dir(),
                pages: &mut self.pages,
                state: self.state,
                scheduler: &mut self.scheduler,
                downloads,
                control_state: &mut self.control_state,
                apply_update_on_restart: &mut self.apply_update_on_restart,
            },
        ))
        .await;
        // The command showed the tab that it selected.
        self.shown_tab = self.active_tab();
        self.sync_tabs().await;
    }

    /// Pass `event` of a page to the window and to the live loop.
    async fn handle_page_event(&mut self, event: LiveBgEvent) -> Result<(), String> {
        if let LiveBgEvent::TextCopied { text } = &event {
            self.pages.copy_text(text).await?;
        }
        self.keep_form_question(&event);
        let updates = Box::pin(self.scheduler.handle_bg_event(event)).await;
        self.show_updates(&updates);
        Ok(())
    }

    /// Keep the question that `event` has for the person.
    fn keep_form_question(&mut self, event: &LiveBgEvent) {
        if let LiveBgEvent::FormResend {
            tab_id,
            delta,
            form,
        } = *event
        {
            self.form_questions.insert(
                tab_id,
                HostEvent::FormResendNeeded {
                    tab_id,
                    delta,
                    form,
                },
            );
        }
    }

    /// Ask the person about the form of the tab in front.
    async fn ask_about_form(&mut self) -> Result<(), String> {
        let question = self
            .active_tab()
            .and_then(|tab_id| self.form_questions.remove(&tab_id));
        match question {
            Some(question) => self.pages.send_event(&question).await,
            None => Ok(()),
        }
    }

    fn show_updates(&mut self, updates: &[TabFrameUpdate]) {
        for update in updates {
            if update.navigated {
                self.form_questions.remove(&update.tab_id);
                self.pages.read_title(update.tab_id);
            }
            if self.is_visible_tab(update.tab_id) {
                self.pages.show(update.tab_id);
            }
        }
        self.follow_active_tab();
    }

    /// Run the due tabs.
    ///
    /// `woken` is `true` when another tab sent something, or a page opened or closed a tab.
    async fn run_turns(&mut self, woken: bool) {
        if woken {
            self.scheduler.sync_tabs().await;
            self.pages.retain_open();
            self.follow_active_tab();
        }
        self.scheduler.start_due_turns().await;
    }

    /// Tell the window about a page process failure. Return an error when the session ends.
    async fn report_page_process_failure(
        &mut self,
        crashes: &mut CrashLog,
        failure: crate::desktop_session::RendererFailure,
    ) -> Result<(), String> {
        let (event, session_lost) = crashes.report(self.state, failure).await;
        let _ = self.pages.send_event(&event).await;
        if session_lost {
            return Err("renderer task terminated unexpectedly".to_owned());
        }
        Ok(())
    }

    async fn forward_event(&mut self, event: HostEvent) -> Result<(), String> {
        let HostEvent::StateChanged { uri, revision } = event else {
            return self.pages.send_event(&event).await;
        };
        if uri == TABS_URI {
            let tabs = self.state.list_snapshots();
            self.titles
                .retain(|tab_id, _| tabs.iter().any(|tab| tab.tab_id == *tab_id));
            for tab in &tabs {
                self.pages.read_title(tab.tab_id);
            }
            return self.send_tabs(revision).await;
        }
        let payload = self.state.build_state_snapshot(&uri).await;
        let event = match payload {
            Some(payload) => state_snapshot_bounded(uri, revision, payload),
            None => HostEvent::StateChanged { uri, revision },
        };
        self.pages.send_event(&event).await
    }

    /// Send the tab list with the titles that the pages reported so far.
    async fn send_tabs(&self, revision: u64) -> Result<(), String> {
        let Some(tabs) = self.state.build_state_snapshot(TABS_URI).await else {
            return Ok(());
        };
        let tabs = enrich_tabs_snapshot_json(self.state, &self.titles, &tabs).await;
        let event = state_snapshot_bounded(TABS_URI.to_owned(), revision, tabs);
        self.pages.send_event(&event).await
    }
}

/// Wait for `deadline` or for `wake`. Return `true` when `wake` came first.
async fn next_turn(
    deadline: Option<std::time::Instant>,
    wake: Option<&tokio::sync::Notify>,
) -> bool {
    let woken = async {
        if let Some(w) = wake {
            w.notified().await
        } else {
            std::future::pending().await
        }
    };
    let sleep = async {
        if let Some(at) = deadline {
            tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await
        } else {
            std::future::pending().await
        }
    };
    tokio::select! {
        () = woken => true,
        () = sleep => false,
    }
}

#[cfg(test)]
#[path = "desktop_tests/mod.rs"]
mod tests;
