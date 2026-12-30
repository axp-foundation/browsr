//! Animation part of a frame: move the time, settle promises, and send events.

use std::sync::Arc;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{
    AnimationNews, FrameTime, ScriptKeyframes, animation_key, frame_time_ms, run_animation_frame,
    set_script_animations_due,
};
use crate::js::child_realm::with_doc_realm;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::js_undef;
use crate::js::iframe::read_doc_dom;
use crate::js::web_apis::{TimerEntry, push_host_timer};

use super::animation::{
    Source, due_ms, elapsed_ms, has_frames, report_cancel, show_effect, state, state_mut, step,
    update_finished, view,
};
use super::clock::PlayState;
use super::effect::effect_state;
use super::events::{playback_kind, queue_playback_event, send_css_event, send_playback_events};
use super::registry::{PlaybackEventKind, registry, registry_mut};

/// Longest wait of the timer that finishes an animation in a document without frames.
const MAX_TIMER_MS: f64 = 60_000.0;

/// Move the animations of all documents to the frame at `now`, and send their events.
pub(crate) fn run_animation_steps(vm: &mut Vm, now: f64) -> EcmaResult<()> {
    let mut docs: Vec<Option<u32>> = with_bridge(vm, |state| {
        state.child_frames.keys().copied().map(Some).collect()
    })?;
    docs.push(None);
    docs.sort_unstable();
    let mut news = Vec::new();
    for doc_id in docs {
        let (doc, doc_news) = read_doc_dom(vm, doc_id, |state| {
            let seq = state.dom.style_change_seq();
            let news = run_animation_frame(&mut state.dom, FrameTime::Timeline(now));
            if state.dom.style_change_seq() != seq {
                state.dom_mutated = true;
            }
            let is_live = frame_time_ms(&state.dom).is_some();
            (is_live.then(|| animation_key(&state.dom)), news)
        })?;
        let Some(key) = doc else { continue };
        step_scripts(vm, doc_id, now)?;
        for item in doc_news {
            tell_css_object(vm, key, &item)?;
            news.push((doc_id, item));
        }
    }
    for (doc_id, item) in news {
        with_doc_realm(vm, doc_id, |vm| send_css_event(vm, doc_id, &item))?;
    }
    send_playback_events(vm)
}

fn animations_of(vm: &Vm, doc_id: Option<u32>) -> Vec<Handle> {
    registry(vm)
        .map(|registry| registry.active.values().copied().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|&a| state(vm, a).is_some_and(|s| s.doc_id == doc_id))
        .collect()
}

/// Move the script animations of `doc_id` to the frame at `now`.
fn step_scripts(vm: &mut Vm, doc_id: Option<u32>, now: f64) -> EcmaResult<()> {
    let animations = animations_of(vm, doc_id);
    for &animation in &animations {
        step(vm, animation, now, now)?;
    }
    if !animations.is_empty() {
        remove_replaced(vm, &animations)?;
    }
    let due = animations
        .iter()
        .filter_map(|&a| due_ms(vm, a))
        .reduce(f64::min);
    read_doc_dom(vm, doc_id, |state| {
        set_script_animations_due(&state.dom, due);
    })
}

/// Remove the finished animations whose properties later finished animations all set.
fn remove_replaced(vm: &mut Vm, animations: &[Handle]) -> EcmaResult<()> {
    let mut later: Vec<(Option<u32>, crate::css::EffectTarget, Arc<ScriptKeyframes>)> = Vec::new();
    for &animation in animations.iter().rev() {
        let is_finished = view(vm, animation).is_some_and(|v| v.state == PlayState::Finished);
        let Some(state) = state(vm, animation).filter(|s| is_finished && !s.replaced) else {
            continue;
        };
        let Some(effect) = state.effect.and_then(|e| effect_state(vm, e)) else {
            continue;
        };
        let Some((doc_id, target)) = effect.cascade_target() else {
            continue;
        };
        let keyframes = Arc::clone(&effect.compiled);
        let same_target = later
            .iter()
            .filter(|(d, t, _)| *d == doc_id && *t == target)
            .map(|(.., k)| k.as_ref());
        let is_covered = !state.persisted && keyframes.is_covered_by(same_target);
        let number = state.number;
        if !is_covered {
            later.push((doc_id, target, keyframes));
            continue;
        }
        if let Some(state) = state_mut(vm, animation) {
            state.replaced = true;
        }
        show_effect(vm, animation);
        if let Some(registry) = registry_mut(vm) {
            registry.active.remove(&number);
        }
        let current = view(vm, animation).and_then(|v| v.current);
        queue_playback_event(vm, animation, PlaybackEventKind::Remove, current)?;
    }
    Ok(())
}

