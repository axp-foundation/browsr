//! `Animation`: play, pause, seek, and finish an effect.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{
    RunningAnimation, RunningChange, RunningTime, frame_time_ms, set_script_animations_due,
    set_script_effect,
};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    get_prop, get_this_data, install_host_data_object, js_null, js_undef, make_dom_exception_obj,
    make_pending_promise, throw_dom_exception, type_error,
};
use crate::js::idl_core_ctors::set_instance_proto;
use crate::js::iframe::read_doc_dom;

use super::clock::{Clock, NoEnd, Pending, PlayState};
use super::effect::{EffectState, effect_state};
use super::events::queue_playback_event;
use super::frame::start_finish_timer;
use super::registry::{PlaybackEventKind, next_id, with_registry};

/// Who moves the time of an animation.
pub(super) enum Source {
    /// The page made it with `animate()` or `new Animation()`.
    Script,
    /// A style started it.
    Css(Box<CssSource>),
}

/// Animation that a style started.
pub(super) struct CssSource {
    pub(super) running: RunningAnimation,
    /// Time before the animation left the document.
    pub(super) last: RunningTime,
    /// The animation left the document without reaching its end.
    pub(super) cancelled: bool,
}

/// Promise with its functions.
#[derive(Clone, Copy)]
pub(super) struct Settler {
    pub(super) promise: JsValue,
    resolve: JsValue,
    reject: JsValue,
    settled: bool,
}

impl Settler {
    /// Make a promise whose rejection is not an error when no script looks at it.
    fn new(vm: &mut Vm) -> EcmaResult<Self> {
        let (promise, resolve, reject) = make_pending_promise(vm)?;
        let then = get_prop(vm, promise, "then")?;
        let ignore = vm.alloc_host_fn(Box::new(|_, _| Ok(js_undef())))?;
        let promise = JsValue::from_handle(promise);
        vm.call_value(then, promise, &[js_undef(), ignore])?;
        Ok(Self {
            promise,
            resolve,
            reject,
            settled: false,
        })
    }
}

/// State of an `Animation` object.
pub(super) struct AnimationState {
    /// Number that orders script animations.
    pub(super) number: u64,
    pub(super) doc_id: Option<u32>,
    pub(super) source: Source,
    pub(super) effect: Option<Handle>,
    pub(super) clock: Clock,
    /// Time of the last `play()`.
    pub(super) played_at: f64,
    pub(super) id: String,
    pub(super) ready: Settler,
    pub(super) finished: Settler,
    pub(super) persisted: bool,
    /// A later animation replaced the effect of this one.
    pub(super) replaced: bool,
    pub(super) onfinish: JsValue,
    pub(super) oncancel: JsValue,
    pub(super) onremove: JsValue,
    pub(super) listeners: HashMap<String, Vec<(JsValue, bool)>>,
}

impl HostData for AnimationState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(effect) = self.effect {
            visitor(JsValue::from_handle(effect));
        }
        for settler in [&self.ready, &self.finished] {
            visitor(settler.promise);
            visitor(settler.resolve);
            visitor(settler.reject);
        }
        for value in [self.onfinish, self.oncancel, self.onremove] {
            visitor(value);
        }
        for &(callback, _) in self.listeners.values().flatten() {
            visitor(callback);
        }
    }
}

/// What a script sees of an animation now.
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    pub(super) state: PlayState,
    pub(super) current: Option<f64>,
    pub(super) start: Option<f64>,
    pub(super) rate: f64,
    pub(super) pending: bool,
}

/// Return the state of the animation object `animation`.
pub(super) fn state(vm: &Vm, animation: Handle) -> Option<&AnimationState> {
    vm.host_data::<AnimationState>(animation)
}

pub(super) fn state_mut(vm: &mut Vm, animation: Handle) -> Option<&mut AnimationState> {
    vm.host_data_mut::<AnimationState>(animation)
}

