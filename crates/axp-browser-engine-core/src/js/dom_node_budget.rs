//! Limit on live DOM nodes, and reclaim of detached nodes that script no longer holds.

use ecmar::{EcmaResult, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{MAX_CONNECT_HOPS, with_bridge};
use crate::js::ecmar_rt::{
    detached_reclaim_threshold, has_cached_wrapper, mark_detached_full_gc_done,
    record_detached_reclaim_and_needs_full_gc, should_trigger_detached_reclaim,
    sweep_dead_weak_wrappers, update_detached_reclaim_threshold,
};

/// Return `true` when `slot` is connected to `dom`'s root document node.
#[must_use]
pub(crate) fn is_node_connected(dom: &SlabDom, slot: u32) -> bool {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    for _ in 0..MAX_CONNECT_HOPS {
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.parent != NO_NODE {
            cur = node.parent;
            continue;
        }
        if matches!(node.kind, NodeKind::ShadowRoot(_))
            && let Some(host) = node.shadow_host
        {
            cur = host;
            continue;
        }
        return false;
    }
    false
}

/// Sweep dead weak wrappers and reclaim unreachable detached DOM subtrees.
pub(crate) fn reclaim_dead_detached_dom_nodes(vm: &mut Vm) -> usize {
    crate::js::ecmar_rt::sweep_dead_tree_groups(vm);
    let dead = sweep_dead_weak_wrappers(vm);
    if dead.is_empty() {
        return 0;
    }
    let swept = dead.len();
    let mut reclaimed_keys: Vec<(Option<u32>, u32, u32)> = Vec::new();
    let _ = with_bridge(vm, |state| {
        let mut stack = Vec::new();
        for (doc_id, slot, generation) in dead {
            if crate::js::ecmar_rt::has_live_tree_group(vm, doc_id, slot, generation) {
                continue;
            }
            let mut reclaim = false;
            let mut ns_keys = Vec::new();
            let has_ns = !state.element_namespaces.is_empty();
            let mut tpl_frags = Vec::new();
            let dom_opt = if state.active_doc == doc_id {
                Some(&mut state.dom)
            } else {
                doc_id
                    .and_then(|id| state.child_frames.get_mut(&id))
                    .map(|c| &mut c.dom)
            };
            let Some(dom) = dom_opt else { continue };
            let Some(node) = dom.get_checked(slot, generation) else {
                continue;
            };
            if slot == dom.document_slot()
                || matches!(node.kind, NodeKind::Document)
                || node.parent != NO_NODE
                || node.shadow_host.is_some()
                || crate::js::focus_forms::template_owner_slot(vm, doc_id, slot, generation)
                    .is_some()
            {
                continue;
            }
            stack.clear();
            stack.push(slot);
            let mut any_live_wrapper = false;
            while let Some(idx) = stack.pop() {
                let Some(n) = dom.get(idx) else { continue };
                if has_cached_wrapper(vm, doc_id, n.slot_index, n.generation) {
                    any_live_wrapper = true;
                    break;
                }
                if has_ns {
                    ns_keys.push((doc_id, n.slot_index, n.generation));
                }
                if let Some((frag_slot, _)) = crate::js::focus_forms::template_content_slot(
                    vm,
                    doc_id,
                    n.slot_index,
                    n.generation,
                ) {
                    tpl_frags.push(frag_slot);
                    stack.push(frag_slot);
                }
                stack.extend(n.shadow_root);
                stack.extend(n.children.iter().copied());
            }
            if !any_live_wrapper {
                for frag_slot in tpl_frags {
                    let _ = dom.remove_subtree(frag_slot);
                }
                reclaim = dom.remove_subtree(slot) > 0;
            }
            if reclaim {
                reclaimed_keys.push((doc_id, slot, generation));
                if has_ns {
                    for key in ns_keys {
                        state.element_namespaces.remove(&key);
                    }
                }
            }
        }
    });
    crate::js::listener_store::drop_dead_listeners(vm);
    if !reclaimed_keys.is_empty() {
        crate::js::focus_forms::evict_template_fragment_keys(vm, &reclaimed_keys);
    }
    swept
}

fn live_and_limit(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<(usize, usize)> {
    with_bridge(vm, |state| {
        let live = state.dom_for(doc_id).map_or(0, SlabDom::len);
        (live, state.limits.max_created_elements)
    })
}

/// Ensure `doc_id` can allocate `needed` more live DOM nodes within `max_created_elements`.
///
/// Reclaims unreachable detached nodes (and runs GC only on budget exhaustion) before reporting
/// the limit hit.
pub(crate) fn ensure_dom_node_budget(
    vm: &mut Vm,
    doc_id: Option<u32>,
    needed: usize,
) -> EcmaResult<bool> {
    let (live, limit) = live_and_limit(vm, doc_id)?;
    if live.saturating_add(needed) <= limit {
        if should_trigger_detached_reclaim(vm) {
            let threshold = detached_reclaim_threshold(vm);
            let swept = reclaim_dead_detached_dom_nodes(vm);
            if record_detached_reclaim_and_needs_full_gc(vm, swept, threshold) {
                let _ = vm.collect_garbage();
                let _ = reclaim_dead_detached_dom_nodes(vm);
                mark_detached_full_gc_done(vm);
            }
            update_detached_reclaim_threshold(vm);
        }
        return Ok(true);
    }
    reclaim_dead_detached_dom_nodes(vm);
    let (live, limit) = live_and_limit(vm, doc_id)?;
    if live.saturating_add(needed) <= limit {
        update_detached_reclaim_threshold(vm);
        return Ok(true);
    }
    let _ = vm.collect_garbage();
    let _ = reclaim_dead_detached_dom_nodes(vm);
    mark_detached_full_gc_done(vm);
    update_detached_reclaim_threshold(vm);
    let (live, limit) = live_and_limit(vm, doc_id)?;
    Ok(live.saturating_add(needed) <= limit)
}

/// Return remaining live DOM node budget for `doc_id`, reclaiming detached nodes if exhausted.
pub(crate) fn remaining_dom_node_budget(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<usize> {
    let (live, limit) = live_and_limit(vm, doc_id)?;
    if live < limit {
        if should_trigger_detached_reclaim(vm) {
            let threshold = detached_reclaim_threshold(vm);
            let swept = reclaim_dead_detached_dom_nodes(vm);
            if record_detached_reclaim_and_needs_full_gc(vm, swept, threshold) {
                let _ = vm.collect_garbage();
                let _ = reclaim_dead_detached_dom_nodes(vm);
                mark_detached_full_gc_done(vm);
            }
            update_detached_reclaim_threshold(vm);
            let (live, limit) = live_and_limit(vm, doc_id)?;
            return Ok(limit.saturating_sub(live));
        }
        return Ok(limit.saturating_sub(live));
    }
    let _ = vm.collect_garbage();
    let _ = reclaim_dead_detached_dom_nodes(vm);
    mark_detached_full_gc_done(vm);
    update_detached_reclaim_threshold(vm);
    let (live, limit) = live_and_limit(vm, doc_id)?;
    Ok(limit.saturating_sub(live))
}
