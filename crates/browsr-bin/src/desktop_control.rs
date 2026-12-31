//! Desktop shell control dispatch. No command waits for a page.

use std::sync::Arc;

use browsr_app::{AppDispatcher as _, BrowserCommand, CommandContext, DomainEvent};
use browsr_host::{
    ActorContext, BrowserServerState, EngineAdapter, ExecOptions, HistoryNavKind,
    HostAppDispatcher, LiveTabScheduler, SaveAddress,
};
use browsr_proto::{HostEvent, LastTabCloseBehavior, ShellControlCommand, state_snapshot_bounded};

use crate::desktop::DESKTOP_WINDOW_ID;
use crate::desktop_downloads::{self, DesktopDownloads};
use crate::desktop_pages::{PageReport, PageWorkers};
use crate::desktop_permissions;
use crate::desktop_settings::{
    DesktopControlState, DesktopExtraSettings, HOME_URL, NormalizedSetting, apply_bookmark_setting,
    apply_tab_mute, next_sidebar_mode, normalize_setting_for_host, resolve_default_tab_url,
};
use crate::desktop_view_source::{is_view_source_url, resolve_create_tab_url};

/// Borrowed context for handling a single [`ShellControlCommand`] in the desktop host loop.
pub(crate) struct DesktopControlCtx<'a, A: EngineAdapter + 'static> {
    pub(crate) profile_id: &'a str,
    pub(crate) crashes_dir: &'a std::path::Path,
    pub(crate) pages: &'a mut PageWorkers<A>,
    pub(crate) state: &'a Arc<BrowserServerState<A>>,
    pub(crate) scheduler: &'a mut LiveTabScheduler<A>,
    pub(crate) downloads: &'a DesktopDownloads,
    pub(crate) control_state: &'a mut DesktopControlState,
    pub(crate) apply_update_on_restart: &'a mut bool,
}

impl<A: EngineAdapter + 'static> DesktopControlCtx<'_, A> {
    /// Show `tab_id` and load its page when it sleeps.
    pub(crate) async fn show_tab(&mut self, tab_id: u64) {
        load_sleeping_tab(self.state, self.scheduler, tab_id).await;
        self.pages.show(tab_id);
    }

    async fn open_tab(&mut self, url: &str) {
        let opened = self
            .state
            .commands()
            .open_sleeping_tab(DESKTOP_WINDOW_ID, Some(self.profile_id), url)
            .await;
        match opened {
            Ok(tab_id) => self.show_tab(tab_id).await,
            Err(err) => eprintln!("browsr desktop: open tab({url}) failed: {err}"),
        }
    }
}

/// Start the page load of `tab_id` when it has no page and nothing loads it.
pub(crate) async fn load_sleeping_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    scheduler: &mut LiveTabScheduler<A>,
    tab_id: u64,
) {
    let sleeps = state.get_tab(tab_id).await.is_ok_and(|tab| !tab.has_page());
    if sleeps && !scheduler.is_navigating(tab_id) {
        scheduler.spawn_history_navigation(tab_id, HistoryNavKind::Reload);
    }
}

/// Dispatch a privileged desktop control command to downloads, crashes, permissions, or tabs.
pub(crate) async fn handle_desktop_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: DesktopControlCtx<'_, A>,
) {
    if let ShellControlCommand::SaveAddress { tab_id, url } = command {
        let state = Arc::clone(ctx.state);
        // A busy page answers late, and the window does not wait for it.
        tokio::spawn(async move {
            let save = SaveAddress {
                url,
                asks_place: true,
                ..SaveAddress::default()
            };
            let opts = ExecOptions::default();
            let commands = state.commands();
            let saved = commands.save_address(&ActorContext::Human, tab_id, save, &opts);
            if let Err(err) = saved.await {
                eprintln!("browsr desktop: save from tab {tab_id} failed: {err}");
            }
        });
        return;
    }
    if matches!(
        command,
        ShellControlCommand::ToggleSplitPane { .. } | ShellControlCommand::SetSplitRatio { .. }
    ) {
        let tx = ctx.downloads.event_tx.clone();
        apply_control_command(ctx.state, ctx.control_state, Some(&tx), command).await;
        if let Some(tree) = ctx.state.ui_split_tree_for_window(DESKTOP_WINDOW_ID) {
            tree.leaf_tab_ids()
                .into_iter()
                .for_each(|id| ctx.pages.show(id));
        }
        return;
    }
    if let ShellControlCommand::SetDevToolsOpen { open } = command {
        ctx.pages.set_devtools_open(open);
        ctx.state
            .set_ui_devtools_dock(browsr_ui::DevToolsDock::Bottom);
        if open && let Some(tab_id) = ctx.state.active_tab_id(DESKTOP_WINDOW_ID) {
            ctx.pages.show(tab_id);
        }
        return;
    }
    if desktop_downloads::handle_download_control(&command, &ctx.downloads.manager).await {
        return;
    }
    if crate::panic_hook::handle_crash_control(&command, ctx.crashes_dir).await {
        return;
    }
    if desktop_permissions::handle_permission_control(
        &command,
        ctx.profile_id,
        ctx.state.permission_broker(),
        ctx.state.prompt_coordinator(),
    ) {
        return;
    }
    handle_tab_control(command, ctx).await;
}

