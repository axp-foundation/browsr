//! Shared `ObservationCache` helpers and 80/20 head/tail retention for `observe` and `query`.

use std::sync::Arc;
use std::time::Duration;

use axp_browser_ipc::{WireNodeEntry, WireNodeRef, WireObservation, WireProjectionPatch};
use axp_core::Error as AxpError;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::adapter::EngineAdapter;
use crate::cache::{DEFAULT_CONFIRM_REVISION_TIMEOUT, ObserveConsistency};
use crate::error::HostError;
use crate::server::provider::schemas::map_host_err;
use crate::server::state::BrowserServerState;

/// Per-frame deadline applied when fanning out `observe`, `find`, or `query` to child frames.
pub(super) const CHILD_FRAME_TIMEOUT: Duration = Duration::from_millis(150);

/// Format a root or child projected node with full semantic and frame identity metadata.
pub(super) fn format_observed_node_json(
    opaque_ref: String,
    frame_id: u64,
    origin_id: u64,
    node: &WireNodeEntry,
) -> Value {
    json!({
        "opaque_ref": opaque_ref,
        "frame_id": frame_id,
        "origin_id": origin_id,
        "role": node.role,
        "label": node.label,
        "value": node.value,
        "bounds": node.bounds,
        "enabled": node.enabled,
        "focused": node.focused,
        "selected": node.selected,
        "expanded": node.expanded,
    })
}

/// Seal child-frame patch nodes into JSON entries, skipping frames that fail to seal.
pub(super) fn seal_child_patch_nodes<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    child_patches: &[WireProjectionPatch],
) -> Vec<Value> {
    let total: usize = child_patches.iter().map(|p| p.nodes.len()).sum();
    let mut out = Vec::with_capacity(total);
    for patch in child_patches {
        for node in &patch.nodes {
            if let Ok(opaque_ref) = state.seal_ref(
                tab_id,
                patch.frame_id,
                patch.origin_id,
                patch.document_epoch,
                node.slot_index,
                node.slot_generation,
            ) {
                out.push(format_observed_node_json(
                    opaque_ref,
                    patch.frame_id,
                    patch.origin_id,
                    node,
                ));
            }
        }
    }
    out
}

/// Fetch child-frame observations concurrently with [`CHILD_FRAME_TIMEOUT`] per frame.
///
/// Preserves deterministic BFS frame order and skips timed-out or errored child frames.
pub(super) async fn fetch_child_observations<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    tab_id: u64,
    frame_ids: Vec<u64>,
    max_nodes: u32,
    consistency: ObserveConsistency,
) -> Vec<WireObservation> {
    let mut set = JoinSet::new();
    for (idx, frame_id) in frame_ids.into_iter().enumerate() {
        let state = Arc::clone(state);
        set.spawn(async move {
            let fut = async {
                match consistency {
                    ObserveConsistency::Cached => {
                        fetch_cached_observation(&state, tab_id, frame_id, max_nodes).await
                    }
                    ObserveConsistency::Consistent | ObserveConsistency::Settled => {
                        fetch_consistent_observation(&state, tab_id, frame_id, max_nodes).await
                    }
                }
            };
            tokio::time::timeout(CHILD_FRAME_TIMEOUT, fut)
                .await
                .ok()
                .and_then(Result::ok)
                .map(|obs| (idx, obs))
        });
    }
    let mut results = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(Some(item)) = joined {
            results.push(item);
        }
    }
    results.sort_by_key(|(idx, _)| *idx);
    results.into_iter().map(|(_, obs)| obs).collect()
}