/// Return `this` as an animation, or throw a `TypeError`.
pub(super) fn this_animation(vm: &Vm, this: JsValue) -> EcmaResult<Handle> {
    this.as_handle()
        .filter(|_| get_this_data::<AnimationState>(vm, this).is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

/// Return the time of the timeline of `doc_id`: the time of its last frame.
pub(super) fn timeline_ms(vm: &Vm, doc_id: Option<u32>) -> f64 {
    read_doc_dom(vm, doc_id, |state| {
        frame_time_ms(&state.dom).unwrap_or_else(|| state.elapsed_ms())
    })
    .unwrap_or(0.0)
}

/// Return `true` when the frames of the page move the time of `doc_id`.
pub(super) fn has_frames(vm: &Vm, doc_id: Option<u32>) -> bool {
    read_doc_dom(vm, doc_id, |state| frame_time_ms(&state.dom).is_some()).unwrap_or(false)
}

fn end_ms(vm: &Vm, state: &AnimationState) -> f64 {
    state
        .effect
        .and_then(|e| effect_state(vm, e))
        .map_or(0.0, |e| e.options.timing.end_ms())
}

/// Return the time and the play state of `animation`.
pub(super) fn view(vm: &Vm, animation: Handle) -> Option<View> {
    let state = state(vm, animation)?;
    let now = timeline_ms(vm, state.doc_id);
    let Source::Css(css) = &state.source else {
        let clock = &state.clock;
        return Some(View {
            state: clock.state(now, end_ms(vm, state)),
            current: clock.current(now),
            start: clock.start,
            rate: clock.rate,
            pending: clock.pending.is_some(),
        });
    };
    let time = css.running.time().unwrap_or(css.last);
    let state = if css.cancelled {
        PlayState::Idle
    } else if time.paused {
        PlayState::Paused
    } else if time.is_over() {
        PlayState::Finished
    } else {
        PlayState::Running
    };
    let runs = !css.cancelled && !time.paused && !time.pending && time.rate != 0.0;
    Some(View {
        state,
        current: (!css.cancelled).then_some(time.current_ms),
        start: if runs {
            Some(now - time.current_ms / time.rate)
        } else {
            None
        },
        rate: time.rate,
        pending: time.pending && !css.cancelled,
    })
}

/// Create an `Animation` object of the interface `interface`.
pub(super) fn alloc_animation(
    vm: &mut Vm,
    doc_id: Option<u32>,
    source: Source,
    effect: Option<Handle>,
    interface: &str,
) -> EcmaResult<Handle> {
    let (ready, finished) = (Settler::new(vm)?, Settler::new(vm)?);
    let number = next_id(vm)?;
    let state = AnimationState {
        number,
        doc_id,
        source,
        effect,
        clock: Clock::default(),
        played_at: 0.0,
        id: String::new(),
        ready,
        finished,
        persisted: false,
        replaced: false,
        onfinish: js_null(),
        oncancel: js_null(),
        onremove: js_null(),
        listeners: HashMap::new(),
    };
    let animation = install_host_data_object(vm, vm.object_proto(), state)?;
    set_instance_proto(vm, animation, interface);
    if let Some(effect) = effect {
        connect_effect(vm, animation, effect)?;
    }
    settle_ready(vm, animation)?;
    Ok(animation)
}

/// Let `animation` play `effect`. An effect belongs to one animation.
fn connect_effect(vm: &mut Vm, animation: Handle, effect: Handle) -> EcmaResult<()> {
    let old = effect_state(vm, effect).and_then(|e| e.animation);
    if let Some(old) = old.filter(|&old| old != animation) {
        set_effect(vm, old, None)?;
    }
    if let Some(state) = vm.host_data_mut::<EffectState>(effect) {
        state.animation = Some(animation);
    }
    Ok(())
}

pub(super) fn set_effect(vm: &mut Vm, animation: Handle, effect: Option<Handle>) -> EcmaResult<()> {
    let old = state(vm, animation).and_then(|s| s.effect);
    if old == effect {
        return Ok(());
    }
    hide_effect(vm, animation);
    if let Some(old) = old.and_then(|old| vm.host_data_mut::<EffectState>(old)) {
        old.animation = None;
    }
    if let Some(state) = state_mut(vm, animation) {
        state.effect = effect;
    }
    if let Some(effect) = effect {
        connect_effect(vm, animation, effect)?;
    }
    times_changed(vm, animation)
}

fn settle_ready(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let Some(state) = state_mut(vm, animation).filter(|s| !s.ready.settled) else {
        return Ok(());
    };
    state.ready.settled = true;
    let resolve = state.ready.resolve;
    vm.call_value(resolve, js_undef(), &[JsValue::from_handle(animation)])?;
    Ok(())
}

/// Give the animation a new `ready` promise when the old one is done.
fn wait_for_ready(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if state(vm, animation).is_some_and(|s| s.ready.settled) {
        let ready = Settler::new(vm)?;
        if let Some(state) = state_mut(vm, animation) {
            state.ready = ready;
        }
    }
    Ok(())
}

/// Change the time of a script animation. `change` gets the time of the timeline and the end.
fn change_clock<R>(
    vm: &mut Vm,
    animation: Handle,
    change: impl FnOnce(&mut Clock, f64, f64) -> R,
) -> Option<R> {
    let state = state(vm, animation)?;
    let (now, end) = (timeline_ms(vm, state.doc_id), end_ms(vm, state));
    Some(change(&mut state_mut(vm, animation)?.clock, now, end))
}

/// Return the CSS animation behind `animation`.
fn css_source(vm: &Vm, animation: Handle) -> Option<RunningAnimation> {
    match &state(vm, animation)?.source {
        Source::Css(css) => Some(css.running.clone()),
        Source::Script => None,
    }
}

/// Change the time of a CSS animation.
fn change_css(
    vm: &mut Vm,
    animation: Handle,
    running: &RunningAnimation,
    change: RunningChange,
) -> EcmaResult<()> {
    running.change(change);
    let time = running.time();
    if let Some(AnimationState {
        doc_id,
        source: Source::Css(css),
        ..
    }) = state_mut(vm, animation)
    {
        css.last = time.unwrap_or(css.last);
        css.cancelled = time.is_none();
        let doc_id = *doc_id;
        read_doc_dom(vm, doc_id, |state| {
            state.dom.mark_animated(running.slot_index);
            state.dom_mutated = true;
        })?;
    }
    update_finished(vm, animation, false)
}

fn no_end(vm: &mut Vm, text: &str) -> ecmar::EcmaError {
    throw_dom_exception(vm, "InvalidStateError", text)
}

pub(super) fn play(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        return change_css(vm, animation, &running, RunningChange::Play);
    }
    if let Some(Err(NoEnd)) = change_clock(vm, animation, Clock::play) {
        return Err(no_end(
            vm,
            "Cannot play reversed Animation with infinite target effect end.",
        ));
    }
    let is_pending = state(vm, animation).is_some_and(|s| s.clock.pending.is_some());
    if is_pending {
        wait_for_ready(vm, animation)?;
        let doc_id = state(vm, animation).and_then(|s| s.doc_id);
        let now = timeline_ms(vm, doc_id);
        if let Some(state) = state_mut(vm, animation) {
            state.replaced = false;
            state.played_at = now;
        }
        start_finish_timer(vm, animation)?;
    }
    times_changed(vm, animation)
}

pub(super) fn pause(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        return change_css(vm, animation, &running, RunningChange::Pause);
    }
    let was_pending = state(vm, animation).and_then(|s| s.clock.pending);
    if let Some(Err(NoEnd)) = change_clock(vm, animation, Clock::pause) {
        return Err(no_end(
            vm,
            "Cannot pause, Animation has infinite target effect end.",
        ));
    }
    let pending = state(vm, animation).and_then(|s| s.clock.pending);
    if pending == Some(Pending::Pause) && was_pending.is_none() {
        wait_for_ready(vm, animation)?;
    }
    times_changed(vm, animation)
}