fn handle_navigation_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_, A>,
) {
    match command {
        ShellControlCommand::Navigate { tab_id, url } => {
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            let state = Arc::clone(ctx.state);
            ctx.scheduler
                .spawn_navigation_future(tab_id, move |cancel| async move {
                    match state
                        .commands()
                        .navigate_cancellable(
                            &ActorContext::Human,
                            tab_id,
                            &url,
                            false,
                            &ExecOptions::default(),
                            cancel,
                        )
                        .await
                    {
                        Ok(nav) => nav,
                        Err(err) => {
                            eprintln!("browsr desktop: navigate({url}) failed: {err}");
                            None
                        }
                    }
                });
        }
        ShellControlCommand::Back { tab_id }
        | ShellControlCommand::Forward { tab_id }
        | ShellControlCommand::Reload { tab_id } => {
            let kind = match command {
                ShellControlCommand::Back { .. } => HistoryNavKind::Back,
                ShellControlCommand::Forward { .. } => HistoryNavKind::Forward,
                _ => HistoryNavKind::Reload,
            };
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            ctx.scheduler.spawn_history_navigation(tab_id, kind);
        }
        ShellControlCommand::ResendForm {
            tab_id,
            delta,
            form,
        } => {
            ctx.scheduler
                .spawn_history_navigation(tab_id, HistoryNavKind::Resend { delta, form });
        }
        _ => {}
    }
}

/// Validate an external URL handoff, allowing only non-empty `http://` and `https://` URLs
/// with a non-empty host and no ASCII control characters or embedded whitespace.
pub(crate) fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(|| {
            format!("OpenExternalUrl only permits http:// and https:// URLs (got `{trimmed}`)")
        })?;
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("OpenExternalUrl URL must not contain whitespace or control bytes".to_owned());
    }
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hp = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    let host = hp
        .strip_prefix('[')
        .map_or_else(|| hp.split(':').next(), |v6| v6.split(']').next())
        .unwrap_or("");
    if host.is_empty() {
        return Err(format!("OpenExternalUrl URL missing host: `{trimmed}`"));
    }
    Ok(trimmed.to_owned())
}

async fn handle_tab_lifecycle_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    ctx: &mut DesktopControlCtx<'_, A>,
) {
    let shown = match command {
        ShellControlCommand::OpenExternalUrl { url, .. } => {
            match validate_external_url(&url) {
                Ok(url) => ctx.open_tab(&url).await,
                Err(err) => eprintln!("browsr desktop: rejected external url: {err}"),
            }
            None
        }
        ShellControlCommand::CreateTab { url } => {
            let url = url
                .filter(|url| !url.trim().is_empty())
                .unwrap_or_else(|| resolve_default_tab_url(&ctx.control_state.settings));
            if is_view_source_url(&url) {
                // The source comes from a page, which can be busy.
                let state = Arc::clone(ctx.state);
                let reports = ctx.pages.report_sender();
                tokio::spawn(async move {
                    let url = resolve_create_tab_url(&state, &url).await;
                    let _ = reports.send(PageReport::OpenTab { url });
                });
            } else {
                ctx.open_tab(&url).await;
            }
            None
        }
        ShellControlCommand::CreateBackgroundTab { url } => {
            let opened = ctx
                .state
                .commands()
                .open_background_tab(DESKTOP_WINDOW_ID, Some(ctx.profile_id), &url)
                .await;
            match opened {
                Ok(tab_id) => load_sleeping_tab(ctx.state, ctx.scheduler, tab_id).await,
                Err(err) => eprintln!("browsr desktop: open tab({url}) failed: {err}"),
            }
            None
        }
        ShellControlCommand::CloseTab { tab_id } => {
            ctx.scheduler.cancel_tab_navigation(tab_id);
            ctx.state
                .prompt_coordinator()
                .cancel_tab(tab_id, Some(&ctx.downloads.event_tx));
            close_tab_with_policy(ctx.state, ctx.control_state, ctx.profile_id, tab_id).await
        }
        ShellControlCommand::ActivateTab { tab_id } => select_tab(ctx.state, tab_id).await,
        ShellControlCommand::SwitchWorkspace {
            workspace_id,
            tab_id,
            ..
        } => {
            apply_switch_workspace(
                ctx.state,
                Some(&ctx.downloads.event_tx),
                &workspace_id,
                tab_id,
                &ExecOptions::default(),
            )
            .await
        }
        _ => None,
    };
    if let Some(tab_id) = shown {
        ctx.show_tab(tab_id).await;
    }
}

