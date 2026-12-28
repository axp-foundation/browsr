//! Session history that a page shares with its tab.

use std::time::Duration;

use axp_browser_ipc::{WireCrossProcessMessage, WireHistoryStep, WireWindowMessage};

use super::navigation::{NavDetailedOutcome, ResolvedTarget};
use tokio::sync::OwnedMutexGuard;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{BrowserCommandService, ExecOptions, NavCommandResult};
use crate::error::HostError;
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::state::TabRecord;
use crate::server::tab_history::HistoryLoad;
use crate::window_message::WindowMessage;

/// Longest wait for the history steps of a page. A page that hangs does not hold up the user.
const PAGE_ANSWER_LIMIT: Duration = Duration::from_secs(2);

/// What the messages of a page say about its session history.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct HistoryNews {
    /// The page has steps that the host can fetch.
    pub(crate) has_steps: bool,
    /// The page asked for an entry of another document, relative to the current one.
    pub(crate) go: Option<i32>,
}

/// Take the messages about the session history out of `messages`. A frame of the page has no say.
pub(crate) fn take_history_news(messages: &mut Vec<WindowMessage>) -> HistoryNews {
    let mut news = HistoryNews::default();
    messages.retain(|message| {
        let WireCrossProcessMessage::Window(window) = &message.message else {
            return true;
        };
        let is_page = message.child_frame.is_none();
        match window {
            WireWindowMessage::HistoryChanged => news.has_steps |= is_page,
            WireWindowMessage::History(WireHistoryStep::Go { delta }) if is_page => {
                news.go = Some(*delta);
            }
            WireWindowMessage::History(_) => {}
            _ => return true,
        }
        false
    });
    news
}

/// Return the message that asks the live loop for the entry `delta` steps away.
pub(super) fn go_message(delta: i32) -> WindowMessage {
    WindowMessage {
        child_frame: None,
        source_url: None,
        message: WireCrossProcessMessage::Window(WireWindowMessage::History(WireHistoryStep::Go {
            delta,
        })),
    }
}

/// Result of a request for the history steps of a page.
#[derive(Debug, Default)]
pub(crate) struct FollowedHistory {
    /// `false` when the tab has no page, or the page hangs.
    pub(crate) page_answers: bool,
    /// Entry of another document that the page asked for, relative to the current one.
    pub(crate) go: Option<i32>,
}

impl ResolvedTarget {
    /// Return the change that a load of this target makes to the session history.
    pub(super) const fn history_load(&self, current: usize) -> HistoryLoad {
        match self {
            Self::Push(_) => HistoryLoad::Push,
            Self::Replace(_) => HistoryLoad::Replace,
            Self::Step(target) => HistoryLoad::Entry(target.index),
            Self::Reload { .. } => HistoryLoad::Entry(current),
            Self::Retry { load, .. } => *load,
        }
    }

    /// Return whether the current document made this entry, so no page load is needed.
    pub(super) const fn stays_in_page(&self) -> bool {
        matches!(self, Self::Step(target) if target.own_key.is_some())
    }
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Return the lock that keeps the history steps of `tab_id` in order.
    pub(super) async fn lock_history(&self, tab_id: u64) -> Option<OwnedMutexGuard<()>> {
        let gate = self.state.tab_history.lock().ok()?.step_gate(tab_id)?;
        Some(gate.lock_owned().await)
    }

    /// Follow the history steps of the page of `tab`. The caller holds the lock of the history.
    ///
    /// Return the move to an entry of another document that the page asked for.
    async fn apply_history_steps(
        &self,
        tab: &TabRecord,
        steps: Vec<WireHistoryStep>,
    ) -> Option<i32> {
        if steps.is_empty() {
            return None;
        }
        let now = self.state.get_tab(tab.tab_id).await.ok()?;
        if (now.root_frame_id, now.document_epoch) != (tab.root_frame_id, tab.document_epoch) {
            return None;
        }
        let applied = self
            .state
            .tab_history
            .lock()
            .ok()?
            .apply_steps(tab.tab_id, &now.url, steps);
        if let Some(url) = applied.url {
            let is_new = self.state.update_tab_url(tab.tab_id, &url).await;
            if applied.pushed {
                self.record_history_visit(&url, None);
            }
            if is_new {
                self.state.report_window_document(tab.tab_id, &url).await;
            }
        }
        applied.go
    }

