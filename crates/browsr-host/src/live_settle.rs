//! Bounded page run for one-shot commands that read a page once after it loads.

use std::time::{Duration, Instant};

use crate::adapter::EngineAdapter;
use crate::live_loop::LiveTabScheduler;

/// Time without a page change after which a page with nearby timers counts as loaded.
const QUIET_WITH_TIMERS: Duration = Duration::from_millis(1_000);
/// Time without an event after which a page with no nearby work counts as loaded.
const QUIET_WHEN_IDLE: Duration = Duration::from_millis(50);

/// Run page scripts, timers, fetches and script navigations until the open tabs go quiet.
///
/// A page is quiet when no request or navigation is in flight and the document stopped changing.
/// Returns `false` when `max_wait` ends first. A page that animates forever takes this path.
pub async fn run_tabs_until_quiet<A: EngineAdapter + 'static>(
    scheduler: &mut LiveTabScheduler<A>,
    max_wait: Duration,
) -> bool {
    let end = Instant::now() + max_wait;
    let mut last_activity = Instant::now();
    scheduler.sync_tabs().await;
    loop {
        let now = Instant::now();
        if now >= end {
            return false;
        }
        let deadline = scheduler.next_deadline();
        let quiet_at = if scheduler.has_background_work() {
            end
        } else if deadline.is_some_and(|due| due <= last_activity + QUIET_WITH_TIMERS) {
            last_activity + QUIET_WITH_TIMERS
        } else {
            last_activity + QUIET_WHEN_IDLE
        };
        if now >= quiet_at && deadline.is_none_or(|due| due > now) {
            return true;
        }
        let wake_at = deadline.map_or(quiet_at, |due| due.min(quiet_at)).min(end);
        let updates = tokio::select! {
            biased;
            Some(event) = scheduler.recv_bg_event() => {
                last_activity = Instant::now();
                scheduler.handle_bg_event(event).await
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake_at)) => {
                scheduler.run_due_tabs().await
            }
        };
        if !updates.is_empty() {
            last_activity = Instant::now();
        }
    }
}