/// Make `tab_id` the active tab. Return it when it exists.
async fn select_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Option<u64> {
    let res = state.commands().select_tab(DESKTOP_WINDOW_ID, tab_id).await;
    res.inspect_err(|e| eprintln!("browsr desktop: select tab {tab_id}: {e}"))
        .ok()?;
    Some(tab_id)
}

async fn close_tab_with_policy<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    control_state: &DesktopControlState,
    profile_id: &str,
    tab_id: u64,
) -> Option<u64> {
    let (commands, opts) = (state.commands(), ExecOptions::default());
    let closed = commands
        .remove_tab(&ActorContext::Human, tab_id, &opts)
        .await;
    let next = closed
        .inspect_err(|e| eprintln!("browsr desktop: close tab {tab_id}: {e}"))
        .ok()?
        .next_active_tab_id;
    let page_state = Arc::clone(state);
    tokio::spawn(async move {
        let _ = page_state.adapter().close(tab_id).await.inspect_err(|e| {
            eprintln!("browsr desktop: end page of tab {tab_id}: {e}");
        });
    });
    if let Some(next) = next {
        return select_tab(state, next).await;
    }
    if control_state.settings.last_tab_close_behavior != LastTabCloseBehavior::ShowHomePage {
        return None;
    }
    let opened = commands
        .open_sleeping_tab(DESKTOP_WINDOW_ID, Some(profile_id), HOME_URL)
        .await;
    opened
        .inspect_err(|e| eprintln!("browsr desktop: open start page: {e}"))
        .ok()
}

async fn apply_switch_workspace<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    workspace_id: &str,
    tab_id: Option<u64>,
    opts: &ExecOptions,
) -> Option<u64> {
    state
        .commands()
        .switch_workspace(&ActorContext::Human, workspace_id, opts)
        .inspect_err(|e| eprintln!("browsr desktop: switch_workspace({workspace_id}): {e}"))
        .ok()?;
    if let Some(payload) = state
        .build_state_snapshot("state://browser/workspaces")
        .await
    {
        emit_state_snapshot(
            state,
            event_tx,
            "state://browser/workspaces",
            state.revision(),
            payload,
        );
    }
    select_tab(state, tab_id?).await
}

async fn emit_receipt_events<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    events: Vec<DomainEvent>,
) {
    for ev in events {
        if let DomainEvent::StateChanged {
            uri,
            revision,
            snapshot_json,
        } = ev
        {
            emit_state_snapshot(state, event_tx, uri, revision, snapshot_json);
        }
    }
}

async fn commit_host_setting<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    control_state: &mut DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    key: &str,
    value: serde_json::Value,
) {
    let disp = HostAppDispatcher::new(Arc::clone(state));
    let cmd = BrowserCommand::SetSetting {
        key: key.to_owned(),
        value,
    };
    match disp.execute(cmd, CommandContext::human()).await {
        Ok(r) => {
            control_state.refresh_from_host(state);
            emit_receipt_events(state, event_tx, r.events).await;
        }
        Err(err) => eprintln!("browsr desktop: SetSetting({key}) failed: {err}"),
    }
}

