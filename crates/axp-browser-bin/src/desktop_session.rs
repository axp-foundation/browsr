//! Desktop session startup and renderer crash handling.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axp_browser_host::{ActorContext, BrowserServerState, CrashStore, EngineAdapter, ExecOptions};
use axp_browser_proto::{CrashKind, CrashReport, HostEvent, sanitize_report_url};
use tokio::task::JoinHandle;

use crate::desktop::{DESKTOP_WINDOW_ID, active_tab_frame};
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_settings::{DesktopExtraSettings, load_extra_settings};
use crate::desktop_transport::DesktopTransportConfig;
use crate::page_engine::{PageEngine, PageEngineOptions, StartedPageEngine, start_page_engine};

const DESKTOP_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const CRASH_COOLDOWN: Duration = Duration::from_secs(60);
const CONTINUE_SESSION: &str = "continue_session";
const PAGE_CLOSE_GRACE: Duration = Duration::from_millis(150);
const RENDERER_SHUTDOWN_GRACE: Duration = Duration::from_millis(150);

/// Inputs of one desktop host session.
pub(crate) struct DesktopSessionConfig {
    /// Transport between the host and the window process.
    pub(crate) transport: DesktopTransportConfig,
    /// Browser data directory that holds profiles, settings and crash reports.
    pub(crate) data_dir: PathBuf,
    /// Profile of the first window.
    pub(crate) profile_id: String,
    /// URL of the first tab.
    pub(crate) target_url: String,
    /// The user named `target_url`, so it always opens in a new tab.
    pub(crate) explicit_url: bool,
    /// Viewport width in pixels.
    pub(crate) width: u32,
    /// Viewport height in pixels.
    pub(crate) height: u32,
    /// Permit pages on loopback and private addresses.
    pub(crate) allow_loopback: bool,
    /// Accept a weaker sandbox when the OS lacks a required layer.
    pub(crate) allow_degraded_sandbox: bool,
}

/// Browser host state of a started desktop session.
pub(crate) struct DesktopSession {
    pub(crate) state: Arc<BrowserServerState<PageEngine>>,
    pub(crate) renderer: RendererWatch,
    pub(crate) profile_dir: Option<PathBuf>,
    pub(crate) downloads: DesktopDownloads,
    pub(crate) crashes: CrashLog,
}

/// Start the page engine and open the first tab.
pub(crate) async fn start_desktop_session(
    config: &DesktopSessionConfig,
) -> Result<DesktopSession, String> {
    let (layout, settings) =
        desktop_downloads::load_desktop_profile_and_settings(&config.data_dir, &config.profile_id);
    let registry = desktop_downloads::open_desktop_profile_registry(
        &config.data_dir,
        layout.as_ref(),
        &config.profile_id,
    )?;
    let StartedPageEngine {
        engine,
        sandbox_report,
        renderer_task,
    } = start_page_engine(
        DESKTOP_BUILD_ID,
        Arc::clone(&registry),
        PageEngineOptions {
            allow_loopback: config.allow_loopback,
            allow_degraded_sandbox: config.allow_degraded_sandbox,
            ..PageEngineOptions::default()
        },
    )
    .await?;
    let mut renderer = match renderer_task {
        Some(task) => RendererWatch::Task(Some(task)),
        None => RendererWatch::for_engine(&engine)?,
    };
    let profile_dir = layout.map(|layout| layout.profile_dir);
    let opened = open_first_tab(
        config,
        engine,
        registry,
        sandbox_report,
        profile_dir.as_deref(),
    );
    let (state, downloads) = match opened.await {
        Ok(opened) => opened,
        Err(err) => {
            renderer.shutdown().await;
            return Err(err);
        }
    };
    let crashes = CrashLog::new(crate::panic_hook::default_crashes_dir(Some(
        &config.data_dir,
    )));
    crate::panic_hook::forward_persisted_crashes(crashes.dir(), &downloads.event_tx).await;
    let _ = desktop_downloads::spawn_desktop_update_checker(
        &settings,
        profile_dir.as_deref(),
        downloads.event_tx.clone(),
    );
    Ok(DesktopSession {
        state,
        renderer,
        profile_dir,
        downloads,
        crashes,
    })
}

