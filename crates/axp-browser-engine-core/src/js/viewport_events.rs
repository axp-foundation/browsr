//! `resize` events of windows whose viewport changed.

use std::collections::HashMap;

use ecmar::{EcmaResult, Vm};

use crate::js::child_realm::{for_each_child_realm, with_doc_realm};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_extras::{notify_media_query_changes, sync_active_viewport_globals};
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};

type WindowKey = (Option<u32>, u32);

/// Viewport size that the scripts of each window know.
#[derive(Default)]
struct KnownViewports {
    sizes: HashMap<WindowKey, (u32, u32)>,
}

fn live_viewports(vm: &Vm) -> HashMap<WindowKey, (u32, u32)> {
    with_bridge(vm, |state| {
        let size_of = |doc_id: Option<u32>| {
            let id = state.frame_tree.frame_id_for_doc(doc_id)?;
            state.frame_tree.node(id).map(|n| n.viewport_size)
        };
        let mut live = HashMap::with_capacity(state.child_frames.len().saturating_add(1));
        if let Some(size) = size_of(None) {
            live.insert((None, 0), size);
        }
        for (&doc_id, child) in &state.child_frames {
            if let Some(size) = size_of(Some(doc_id)) {
                live.insert((Some(doc_id), child.generation), size);
            }
        }
        live
    })
    .unwrap_or_default()
}

/// Record the size of windows that opened in this turn, so that only a later change is a resize.
pub(crate) fn note_new_viewports(vm: &mut Vm) {
    let live = live_viewports(vm);
    if get_vm_data::<KnownViewports>(vm).is_none() {
        set_vm_data(vm, KnownViewports::default());
    }
    if let Some(known) = get_vm_data_mut::<KnownViewports>(vm) {
        known.sizes.retain(|key, _| live.contains_key(key));
        for (key, size) in live {
            known.sizes.entry(key).or_insert(size);
        }
    }
}

/// Fire `resize` at each window whose viewport changed, then report changed media queries.
pub(crate) fn run_resize_steps(vm: &mut Vm) -> EcmaResult<()> {
    let live = live_viewports(vm);
    let mut resized: Vec<Option<u32>> = Vec::new();
    if let Some(known) = get_vm_data_mut::<KnownViewports>(vm) {
        for (key, size) in live {
            if known.sizes.insert(key, size).is_some_and(|old| old != size) {
                resized.push(key.0);
            }
        }
    }
    if resized.is_empty() {
        return Ok(());
    }
    resized.sort_unstable();
    sync_active_viewport_globals(vm);
    for_each_child_realm(vm, sync_active_viewport_globals);
    for &doc_id in &resized {
        crate::js::window_events::fire_at_window(vm, doc_id, "Event", "resize", false, &[])?;
        with_doc_realm(vm, doc_id, |vm| {
            crate::js::focus_forms::fire_visual_viewport_resize(vm, doc_id)
        })?;
    }
    notify_media_query_changes(vm)
}
