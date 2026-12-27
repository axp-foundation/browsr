//! Spec-ordered script execution phases (classic, defer, module, and lifecycle)
//! for [`CoreRenderer`] benchmark and pending-script finalization.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::js::{JsLimits, JsRealmActor};

use super::bench_subresources::{
    record_turn_subresource_hints, restore_turn_state, take_turn_state,
};
use super::frame_state::{FetchCacheMap, FrameState, apply_turn_side_effects};
use super::script_manifest::{
    ClassicScriptRun, PendingScriptEntry, build_paused_script_entries,
    collect_written_external_scripts, find_external_script_slot, find_inline_classic_script_slot,
};

/// Script sources matched to their elements and grouped by execution phase.
#[derive(Default)]
struct ScriptPhases {
    classic: Vec<(String, Option<(u32, u32)>)>,
    defer: Vec<(String, Option<(u32, u32)>)>,
    module: Vec<(String, String)>,
}

fn resolve_script_phases(frame: &FrameState, entries: &[PendingScriptEntry]) -> ScriptPhases {
    let mut phases = ScriptPhases::default();
    let mut assigned_slots = frame.executed_script_slots.clone();

    for entry in entries {
        match entry {
            PendingScriptEntry::ImportMap(_) => {}
            PendingScriptEntry::InlineClassic(src) => {
                let slot = find_inline_classic_script_slot(&frame.dom, src, &assigned_slots);
                if let Some(pair) = slot {
                    assigned_slots.insert(pair);
                }
                phases.classic.push((src.clone(), slot));
            }
            PendingScriptEntry::ExternalClassic {
                raw_url,
                resolved_url,
            }
            | PendingScriptEntry::ExternalDefer {
                raw_url,
                resolved_url,
            } => {
                let src = frame
                    .script_sources
                    .get(resolved_url)
                    .or_else(|| frame.script_sources.get(raw_url));
                if let Some(code) = src {
                    let slot = find_external_script_slot(
                        &frame.dom,
                        &frame.url,
                        raw_url,
                        resolved_url,
                        &assigned_slots,
                    );
                    if let Some(pair) = slot {
                        assigned_slots.insert(pair);
                    }
                    if slot.is_some()
                        || find_external_script_slot(
                            &frame.dom,
                            &frame.url,
                            raw_url,
                            resolved_url,
                            &std::collections::HashSet::new(),
                        )
                        .is_none()
                    {
                        if matches!(entry, PendingScriptEntry::ExternalClassic { .. }) {
                            phases.classic.push((code.to_string(), slot));
                        } else {
                            phases.defer.push((code.to_string(), slot));
                        }
                    }
                }
            }
            PendingScriptEntry::InlineModule(src) => {
                phases.module.push((frame.url.clone(), src.clone()));
            }
            PendingScriptEntry::ExternalModule {
                raw_url,
                resolved_url,
            } => {
                let src = frame
                    .module_sources
                    .get(resolved_url)
                    .or_else(|| frame.module_sources.get(raw_url))
                    .map(|m| m.source.clone());
                if let Some(source) = src {
                    phases
                        .module
                        .push((resolved_url.clone(), source.to_string()));
                }
            }
        }
    }
    phases
}

/// Take the classic scripts that no loading parser-blocking script precedes.
///
/// Deferred, `async`, and module entries stay queued until every script has loaded.
pub(super) fn take_unblocked_classic_entries(frame: &mut FrameState) -> Vec<PendingScriptEntry> {
    let mut unblocked = Vec::new();
    let mut waiting = Vec::new();
    let mut blocked = false;
    for entry in std::mem::take(&mut frame.pending_script_order) {
        blocked = blocked
            || matches!(
                &entry,
                PendingScriptEntry::ExternalClassic { resolved_url, .. }
                    if frame.pending_script_urls.contains(resolved_url)
            );
        let is_classic = matches!(
            entry,
            PendingScriptEntry::InlineClassic(_) | PendingScriptEntry::ExternalClassic { .. }
        );
        if is_classic && !blocked {
            unblocked.push(entry);
        } else {
            waiting.push(entry);
        }
    }
    frame.pending_script_order = waiting;
    unblocked
}

/// Run `entries` from [`take_unblocked_classic_entries`] while later scripts are still loading.
pub(super) fn run_unblocked_classic_entries(
    frame: &mut FrameState,
    entries: &[PendingScriptEntry],
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let waiting = std::mem::take(&mut frame.pending_script_order);
    let phases = resolve_script_phases(frame, entries);
    run_classic_entries_with_write_pause(
        frame,
        phases.classic,
        phases.defer,
        &phases.module,
        limits,
        max_hints,
        fetch_cache,
        local_storage,
    );
    // A `document.write` pause leaves its remaining entries queued ahead of `waiting`.
    frame.pending_script_order.extend(waiting);
}

pub(super) fn run_ordered_script_phases(
    frame: &mut FrameState,
    entries: &[PendingScriptEntry],
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let ScriptPhases {
        classic: classic_items,
        defer: defer_items,
        module: module_phase,
    } = resolve_script_phases(frame, entries);

    if run_classic_entries_with_write_pause(
        frame,
        classic_items,
        defer_items,
        &module_phase,
        limits,
        max_hints,
        fetch_cache,
        local_storage,
    ) {
        return;
    }
    for (entry_url, source) in module_phase {
        eval_module_step(
            frame,
            &entry_url,
            &source,
            limits,
            max_hints,
            fetch_cache,
            local_storage,
        );
    }
    let _ = dispatch_lifecycle_step(frame, false, limits, max_hints, fetch_cache, local_storage);
}