/// Fan out `find` across root and child frames concurrently.
///
/// The root frame gets [`DEFAULT_CONFIRM_REVISION_TIMEOUT`] and each child [`CHILD_FRAME_TIMEOUT`].
/// Propagates every error from `root_frame_id`, including a timeout, so a busy page never reads as
/// an empty match list. Skips stalled or errored child frames.
pub(super) async fn fetch_subtree_find_refs<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    root_frame_id: u64,
    frame_ids: Vec<u64>,
    query: String,
    limit: u32,
) -> Result<Vec<WireNodeRef>, AxpError> {
    let mut set = JoinSet::new();
    for (idx, frame_id) in frame_ids.into_iter().enumerate() {
        let state = Arc::clone(state);
        let query = query.clone();
        let is_root = frame_id == root_frame_id;
        let budget = if is_root {
            DEFAULT_CONFIRM_REVISION_TIMEOUT
        } else {
            CHILD_FRAME_TIMEOUT
        };
        set.spawn(async move {
            let res =
                tokio::time::timeout(budget, state.adapter().find(frame_id, &query, limit)).await;
            (idx, is_root, res)
        });
    }
    let mut collected: Vec<(usize, Vec<WireNodeRef>)> = Vec::new();
    while let Some(joined) = set.join_next().await {
        let Ok((idx, is_root, outcome)) = joined else {
            continue;
        };
        match outcome {
            Ok(Ok(refs)) => collected.push((idx, refs)),
            Ok(Err(err)) if is_root => return Err(map_host_err(err)),
            Err(_) if is_root => {
                return Err(map_host_err(HostError::RendererUnresponsive {
                    last_known_rev: 0,
                }));
            }
            Ok(Err(_)) | Err(_) => {}
        }
    }
    collected.sort_by_key(|(idx, _)| *idx);
    let mut out = Vec::new();
    let max_matches = limit as usize;
    for (_, refs) in collected {
        let remaining = max_matches.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        out.extend(refs.into_iter().take(remaining));
    }
    Ok(out)
}

pub(super) fn cache_if_patch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    max_nodes: u32,
    obs: &WireObservation,
) {
    if let WireObservation::Patch(patch) = obs
        && patch.is_snapshot
        && let Ok(mut cache) = state.observation_cache().lock()
    {
        cache.insert_with_max_nodes(tab_id, patch.clone(), max_nodes);
    }
}

pub(crate) fn invalidate_tab_cache<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) {
    if let Ok(mut cache) = state.observation_cache().lock() {
        cache.invalidate_tab(tab_id);
    }
}

pub(super) fn invalidate_frame_cache<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    frame_id: u64,
) {
    if let Ok(mut cache) = state.observation_cache().lock() {
        cache.invalidate_frame(frame_id);
    }
}

pub(super) async fn fetch_cached_observation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    frame_id: u64,
    max_nodes: u32,
) -> Result<WireObservation, AxpError> {
    let hit = state
        .observation_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.lookup(frame_id))
        .filter(|cached| cached.max_nodes == max_nodes);
    if let Some(cached) = hit {
        return Ok(WireObservation::Patch(cached.patch));
    }
    let obs = state
        .adapter()
        .observe(frame_id, None, max_nodes)
        .await
        .map_err(map_host_err)?;
    cache_if_patch(state, tab_id, max_nodes, &obs);
    Ok(obs)
}

pub(super) async fn fetch_consistent_observation<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    frame_id: u64,
    max_nodes: u32,
) -> Result<WireObservation, AxpError> {
    let last_known_rev = state
        .observation_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(frame_id).map(|entry| entry.mutation_seq))
        .unwrap_or(0);
    let wm = tokio::time::timeout(
        DEFAULT_CONFIRM_REVISION_TIMEOUT,
        state.adapter().watermark(frame_id),
    )
    .await
    .map_err(|_| map_host_err(HostError::RendererUnresponsive { last_known_rev }))?
    .map_err(map_host_err)?;

    let hit = state.observation_cache().lock().ok().and_then(|mut cache| {
        if let Some(cached) = cache
            .lookup_if_fresh(frame_id, wm.document_epoch, wm.mutation_seq)
            .filter(|entry| entry.max_nodes == max_nodes)
        {
            Some(cached)
        } else {
            cache.invalidate_frame(frame_id);
            None
        }
    });
    if let Some(cached) = hit {
        return Ok(WireObservation::Patch(cached.patch));
    }

    let obs = tokio::time::timeout(
        DEFAULT_CONFIRM_REVISION_TIMEOUT,
        state.adapter().observe(frame_id, None, max_nodes),
    )
    .await
    .map_err(|_| map_host_err(HostError::RendererUnresponsive { last_known_rev }))?
    .map_err(map_host_err)?;
    cache_if_patch(state, tab_id, max_nodes, &obs);
    Ok(obs)
}

