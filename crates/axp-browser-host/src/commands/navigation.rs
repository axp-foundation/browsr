//! Authoritative navigation commands (`navigate`, `go_back`, `go_forward`, `reload`).

use axp_browser_ipc::WireNavigation;
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, ExecOptions, NavCommandResult,
};
use crate::commands::form_resend::{SentForm, load_request};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::commands::page_history::{go_message, take_history_news};
use crate::commands::tabs::validate_navigation_url_scheme;
use crate::error::HostError;
use crate::process_pool::vouched_origin;
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::state::TabRecord;
use crate::server::tab_history::{HistoryLoad, HistoryState, HistoryTarget};

/// Maximum consecutive script-initiated redirects allowed per tab without user input.
pub const MAX_SCRIPT_REDIRECTS: usize = 20;

/// Outcome returned by [`BrowserCommandService::tick_tab_turn`].
#[derive(Debug, Clone)]
pub struct TabTickOutcome {
    /// Timers still pending in the tab after this turn.
    pub pending_timers: u32,
    /// `requestAnimationFrame` callbacks still pending after this turn.
    pub pending_raf: u32,
    /// Renderer DOM/layout mutation sequence after this turn.
    pub mutation_seq: u64,
    /// Milliseconds until the next due timer (`Some(0)` if animation frames are queued, `None` when idle).
    pub next_due_ms: Option<u64>,
    /// Committed navigation result if this turn triggered a script redirect.
    pub navigated: Option<NavCommandResult>,
    /// `true` when the tab still has due/pending timers, animation frames, or just navigated.
    pub has_pending_work: bool,
}