pub(super) fn reverse(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let Some(rate) = view(vm, animation).map(|v| v.rate) else {
        return Ok(());
    };
    set_rate(vm, animation, -rate)?;
    play(vm, animation).inspect_err(|_| {
        change_clock(vm, animation, |clock, _, _| clock.rate = rate);
    })
}

pub(super) fn finish(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        let time = running.time();
        let at = time.map_or(0.0, |t| if t.rate < 0.0 { 0.0 } else { t.end_ms });
        if !at.is_finite() || time.is_some_and(|t| t.rate == 0.0) {
            return Err(cannot_finish(vm));
        }
        return change_css(vm, animation, &running, RunningChange::Seek(at));
    }
    if let Some(Err(NoEnd)) = change_clock(vm, animation, Clock::finish) {
        return Err(cannot_finish(vm));
    }
    settle_ready(vm, animation)?;
    times_changed(vm, animation)
}

fn cannot_finish(vm: &mut Vm) -> ecmar::EcmaError {
    no_end(
        vm,
        "Cannot finish Animation with an infinite target effect end.",
    )
}

pub(super) fn cancel(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let Some(old) = view(vm, animation) else {
        return Ok(());
    };
    if let Some(running) = css_source(vm, animation) {
        change_css(vm, animation, &running, RunningChange::Cancel)?;
    } else {
        change_clock(vm, animation, |clock, _, _| clock.cancel());
    }
    if old.state != PlayState::Idle {
        report_cancel(vm, animation)?;
    }
    times_changed(vm, animation)
}