async fn open_first_tab(
    config: &DesktopSessionConfig,
    engine: Arc<PageEngine>,
    registry: Arc<axp_browser_host::ProfileRegistry>,
    sandbox_report: Option<axp_browser_sandbox::SandboxReport>,
    profile_dir: Option<&Path>,
) -> Result<(Arc<BrowserServerState<PageEngine>>, DesktopDownloads), String> {
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    let mut options = desktop_downloads::build_desktop_options(
        profile_dir,
        &config.profile_id,
        config.allow_loopback,
        &event_tx,
    );
    options.profile_registry = Some(registry);
    options.sandbox_report = sandbox_report;
    let state =
        Arc::new(BrowserServerState::with_options(engine, options).map_err(|err| err.to_string())?);
    state.set_measured_viewport(config.width, config.height, true);
    state
        .commands()
        .fit_page_area_to_window()
        .await
        .map_err(|err| err.to_string())?;
    let extra = profile_dir.map(load_extra_settings).unwrap_or_default();
    let first = if config.explicit_url {
        FirstTab::New
    } else if extra.open_on_startup == CONTINUE_SESSION {
        FirstTab::LastActive
    } else {
        FirstTab::StartPage
    };
    show_first_tab(&state, &config.profile_id, &config.target_url, first).await?;
    let downloads = desktop_downloads::create_host_backed_downloads_with_events(
        state.download_manager(),
        config.allow_loopback,
        event_tx,
        event_rx,
    )?;
    Ok((state, downloads))
}

/// Page that a starting session shows first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstTab {
    /// The start page in a new tab.
    New,
    /// The start page, in a saved tab when one already has it.
    StartPage,
    /// The tab that was active when the previous session ended.
    LastActive,
}

/// Show the first page of a session.
///
/// Reusing a saved tab keeps restarts from adding one more start page each time.
async fn show_first_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    profile_id: &str,
    start_url: &str,
    first: FirstTab,
) -> Result<(), String> {
    let commands = state.commands();
    let tabs = commands.list_tabs(Some(profile_id)).await;
    let saved = tabs.into_iter().find(|tab| match first {
        FirstTab::New => false,
        FirstTab::StartPage => tab.url == start_url,
        FirstTab::LastActive => tab.active,
    });
    let human = ActorContext::Human;
    let opts = ExecOptions::default();
    if let Some(tab) = saved {
        match commands
            .activate_tab(&human, DESKTOP_WINDOW_ID, tab.tab_id, &opts)
            .await
        {
            Ok(_) => return Ok(()),
            Err(err) => eprintln!("axp-browser desktop: saved tab did not load: {err}"),
        }
    }
    commands
        .create_tab(
            &human,
            DESKTOP_WINDOW_ID,
            Some(profile_id),
            start_url,
            &opts,
        )
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Close the pages of an ending session and forget the tabs that the next one does not restore.
pub(crate) async fn end_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    extra: &DesktopExtraSettings,
) {
    let keep_all = extra.open_on_startup == CONTINUE_SESSION;
    let tabs = state.list_snapshots();
    for tab in &tabs {
        let pinned = state.get_tab(tab.tab_id).await.is_ok_and(|t| t.pinned);
        if !keep_all && !(pinned && extra.restore_pinned_tabs) {
            state.remove_tab(tab.tab_id).await;
        }
    }
    let _ = tokio::time::timeout(PAGE_CLOSE_GRACE, async {
        for tab in &tabs {
            let _ = state.adapter().close(tab.tab_id).await;
        }
    })
    .await;
}

/// Renderer that ended without a request from the host.
#[derive(Debug)]
pub(crate) struct RendererFailure {
    /// Tab that lost its page. `None` when every tab lost its page.
    tab_id: Option<u64>,
    kind: CrashKind,
    message: &'static str,
}

/// Source of renderer failures for the desktop session loop.
pub(crate) enum RendererWatch {
    /// One renderer task inside the host process serves every tab.
    #[cfg_attr(all(unix, not(test)), allow(dead_code))]
    Task(Option<JoinHandle<()>>),
    /// Child processes serve the tabs. A crash affects only the tabs of that process.
    #[cfg(unix)]
    Processes {
        failures: tokio::sync::mpsc::Receiver<RendererFailure>,
        monitor: JoinHandle<()>,
    },
}

impl RendererWatch {
    /// Watch the child processes of `engine`.
    #[cfg(unix)]
    fn for_engine(engine: &Arc<PageEngine>) -> Result<Self, String> {
        use tokio::signal::unix::{SignalKind, signal};

        let mut child_exits = signal(SignalKind::child())
            .map_err(|err| format!("failed to watch renderer processes: {err}"))?;
        let engine = Arc::downgrade(engine);
        let (failure_tx, failures) = tokio::sync::mpsc::channel(16);
        let monitor = tokio::spawn(async move {
            while child_exits.recv().await.is_some() {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                for crash in engine.take_crashed_frames().await {
                    let status = crash.exit_status;
                    let failure = RendererFailure {
                        tab_id: Some(crash.tab_id),
                        kind: CrashKind::RendererExit {
                            exit_code: status.and_then(|status| status.exit_code),
                            signal: status.and_then(|status| status.signal),
                        },
                        message: "renderer process ended unexpectedly",
                    };
                    if failure_tx.send(failure).await.is_err() {
                        return;
                    }
                }
            }
        });
        Ok(Self::Processes { failures, monitor })
    }

