//! Work that the child frames of a page have left after a tick.

/// What the child frames of a page in other processes still have to do after a tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildFramesTick {
    /// Timers still queued.
    pub pending_timers: u32,
    /// `requestAnimationFrame` callbacks still queued.
    pub pending_raf: u32,
    /// Milliseconds until the next work, or `None` when every child is idle.
    pub next_due_ms: Option<u64>,
    /// `true` when a child document changed.
    pub changed: bool,
    /// Media commands of the child documents.
    pub media_requests: Vec<crate::media_player::MediaRequest>,
}

impl ChildFramesTick {
    pub(super) fn add(&mut self, tick: &crate::socket_adapter::TickFrameOutcome, changed: bool) {
        self.pending_timers = self.pending_timers.saturating_add(tick.pending_timers);
        self.pending_raf = self.pending_raf.saturating_add(tick.pending_raf);
        self.changed |= changed || tick.needs_paint;
        // A message or a new resource can start work in any frame after that frame's own tick.
        let started_work = !tick.outbound_cross_process_messages.is_empty()
            || !tick.pending_subresources.is_empty();
        let due = if started_work {
            Some(0)
        } else {
            tick.next_due_ms
        };
        self.next_due_ms = earliest(self.next_due_ms, due);
    }

    /// Merge this activity into the tick of the page, so an idle page keeps its children running.
    pub(crate) fn merge_into(self, page: &mut crate::socket_adapter::TickFrameOutcome) {
        page.pending_timers = page.pending_timers.saturating_add(self.pending_timers);
        page.pending_raf = page.pending_raf.saturating_add(self.pending_raf);
        page.next_due_ms = earliest(page.next_due_ms, self.next_due_ms);
        page.needs_paint |= self.changed;
        page.media_requests.extend(self.media_requests);
    }
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}
