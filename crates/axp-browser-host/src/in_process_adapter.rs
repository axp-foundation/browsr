//! `InProcessTestAdapter`: an [`EngineAdapter`] over simulated frames for host tests.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use axp_browser_ipc::{
    NO_PARENT_SLOT, WireActionOp, WireInputEvent, WireNodeEntry, WireNodeRef, WireObservation,
    WireProjectionPatch,
};
use axp_browser_proto::DevToolsSnapshot;

use crate::adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, InputResult, NavigatedState,
    SettledState, WatermarkState,
};
use crate::error::HostError;

#[derive(Debug, Clone)]
struct SimFrame {
    tab_id: u64,
    frame_id: u64,
    origin_id: u64,
    document_epoch: u64,
    url: String,
    mutation_seq: u64,
    cursor: u64,
    nodes: HashMap<u32, WireNodeEntry>,
}

#[derive(Debug, Default)]
struct InProcessState {
    next_frame_id: u64,
    next_origin_id: u64,
    live_control_generation: u64,
    frames: HashMap<u64, SimFrame>,
    injected_errors: VecDeque<HostError>,
}

/// Deterministic in-process `EngineAdapter` for host and renderer-loop tests.
#[derive(Debug, Clone, Default)]
pub struct InProcessTestAdapter {
    state: Arc<Mutex<InProcessState>>,
}

impl InProcessTestAdapter {
    /// Create a new `InProcessTestAdapter` at `control_generation = 0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inject a fault returned by the next adapter operation.
    pub fn inject_next_error(&self, error: HostError) {
        if let Ok(mut state) = self.state.lock() {
            state.injected_errors.push_back(error);
        }
    }

    /// Return the renderer's current fenced `control_generation`.
    #[must_use]
    pub fn live_control_generation(&self) -> u64 {
        self.state
            .lock()
            .map_or(0, |state| state.live_control_generation)
    }

    /// Apply scripted node mutations to `frame_id` and bump `mutation_seq` and `cursor`.
    pub fn script_mutation(
        &self,
        frame_id: u64,
        nodes: Vec<WireNodeEntry>,
        removed_slots: &[u32],
    ) -> Result<WatermarkState, HostError> {
        let mut state = self.lock_state()?;
        let frame = state
            .frames
            .get_mut(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        for slot in removed_slots {
            frame.nodes.remove(slot);
        }
        for node in nodes {
            frame.nodes.insert(node.slot_index, node);
        }
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(WatermarkState {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
        })
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, InProcessState>, HostError> {
        self.state
            .lock()
            .map_err(|_| HostError::FaultInjected("adapter state mutex poisoned".to_string()))
    }

    fn take_injected_error(state: &mut InProcessState) -> Result<(), HostError> {
        if let Some(err) = state.injected_errors.pop_front() {
            return Err(err);
        }
        Ok(())
    }
}

fn default_document_node(url: &str) -> WireNodeEntry {
    WireNodeEntry {
        slot_index: 0,
        slot_generation: 1,
        parent_slot: NO_PARENT_SLOT,
        role: "document".to_string(),
        label: url.to_string(),
        value: None,
        bounds: [0.0, 0.0, 1280.0, 720.0],
        enabled: Some(true),
        focused: None,
        selected: None,
        expanded: None,
    }
}

fn build_snapshot(frame: &SimFrame, max_nodes: u32) -> WireProjectionPatch {
    let mut nodes: Vec<WireNodeEntry> = frame.nodes.values().cloned().collect();
    nodes.sort_by_key(|node| node.slot_index);
    nodes.truncate(max_nodes as usize);
    WireProjectionPatch {
        frame_id: frame.frame_id,
        origin_id: frame.origin_id,
        document_epoch: frame.document_epoch,
        cursor: frame.cursor,
        mutation_seq: frame.mutation_seq,
        is_snapshot: true,
        nodes,
        removed_slots: Vec::new(),
        geometry_scroll_deltas: Vec::new(),
    }
}

impl EngineAdapter for InProcessTestAdapter {
    async fn open_url(&self, tab_id: u64, url: &str) -> Result<NavigatedState, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        state.next_frame_id = state.next_frame_id.saturating_add(1);
        state.next_origin_id = state.next_origin_id.saturating_add(1);
        let frame_id = state.next_frame_id;
        let origin_id = state.next_origin_id;
        let mut nodes = HashMap::new();
        nodes.insert(0, default_document_node(url));
        let frame = SimFrame {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_string(),
            mutation_seq: 1,
            cursor: 1,
            nodes,
        };
        state.frames.insert(frame_id, frame);
        Ok(NavigatedState {
            tab_id,
            frame_id,
            origin_id,
            document_epoch: 1,
            url: url.to_string(),
            posted: false,
        })
    }

    async fn navigate(
        &self,
        tab_id: u64,
        frame_id: u64,
        url: &str,
    ) -> Result<NavigatedState, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let next_origin_id = state.next_origin_id.saturating_add(1);
        state.next_origin_id = next_origin_id;
        let frame = state
            .frames
            .get_mut(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        frame.tab_id = tab_id;
        frame.origin_id = next_origin_id;
        frame.document_epoch = frame.document_epoch.saturating_add(1);
        frame.url = url.to_string();
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        frame.nodes.clear();
        frame.nodes.insert(0, default_document_node(url));
        Ok(NavigatedState {
            tab_id: frame.tab_id,
            frame_id: frame.frame_id,
            origin_id: frame.origin_id,
            document_epoch: frame.document_epoch,
            url: frame.url.clone(),
            posted: false,
        })
    }

    async fn watermark(&self, frame_id: u64) -> Result<WatermarkState, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        Ok(WatermarkState {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
        })
    }