/// Reject the promises of an animation that ended before its time, and queue its event.
pub(super) fn report_cancel(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let settlers = state(vm, animation).map(|s| [s.ready, s.finished]);
    for settler in settlers.into_iter().flatten().filter(|s| !s.settled) {
        let error = make_dom_exception_obj(vm, "AbortError", "The user aborted a request.")?;
        vm.call_value(settler.reject, js_undef(), &[error])?;
    }
    let (ready, finished) = (Settler::new(vm)?, Settler::new(vm)?);
    if let Some(state) = state_mut(vm, animation) {
        state.ready = ready;
        state.finished = finished;
    }
    settle_ready(vm, animation)?;
    queue_playback_event(vm, animation, PlaybackEventKind::Cancel, None)
}

pub(super) fn seek(vm: &mut Vm, animation: Handle, time: f64) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        return change_css(vm, animation, &running, RunningChange::Seek(time));
    }
    let paused = change_clock(vm, animation, |clock, now, end| clock.seek(time, now, end));
    if paused == Some(true) {
        settle_ready(vm, animation)?;
    }
    times_changed(vm, animation)
}

pub(super) fn set_start(vm: &mut Vm, animation: Handle, start: Option<f64>) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        let doc_id = state(vm, animation).and_then(|s| s.doc_id);
        let now = timeline_ms(vm, doc_id);
        let rate = running.time().map_or(1.0, |t| t.rate);
        return match start {
            Some(start) => {
                running.change(RunningChange::Play);
                let time = RunningChange::Seek((now - start) * rate);
                change_css(vm, animation, &running, time)
            }
            None => change_css(vm, animation, &running, RunningChange::Pause),
        };
    }
    change_clock(vm, animation, |clock, now, end| {
        clock.set_start(start, now, end);
    });
    settle_ready(vm, animation)?;
    times_changed(vm, animation)
}

pub(super) fn set_rate(vm: &mut Vm, animation: Handle, rate: f64) -> EcmaResult<()> {
    if let Some(running) = css_source(vm, animation) {
        return change_css(vm, animation, &running, RunningChange::Rate(rate));
    }
    change_clock(vm, animation, |clock, now, end| {
        clock.set_rate(rate, now, end);
    });
    times_changed(vm, animation)
}

/// Complete what waits for a frame, and hold the time at the end.
///
/// `start_at` is the time that a play begins at, and `now` the time of the frame.
pub(super) fn step(vm: &mut Vm, animation: Handle, start_at: f64, now: f64) -> EcmaResult<()> {
    let Some(end) = state(vm, animation).map(|s| end_ms(vm, s)) else {
        return Ok(());
    };
    let was_pending = state_mut(vm, animation).is_some_and(|s| {
        let was_pending = s.clock.run_pending(start_at);
        s.clock.settle(now, end, false);
        was_pending
    });
    if was_pending {
        settle_ready(vm, animation)?;
    }
    times_changed(vm, animation)
}

/// Show the effect at the current time, and settle the promises that depend on it.
pub(super) fn times_changed(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if css_source(vm, animation).is_some() {
        return Ok(());
    }
    change_clock(vm, animation, |clock, now, end| {
        clock.settle(now, end, false);
    });
    update_finished(vm, animation, true)?;
    let is_active = show_effect(vm, animation);
    let Some(number) = state(vm, animation).map(|s| s.number) else {
        return Ok(());
    };
    with_registry(vm, |registry| {
        if is_active {
            registry.active.insert(number, animation);
        } else {
            registry.active.remove(&number);
        }
    })
}