async fn apply_settings_update<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    control_state: &mut DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    key: &str,
    value: &str,
) {
    let normalized = match normalize_setting_for_host(key, value) {
        Ok(setting) => setting,
        Err(err) => {
            eprintln!("browsr desktop: SettingsUpdate({key}={value}) invalid: {err}");
            return;
        }
    };
    match normalized {
        NormalizedSetting::HostCommand { key, value } => {
            commit_host_setting(state, control_state, event_tx, &key, value).await;
        }
        NormalizedSetting::ToggleExtraBool(key) => {
            let cur = state
                .commands()
                .get_settings()
                .ok()
                .and_then(|s| s.extra.get(key).and_then(serde_json::Value::as_bool))
                .unwrap_or(false);
            commit_host_setting(state, control_state, event_tx, key, (!cur).into()).await;
        }
        NormalizedSetting::ToggleSidebarMode => {
            let extra = DesktopExtraSettings::from_host_state(state);
            let next = next_sidebar_mode(&extra.sidebar_mode).to_owned();
            commit_host_setting(state, control_state, event_tx, "sidebar_mode", next.into()).await;
        }
        NormalizedSetting::TabMute(val) => apply_tab_mute(state, DESKTOP_WINDOW_ID, val).await,
        NormalizedSetting::Bookmark { add, value } => {
            apply_bookmark_setting(state, add, &value);
            let rev = state.next_rev();
            let payload = state
                .build_state_snapshot("state://browser/bookmarks")
                .await
                .unwrap_or_else(|| r#"{"bookmarks":[],"total_count":0}"#.to_owned());
            emit_state_snapshot(state, event_tx, "state://browser/bookmarks", rev, payload);
        }
    }
}

fn emit_state_snapshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    uri: &str,
    rev: u64,
    payload: String,
) {
    let snapshot = state_snapshot_bounded(uri.to_owned(), rev, payload);
    if let Some(tx) = event_tx {
        let _ = tx.try_send(snapshot);
    } else {
        state.notify_state_changed(uri, rev);
    }
}

async fn apply_agent_action<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    tab_id: u64,
    action: &str,
) {
    let res = state
        .mutate_tab(tab_id, |tab| match action {
            "takeover" | "pause" => {
                let g = tab.arbiter.request_human_control();
                tab.arbiter.finish_takeover();
                Some(g)
            }
            "resume" => Some(tab.arbiter.release_human_control(true)),
            "disconnect" => {
                tab.arbiter.detach();
                tab.surface_token = None;
                Some(tab.arbiter.control_generation())
            }
            _ => None,
        })
        .await;
    match res {
        Ok(Some(next_gen)) => {
            let state = Arc::clone(state);
            tokio::spawn(async move {
                if let Err(e) = state.adapter().push_control_generation(next_gen).await {
                    eprintln!("browsr desktop: push_control_generation({next_gen}): {e}");
                }
            });
        }
        Ok(None) => eprintln!("browsr desktop: unsupported AgentControl action `{action}`"),
        Err(e) => eprintln!("browsr desktop: agent control `{action}` tab {tab_id}: {e}"),
    }
}

#[cfg(feature = "sync")]
fn apply_sync_configure<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    enabled: bool,
    backend: &str,
    endpoint: Option<&str>,
    token_ref: Option<&str>,
    allow_loopback_http: bool,
) {
    let res = state.subsystems().configure_sync(
        enabled,
        backend,
        endpoint,
        token_ref,
        allow_loopback_http,
    );
    match res {
        Ok(status) => {
            state.notify_state_changed("state://browser/sync", state.next_rev());
            if enabled && !status.configured {
                eprintln!("browsr desktop: SyncConfigure({backend}): sync engine not configured");
            }
        }
        Err(err) => eprintln!("browsr desktop: SyncConfigure({backend}) failed: {err}"),
    }
}

#[cfg(not(feature = "sync"))]
fn apply_sync_configure<A: EngineAdapter + 'static>(
    _: &BrowserServerState<A>,
    _: bool,
    _: &str,
    _: Option<&str>,
    _: Option<&str>,
    _: bool,
) {
    eprintln!("browsr desktop: SyncConfigure ignored (sync feature disabled at build time)");
}

#[cfg(feature = "sync")]
fn apply_sync_trigger<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) {
    if let Err(err) = state.subsystems().sync_push() {
        eprintln!("browsr desktop: SyncTrigger push: {err}");
    }
    if let Err(err) = state.subsystems().sync_pull() {
        eprintln!("browsr desktop: SyncTrigger pull: {err}");
    }
    state.notify_state_changed("state://browser/sync", state.next_rev());
}

