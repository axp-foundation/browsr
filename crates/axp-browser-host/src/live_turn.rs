//! One event-loop turn of a page: start, renderer work and result.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axp_browser_ipc::WirePageAttention;

use crate::adapter::{EngineAdapter, FrameTickResult};
use crate::commands::MAX_SCRIPT_REDIRECTS;
use crate::error::HostError;
use crate::live_loop::{
    BACKGROUND_TAB_INTERVAL_MS, FOREGROUND_RAF_INTERVAL_MS, HistoryNavKind, LiveBgEvent,
    LiveTabScheduler, TabFrameUpdate,
};
use crate::server::TabRecord;
use crate::window_message::{WindowMessage, take_copied_text, take_downloads};

const FAILED_TICK_RETRY_MS: u64 = 1_000;
const MAX_CONSECUTIVE_TICK_FAILURES: u32 = 5;

static NEXT_TURN: AtomicU64 = AtomicU64::new(1);

/// Event-loop clock of one tab.
pub(crate) struct TabClockEntry {
    pub(crate) frame_id: u64,
    pub(crate) document_epoch: u64,
    pub(crate) last_turn_started: Instant,
    pub(crate) sub_ms_remainder_ns: u32,
    pub(crate) last_raf_at: Option<Instant>,
    pub(crate) had_pending_raf: bool,
    pub(crate) next_due_at: Option<Instant>,
    pub(crate) last_mutation_seq: u64,
    pub(crate) needs_initial_probe: bool,
    pub(crate) consecutive_tick_failures: u32,
    /// Turn that runs now, by its start number.
    pub(crate) running: Option<u64>,
    /// Something woke the tab while its turn ran.
    pub(crate) woken: bool,
    /// What the user sees of the page, as its last turn told it.
    pub(crate) attention: Option<WirePageAttention>,
}

impl TabClockEntry {
    pub(crate) fn new_document(frame_id: u64, document_epoch: u64, now: Instant) -> Self {
        Self {
            frame_id,
            document_epoch,
            last_turn_started: now,
            sub_ms_remainder_ns: 0,
            last_raf_at: None,
            had_pending_raf: false,
            next_due_at: Some(now),
            last_mutation_seq: 0,
            needs_initial_probe: true,
            consecutive_tick_failures: 0,
            running: None,
            woken: false,
            attention: None,
        }
    }

    pub(crate) fn reset_for_new_document(
        &mut self,
        frame_id: u64,
        document_epoch: u64,
        now: Instant,
    ) {
        *self = Self::new_document(frame_id, document_epoch, now);
    }

    /// Make the tab due now, or right after the turn that runs.
    pub(crate) fn wake(&mut self, now: Instant) {
        if self.running.is_some() {
            self.woken = true;
        } else {
            self.next_due_at = Some(now);
        }
    }

    /// Return the time of the next turn. `None` while a turn runs.
    pub(crate) fn due_at(&self) -> Option<Instant> {
        self.next_due_at.filter(|_| self.running.is_none())
    }

    fn take_elapsed_ms(&mut self, turn_started: Instant) -> u64 {
        if self.needs_initial_probe {
            self.needs_initial_probe = false;
            self.last_turn_started = turn_started;
            self.sub_ms_remainder_ns = 0;
            return 0;
        }
        let elapsed_ns = turn_started
            .saturating_duration_since(self.last_turn_started)
            .as_nanos()
            .saturating_add(u128::from(self.sub_ms_remainder_ns));
        let advance_ms = u64::try_from(elapsed_ns / 1_000_000).unwrap_or(u64::MAX);
        self.sub_ms_remainder_ns = (elapsed_ns % 1_000_000) as u32;
        self.last_turn_started = turn_started;
        advance_ms
    }
}

/// Started turn of one tab.
#[derive(Debug)]
pub struct TabTurn {
    number: u64,
    tab: TabRecord,
    started: Instant,
    advance_ms: u64,
    run_raf: bool,
    had_raf_before: bool,
    attention: WirePageAttention,
}

/// Answer of the renderer to one turn.
pub type TurnResult = Result<FrameTickResult, HostError>;

