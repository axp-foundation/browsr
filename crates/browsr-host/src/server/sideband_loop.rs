//! Live `AF_UNIX` presentation sideband accept loop wired to [`BrowserServerState`].

use std::sync::Arc;

use browsr_present::{SidebandServer, ViewerInputEvent, verify_peer_uid};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, watch};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::state::BrowserServerState;
use crate::viewer::ViewerBridge;

/// Hard cap on concurrent viewer sideband connections.
pub const MAX_CONCURRENT_VIEWERS: usize = 16;

#[derive(Debug, Clone, Copy)]
struct SidebandTabBinding {
    tab_id: u64,
    bound_control_gen: u64,
}

/// Accept viewer sideband connections on `listener`, authenticate them against active tab
/// surface tokens, publish live captured frames, and dispatch human input until `shutdown_rx`
/// resolves to `true`.
pub async fn run_sideband_accept_loop<A: EngineAdapter + 'static>(
    listener: UnixListener,
    state: Arc<BrowserServerState<A>>,
    expected_uid: u32,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let viewer_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_VIEWERS));
    loop {
        let accept_res = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };
        let Ok((stream, _)) = accept_res else {
            break;
        };
        if verify_peer_uid(&stream, expected_uid).is_err() {
            drop(stream);
            continue;
        }
        let Ok(permit) = Arc::clone(&viewer_permits).try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let state_clone = Arc::clone(&state);
        let conn_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            handle_sideband_connection(stream, state_clone, expected_uid, conn_shutdown).await;
        });
    }
}

async fn collect_surface_candidates<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Vec<(SidebandTabBinding, String)> {
    let snapshots = state.list_snapshots();
    let mut candidates = Vec::new();
    for snap in snapshots {
        if let Ok(tab) = state.get_tab(snap.tab_id).await
            && let Some(token) = tab.surface_token
        {
            candidates.push((
                SidebandTabBinding {
                    tab_id: tab.tab_id,
                    bound_control_gen: tab.arbiter.control_generation(),
                },
                token,
            ));
        }
    }
    candidates
}

async fn capture_and_publish<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    bridge: &ViewerBridge,
    tab_id: u64,
    frame_id: u64,
    viewport_rev: u64,
) -> Result<(), HostError> {
    let (width, height) = state.commands().page_area()?;
    // An agent can hold the token of this stream.
    let capture = state
        .adapter()
        .capture_redacted(frame_id, width, height)
        .await?;
    let _ = bridge
        .publish_frame_for_tab(
            tab_id,
            frame_id,
            viewport_rev,
            capture.width,
            capture.height,
            &capture.rgba,
        )
        .await?;
    Ok(())
}

async fn publish_visible_panes<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    bridge: &ViewerBridge,
    window_id: u64,
    fallback_tab_id: u64,
) -> Result<(), HostError> {
    let pane_ids = state
        .ui_split_tree_for_window(window_id)
        .map(|tree| tree.leaf_tab_ids())
        .filter(|ids| !ids.is_empty())
        .unwrap_or_else(|| vec![fallback_tab_id]);
    for tid in pane_ids {
        if let Ok(tab) = state.get_tab(tid).await
            && tab.root_frame_id != 0
        {
            capture_and_publish(state, bridge, tid, tab.root_frame_id, tab.viewport_rev).await?;
        }
    }
    Ok(())
}

fn unwrap_sideband_target(
    event: ViewerInputEvent,
    bound_tab_id: u64,
    bound_control_gen: u64,
) -> (u64, Option<u64>, ViewerInputEvent, bool) {
    match event {
        ViewerInputEvent::TargetPane { tab_id, event } => {
            let expected_gen = (tab_id == bound_tab_id).then_some(bound_control_gen);
            (tab_id, expected_gen, *event, true)
        }
        other => (bound_tab_id, Some(bound_control_gen), other, false),
    }
}

async fn handle_sideband_connection<A: EngineAdapter + 'static>(
    stream: UnixStream,
    state: Arc<BrowserServerState<A>>,
    expected_uid: u32,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if verify_peer_uid(&stream, expected_uid).is_err() {
        return;
    }
    let candidates = collect_surface_candidates(&state).await;
    let Ok((server, mut binding)) =
        SidebandServer::authenticate_viewer_matching(stream, &candidates, expected_uid).await
    else {
        return;
    };
    let mut bridge = ViewerBridge::new(server);
    let Ok(initial_tab) = state.get_tab(binding.tab_id).await else {
        return;
    };
    if publish_visible_panes(&state, &bridge, initial_tab.window_id, initial_tab.tab_id)
        .await
        .is_err()
    {
        return;
    }

    loop {
        let event = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return;
                }
                continue;
            }
            res = bridge.recv_input() => match res {
                Ok(ev) => ev,
                Err(_) => return,
            },
        };
        if matches!(event, ViewerInputEvent::AckFrame { .. }) {
            continue;
        }
        if let ViewerInputEvent::FocusPane { tab_id } = event {
            if let Ok(target) = state.get_tab(tab_id).await {
                let _ = state.set_active_tab_for_window(target.window_id, target.tab_id);
                binding.tab_id = target.tab_id;
                binding.bound_control_gen = target.arbiter.control_generation();
                let _ =
                    publish_visible_panes(&state, &bridge, target.window_id, target.tab_id).await;
            }
            continue;
        }
        let (target_tab_id, expected_gen, inner_event, is_targeted) =
            unwrap_sideband_target(event, binding.tab_id, binding.bound_control_gen);
        let Ok(target) = state.get_tab(target_tab_id).await else {
            if is_targeted {
                continue;
            }
            return;
        };
        let control_gen = expected_gen.unwrap_or_else(|| target.arbiter.control_generation());
        if let Ok(Some(_)) = bridge
            .dispatch_input(
                state.adapter(),
                &target.arbiter,
                target.root_frame_id,
                control_gen,
                inner_event,
            )
            .await
        {
            let _ = publish_visible_panes(&state, &bridge, target.window_id, binding.tab_id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_pane_routes_to_target_tab_without_mutating_binding() {
        let bound_tab_id = 1;
        let bound_control_gen = 7;
        let ev = ViewerInputEvent::TargetPane {
            tab_id: 2,
            event: Box::new(ViewerInputEvent::Wheel { dx: 0.0, dy: 120.0 }),
        };
        let (target_tab, expected_gen, inner, is_targeted) =
            unwrap_sideband_target(ev, bound_tab_id, bound_control_gen);
        assert!(is_targeted);
        assert_eq!(target_tab, 2);
        assert_eq!(expected_gen, None);
        assert!(matches!(
            inner,
            ViewerInputEvent::Wheel { dx, dy } if dx.abs() < 1e-6 && (dy - 120.0).abs() < 1e-6
        ));

        let same = ViewerInputEvent::TargetPane {
            tab_id: 1,
            event: Box::new(ViewerInputEvent::PointerLeave),
        };
        let (target_tab, expected_gen, inner, is_targeted) =
            unwrap_sideband_target(same, bound_tab_id, bound_control_gen);
        assert!(is_targeted);
        assert_eq!(target_tab, 1);
        assert_eq!(expected_gen, Some(bound_control_gen));
        assert!(matches!(inner, ViewerInputEvent::PointerLeave));
    }
}