/// Settle the object that a script has for the CSS animation of `news`.
fn tell_css_object(vm: &mut Vm, key: usize, news: &AnimationNews) -> EcmaResult<()> {
    let Some(kind) = playback_kind(news.kind) else {
        return Ok(());
    };
    let known = registry(vm).and_then(|r| r.css.get(&(key, news.id)).copied());
    let Some(animation) = known else {
        return Ok(());
    };
    let is_gone = news.kind.is_transition() || kind == PlaybackEventKind::Cancel;
    if is_gone && let Some(registry) = registry_mut(vm) {
        registry.css.remove(&(key, news.id));
    }
    let mut was_cancelled = false;
    if let Some(state) = state_mut(vm, animation)
        && let Source::Css(css) = &mut state.source
    {
        was_cancelled = css.cancelled;
        css.cancelled |= kind == PlaybackEventKind::Cancel;
        let last = &mut css.last;
        *last = css.running.time().unwrap_or(*last);
        if kind == PlaybackEventKind::Finish {
            last.current_ms = if last.rate < 0.0 { 0.0 } else { last.end_ms };
            last.paused = false;
            last.pending = false;
        }
    }
    if kind == PlaybackEventKind::Finish {
        update_finished(vm, animation, false)?;
        let current = view(vm, animation).and_then(|v| v.current);
        queue_playback_event(vm, animation, kind, current)
    } else if was_cancelled {
        Ok(())
    } else {
        report_cancel(vm, animation)
    }
}

/// Finish `animation` with a timer when its document has no frames.
pub(super) fn start_finish_timer(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let Some((number, doc_id)) = state(vm, animation).map(|s| (s.number, s.doc_id)) else {
        return Ok(());
    };
    let Some(view) = view(vm, animation) else {
        return Ok(());
    };
    let end = state(vm, animation)
        .and_then(|s| effect_state(vm, s.effect?))
        .map_or(0.0, |e| e.options.timing.end_ms());
    let current = view.current.unwrap_or(0.0);
    let left = if view.rate < 0.0 {
        current
    } else {
        end - current
    } / view.rate.abs();
    if has_frames(vm, doc_id) || !left.is_finite() || left <= 0.0 {
        return Ok(());
    }
    let callback = vm.alloc_host_fn(Box::new(move |vm, _| {
        let animation = registry(vm).and_then(|r| r.active.get(&number).copied());
        if let Some(animation) = animation.filter(|_| !has_frames(vm, doc_id)) {
            let start_at = state(vm, animation).map_or(0.0, |s| s.played_at);
            let now = elapsed_ms(vm);
            step(vm, animation, start_at, now)?;
            if view_is_running(vm, animation) {
                start_finish_timer(vm, animation)?;
            }
        }
        Ok(js_undef())
    }))?;
    let (id, max_timers) = with_bridge(vm, |state| {
        let id = state.next_timer_id;
        state.next_timer_id = id.saturating_add(1);
        (id, state.limits.max_timers)
    })?;
    let entry = TimerEntry {
        id,
        delay_ms: left.ceil().clamp(1.0, MAX_TIMER_MS) as u64,
        interval_ms: None,
        nesting_level: 0,
        doc_id,
        callback: callback as JsValue,
    };
    push_host_timer(vm, entry, max_timers).map(|_| ())
}

fn view_is_running(vm: &Vm, animation: Handle) -> bool {
    view(vm, animation).is_some_and(|v| v.state == PlayState::Running)
}