impl<A: EngineAdapter + 'static> LiveTabScheduler<A> {
    /// Start a turn for every due tab without waiting for any page.
    ///
    /// Each result arrives through [`Self::recv_bg_event`]. A busy page delays only itself.
    pub async fn start_due_turns(&mut self) {
        self.turns_beside_caller = true;
        while self.turns.try_join_next().is_some() {}
        let now = Instant::now();
        let due: Vec<u64> = self
            .tabs
            .iter()
            .filter_map(|(&id, e)| e.due_at().filter(|&t| t <= now).map(|_| id))
            .collect();
        for tab_id in due {
            let Some(turn) = self.begin_turn(tab_id).await else {
                continue;
            };
            let state = Arc::clone(&self.state);
            let tx = self.bg_tx.clone();
            self.turns.spawn(async move {
                let result = state
                    .adapter()
                    .tick_frame(
                        turn.tab.root_frame_id,
                        turn.advance_ms,
                        turn.run_raf,
                        Some(turn.tab.document_epoch),
                        Some(turn.attention),
                    )
                    .await;
                let _ = tx.send(LiveBgEvent::TurnEnded(Box::new((turn, result))));
            });
        }
    }

    /// Run one turn of `tab_id` and wait for it.
    pub(crate) async fn run_single_tab_turn(&mut self, tab_id: u64) -> Option<TabFrameUpdate> {
        let turn = self.begin_turn(tab_id).await?;
        let result = self
            .state
            .adapter()
            .tick_frame(
                turn.tab.root_frame_id,
                turn.advance_ms,
                turn.run_raf,
                Some(turn.tab.document_epoch),
                Some(turn.attention),
            )
            .await;
        self.finish_turn(turn, result).await
    }

    async fn begin_turn(&mut self, tab_id: u64) -> Option<TabTurn> {
        let Ok(tab) = self.state.get_tab(tab_id).await else {
            self.tabs.remove(&tab_id);
            self.cancel_tab_navigation(tab_id);
            return None;
        };
        let started = Instant::now();
        let raf_interval = Duration::from_millis(if self.is_foreground(tab_id) {
            FOREGROUND_RAF_INTERVAL_MS
        } else {
            BACKGROUND_TAB_INTERVAL_MS
        });
        let entry = self.tabs.entry(tab_id).or_insert_with(|| {
            TabClockEntry::new_document(tab.root_frame_id, tab.document_epoch, started)
        });
        if entry.frame_id != tab.root_frame_id || entry.document_epoch != tab.document_epoch {
            entry.reset_for_new_document(tab.root_frame_id, tab.document_epoch, started);
        }
        let number = NEXT_TURN.fetch_add(1, Ordering::Relaxed);
        let attention = self.state.page_attention(tab_id);
        entry.attention = Some(attention);
        entry.running = Some(number);
        entry.woken = false;
        entry.next_due_at = None;
        Some(TabTurn {
            number,
            advance_ms: entry.take_elapsed_ms(started),
            run_raf: entry
                .last_raf_at
                .is_none_or(|last| started >= last + raf_interval),
            had_raf_before: entry.had_pending_raf,
            attention,
            started,
            tab,
        })
    }

    /// Record the result of `turn`. A turn of a replaced document has no effect.
    pub(crate) async fn finish_turn(
        &mut self,
        turn: TabTurn,
        result: TurnResult,
    ) -> Option<TabFrameUpdate> {
        let tab = turn.tab;
        let tab_id = tab.tab_id;
        let is_fg = self.is_foreground(tab_id);
        let entry = self
            .tabs
            .get_mut(&tab_id)
            .filter(|entry| entry.running == Some(turn.number))?;
        entry.running = None;
        let woken = std::mem::take(&mut entry.woken);
        let tick = match result {
            Ok(tick) => tick,
            Err(err) => {
                eprintln!(
                    "axp-browser live loop: tick_frame(tab={tab_id}, frame={}) failed: {err}",
                    tab.root_frame_id
                );
                entry.consecutive_tick_failures = entry.consecutive_tick_failures.saturating_add(1);
                if entry.consecutive_tick_failures < MAX_CONSECUTIVE_TICK_FAILURES {
                    entry.next_due_at =
                        Some(turn.started + Duration::from_millis(FAILED_TICK_RETRY_MS));
                }
                return None;
            }
        };
        entry.consecutive_tick_failures = 0;
        if turn.run_raf && (turn.had_raf_before || tick.pending_raf > 0) {
            entry.last_raf_at = Some(turn.started);
        }
        entry.had_pending_raf = tick.pending_raf > 0;
        entry.next_due_at = if woken {
            Some(Instant::now())
        } else {
            compute_next_due_at(turn.started, entry.last_raf_at, &tick, is_fg)
        };
        let changed = tick.child_frames_changed || tick.mutation_seq != entry.last_mutation_seq;
        entry.last_mutation_seq = tick.mutation_seq;
        let mutation_seq = tick.mutation_seq;
        self.apply_tick_effects(&tab, tick).await;
        changed.then_some(TabFrameUpdate {
            tab_id,
            frame_id: tab.root_frame_id,
            url: tab.url,
            mutation_seq,
            navigated: false,
        })
    }
}