#[allow(clippy::too_many_arguments)]
fn run_classic_entries_with_write_pause(
    frame: &mut FrameState,
    classic_items: Vec<(String, Option<(u32, u32)>)>,
    defer_items: Vec<(String, Option<(u32, u32)>)>,
    module_phase: &[(String, String)],
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    let all_classic: Vec<ClassicScriptRun> = classic_items
        .into_iter()
        .map(|(s, slot)| (s, slot, false))
        .chain(defer_items.into_iter().map(|(s, slot)| (s, slot, true)))
        .collect();
    for idx in 0..all_classic.len() {
        let (ref src, slot, _) = all_classic[idx];
        if let Some(pair) = slot {
            if !frame.executed_script_slots.insert(pair) {
                continue;
            }
            if let Some(node) = frame.dom.get_mut(pair.0)
                && node.generation == pair.1
            {
                node.script_already_started = true;
            }
        }
        let written_slots = eval_classic_step(
            frame,
            src,
            slot,
            limits,
            max_hints,
            fetch_cache,
            local_storage,
        );
        let added = collect_written_external_scripts(
            &frame.dom,
            &frame.url,
            &written_slots,
            &frame.executed_script_slots,
        );
        if added.is_empty() {
            continue;
        }
        let mut paused_entries = Vec::new();
        let mut queued_any = false;
        for (raw_url, resolved_url) in added {
            if frame.script_sources.contains_key(&resolved_url)
                || frame.script_sources.contains_key(&raw_url)
            {
                paused_entries.push(PendingScriptEntry::ExternalClassic {
                    raw_url,
                    resolved_url,
                });
                continue;
            }
            if frame.pending_tick_subresources.len() >= max_hints {
                break;
            }
            if frame.seen_subresource_urls.insert(resolved_url.clone())
                || frame.pending_script_urls.contains(&resolved_url)
            {
                if !frame.pending_script_urls.contains(&resolved_url) {
                    frame
                        .pending_tick_subresources
                        .push(WireSubresourceHint::get(
                            WireSubresourceKind::Script,
                            resolved_url.clone(),
                        ));
                }
                frame.pending_script_urls.insert(resolved_url.clone());
                paused_entries.push(PendingScriptEntry::ExternalClassic {
                    raw_url,
                    resolved_url,
                });
                queued_any = true;
            }
        }
        if !paused_entries.is_empty() && queued_any {
            frame.pending_script_order = build_paused_script_entries(
                &frame.dom,
                &frame.url,
                paused_entries,
                &all_classic[idx + 1..],
                module_phase,
                &frame.executed_script_slots,
            );
            frame.lifecycle_dispatched = false;
            return true;
        }
    }
    false
}

fn eval_classic_step(
    frame: &mut FrameState,
    source: &str,
    current_script: Option<(u32, u32)>,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Vec<(u32, u32)> {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = take_turn_state(frame, local_storage);
    let actor = frame
        .js_actor
        .get_or_insert_with(|| JsRealmActor::new(epoch));
    let (returned, result) = actor.eval_script_with_current(
        turn_state,
        source.to_owned(),
        current_script,
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    restore_turn_state(frame, local_storage, returned);
    match result {
        Ok(outcome) => {
            finish_turn_outcome(frame, &outcome, max_hints);
            outcome.written_script_slots
        }
        Err(err) => {
            frame.last_script_error = Some(err.to_string());
            Vec::new()
        }
    }
}

fn eval_module_step(
    frame: &mut FrameState,
    entry_url: &str,
    source: &str,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    let epoch = frame.document_epoch;
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let import_map = Arc::clone(&frame.import_map);
    let turn_state = take_turn_state(frame, local_storage);
    let actor = frame
        .js_actor
        .get_or_insert_with(|| JsRealmActor::new(epoch));
    let (returned, outcome, err) = actor.eval_module_graph(
        turn_state,
        entry_url.to_owned(),
        source.to_owned(),
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        module_sources,
        import_map,
        raf_mode,
        farbling_seed,
    );
    restore_turn_state(frame, local_storage, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    finish_turn_outcome(frame, &outcome, max_hints);
}

/// Fire the lifecycle events that the document has not fired yet.
///
/// `load` waits for child frames unless `frames_settled` is set.
pub(super) fn dispatch_lifecycle_step(
    frame: &mut FrameState,
    frames_settled: bool,
    limits: JsLimits,
    max_hints: usize,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> Option<crate::js::JsRunOutcome> {
    let url = frame.url.clone();
    let raf_mode = frame.js_raf_mode;
    let farbling_seed = frame.js_farbling_seed;
    let module_sources = Arc::clone(&frame.module_sources);
    let mut actor = frame.js_actor.take()?;
    let turn_state = take_turn_state(frame, local_storage);
    let (returned, outcome, err) = actor.dispatch_lifecycle(
        turn_state,
        frames_settled,
        limits,
        Some(url),
        Arc::clone(fetch_cache),
        module_sources,
        raf_mode,
        farbling_seed,
    );
    frame.js_actor = Some(actor);
    restore_turn_state(frame, local_storage, returned);
    if let Some(error) = err {
        frame.last_script_error = Some(error.to_string());
    }
    finish_turn_outcome(frame, &outcome, max_hints);
    Some(outcome)
}

pub(super) fn finish_turn_outcome(
    frame: &mut FrameState,
    outcome: &crate::js::JsRunOutcome,
    max_hints: usize,
) {
    apply_turn_side_effects(frame, outcome);
    frame
        .queued_agent_messages
        .extend(outcome.outbound_agent_messages.iter().cloned());
    record_turn_subresource_hints(frame, outcome, max_hints);
}
