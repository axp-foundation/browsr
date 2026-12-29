//! Events of animations: `finish` on the `Animation` object, `transitionend` on the element.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{AnimationNews, AnimationNewsKind};
use crate::js::ecmar_rt::{define_readonly_prop, js_null, js_num, js_str, js_undef};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::event_ctors::build_event_object;
use crate::js::events_dispatch::element_dispatch_event;
use crate::js::idl_core_ctors::set_instance_proto;
use crate::js::observer::is_callable;
use crate::js::uncaught::report_exception;
use crate::js::web_apis::push_zero_delay_task;

use super::animation::{has_frames, state, state_mut, timeline_ms};
use super::registry::{PlaybackEvent, PlaybackEventKind, registry_mut, with_registry};

/// Send `kind` to `animation` in the next frame.
pub(super) fn queue_playback_event(
    vm: &mut Vm,
    animation: Handle,
    kind: PlaybackEventKind,
    current_ms: Option<f64>,
) -> EcmaResult<()> {
    let doc_id = state(vm, animation).and_then(|s| s.doc_id);
    let event = PlaybackEvent {
        animation,
        kind,
        current_ms,
        timeline_ms: timeline_ms(vm, doc_id),
    };
    with_registry(vm, |registry| registry.events.push(event))?;
    if !has_frames(vm, doc_id) {
        let flush = vm.alloc_host_fn(Box::new(|vm, _| {
            send_playback_events(vm)?;
            Ok(js_undef())
        }))?;
        push_zero_delay_task(vm, flush, doc_id)?;
        return Ok(());
    }
    crate::js::iframe::read_doc_dom(vm, doc_id, |state| {
        crate::css::set_script_animations_due(&state.dom, Some(0.0));
    })
}

/// Send all waiting events to their `Animation` objects.
pub(super) fn send_playback_events(vm: &mut Vm) -> EcmaResult<()> {
    let events = registry_mut(vm)
        .map(|registry| std::mem::take(&mut registry.events))
        .unwrap_or_default();
    if events.is_empty() {
        return Ok(());
    }
    let mark = crate::js::gc_roots::save_gc_roots(vm);
    for event in &events {
        crate::js::gc_roots::push_gc_root(vm, JsValue::from_handle(event.animation));
    }
    let sent = events.iter().try_for_each(|event| send_playback(vm, event));
    crate::js::gc_roots::restore_gc_roots(vm, mark);
    sent
}

fn send_playback(vm: &mut Vm, event: &PlaybackEvent) -> EcmaResult<()> {
    let event_type = event.kind.event_type();
    let target = JsValue::from_handle(event.animation);
    let Some(state) = state(vm, event.animation) else {
        return Ok(());
    };
    let handler = match event.kind {
        PlaybackEventKind::Finish => state.onfinish,
        PlaybackEventKind::Cancel => state.oncancel,
        PlaybackEventKind::Remove => state.onremove,
    };
    if !is_callable(handler) && state.listeners.get(event_type).is_none_or(Vec::is_empty) {
        return Ok(());
    }
    let object = build_event_object(vm, event_type, false, false, None, target)?;
    set_instance_proto(vm, object, "AnimationPlaybackEvent");
    let current = event.current_ms.map_or_else(js_null, js_num);
    define_readonly_prop(vm, object, "currentTime", current)?;
    define_readonly_prop(vm, object, "timelineTime", js_num(event.timeline_ms))?;
    call_listeners(vm, event.animation, event_type, object)
}

/// Call the handler and the listeners of `animation` for `event`.
pub(super) fn call_listeners(
    vm: &mut Vm,
    animation: Handle,
    event_type: &str,
    event: Handle,
) -> EcmaResult<()> {
    let Some(state) = state_mut(vm, animation) else {
        return Ok(());
    };
    let handler = match event_type {
        "finish" => state.onfinish,
        "cancel" => state.oncancel,
        "remove" => state.onremove,
        _ => js_null(),
    };
    let doc_id = state.doc_id;
    let mut callbacks = vec![handler];
    if let Some(listeners) = state.listeners.get_mut(event_type) {
        callbacks.extend(listeners.iter().map(|&(callback, _)| callback));
        listeners.retain(|&(_, once)| !once);
    }
    let args = [JsValue::from_handle(event)];
    for callback in callbacks.into_iter().filter(|&c| is_callable(c)) {
        if let Err(err) = vm.call_value(callback, JsValue::from_handle(animation), &args) {
            report_exception(vm, doc_id, err)?;
        }
    }
    Ok(())
}

/// Send the event of a CSS transition or animation to its element.
pub(super) fn send_css_event(
    vm: &mut Vm,
    doc_id: Option<u32>,
    news: &AnimationNews,
) -> EcmaResult<()> {
    let handle = ElementHandle {
        slot: news.slot,
        generation: news.generation,
        doc_id,
    };
    let is_live = crate::js::iframe::read_doc_dom(vm, doc_id, |state| {
        state.dom.get_checked(news.slot, news.generation).is_some()
    })?;
    if !is_live {
        return Ok(());
    }
    let target = JsValue::from_handle(make_element_object(handle, vm)?);
    let event = build_event_object(vm, news.kind.event_type(), true, false, None, target)?;
    let (interface, name) = if news.kind.is_transition() {
        ("TransitionEvent", "propertyName")
    } else {
        ("AnimationEvent", "animationName")
    };
    set_instance_proto(vm, event, interface);
    let value = js_str(vm, &news.name)?;
    define_readonly_prop(vm, event, name, value)?;
    // Scripts compare the time with the duration that they set.
    let elapsed_s = (news.elapsed_s * 1e6).round() / 1e6;
    define_readonly_prop(vm, event, "elapsedTime", js_num(elapsed_s))?;
    let pseudo = js_str(vm, news.pseudo.map_or("", |kind| kind.as_str()))?;
    define_readonly_prop(vm, event, "pseudoElement", pseudo)?;
    element_dispatch_event(vm, target, &[JsValue::from_handle(event)])?;
    Ok(())
}

/// Return what the object of a CSS animation gets for `kind`.
pub(super) const fn playback_kind(kind: AnimationNewsKind) -> Option<PlaybackEventKind> {
    match kind {
        AnimationNewsKind::TransitionEnd | AnimationNewsKind::AnimationEnd => {
            Some(PlaybackEventKind::Finish)
        }
        AnimationNewsKind::TransitionCancel | AnimationNewsKind::AnimationCancel => {
            Some(PlaybackEventKind::Cancel)
        }
        _ => None,
    }
}