    /// Fetch and follow the history steps that the page of `tab` did not report yet.
    pub(crate) async fn follow_page_history(&self, tab: &TabRecord) -> FollowedHistory {
        if !tab.has_page() {
            return FollowedHistory::default();
        }
        let _lock = self.lock_history(tab.tab_id).await;
        let adapter = self.state.adapter_handle();
        let (frame_id, epoch) = (tab.root_frame_id, tab.document_epoch);
        // A task of its own, because a request that stops halfway breaks the connection.
        let request =
            tokio::spawn(async move { adapter.page_history(frame_id, epoch, None).await });
        let Ok(Ok(Ok(steps))) = tokio::time::timeout(PAGE_ANSWER_LIMIT, request).await else {
            return FollowedHistory::default();
        };
        FollowedHistory {
            page_answers: true,
            go: self.apply_history_steps(tab, steps).await,
        }
    }

    /// Keep the move to another document that a page asked for until the live loop runs.
    pub(super) async fn hold_history_move(&self, tab: &TabRecord, delta: i32) {
        let commands = crate::PageCommands {
            windows: vec![go_message(delta)],
            ..crate::PageCommands::default()
        };
        self.state
            .adapter()
            .hold_page_commands(tab.root_frame_id, commands)
            .await;
    }

    /// Tell the engine where the next document of `tab_id` belongs in the session history.
    pub(super) async fn place_next_document(&self, tab_id: u64, target: &ResolvedTarget) {
        let context = self.state.tab_history.lock().ok().map(|history| {
            let load = target.history_load(history.index(tab_id));
            history.context(tab_id, load)
        });
        if let Some(context) = context {
            self.state
                .adapter()
                .set_history_context(tab_id, context)
                .await;
        }
        let attention = self.state.page_attention(tab_id);
        self.state
            .adapter()
            .set_first_attention(tab_id, attention)
            .await;
    }

    /// Move the page of `tab` to `target` without a page load.
    ///
    /// Return `None` when the entry belongs to another document, or the page lost it.
    pub(super) async fn move_inside_page(
        &self,
        tab: &TabRecord,
        target: &ResolvedTarget,
        opts: &ExecOptions,
        digest: &str,
    ) -> Result<Option<NavDetailedOutcome>, HostError> {
        let ResolvedTarget::Step(entry) = target else {
            return Ok(None);
        };
        let Some(key) = entry.own_key else {
            return Ok(None);
        };
        let lock = self.lock_history(tab.tab_id).await;
        let steps = self
            .state
            .adapter()
            .page_history(tab.root_frame_id, tab.document_epoch, Some(key))
            .await?;
        let has_moved = steps.iter().any(
            |step| matches!(step, WireHistoryStep::Select { key: moved, .. } if *moved == key),
        );
        let go = self.apply_history_steps(tab, steps).await;
        drop(lock);
        if let Some(delta) = go {
            self.hold_history_move(tab, delta).await;
        }
        if !has_moved {
            return Ok(None);
        }
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.clear_failure(tab.tab_id);
        }
        invalidate_tab_cache(self.state, tab.tab_id);
        self.state.touch_tab(tab.tab_id);
        let moved = self.state.get_tab(tab.tab_id).await?;
        let history = self.history_state(tab.tab_id);
        let command = NavCommandResult {
            tab_id: tab.tab_id,
            frame_id: moved.root_frame_id,
            document_epoch: moved.document_epoch,
            url: moved.url,
            can_go_back: history.can_go_back,
            can_go_forward: history.can_go_forward,
            revision: self.state.revision(),
            dry_run: false,
        };
        self.record_idempotency(opts, digest.to_owned(), &command)?;
        Ok(Some(NavDetailedOutcome {
            command,
            origin_id: moved.origin_id,
            profile_id: moved.profile_id,
            previous_url: tab.url.clone(),
            viewport_rev: moved.viewport_rev,
            history,
        }))
    }
}