    #[cfg(not(unix))]
    fn for_engine(_engine: &Arc<PageEngine>) -> Result<Self, String> {
        Err("page engine started without a renderer task".to_owned())
    }

    /// Wait for the next renderer failure. Cancelling the wait loses no failure.
    pub(crate) async fn next_failure(&mut self) -> RendererFailure {
        match self {
            Self::Task(slot) => {
                let Some(task) = slot.as_mut() else {
                    return std::future::pending().await;
                };
                let result = task.await;
                *slot = None;
                task_failure(&result)
            }
            #[cfg(unix)]
            Self::Processes { failures, .. } => match failures.recv().await {
                Some(failure) => failure,
                None => std::future::pending().await,
            },
        }
    }

    /// Stop the renderer task or the process monitor.
    pub(crate) async fn shutdown(&mut self) {
        match self {
            Self::Task(slot) => {
                if let Some(mut task) = slot.take()
                    && tokio::time::timeout(RENDERER_SHUTDOWN_GRACE, &mut task)
                        .await
                        .is_err()
                {
                    task.abort();
                    let _ = task.await;
                }
            }
            #[cfg(unix)]
            Self::Processes { monitor, .. } => monitor.abort(),
        }
    }
}

fn task_failure(result: &Result<(), tokio::task::JoinError>) -> RendererFailure {
    let exited = |exit_code| CrashKind::RendererExit {
        exit_code,
        signal: None,
    };
    let (kind, message) = match result {
        Err(err) if err.is_panic() => (CrashKind::RendererTaskPanic, "renderer task panicked"),
        Err(_) => (exited(None), "renderer task cancelled"),
        Ok(()) => (exited(Some(0)), "renderer task exited"),
    };
    RendererFailure {
        tab_id: None,
        kind,
        message,
    }
}

/// Crash reports of one desktop session.
#[derive(Debug)]
pub(crate) struct CrashLog {
    dir: PathBuf,
    by_tab: HashMap<u64, (u64, Instant)>,
}

