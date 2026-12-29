//! Session history steps of a page, on their way to the host.

use std::collections::{BTreeMap, BTreeSet};

use browsr_ipc::{RendererToHost, WireCrossProcessMessage, WireHistoryStep, WireWindowMessage};

use super::CoreRenderer;
use super::agent_pool::CrossAgentMessage;
use super::child_frames::max_scroll;
use super::frame_state::FrameState;
use super::frame_state_scripts::dispatch_user_event_to_frame;
use crate::dom_readiness::DocumentReadiness;
use crate::error::CoreEngineError;
use crate::js::activation::UserEvent;
use crate::js::element::ElementHandle;

/// Most entries of one document that keep their scroll position.
const MAX_SCROLL_POSITIONS: usize = 128;

/// Scroll positions of the history entries of one document.
#[derive(Debug, Default)]
pub(super) struct HistoryScroll {
    current: u32,
    positions: BTreeMap<u32, (f32, f32)>,
    /// Entries whose scroll position the page restores itself.
    manual: BTreeSet<u32>,
    /// Position that the page gets back when it is long enough.
    pending: Option<(f32, f32)>,
    /// Steps that the host did not fetch yet.
    waiting: Vec<WireHistoryStep>,
}

impl HistoryScroll {
    /// Move to the entry `key` and keep `scroll` for the entry before.
    fn leave_for(&mut self, key: u32, scroll: (f32, f32)) {
        self.positions.insert(self.current, scroll);
        if self.positions.len() > MAX_SCROLL_POSITIONS {
            self.positions.pop_first();
        }
        self.current = key;
        self.pending = None;
    }

    /// Follow `step` of a page whose first scripts run, before it has a scroll position.
    fn begin_with(&mut self, step: &WireHistoryStep) {
        match step {
            WireHistoryStep::Push { key, .. } => self.add(*key),
            WireHistoryStep::Replace { key, .. } | WireHistoryStep::Select { key, .. } => {
                self.current = *key;
            }
            WireHistoryStep::ScrollMode { key, manual } => self.set_manual(*key, *manual),
            WireHistoryStep::Go { .. } | WireHistoryStep::Scrolled { .. } => {}
        }
    }

    /// Move to the new entry `key`, which has the scroll mode of the entry before.
    fn add(&mut self, key: u32) {
        if self.manual.contains(&self.current) {
            self.manual.insert(key);
        }
        self.positions.remove(&key);
        self.current = key;
    }

    fn set_manual(&mut self, key: u32, manual: bool) {
        if manual {
            self.manual.insert(key);
            self.pending = None;
        } else {
            self.manual.remove(&key);
        }
    }

    /// Leave the page where it is, because the user or a script scrolled it.
    pub(super) fn cancel_restore(&mut self) {
        self.pending = None;
    }

    /// Return the position of each entry, for a page that shows `now`.
    fn report(&self, now: (f32, f32)) -> impl Iterator<Item = WireHistoryStep> {
        let whole = |(x, y): (f32, f32)| (x as u32, y as u32);
        let current = (self.current, self.pending.unwrap_or(now));
        self.positions
            .iter()
            .map(|(&key, &position)| (key, position))
            .filter(move |(key, _)| *key != current.0)
            .chain([current])
            .map(move |(key, position)| WireHistoryStep::Scrolled {
                key,
                to: whole(position),
            })
    }
}

/// Give the page in `frame` its scroll position back, once it is long enough or loaded.
///
/// Return whether the page moved, so its layout is old.
pub(super) fn restore_scroll(frame: &mut FrameState) -> bool {
    let Some(to) = frame.history_scroll.pending else {
        return false;
    };
    let limit = max_scroll(&frame.layout, frame.viewport.width, frame.viewport.height);
    let fits = to.0 <= limit.0 && to.1 <= limit.1;
    if !fits && frame.dom.readiness != DocumentReadiness::Complete {
        return false;
    }
    frame.history_scroll.pending = None;
    let to = (to.0.min(limit.0), to.1.min(limit.1));
    if to == (frame.viewport.scroll_x, frame.viewport.scroll_y) {
        return false;
    }
    (frame.viewport.scroll_x, frame.viewport.scroll_y) = to;
    frame.layout_dirty = true;
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
    true
}

/// Follow the history steps in `messages`, before the page applies its new scroll position.
///
/// Return the scroll position that the page gets back.
pub(super) fn follow_history(
    frame: &mut FrameState,
    messages: &[CrossAgentMessage],
) -> Option<(f32, f32)> {
    let mut scroll = (frame.viewport.scroll_x, frame.viewport.scroll_y);
    let mut restored = None;
    for message in messages {
        let CrossAgentMessage::Window(browsr_proto::WireWindowMessage::History(step)) = message
        else {
            continue;
        };
        match step {
            browsr_proto::WireHistoryStep::Push { key, .. } => {
                let is_manual = frame
                    .history_scroll
                    .manual
                    .contains(&frame.history_scroll.current);
                frame.history_scroll.leave_for(*key, scroll);
                frame.history_scroll.set_manual(*key, is_manual);
                restored = None;
            }
            browsr_proto::WireHistoryStep::ScrollMode { key, manual } => {
                frame.history_scroll.set_manual(*key, *manual);
            }
            browsr_proto::WireHistoryStep::Select {
                key,
                restore_scroll,
            } => {
                frame.history_scroll.leave_for(*key, scroll);
                if let Some(&position) = frame.history_scroll.positions.get(key)
                    && *restore_scroll
                {
                    scroll = position;
                    restored = Some(position);
                }
            }
            browsr_proto::WireHistoryStep::Replace { .. }
            | browsr_proto::WireHistoryStep::Go { .. }
            | browsr_proto::WireHistoryStep::Scrolled { .. } => {}
        }
    }
    restored
}