/// Settle `finished` at the end, or make a new promise when the animation left its end.
///
/// `with_event` queues the `finish` event. The events of CSS animations come with the frame.
pub(super) fn update_finished(vm: &mut Vm, animation: Handle, with_event: bool) -> EcmaResult<()> {
    let Some(view) = view(vm, animation) else {
        return Ok(());
    };
    let Some(finished) = state(vm, animation).map(|s| s.finished) else {
        return Ok(());
    };
    let is_finished = view.state == PlayState::Finished;
    if is_finished && !finished.settled {
        if let Some(state) = state_mut(vm, animation) {
            state.finished.settled = true;
        }
        let value = JsValue::from_handle(animation);
        vm.call_value(finished.resolve, js_undef(), &[value])?;
        if with_event {
            queue_playback_event(vm, animation, PlaybackEventKind::Finish, view.current)?;
        }
    } else if !is_finished && finished.settled {
        let next = Settler::new(vm)?;
        if let Some(state) = state_mut(vm, animation) {
            state.finished = next;
        }
    }
    Ok(())
}

/// Position of the effect of `animation` now, or `None` when it has none.
pub(super) fn progress(vm: &Vm, animation: Handle) -> Option<f64> {
    let view = view(vm, animation)?;
    let effect = effect_state(vm, state(vm, animation)?.effect?)?;
    effect.options.progress_at(view.current?, view.rate < 0.0)
}

/// Give the target the values of the current time. Returns `true` when the page has to keep
/// the animation, because it still runs or has an effect.
pub(super) fn show_effect(vm: &mut Vm, animation: Handle) -> bool {
    let Some(view) = view(vm, animation) else {
        return false;
    };
    let Some(state) = state(vm, animation) else {
        return false;
    };
    let progress = progress(vm, animation).filter(|_| !state.replaced);
    let is_active =
        progress.is_some() || matches!(view.state, PlayState::Running | PlayState::Paused);
    let effect = state.effect.and_then(|e| effect_state(vm, e));
    if let Some((effect, (doc_id, target))) = effect.and_then(|e| Some((e, e.cascade_target()?))) {
        let at = progress.map(|p| (&effect.compiled, p));
        let _ = read_doc_dom(vm, doc_id, |bridge| {
            if set_script_effect(&mut bridge.dom, target, state.number, at) {
                bridge.dom_mutated = true;
            }
            if view.state == PlayState::Running || view.pending {
                set_script_animations_due(&bridge.dom, Some(0.0));
            }
        });
    }
    is_active && !state.replaced
}

/// Take the values of `animation` away from its target.
pub(super) fn hide_effect(vm: &Vm, animation: Handle) {
    let Some(state) = state(vm, animation) else {
        return;
    };
    let effect = state.effect.and_then(|e| effect_state(vm, e));
    if let Some((doc_id, target)) = effect.and_then(EffectState::cascade_target) {
        let _ = read_doc_dom(vm, doc_id, |bridge| {
            if set_script_effect(&mut bridge.dom, target, state.number, None) {
                bridge.dom_mutated = true;
            }
        });
    }
}

/// Return the milliseconds until `animation` needs a frame.
pub(super) fn due_ms(vm: &Vm, animation: Handle) -> Option<f64> {
    let view = view(vm, animation)?;
    if view.pending {
        return Some(0.0);
    }
    let state = state(vm, animation).filter(|_| view.state == PlayState::Running)?;
    let timing = &effect_state(vm, state.effect?)?.options.timing;
    if view.rate <= 0.0 {
        return (view.rate < 0.0).then_some(0.0);
    }
    let wait = timing.delay_ms - view.current?;
    Some((wait / view.rate).max(0.0))
}

/// Return the time that no document timeline gives, for a document without frames.
pub(super) fn elapsed_ms(vm: &Vm) -> f64 {
    with_bridge(vm, |state| state.elapsed_ms()).unwrap_or(0.0)
}