impl<A: EngineAdapter + 'static> LiveTabScheduler<A> {
    /// Open, close, and load the other tabs that the page of `tab` asked for.
    pub(crate) async fn apply_window_messages(
        &mut self,
        tab: &TabRecord,
        mut messages: Vec<WindowMessage>,
    ) {
        let state = Arc::clone(&self.state);
        if let Some(text) = take_copied_text(&mut messages)
            && state.commands().can_copy(tab).await
        {
            let _ = self.bg_tx.send(LiveBgEvent::TextCopied { text });
        }
        for download in take_downloads(&mut messages) {
            let (state, tab) = (Arc::clone(&state), tab.clone());
            // The page can be busy, and the other tabs do not wait for it.
            tokio::spawn(async move {
                let url = download.navigation.url.clone();
                if let Err(err) = state.commands().save_for_page(&tab, download).await {
                    let shown: String = url.chars().take(200).collect();
                    eprintln!("axp-browser live loop: save({shown}) failed: {err}");
                }
            });
        }
        let news = crate::commands::take_history_news(&mut messages);
        if let Some(delta) = news.go {
            self.spawn_page_history_move(tab.tab_id, delta);
        }
        if news.has_steps {
            let (state, tab) = (Arc::clone(&state), tab.clone());
            let events = self.bg_tx.clone();
            // The page can be busy, and the other tabs do not wait for it.
            tokio::spawn(async move {
                if let Some(delta) = state.commands().follow_page_history(&tab).await.go {
                    let tab_id = tab.tab_id;
                    let _ = events.send(LiveBgEvent::HistoryMove { tab_id, delta });
                }
            });
        }
        if messages.is_empty() {
            return;
        }
        let navigations = state.commands().handle_window_messages(tab, messages).await;
        for (tab_id, request) in navigations {
            let state = Arc::clone(&self.state);
            self.spawn_navigation_future(tab_id, move |cancel| async move {
                state
                    .commands()
                    .navigate_window_cancellable(tab_id, &request, cancel)
                    .await
                    .unwrap_or_else(|err| {
                        eprintln!(
                            "axp-browser live loop: window load(tab={tab_id}, url={}) failed: {err}",
                            request.url
                        );
                        None
                    })
            });
        }
        // Another tab can be closed now.
        self.sync_tabs().await;
    }

    /// Move `tab_id` to another entry of its history, because its page asked for that.
    pub(crate) fn spawn_page_history_move(&mut self, tab_id: u64, delta: i32) {
        let allowed = self.state.tab_history.lock().is_ok_and(|mut history| {
            history.target(tab_id, delta).is_some()
                && history.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS)
        });
        if allowed {
            self.spawn_history_navigation(tab_id, HistoryNavKind::Go(delta));
        }
    }

    /// Return the signal that a tab outside the current turn needs [`Self::sync_tabs`].
    #[must_use]
    pub fn wake_signal(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.state.commands().live_wake_handle()
    }
}

fn compute_next_due_at(
    turn_started: Instant,
    last_raf_at: Option<Instant>,
    tick: &FrameTickResult,
    is_foreground: bool,
) -> Option<Instant> {
    let min_ms = if is_foreground {
        FOREGROUND_RAF_INTERVAL_MS
    } else {
        BACKGROUND_TAB_INTERVAL_MS
    };
    let raf = (tick.pending_raf > 0)
        .then(|| last_raf_at.unwrap_or(turn_started) + Duration::from_millis(min_ms));
    let timer = tick.next_due_ms.map(|ms| {
        let clamped = if is_foreground {
            ms
        } else {
            ms.max(BACKGROUND_TAB_INTERVAL_MS)
        };
        turn_started + Duration::from_millis(clamped)
    });
    match (raf, timer) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ActorContext, BrowserServerOptions, BrowserServerState, ExecOptions, InProcessTestAdapter,
    };

    /// The first turn of a page can start before the event that announces the page arrives.
    #[tokio::test]
    async fn turn_that_runs_while_its_page_is_announced_still_counts() {
        let state = Arc::new(
            BrowserServerState::with_options(
                Arc::new(InProcessTestAdapter::new()),
                BrowserServerOptions::insecure_for_tests(),
            )
            .expect("host state"),
        );
        let commands = state.commands();
        let opts = ExecOptions::default();
        let tab_id = commands
            .create_tab(&ActorContext::Human, 1, None, "https://one.test/", &opts)
            .await
            .expect("tab")
            .tab_id;
        let mut scheduler = LiveTabScheduler::new(Arc::clone(&state), None);
        scheduler.sync_tabs().await;
        let old_turn = scheduler.begin_turn(tab_id).await.expect("turn");
        let nav = commands
            .navigate(&ActorContext::Human, tab_id, "https://two.test/", &opts)
            .await
            .expect("navigation");
        scheduler.sync_tabs().await;
        let turn = scheduler.begin_turn(tab_id).await.expect("turn");
        let updates = scheduler
            .handle_bg_event(LiveBgEvent::NavigationReady {
                tab_id,
                req_id: 1,
                nav: Some(nav),
            })
            .await;
        assert!(updates.iter().any(|update| update.navigated));

        let changed = |mutation_seq| {
            Ok(FrameTickResult {
                mutation_seq,
                ..FrameTickResult::default()
            })
        };
        let old = scheduler.finish_turn(old_turn, changed(40)).await;
        assert!(old.is_none(), "a turn of the page before has no effect");
        let update = scheduler.finish_turn(turn, changed(41)).await;
        assert_eq!(update.map(|update| update.mutation_seq), Some(41));
    }
}