impl CrashLog {
    /// Store reports in `dir`.
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            by_tab: HashMap::new(),
        }
    }

    /// Directory of the stored reports.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    fn record(&mut self, failure: RendererFailure, tab_id: u64, url: Option<&str>) -> HostEvent {
        let now = Instant::now();
        let (previous_count, previous_at) = match self.by_tab.get(&tab_id) {
            Some(&(count, at)) => (count, Some(at)),
            None => (0, None),
        };
        let crash_count = previous_count.saturating_add(1);
        self.by_tab.insert(tab_id, (crash_count, now));
        let can_auto_restart =
            previous_at.is_none_or(|at| now.duration_since(at) >= CRASH_COOLDOWN);
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            });
        let report_id = format!("renderer-{timestamp_ms}-{tab_id}-{crash_count}");
        let report = CrashReport {
            report_id: report_id.clone(),
            timestamp_ms,
            kind: failure.kind,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            message: failure.message.to_owned(),
            renderer_slot: Some(tab_id),
            sanitized_url: url.and_then(sanitize_report_url),
        };
        if let Err(err) = CrashStore::new(self.dir.clone()).write(&report) {
            eprintln!("axp-browser desktop: crash report write failed: {err}");
        }
        HostEvent::RendererCrashed {
            tab_id,
            report_id,
            crash_count,
            can_auto_restart,
        }
    }

    /// Store a report for `failure` and return the event for the window.
    ///
    /// The second value is `true` when no tab can continue, so the session must end.
    pub(crate) async fn report<A: EngineAdapter + 'static>(
        &mut self,
        state: &BrowserServerState<A>,
        failure: RendererFailure,
    ) -> (HostEvent, bool) {
        let session_lost = failure.tab_id.is_none();
        let (tab_id, url) = match failure.tab_id {
            Some(tab_id) => (tab_id, state.get_tab(tab_id).await.ok().map(|tab| tab.url)),
            None => match active_tab_frame(state).await {
                Some((tab_id, _, url)) => (tab_id, Some(url)),
                None => (0, None),
            },
        };
        let event = self.record(failure, tab_id, url.as_deref());
        (event, session_lost)
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_host::{BrowserServerOptions, BrowserStore, InProcessTestAdapter};

    use super::*;

    const START: &str = "https://start.test/";

    fn session_on(store: &Arc<BrowserStore>) -> BrowserServerState<InProcessTestAdapter> {
        BrowserServerState::with_options(
            Arc::new(InProcessTestAdapter::new()),
            BrowserServerOptions {
                durable_store: Some(Arc::clone(store)),
                ..BrowserServerOptions::insecure_for_tests()
            },
        )
        .expect("host state")
    }

    async fn active_url(state: &BrowserServerState<InProcessTestAdapter>) -> String {
        active_tab_frame(state).await.expect("active tab").2
    }

    #[tokio::test]
    async fn restarts_do_not_pile_up_start_pages() {
        let store = Arc::new(BrowserStore::in_memory().expect("store"));
        for _ in 0..3 {
            let state = session_on(&store);
            show_first_tab(&state, "default", START, FirstTab::StartPage)
                .await
                .expect("first tab");
            assert_eq!(active_url(&state).await, START);
        }
        assert_eq!(store.list_tabs().expect("tabs").len(), 1);

        let state = session_on(&store);
        show_first_tab(&state, "default", START, FirstTab::New)
            .await
            .expect("first tab");
        assert_eq!(store.list_tabs().expect("tabs").len(), 2);
    }

    #[tokio::test]
    async fn ending_a_session_keeps_the_tabs_that_the_settings_name() {
        for (startup, restore_pins, kept) in [
            ("new_tab", true, vec!["https://pin.test/"]),
            ("new_tab", false, vec![]),
            (
                CONTINUE_SESSION,
                false,
                vec!["https://a.test/", "https://pin.test/", "https://b.test/"],
            ),
        ] {
            let store = Arc::new(BrowserStore::in_memory().expect("store"));
            let state = session_on(&store);
            let human = ActorContext::Human;
            let opts = ExecOptions::default();
            let mut ids = Vec::new();
            for url in ["https://a.test/", "https://pin.test/", "https://b.test/"] {
                let tab = state
                    .commands()
                    .create_tab(&human, DESKTOP_WINDOW_ID, None, url, &opts)
                    .await
                    .expect("tab");
                ids.push(tab.tab_id);
            }
            state
                .commands()
                .set_tab_pinned(&human, ids[1], true, &opts)
                .await
                .expect("pin");
            state
                .commands()
                .activate_tab(&human, DESKTOP_WINDOW_ID, ids[0], &opts)
                .await
                .expect("activate");
            let extra = DesktopExtraSettings {
                open_on_startup: startup.to_owned(),
                restore_pinned_tabs: restore_pins,
                ..DesktopExtraSettings::default()
            };
            end_tabs(&state, &extra).await;

            let saved: Vec<String> = store
                .list_tabs()
                .expect("tabs")
                .into_iter()
                .map(|tab| tab.url)
                .collect();
            assert_eq!(saved, kept, "{startup} {restore_pins}");
            if startup == CONTINUE_SESSION {
                let next = session_on(&store);
                show_first_tab(&next, "default", START, FirstTab::LastActive)
                    .await
                    .expect("first tab");
                assert_eq!(active_url(&next).await, "https://a.test/");
                assert_eq!(store.list_tabs().expect("tabs").len(), 3);
            }
        }
    }

    fn exit_failure() -> RendererFailure {
        RendererFailure {
            tab_id: Some(7),
            kind: CrashKind::RendererExit {
                exit_code: None,
                signal: Some(9),
            },
            message: "renderer process ended unexpectedly",
        }
    }

    #[test]
    fn crash_log_counts_each_tab_separately_and_stores_reports() {
        let dir = std::env::temp_dir().join(format!("axp-crash-log-{}", std::process::id()));
        let mut log = CrashLog::new(dir.clone());
        let mut seen = Vec::new();
        for (index, tab_id) in [7, 7, 8].into_iter().enumerate() {
            let url = format!("https://example.com/{index}?token=1");
            let HostEvent::RendererCrashed {
                crash_count,
                can_auto_restart,
                ..
            } = log.record(exit_failure(), tab_id, Some(&url))
            else {
                panic!("expected a crash event");
            };
            seen.push((tab_id, crash_count, can_auto_restart));
        }
        let reports = CrashStore::new(dir.clone()).list().expect("list reports");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(seen, [(7, 1, true), (7, 2, false), (8, 1, true)]);
        assert_eq!(reports.len(), 3);
        assert!(reports.iter().all(|report| {
            !report
                .sanitized_url
                .as_deref()
                .unwrap_or_default()
                .contains("token")
        }));
    }
}