    async fn wait_settled(
        &self,
        frame_id: u64,
        _quiet_window_ms: u64,
        _max_wait_ms: u64,
    ) -> Result<SettledState, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        Ok(SettledState {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
            settled: true,
        })
    }

    async fn observe(
        &self,
        frame_id: u64,
        since_cursor: Option<u64>,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        if let Some(cursor) = since_cursor
            && cursor == frame.cursor
        {
            return Ok(WireObservation::Unchanged {
                frame_id: frame.frame_id,
                cursor: frame.cursor,
                mutation_seq: frame.mutation_seq,
            });
        }
        Ok(WireObservation::Patch(build_snapshot(frame, max_nodes)))
    }

    async fn find(
        &self,
        frame_id: u64,
        query: &str,
        limit: u32,
    ) -> Result<Vec<WireNodeRef>, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        let needle = query.to_ascii_lowercase();
        let mut matches: Vec<WireNodeRef> = frame
            .nodes
            .values()
            .filter(|node| {
                node.label.to_ascii_lowercase().contains(&needle)
                    || node.role.to_ascii_lowercase().contains(&needle)
            })
            .map(|node| WireNodeRef {
                frame_id: frame.frame_id,
                origin_id: frame.origin_id,
                document_epoch: frame.document_epoch,
                slot_index: node.slot_index,
                slot_generation: node.slot_generation,
            })
            .collect();
        matches.sort_by_key(|node| node.slot_index);
        matches.truncate(limit as usize);
        Ok(matches)
    }

    async fn act(&self, request: ActRequest) -> Result<ActionResult, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let live_gen = state.live_control_generation;
        if request.control_generation != live_gen {
            return Err(HostError::StaleControlGeneration {
                expected: live_gen,
                actual: request.control_generation,
            });
        }
        let frame = state
            .frames
            .get_mut(&request.frame_id)
            .ok_or(HostError::UnknownFrame(request.frame_id))?;
        if frame.origin_id != request.origin_id || frame.document_epoch != request.document_epoch {
            return Ok(ActionResult {
                applied: false,
                mutation_seq: frame.mutation_seq,
                detail: Some("stale frame identity".to_string()),
                dialogs: Vec::new(),
            });
        }
        let Some(node) = frame.nodes.get_mut(&request.slot_index) else {
            return Ok(ActionResult {
                applied: false,
                mutation_seq: frame.mutation_seq,
                detail: Some("unknown slot".to_string()),
                dialogs: Vec::new(),
            });
        };
        if node.slot_generation != request.slot_generation {
            return Ok(ActionResult {
                applied: false,
                mutation_seq: frame.mutation_seq,
                detail: Some("stale slot generation".to_string()),
                dialogs: Vec::new(),
            });
        }
        match request.op {
            WireActionOp::InputText { text } | WireActionOp::InputTextOpts { text, .. } => {
                node.value = Some(text);
            }
            WireActionOp::SetDate { value } => {
                node.value = Some(value);
            }
            _ => {}
        }
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(ActionResult {
            applied: true,
            mutation_seq: frame.mutation_seq,
            detail: None,
            dialogs: Vec::new(),
        })
    }

    async fn send_input(
        &self,
        frame_id: u64,
        _event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        Ok(InputResult {
            applied: false,
            navigation: None,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
            copied_text: None,
            follow_up: None,
            pointer: None,
        })
    }

    async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        if control_generation > state.live_control_generation {
            state.live_control_generation = control_generation;
        }
        Ok(state.live_control_generation)
    }

    async fn capture(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
    ) -> Result<CaptureResult, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        if !state.frames.contains_key(&frame_id) {
            return Err(HostError::UnknownFrame(frame_id));
        }
        let width = max_width.min(1);
        let height = max_height.min(1);
        let rgba = vec![255u8; (width * height * 4) as usize];
        Ok(CaptureResult {
            width,
            height,
            rgba,
            sensitive_rects: Vec::new(),
        })
    }

    async fn query_devtools(&self, frame_id: u64) -> Result<DevToolsSnapshot, HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        let frame = state
            .frames
            .get(&frame_id)
            .ok_or(HostError::UnknownFrame(frame_id))?;
        Ok(DevToolsSnapshot {
            url: frame.url.clone(),
            title: frame.url.clone(),
            ..DevToolsSnapshot::default()
        })
    }

    async fn close(&self, tab_id: u64) -> Result<(), HostError> {
        let mut state = self.lock_state()?;
        Self::take_injected_error(&mut state)?;
        state.frames.retain(|_, frame| frame.tab_id != tab_id);
        Ok(())
    }
}