pub(crate) enum NavKind<'u> {
    Push(&'u str),
    Replace(&'u str),
    /// Page load that the current page asked for.
    Page(&'u WireNavigation),
    /// Page load that a page in another tab asked for. The host checked the sender already.
    Window(&'u WireNavigation),
    Back,
    Forward,
    /// Entry of the session history, relative to the current one.
    Go(i32),
    Reload,
    /// Entry of the session history, relative to the current one, with its form.
    Resend {
        delta: i32,
        /// Document whose form can go out again. `None` allows any.
        form: Option<u64>,
    },
}

pub(super) enum ResolvedTarget {
    Push(String),
    Replace(String),
    Step(HistoryTarget),
    Reload {
        url: String,
        form: Option<SentForm>,
    },
    /// Load that failed before.
    Retry {
        url: String,
        load: HistoryLoad,
        form: Option<SentForm>,
    },
}

impl ResolvedTarget {
    pub(super) fn url(&self) -> &str {
        match self {
            Self::Push(url)
            | Self::Replace(url)
            | Self::Reload { url, .. }
            | Self::Retry { url, .. } => url,
            Self::Step(target) => &target.url,
        }
    }
}

impl NavKind<'_> {
    fn command_name(&self) -> &'static str {
        match self {
            Self::Push(_) => "nav.navigate",
            Self::Page(request) | Self::Window(request) if !request.replace => "nav.navigate",
            Self::Replace(_) | Self::Page(_) | Self::Window(_) => "nav.replace",
            Self::Back => "nav.back",
            Self::Forward => "nav.forward",
            Self::Reload | Self::Resend { delta: 0, .. } => "nav.reload",
            Self::Go(delta) | Self::Resend { delta, .. } if *delta < 0 => "nav.back",
            Self::Go(_) | Self::Resend { .. } => "nav.forward",
        }
    }
}

/// Extended details returned alongside [`NavCommandResult`] for AXP provider responses.
#[derive(Debug, Clone)]
pub(crate) struct NavDetailedOutcome {
    pub(crate) command: NavCommandResult,
    pub(crate) origin_id: u64,
    pub(crate) profile_id: String,
    pub(crate) previous_url: String,
    pub(crate) viewport_rev: u64,
    pub(crate) history: HistoryState,
}

/// Build the request of a page load that the page at `page_url` asked for.
///
/// Return `None` when the user or the host asked.
pub(super) fn page_request(
    kind: &NavKind<'_>,
    page_url: &str,
    target_url: &str,
) -> Option<WireNavigation> {
    match kind {
        NavKind::Page(request) => Some(checked_page_request(request, page_url, target_url)),
        NavKind::Window(request) => Some(WireNavigation {
            url: target_url.to_owned(),
            ..(*request).clone()
        }),
        _ => None,
    }
}

/// Keep what `request` says about its sender only when that belongs to the site of `page_url`.
///
/// A renderer can lie about the origin.
pub(super) fn checked_page_request(
    request: &WireNavigation,
    page_url: &str,
    target_url: &str,
) -> WireNavigation {
    WireNavigation {
        url: target_url.to_owned(),
        replace: request.replace,
        reload: request.reload,
        source_origin: Some(vouched_origin(request.source_origin.as_deref(), page_url)),
        post: request.post.clone(),
        referrer: request
            .referrer
            .clone()
            .filter(|page| vouched_origin(Some(&page.url), page_url) != "null"),
    }
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Navigate `tab_id` while allowing cancellation ONLY during the network fetch.
    ///
    /// Once the fetched document is handed to the renderer IPC, both the renderer commit
    /// and host state update run to completion together. Returns `Ok(None)` if cancelled
    /// before IPC submission.
    pub async fn navigate_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        replace: bool,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let kind = if replace {
            NavKind::Replace(url)
        } else {
            NavKind::Push(url)
        };
        self.execute_navigation_cancellable(actor, tab_id, kind, opts, cancel)
            .await
    }

    /// Execute a history navigation (`Back`, `Forward`, `Reload`) while allowing cancellation
    /// ONLY during the network fetch.
    pub async fn history_navigate_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: crate::live_loop::HistoryNavKind,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let nav_kind = match kind {
            crate::live_loop::HistoryNavKind::Back => NavKind::Back,
            crate::live_loop::HistoryNavKind::Forward => NavKind::Forward,
            crate::live_loop::HistoryNavKind::Go(delta) => NavKind::Go(delta),
            crate::live_loop::HistoryNavKind::Reload => NavKind::Reload,
            crate::live_loop::HistoryNavKind::Resend { delta, form } => NavKind::Resend {
                delta,
                form: Some(form),
            },
        };
        self.execute_navigation_cancellable(actor, tab_id, nav_kind, opts, cancel)
            .await
    }

    /// Script-initiated navigation that checks `(expected_frame_id, expected_epoch)` before
    /// fetching and allows cancellation ONLY during the network fetch.
    #[allow(clippy::too_many_arguments)]
    pub async fn navigate_script_if_current_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        expected_frame_id: u64,
        expected_epoch: u64,
        request: &WireNavigation,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        if tab.root_frame_id != expected_frame_id || tab.document_epoch != expected_epoch {
            return Ok(None);
        }
        self.navigate_page_cancellable(actor, tab_id, request, &ExecOptions::default(), cancel)
            .await
    }

    /// Load the page that the current page of `tab_id` asked for, with its form data.
    ///
    /// Allows cancellation ONLY during the network fetch.
    pub async fn navigate_page_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        request: &WireNavigation,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        self.execute_navigation_cancellable(actor, tab_id, NavKind::Page(request), opts, cancel)
            .await
    }

    /// Load the page that a page in another tab asked for in `tab_id`.
    pub(crate) async fn navigate_window_cancellable(
        &self,
        tab_id: u64,
        request: &WireNavigation,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let kind = NavKind::Window(request);
        let opts = ExecOptions::default();
        self.execute_navigation_cancellable(&ActorContext::System, tab_id, kind, &opts, cancel)
            .await
    }

    /// Load the page that the current page of `tab_id` asked for, with its form data.
    pub async fn navigate_page(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        request: &WireNavigation,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        Ok(self
            .execute_navigation(actor, tab_id, NavKind::Page(request), opts)
            .await?
            .command)
    }

    /// Navigate `tab_id` to `url` and push a new session history entry.
    pub async fn navigate(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Push(url), opts)
            .await?;
        Ok(out.command)
    }

    /// Navigate `tab_id` to `url` and replace the current session history entry (`location.replace`).
    pub async fn navigate_replace(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Replace(url), opts)
            .await?;
        Ok(out.command)
    }

    /// Step `tab_id` backward in its session history.
    pub async fn go_back(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Back, opts)
            .await?;
        Ok(out.command)
    }

    /// Step `tab_id` forward in its session history.
    pub async fn go_forward(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Forward, opts)
            .await?;
        Ok(out.command)
    }

    /// Reload the active document of `tab_id`.
    pub async fn reload(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Reload, opts)
            .await?;
        Ok(out.command)
    }

    /// Advance `tab_id`'s event loop by `advance_ms`, drain subresources, and follow any
    /// script-initiated navigation within `MAX_SCRIPT_REDIRECTS`.
    pub async fn tick_tab_turn(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        advance_ms: u64,
    ) -> Result<TabTickOutcome, HostError> {
        let tab = self.wake_tab(self.state.get_tab(tab_id).await?).await?;
        let tick = self.tick_outside_live_loop(&tab, advance_ms, true).await?;
        let mut pending_nav = tick.navigation;
        if pending_nav.is_none()
            && !tick.pending_subresources.is_empty()
            && let Ok((_, sub_nav)) = self
                .state
                .adapter()
                .drain_frame_subresources(tab.root_frame_id, tick.pending_subresources)
                .await
        {
            pending_nav = sub_nav;
        }
        let navigated = if let Some(request) = pending_nav {
            let allowed =
                self.state.tab_history.lock().ok().is_some_and(|mut h| {
                    h.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS)
                });
            if allowed {
                let kind = NavKind::Page(&request);
                match self
                    .execute_navigation_once(actor, tab_id, kind, &ExecOptions::default())
                    .await
                {
                    Ok(out) => {
                        let chained = self.drain_load_script_navigations(actor, tab_id).await;
                        Some(chained.unwrap_or(out.command))
                    }
                    Err(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        let has_pending_work =
            tick.pending_timers > 0 || tick.pending_raf > 0 || navigated.is_some();
        Ok(TabTickOutcome {
            pending_timers: tick.pending_timers,
            pending_raf: tick.pending_raf,
            mutation_seq: tick.mutation_seq,
            next_due_ms: tick.next_due_ms,
            navigated,
            has_pending_work,
        })
    }

    /// Run one turn and keep its commands for the live loop.
    async fn tick_outside_live_loop(
        &self,
        tab: &TabRecord,
        advance_ms: u64,
        run_raf: bool,
    ) -> Result<crate::FrameTickResult, HostError> {
        let adapter = self.state.adapter();
        let frame_id = tab.root_frame_id;
        let document = Some(tab.document_epoch);
        let mut tick = adapter
            .tick_frame(frame_id, advance_ms, run_raf, document, None)
            .await?;
        let news = take_history_news(&mut tick.window_messages);
        let mut go = news.go;
        if news.has_steps {
            go = self.follow_page_history(tab).await.go.or(go);
        }
        tick.window_messages.extend(go.map(go_message));
        let commands = crate::PageCommands {
            realtime: std::mem::take(&mut tick.realtime_commands),
            media: std::mem::take(&mut tick.media_requests),
            windows: std::mem::take(&mut tick.window_messages),
        };
        adapter.hold_page_commands(frame_id, commands).await;
        Ok(tick)
    }

    /// Return the live-tab scheduler wakeup handle notified on tab lifecycle/navigation/input events.
    pub(crate) fn live_wake_handle(&self) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        self.state.tab_history.lock().ok().map(|h| h.live_wake())
    }

    /// Immediately follow any script-initiated navigation queued during initial page load,
    /// capped at [`MAX_SCRIPT_REDIRECTS`] per tab.
    pub(crate) async fn drain_load_script_navigations(
        &self,
        actor: &ActorContext,
        tab_id: u64,
    ) -> Option<NavCommandResult> {
        let mut last_nav = None;
        loop {
            let Ok(tab) = self.state.get_tab(tab_id).await else {
                break;
            };
            let Ok(tick) = self.tick_outside_live_loop(&tab, 0, false).await else {
                break;
            };
            let mut pending_nav = tick.navigation;
            if pending_nav.is_none()
                && !tick.pending_subresources.is_empty()
                && let Ok((_, sub_nav)) = self
                    .state
                    .adapter()
                    .drain_frame_subresources(tab.root_frame_id, tick.pending_subresources)
                    .await
            {
                pending_nav = sub_nav;
            }
            let Some(request) = pending_nav else {
                break;
            };
            let allowed =
                self.state.tab_history.lock().ok().is_some_and(|mut h| {
                    h.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS)
                });
            if !allowed {
                break;
            }
            let kind = NavKind::Page(&request);
            match self
                .execute_navigation_once(actor, tab_id, kind, &ExecOptions::default())
                .await
            {
                Ok(out) => last_nav = Some(out.command),
                Err(HostError::FormResend { delta, .. }) => {
                    self.hold_history_move(&tab, delta).await;
                    break;
                }
                Err(_) => break,
            }
        }
        // The live loop can sleep, and the new page has timers of its own. It must not run
        // earlier, or it takes the navigations that this function follows.
        self.state.touch_tab(tab_id);
        last_nav
    }

    pub(crate) async fn execute_navigation(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
    ) -> Result<NavDetailedOutcome, HostError> {
        let mut out = self
            .execute_navigation_once(actor, tab_id, kind, opts)
            .await?;
        if !out.command.dry_run
            && let Some(redirected) =
                Box::pin(self.drain_load_script_navigations(actor, tab_id)).await
        {
            out.command = redirected;
            out.history = self.history_state(tab_id);
        }
        Ok(out)
    }

    async fn execute_navigation_once(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
    ) -> Result<NavDetailedOutcome, HostError> {
        self.check_expected_revision(opts)?;
        let (tab, _load) = self.begin_load(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        let page_answers = self.follow_page_history(&tab).await.page_answers;
        let tab = self.state.get_tab(tab_id).await?;
        let resolved = self.resolve_nav_target(&tab, &kind)?;
        let target_url = resolved.url();
        let digest = CommandIdempotencyStore::canonical_request_digest(
            kind.command_name(),
            &json!({ "tab_id": tab_id, "url": target_url }),
        );
        if let Some(replayed) = self.lookup_idempotency::<NavCommandResult>(opts, &digest)? {
            return Ok(self.non_mutating_nav_outcome(tab, replayed));
        }
        if opts.dry_run {
            if !resolved.stays_in_page() {
                load_request(&tab, &kind, &resolved)?;
            }
            let history = self.history_state(tab_id);
            let command = NavCommandResult {
                tab_id,
                frame_id: tab.root_frame_id,
                document_epoch: tab.document_epoch,
                url: target_url.to_owned(),
                can_go_back: history.can_go_back,
                can_go_forward: history.can_go_forward,
                revision: self.state.revision(),
                dry_run: true,
            };
            return Ok(NavDetailedOutcome {
                command,
                origin_id: tab.origin_id,
                profile_id: tab.profile_id,
                previous_url: tab.url,
                viewport_rev: tab.viewport_rev,
                history,
            });
        }

        if let Some(shown) = self.leave_failure(&tab, &resolved).await {
            return Ok(shown);
        }
        if page_answers
            && let Some(moved) = self
                .move_inside_page(&tab, &resolved, opts, &digest)
                .await?
        {
            return Ok(moved);
        }
        let request = load_request(&tab, &kind, &resolved)?;
        Box::pin(self.commit_navigation(tab, &resolved, request.as_ref(), opts, digest)).await
    }

    async fn execute_navigation_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        if *cancel.borrow() {
            return Ok(None);
        }
        self.check_expected_revision(opts)?;
        let (tab, load) = self.begin_load(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        let page_answers = self.follow_page_history(&tab).await.page_answers;
        let tab = self.state.get_tab(tab_id).await?;
        let resolved = self.resolve_nav_target(&tab, &kind)?;
        let target_url = resolved.url();
        let digest = CommandIdempotencyStore::canonical_request_digest(
            kind.command_name(),
            &json!({ "tab_id": tab_id, "url": target_url }),
        );
        if let Some(replayed) = self.lookup_idempotency::<NavCommandResult>(opts, &digest)? {
            return Ok(Some(replayed));
        }
        if let Some(shown) = self.leave_failure(&tab, &resolved).await {
            return Ok(Some(shown.command));
        }
        if page_answers
            && let Some(moved) = self
                .move_inside_page(&tab, &resolved, opts, &digest)
                .await?
        {
            return Ok(Some(moved.command));
        }
        let request = load_request(&tab, &kind, &resolved)?;
        let loaded = self
            .load_target(&tab, &resolved, request.as_ref(), Some(cancel))
            .await;
        let nav = match loaded {
            Ok(Some(nav)) => nav,
            // The tab keeps its page, like after a load that somebody stopped.
            Ok(None) | Err(HostError::BecameDownload { .. }) => return Ok(None),
            Err(err) => return Err(err),
        };
        // Renderer already received the new page: complete host commit uncancellably.
        let out = self
            .finalize_committed_navigation(tab, &resolved, request.as_ref(), opts, digest, nav)
            .await?;
        drop(load);
        let mut command = out.command;
        if let Some(redirected) = Box::pin(self.drain_load_script_navigations(actor, tab_id)).await
        {
            command = redirected;
        }
        Ok(Some(command))
    }

    pub(super) async fn commit_navigation(
        &self,
        tab: TabRecord,
        resolved: &ResolvedTarget,
        request: Option<&WireNavigation>,
        opts: &ExecOptions,
        digest: String,
    ) -> Result<NavDetailedOutcome, HostError> {
        let nav = self
            .load_target(&tab, resolved, request, None)
            .await?
            .ok_or_else(|| {
                HostError::Server(format!("navigation to {} was cancelled", resolved.url()))
            })?;
        self.finalize_committed_navigation(tab, resolved, request, opts, digest, nav)
            .await
    }

    async fn finalize_committed_navigation(
        &self,
        tab: TabRecord,
        resolved: &ResolvedTarget,
        request: Option<&WireNavigation>,
        opts: &ExecOptions,
        digest: String,
        nav: crate::adapter::NavigatedState,
    ) -> Result<NavDetailedOutcome, HostError> {
        let tab_id = tab.tab_id;
        if let Err(err) = self.state.bind_tab_site_isolation(
            tab_id,
            &tab.profile_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        ) {
            if !tab.has_page() {
                let _ = self.state.adapter().close(tab_id).await;
            }
            return Err(err);
        }
        invalidate_tab_cache(self.state, tab_id);
        let history_lock = self.lock_history(tab_id).await;
        let history = self.commit_history(tab_id, resolved, &nav.url);
        self.remember_form(tab_id, nav.posted, request);
        let viewport_rev = self
            .state
            .update_tab_navigation(
                tab_id,
                nav.frame_id,
                nav.origin_id,
                nav.document_epoch,
                &nav.url,
            )
            .await;
        drop(history_lock);
        self.state
            .refresh_devtools_snapshot(tab_id, nav.frame_id)
            .await;
        self.record_history_visit(&nav.url, None);
        self.state.report_window_document(tab_id, &nav.url).await;
        let result = NavCommandResult {
            tab_id,
            frame_id: nav.frame_id,
            document_epoch: nav.document_epoch,
            url: nav.url,
            can_go_back: history.can_go_back,
            can_go_forward: history.can_go_forward,
            revision: self.state.revision(),
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(NavDetailedOutcome {
            command: result,
            origin_id: nav.origin_id,
            profile_id: tab.profile_id,
            previous_url: tab.url,
            viewport_rev,
            history,
        })
    }

    pub(super) fn history_state(&self, tab_id: u64) -> HistoryState {
        self.state
            .tab_history
            .lock()
            .ok()
            .map(|h| h.state(tab_id))
            .unwrap_or_default()
    }

    pub(super) fn non_mutating_nav_outcome(
        &self,
        tab: TabRecord,
        command: NavCommandResult,
    ) -> NavDetailedOutcome {
        let history = self.history_state(tab.tab_id);
        NavDetailedOutcome {
            command,
            origin_id: tab.origin_id,
            profile_id: tab.profile_id,
            previous_url: tab.url,
            viewport_rev: tab.viewport_rev,
            history,
        }
    }

    pub(super) fn prepare_url(&self, tab: &TabRecord, url: &str) -> Result<String, HostError> {
        validate_navigation_url_scheme(url, url)?;
        let plan = self
            .state
            .subsystems()
            .prepare_navigation(url, Some(&tab.profile_id))?;
        validate_navigation_url_scheme(&plan.sanitized_url, url)?;
        Ok(plan.sanitized_url)
    }

    pub(super) fn resolve_nav_target(
        &self,
        tab: &TabRecord,
        kind: &NavKind<'_>,
    ) -> Result<ResolvedTarget, HostError> {
        match kind {
            NavKind::Push(url) => Ok(ResolvedTarget::Push(self.prepare_url(tab, url)?)),
            NavKind::Replace(url) => Ok(ResolvedTarget::Replace(self.prepare_url(tab, url)?)),
            NavKind::Page(request) | NavKind::Window(request) => {
                let url = self.prepare_url(tab, &request.url)?;
                Ok(if request.reload && url == tab.url {
                    self.reload_target(tab, url)
                } else if request.replace {
                    ResolvedTarget::Replace(url)
                } else {
                    ResolvedTarget::Push(url)
                })
            }
            NavKind::Back => self.resolve_step(tab, -1),
            NavKind::Forward => self.resolve_step(tab, 1),
            NavKind::Reload | NavKind::Go(0) | NavKind::Resend { delta: 0, .. } => {
                self.resolve_reload(tab)
            }
            NavKind::Go(delta) | NavKind::Resend { delta, .. } => self.resolve_step(tab, *delta),
        }
    }

    fn resolve_step(&self, tab: &TabRecord, delta: i32) -> Result<ResolvedTarget, HostError> {
        let direction = if delta < 0 { "back" } else { "forward" };
        let entry = self.state.tab_history.lock().ok();
        let entry = entry.and_then(|history| history.target(tab.tab_id, delta));
        let Some(mut entry) = entry else {
            return Err(HostError::ControlDisabled {
                control: format!("nav.{direction}"),
                reason: format!("no {direction} history entry for tab {}", tab.tab_id),
            });
        };
        entry.url = self.prepare_url(tab, &entry.url)?;
        Ok(ResolvedTarget::Step(entry))
    }

    fn commit_history(
        &self,
        tab_id: u64,
        target: &ResolvedTarget,
        final_url: &str,
    ) -> HistoryState {
        let Ok(mut history) = self.state.tab_history.lock() else {
            return HistoryState::default();
        };
        let load = target.history_load(history.index(tab_id));
        history.commit(tab_id, load, final_url.to_owned())
    }
}