/// Start the history of the new document in `frame`, whose first scripts ran already.
pub(super) fn begin_history(frame: &mut FrameState) {
    let context = frame.frame_tree.history_context();
    let first = usize::try_from(context.index)
        .ok()
        .and_then(|index| context.entries.get(index))
        .map_or(0, |entry| entry.key);
    let mut history = HistoryScroll {
        current: first,
        ..HistoryScroll::default()
    };
    for entry in &context.entries {
        let (x, y) = entry.scroll;
        history.positions.insert(entry.key, (x as f32, y as f32));
        if entry.manual_scroll {
            history.manual.insert(entry.key);
        }
    }
    for message in &frame.queued_agent_messages {
        if let CrossAgentMessage::Window(browsr_proto::WireWindowMessage::History(step)) = message {
            history.begin_with(&step.clone().into());
        }
    }
    let current = history.current;
    if !history.manual.contains(&current) {
        let position = history.positions.get(&current).copied();
        history.pending = position.filter(|&position| position != (0.0, 0.0));
    }
    frame.history_scroll = history;
    // What still waits here belongs to the document before.
    keep_steps(&mut Vec::new(), &mut frame.pending_cross_process_messages);
}

/// Move the history steps in `messages` to the ones that wait for the host.
fn keep_steps(waiting: &mut Vec<WireHistoryStep>, messages: &mut Vec<WireCrossProcessMessage>) {
    messages.retain(|message| {
        let WireCrossProcessMessage::Window(WireWindowMessage::History(step)) = message else {
            return true;
        };
        waiting.push(step.clone());
        false
    });
}

/// Replace the history steps in `messages` with a notice that the host can fetch them.
///
/// The host fetches them one request at a time, so a command never overtakes them.
pub(super) fn announce_steps(frame: &mut FrameState, messages: &mut Vec<WireCrossProcessMessage>) {
    keep_steps(&mut frame.history_scroll.waiting, messages);
    if !frame.history_scroll.waiting.is_empty() {
        messages.push(WireCrossProcessMessage::Window(
            WireWindowMessage::HistoryChanged,
        ));
    }
}

/// Take the history steps that wait in `frame`, in the order that the page made them.
fn take_steps(frame: &mut FrameState) -> Vec<WireHistoryStep> {
    let mut steps = std::mem::take(&mut frame.history_scroll.waiting);
    keep_steps(&mut steps, &mut frame.pending_cross_process_messages);
    frame.queued_agent_messages.retain(|message| {
        let CrossAgentMessage::Window(browsr_proto::WireWindowMessage::History(step)) = message
        else {
            return true;
        };
        steps.push(step.clone().into());
        false
    });
    steps
}

impl CoreRenderer {
    /// Give the page `frame_id` its old scroll position back when it is ready.
    ///
    /// Return whether the page moved, so its scripts have a `scroll` event to get.
    pub(super) fn restore_page_scroll(&mut self, frame_id: u64) -> bool {
        let waiting = |frame: &&mut FrameState| frame.history_scroll.pending.is_some();
        let Some(frame) = self.frames.get_mut(&frame_id).filter(waiting) else {
            return false;
        };
        let before = (frame.viewport.scroll_x, frame.viewport.scroll_y);
        frame.ensure_layout_fresh();
        before != (frame.viewport.scroll_x, frame.viewport.scroll_y)
    }

    /// Move the page `frame_id` to its own entry `select`, and return its waiting steps.
    pub(super) fn page_history(
        &mut self,
        frame_id: u64,
        document_epoch: u64,
        select: Option<u32>,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if frame.document_epoch != document_epoch {
            return Ok(RendererToHost::PageHistorySteps { steps: Vec::new() });
        }
        if let Some(key) = select {
            let root = frame.dom.document_slot();
            let target = ElementHandle {
                slot: root,
                generation: frame.dom.get(root).map_or(0, |node| node.generation),
                doc_id: None,
            };
            let storage = self
                .local_storage_by_origin
                .entry(frame.storage_key())
                .or_default();
            dispatch_user_event_to_frame(
                frame,
                target,
                UserEvent::Traverse { key },
                &self.fetch_cache,
                storage,
            );
        }
        let mut steps = take_steps(frame);
        let now = (frame.viewport.scroll_x, frame.viewport.scroll_y);
        steps.extend(frame.history_scroll.report(now));
        Ok(RendererToHost::PageHistorySteps { steps })
    }
}