#[cfg(not(feature = "sync"))]
fn apply_sync_trigger<A: EngineAdapter + 'static>(_: &BrowserServerState<A>) {
    eprintln!("browsr desktop: SyncTrigger ignored (sync feature disabled at build time)");
}

async fn run_app_cmd<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    cmd: BrowserCommand,
) {
    match HostAppDispatcher::new(Arc::clone(state))
        .execute(cmd, CommandContext::human())
        .await
    {
        Ok(r) => emit_receipt_events(state, event_tx, r.events).await,
        Err(err) => eprintln!("browsr desktop: command failed: {err}"),
    }
}

async fn apply_control_command<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    control_state: &mut DesktopControlState,
    event_tx: Option<&tokio::sync::mpsc::Sender<HostEvent>>,
    command: ShellControlCommand,
) {
    let app_cmd = match command {
        ShellControlCommand::SetZoom {
            tab_id,
            delta_milli,
        } => Some(BrowserCommand::SetTabZoom {
            tab_id,
            delta_milli,
        }),
        ShellControlCommand::ResetZoom { tab_id } => Some(BrowserCommand::ResetTabZoom { tab_id }),
        ShellControlCommand::ToggleSplitPane { window_id } => {
            Some(BrowserCommand::ToggleSplitPane { window_id })
        }
        ShellControlCommand::SetSplitRatio {
            window_id,
            ratio_milli,
        } => Some(BrowserCommand::SetSplitRatio {
            window_id,
            ratio_milli,
        }),
        ShellControlCommand::ExtensionSetEnabled { id, enabled } => {
            Some(BrowserCommand::ExtensionSetEnabled { id, enabled })
        }
        other => {
            match other {
                ShellControlCommand::TakeOver { tab_id } => {
                    apply_agent_action(state, tab_id, "takeover").await
                }
                ShellControlCommand::ResumeAgent { tab_id } => {
                    apply_agent_action(state, tab_id, "resume").await
                }
                ShellControlCommand::AgentControl { action } => {
                    match state.active_tab_id(DESKTOP_WINDOW_ID) {
                        Some(id) => apply_agent_action(state, id, &action).await,
                        None => {
                            eprintln!("browsr desktop: AgentControl({action}) with no active tab")
                        }
                    }
                }
                ShellControlCommand::SettingsUpdate { key, value } => {
                    apply_settings_update(state, control_state, event_tx, &key, &value).await
                }
                ShellControlCommand::SyncConfigure {
                    enabled,
                    backend,
                    endpoint,
                    token_ref,
                    allow_loopback_http,
                } => apply_sync_configure(
                    state,
                    enabled,
                    &backend,
                    endpoint.as_deref(),
                    token_ref.as_deref(),
                    allow_loopback_http,
                ),
                ShellControlCommand::SyncTrigger => apply_sync_trigger(state),
                rest => eprintln!(
                    "browsr desktop: unhandled control command {}",
                    rest.kind_name()
                ),
            }
            None
        }
    };
    if let Some(cmd) = app_cmd {
        run_app_cmd(state, event_tx, cmd).await;
    }
}

async fn handle_tab_control<A: EngineAdapter + 'static>(
    command: ShellControlCommand,
    mut ctx: DesktopControlCtx<'_, A>,
) {
    match &command {
        ShellControlCommand::Navigate { .. }
        | ShellControlCommand::Back { .. }
        | ShellControlCommand::Forward { .. }
        | ShellControlCommand::Reload { .. }
        | ShellControlCommand::ResendForm { .. } => handle_navigation_control(command, &mut ctx),
        ShellControlCommand::OpenExternalUrl { .. }
        | ShellControlCommand::CreateTab { .. }
        | ShellControlCommand::CreateBackgroundTab { .. }
        | ShellControlCommand::CloseTab { .. }
        | ShellControlCommand::ActivateTab { .. }
        | ShellControlCommand::SwitchWorkspace { .. } => {
            handle_tab_lifecycle_control(command, &mut ctx).await;
        }
        ShellControlCommand::ApplyUpdateOnRestart => *ctx.apply_update_on_restart = true,
        _ => {
            apply_control_command(
                ctx.state,
                ctx.control_state,
                Some(&ctx.downloads.event_tx),
                command,
            )
            .await;
        }
    }
}

#[cfg(test)]
#[path = "desktop_control_tests.rs"]
mod tests;