/// Retain 80% head and 20% tail items when `all.len() > cap`, returning `(kept, dropped)`.
pub(super) fn apply_head_tail_budget<T>(mut all: Vec<T>, cap: usize) -> (Vec<T>, usize) {
    if all.len() <= cap {
        return (all, 0);
    }
    if cap == 0 {
        let dropped = all.len();
        return (Vec::new(), dropped);
    }
    let head_count = ((cap * 4) / 5).max(1);
    let tail_count = cap.saturating_sub(head_count);
    let dropped = all.len().saturating_sub(cap);
    let tail_start = all.len().saturating_sub(tail_count);
    let tail = all.split_off(tail_start);
    all.truncate(head_count);
    all.extend(tail);
    (all, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::ActRequest;

    struct StalledFindAdapter;

    impl EngineAdapter for StalledFindAdapter {
        async fn open_url(
            &self,
            _tab_id: u64,
            _url: &str,
        ) -> Result<crate::adapter::NavigatedState, HostError> {
            Err(HostError::FaultInjected("unused".to_owned()))
        }

        async fn navigate(
            &self,
            _tab_id: u64,
            _frame_id: u64,
            _url: &str,
        ) -> Result<crate::adapter::NavigatedState, HostError> {
            Err(HostError::FaultInjected("unused".to_owned()))
        }

        async fn watermark(
            &self,
            frame_id: u64,
        ) -> Result<crate::adapter::WatermarkState, HostError> {
            Ok(crate::adapter::WatermarkState {
                frame_id,
                document_epoch: 1,
                mutation_seq: 8,
                cursor: 8,
            })
        }

        async fn wait_settled(
            &self,
            frame_id: u64,
            _quiet_window_ms: u64,
            _max_wait_ms: u64,
        ) -> Result<crate::adapter::SettledState, HostError> {
            Ok(crate::adapter::SettledState {
                frame_id,
                document_epoch: 1,
                mutation_seq: 8,
                cursor: 8,
                settled: true,
            })
        }

        async fn observe(
            &self,
            frame_id: u64,
            _since_cursor: Option<u64>,
            _max_nodes: u32,
        ) -> Result<WireObservation, HostError> {
            Ok(WireObservation::Unchanged {
                frame_id,
                cursor: 8,
                mutation_seq: 8,
            })
        }

        async fn find(
            &self,
            _frame_id: u64,
            _query: &str,
            _limit: u32,
        ) -> Result<Vec<axp_browser_ipc::WireNodeRef>, HostError> {
            std::future::pending().await
        }

        async fn act(
            &self,
            _request: ActRequest,
        ) -> Result<crate::adapter::ActionResult, HostError> {
            Err(HostError::FaultInjected("unused".to_owned()))
        }

        async fn push_control_generation(&self, control_generation: u64) -> Result<u64, HostError> {
            Ok(control_generation)
        }

        async fn capture(
            &self,
            _frame_id: u64,
            _max_width: u32,
            _max_height: u32,
        ) -> Result<crate::adapter::CaptureResult, HostError> {
            Err(HostError::FaultInjected("unused".to_owned()))
        }

        async fn send_input(
            &self,
            _frame_id: u64,
            _event: axp_browser_ipc::WireInputEvent,
        ) -> Result<crate::adapter::InputResult, HostError> {
            Err(HostError::FaultInjected("unused".to_owned()))
        }

        async fn query_devtools(
            &self,
            _frame_id: u64,
        ) -> Result<axp_browser_proto::DevToolsSnapshot, HostError> {
            Ok(axp_browser_proto::DevToolsSnapshot::default())
        }

        async fn close(&self, _tab_id: u64) -> Result<(), HostError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn stalled_root_find_reports_error_and_stalled_child_is_skipped() {
        let state = Arc::new(BrowserServerState::new(Arc::new(StalledFindAdapter)).expect("state"));

        let child_only = fetch_subtree_find_refs(&state, 1, vec![2], "Pay".to_owned(), 5)
            .await
            .expect("a stalled child frame is skipped");
        assert!(child_only.is_empty());

        fetch_subtree_find_refs(&state, 1, vec![1], "Pay".to_owned(), 5)
            .await
            .expect_err("a stalled root frame must not read as an empty match list");
    }
}
