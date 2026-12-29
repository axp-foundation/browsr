//! `Document.prototype.getAnimations()`, `Element.prototype.getAnimations()`, and
//! `CSSTransition` JS wrappers backed by `css::anim_eval_transitions`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{
    ActiveCssAnimationSnapshot, ActiveTransitionSnapshot, CompiledStylesheet, PseudoElementKind,
    active_css_animations_for_dom, active_transitions_for_dom, active_transitions_for_element,
    cancel_active_css_animation, cancel_active_transition, finish_active_transition,
    get_active_css_animation_time, get_active_transition_time, set_active_css_animation_time,
    set_active_transition_time, sync_active_css_animation,
};
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    get_this_data, get_this_data_mut, install_host_data_object, js_null, js_num, js_str, js_undef,
    make_pending_promise, make_resolved_promise, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::event_ctors::build_event_object;
use crate::js::events_dispatch::element_dispatch_event;
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::animate::{active_web_animations, active_web_animations_for_element};

struct CssTransitionState {
    dom_ptr: usize,
    target: ElementHandle,
    pseudo: Option<PseudoElementKind>,
    property: String,
    duration_ms: f64,
    delay_ms: f64,
    play_state: String,
    current_time: f64,
    playback_rate: f64,
    id: String,
    ready: JsValue,
    finished: JsValue,
    resolve: JsValue,
    reject: JsValue,
    settled: bool,
    effect: JsValue,
    listeners: HashMap<String, Vec<JsValue>>,
    is_css_animation: bool,
}

impl HostData for CssTransitionState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.ready);
        visitor(self.finished);
        visitor(self.resolve);
        visitor(self.reject);
        visitor(self.effect);
        for cbs in self.listeners.values() {
            for &cb in cbs {
                visitor(cb);
            }
        }
    }
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(CellRef::Function(_) | CellRef::NativeFn(_) | CellRef::Proxy(_))
        )
    })
}

fn build_effect_object(
    vm: &mut Vm,
    target_val: JsValue,
    pseudo_element: Option<&str>,
    duration_ms: f64,
    delay_ms: f64,
    easing: String,
) -> EcmaResult<JsValue> {
    let effect = alloc_object(vm)?;
    define_readonly_prop(vm, effect, "target", target_val)?;
    let pseudo_val = match pseudo_element {
        Some(name) => js_str(vm, name)?,
        None => js_null(),
    };
    define_readonly_prop(vm, effect, "pseudoElement", pseudo_val)?;
    define_method(
        vm,
        effect,
        "getTiming",
        Box::new(move |vm, _this, _args| {
            let timing = alloc_object(vm)?;
            set_prop(vm, timing, "duration", js_num(duration_ms))?;
            set_prop(vm, timing, "delay", js_num(delay_ms))?;
            set_prop(vm, timing, "endDelay", js_num(0.0))?;
            let fill = js_str(vm, "none")?;
            set_prop(vm, timing, "fill", fill)?;
            set_prop(vm, timing, "iterationStart", js_num(0.0))?;
            set_prop(vm, timing, "iterations", js_num(1.0))?;
            let dir = js_str(vm, "normal")?;
            set_prop(vm, timing, "direction", dir)?;
            let ease = js_str(vm, &easing)?;
            set_prop(vm, timing, "easing", ease)?;
            Ok(JsValue::from_handle(timing))
        }),
    )?;
    Ok(JsValue::from_handle(effect))
}

fn pseudo_element_name(pseudo: Option<PseudoElementKind>) -> Option<&'static str> {
    pseudo.map(|p| match p {
        PseudoElementKind::Before => "::before",
        PseudoElementKind::After => "::after",
        PseudoElementKind::Marker => "::marker",
        PseudoElementKind::Placeholder => "::placeholder",
        PseudoElementKind::FirstLine => "::first-line",
        PseudoElementKind::Selection => "::selection",
    })
}

fn dispatch_transition_end(
    vm: &mut Vm,
    target: &ElementHandle,
    pseudo: Option<PseudoElementKind>,
    property: &str,
    elapsed_time_s: f64,
) {
    let Ok(target_h) = make_element_object(target.clone(), vm) else {
        return;
    };
    let target_val = JsValue::from_handle(target_h);
    let Ok(ev_h) = build_event_object(vm, "transitionend", true, false, None, target_val) else {
        return;
    };
    crate::js::idl_core_ctors::set_instance_proto(vm, ev_h, "TransitionEvent");
    if let Ok(prop_val) = js_str(vm, property) {
        let _ = set_prop(vm, ev_h, "propertyName", prop_val);
    }
    let _ = set_prop(vm, ev_h, "elapsedTime", js_num(elapsed_time_s));
    if let Ok(pseudo_val) = js_str(vm, pseudo_element_name(pseudo).unwrap_or("")) {
        let _ = set_prop(vm, ev_h, "pseudoElement", pseudo_val);
    }
    let _ = element_dispatch_event(vm, target_val, &[JsValue::from_handle(ev_h)]);
}

/// Note that the animated style of `target` changed.
fn mark_target_dirty(vm: &Vm, target: &ElementHandle) {
    let _ = with_doc_dom(vm, target.doc_id, |state| {
        state.dom.bump_mutation_epoch();
        state.dom.mark_style_dirty(target.slot);
    });
}

fn attach_current_time_accessor(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        anim,
        "currentTime",
        Some(Box::new(|vm, this, _| {
            let t = get_this_data::<CssTransitionState>(vm, this).map(|st| {
                let stored = if st.is_css_animation {
                    get_active_css_animation_time(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        &st.property,
                    )
                } else {
                    get_active_transition_time(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        st.pseudo,
                        &st.property,
                    )
                };
                stored.unwrap_or(st.current_time)
            });
            Ok(t.map_or_else(js_null, js_num))
        })),
        Some(Box::new(|vm, this, args| {
            let raw = arg(args, 0);
            if raw.is_nullish() {
                return Ok(js_undef());
            }
            let time_ms = vm.to_number(raw);
            if !time_ms.is_finite() {
                return Ok(js_undef());
            }
            let anim_val = this;
            let update = get_this_data_mut::<CssTransitionState>(vm, this).map(|st| {
                st.current_time = time_ms;
                if st.is_css_animation {
                    let _ = set_active_css_animation_time(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        &st.property,
                        time_ms,
                    );
                    st.play_state = if time_ms >= st.delay_ms.max(0.0) + st.duration_ms {
                        "finished"
                    } else {
                        "running"
                    }
                    .to_owned();
                    return (
                        st.target.clone(),
                        st.pseudo,
                        st.property.clone(),
                        st.resolve,
                        false,
                        0.0,
                    );
                }
                let res = set_active_transition_time(
                    st.dom_ptr,
                    st.target.slot,
                    st.target.generation,
                    st.pseudo,
                    &st.property,
                    time_ms,
                );
                let just_finished = if let Some(r) = res {
                    st.play_state = r.play_state.to_owned();
                    let fire = r.just_finished && !st.settled;
                    if fire {
                        st.settled = true;
                    }
                    (fire, r.elapsed_time_s)
                } else {
                    (false, st.duration_ms / 1000.0)
                };
                (
                    st.target.clone(),
                    st.pseudo,
                    st.property.clone(),
                    st.resolve,
                    just_finished.0,
                    just_finished.1,
                )
            });
            if let Some((target, pseudo, property, resolve, should_finish, elapsed_s)) = update {
                mark_target_dirty(vm, &target);
                if should_finish {
                    let _ = vm.call_value(resolve, js_undef(), &[anim_val]);
                    dispatch_transition_end(vm, &target, pseudo, &property, elapsed_s);
                }
            }
            Ok(js_undef())
        })),
    )
}

fn attach_prop_name_accessor(vm: &mut Vm, anim: Handle, is_css_anim: bool) -> EcmaResult<()> {
    let prop_name = if is_css_anim {
        "animationName"
    } else {
        "transitionProperty"
    };
    define_accessor(
        vm,
        anim,
        prop_name,
        Some(Box::new(|vm, this, _| {
            let prop = get_this_data::<CssTransitionState>(vm, this)
                .map(|st| st.property.clone())
                .unwrap_or_default();
            js_str(vm, &prop)
        })),
        None,
    )
}

fn attach_transition_accessors(vm: &mut Vm, anim: Handle, is_css_anim: bool) -> EcmaResult<()> {
    attach_prop_name_accessor(vm, anim, is_css_anim)?;
    define_accessor(
        vm,
        anim,
        "effect",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<CssTransitionState>(vm, this).map_or_else(js_null, |st| st.effect))
        })),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "playState",
        Some(Box::new(|vm, this, _| {
            let s = get_this_data::<CssTransitionState>(vm, this)
                .map_or("idle", |st| st.play_state.as_str())
                .to_owned();
            js_str(vm, &s)
        })),
        None,
    )?;
    attach_current_time_accessor(vm, anim)?;
    define_accessor(
        vm,
        anim,
        "startTime",
        Some(Box::new(|_vm, _this, _| Ok(js_num(0.0)))),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "playbackRate",
        Some(Box::new(|vm, this, _| {
            let rate =
                get_this_data::<CssTransitionState>(vm, this).map_or(1.0, |st| st.playback_rate);
            Ok(js_num(rate))
        })),
        Some(Box::new(|vm, this, args| {
            let n = vm.to_number(arg(args, 0));
            if n.is_finite()
                && let Some(st) = get_this_data_mut::<CssTransitionState>(vm, this)
            {
                st.playback_rate = n;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "id",
        Some(Box::new(|vm, this, _| {
            let id = get_this_data::<CssTransitionState>(vm, this)
                .map(|st| st.id.clone())
                .unwrap_or_default();
            js_str(vm, &id)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0);
            if let Some(st) = get_this_data_mut::<CssTransitionState>(vm, this) {
                st.id = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        anim,
        "ready",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<CssTransitionState>(vm, this).map_or_else(js_undef, |st| st.ready))
        })),
        None,
    )?;
    define_accessor(
        vm,
        anim,
        "finished",
        Some(Box::new(|vm, this, _| {
            Ok(get_this_data::<CssTransitionState>(vm, this)
                .map_or_else(js_undef, |st| st.finished))
        })),
        None,
    )?;
    Ok(())
}

fn attach_transition_event_methods(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        anim,
        "addEventListener",
        Box::new(|vm, this, args| {
            let ev_type = arg_str(vm, args, 0);
            let cb = arg(args, 1);
            if !ev_type.is_empty()
                && is_callable(vm, cb)
                && let Some(st) = get_this_data_mut::<CssTransitionState>(vm, this)
            {
                let list = st.listeners.entry(ev_type).or_default();
                if !list.contains(&cb) {
                    list.push(cb);
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "removeEventListener",
        Box::new(|vm, this, args| {
            let ev_type = arg_str(vm, args, 0);
            let cb = arg(args, 1);
            if let Some(st) = get_this_data_mut::<CssTransitionState>(vm, this)
                && let Some(list) = st.listeners.get_mut(&ev_type)
            {
                list.retain(|&item| item != cb);
            }
            Ok(js_undef())
        }),
    )?;
    Ok(())
}

fn attach_transition_methods(vm: &mut Vm, anim: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        anim,
        "finish",
        Box::new(|vm, this, _| {
            let info = get_this_data_mut::<CssTransitionState>(vm, this).map(|st| {
                let end_ms = st.delay_ms.max(0.0) + st.duration_ms;
                let fire = if st.is_css_animation {
                    let _ = set_active_css_animation_time(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        &st.property,
                        end_ms,
                    );
                    false
                } else {
                    let res = finish_active_transition(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        st.pseudo,
                        &st.property,
                    );
                    res.is_some_and(|r| r.just_finished) && !st.settled
                };
                st.play_state = "finished".to_owned();
                st.current_time = end_ms;
                if fire {
                    st.settled = true;
                }
                (
                    st.target.clone(),
                    st.pseudo,
                    st.property.clone(),
                    st.resolve,
                    fire,
                    st.duration_ms / 1000.0,
                )
            });
            if let Some((target, pseudo, property, resolve, should_finish, elapsed_s)) = info {
                mark_target_dirty(vm, &target);
                if should_finish {
                    let _ = vm.call_value(resolve, js_undef(), &[this]);
                    dispatch_transition_end(vm, &target, pseudo, &property, elapsed_s);
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        anim,
        "cancel",
        Box::new(|vm, this, _| {
            let info = get_this_data_mut::<CssTransitionState>(vm, this).map(|st| {
                if st.is_css_animation {
                    cancel_active_css_animation(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        &st.property,
                    );
                } else {
                    cancel_active_transition(
                        st.dom_ptr,
                        st.target.slot,
                        st.target.generation,
                        st.pseudo,
                        &st.property,
                    );
                }
                st.play_state = "idle".to_owned();
                let target = st.target.clone();
                (target, st.reject, !st.settled)
            });
            if let Some((target, _reject, _should)) = info {
                mark_target_dirty(vm, &target);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(vm, anim, "pause", Box::new(|_vm, _this, _| Ok(js_undef())))?;
    define_method(vm, anim, "play", Box::new(|_vm, _this, _| Ok(js_undef())))?;
    define_method(
        vm,
        anim,
        "commitStyles",
        Box::new(|_vm, _this, _| Ok(js_undef())),
    )?;
    define_method(
        vm,
        anim,
        "persist",
        Box::new(|_vm, _this, _| Ok(js_undef())),
    )?;
    attach_transition_event_methods(vm, anim)
}

fn wrap_css_transition(
    vm: &mut Vm,
    doc_id: Option<u32>,
    snap: ActiveTransitionSnapshot,
) -> EcmaResult<JsValue> {
    let target = ElementHandle {
        slot: snap.slot_index,
        generation: snap.generation,
        doc_id,
    };
    let target_h = make_element_object(target.clone(), vm)?;
    let target_val = JsValue::from_handle(target_h);
    let effect = build_effect_object(
        vm,
        target_val,
        pseudo_element_name(snap.pseudo),
        snap.duration_ms,
        snap.delay_ms,
        snap.easing.clone(),
    )?;
    let (finished_h, resolve, reject) = make_pending_promise(vm)?;
    let state = CssTransitionState {
        dom_ptr: snap.dom_ptr,
        target,
        pseudo: snap.pseudo,
        property: snap.property,
        duration_ms: snap.duration_ms,
        delay_ms: snap.delay_ms,
        play_state: if snap.finished {
            "finished".to_owned()
        } else {
            "running".to_owned()
        },
        current_time: snap.current_time_ms,
        playback_rate: 1.0,
        id: String::new(),
        ready: js_undef(),
        finished: JsValue::from_handle(finished_h),
        resolve,
        reject,
        settled: snap.finished,
        effect,
        listeners: HashMap::new(),
        is_css_animation: false,
    };
    let anim = install_host_data_object(vm, vm.object_proto(), state)?;
    let anim_val = JsValue::from_handle(anim);
    let ready = make_resolved_promise(vm, anim_val)?;
    if let Some(st) = vm.host_data_mut::<CssTransitionState>(anim) {
        st.ready = ready;
    }
    attach_transition_accessors(vm, anim, false)?;
    attach_transition_methods(vm, anim)?;
    Ok(anim_val)
}

fn wrap_css_animation(
    vm: &mut Vm,
    doc_id: Option<u32>,
    snap: ActiveCssAnimationSnapshot,
) -> EcmaResult<JsValue> {
    let target = ElementHandle {
        slot: snap.slot_index,
        generation: snap.generation,
        doc_id,
    };
    let target_h = make_element_object(target.clone(), vm)?;
    let target_val = JsValue::from_handle(target_h);
    let effect = build_effect_object(
        vm,
        target_val,
        None,
        snap.duration_ms,
        snap.delay_ms,
        "linear".to_owned(),
    )?;
    let (finished_h, resolve, reject) = make_pending_promise(vm)?;
    let state = CssTransitionState {
        dom_ptr: snap.dom_ptr,
        target,
        pseudo: None,
        property: snap.name,
        duration_ms: snap.duration_ms,
        delay_ms: snap.delay_ms,
        play_state: if snap.finished { "finished" } else { "running" }.to_owned(),
        current_time: snap.current_time_ms,
        playback_rate: 1.0,
        id: String::new(),
        ready: js_undef(),
        finished: JsValue::from_handle(finished_h),
        resolve,
        reject,
        settled: snap.finished,
        effect,
        listeners: HashMap::new(),
        is_css_animation: true,
    };
    let anim = install_host_data_object(vm, vm.object_proto(), state)?;
    let anim_val = JsValue::from_handle(anim);
    let ready = make_resolved_promise(vm, anim_val)?;
    if let Some(st) = vm.host_data_mut::<CssTransitionState>(anim) {
        st.ready = ready;
    }
    attach_transition_accessors(vm, anim, true)?;
    attach_transition_methods(vm, anim)?;
    Ok(anim_val)
}

/// Implementation of `Document.prototype.getAnimations()`.
pub(crate) fn document_get_animations(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let mut items: Vec<JsValue> = active_web_animations(vm)
        .into_iter()
        .map(JsValue::from_handle)
        .collect();
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let snapshots = with_doc_dom(vm, doc_id, |state| {
        let dom = &state.dom;
        let _ = crate::css::compute_styles_with_media_and_extra(dom, &env, &extra);
        let ptr = dom as *const _ as usize;
        let is_live = |slot: u32, generation: u32| {
            dom.is_connected(slot) && dom.get_checked(slot, generation).is_some()
        };
        let transitions: Vec<_> = active_transitions_for_dom(ptr)
            .into_iter()
            .filter(|s| is_live(s.slot_index, s.generation))
            .collect();
        let animations: Vec<_> = active_css_animations_for_dom(ptr)
            .into_iter()
            .filter(|s| is_live(s.slot_index, s.generation))
            .collect();
        (transitions, animations)
    })
    .ok();
    if let Some((transitions, animations)) = snapshots {
        for snap in transitions {
            items.push(wrap_css_transition(vm, doc_id, snap)?);
        }
        for snap in animations {
            items.push(wrap_css_animation(vm, doc_id, snap)?);
        }
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

/// Implementation of `Element.prototype.getAnimations()`.
pub(crate) fn element_get_animations(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, this)?;
    let mut items: Vec<JsValue> = active_web_animations_for_element(vm, &target)
        .into_iter()
        .map(JsValue::from_handle)
        .collect();
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, target.doc_id);
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let resolved = with_doc_dom(vm, target.doc_id, |state| {
        let dom = &state.dom;
        let ptr = dom as *const _ as usize;
        let anim_snap = CompiledStylesheet::compile(dom, &env, &extra)
            .resolve_element_with_custom_props(dom, target.slot, &dom.interaction_state())
            .and_then(|(style, _)| style.animation)
            .and_then(|spec| sync_active_css_animation(ptr, target.slot, target.generation, &spec));
        (ptr, anim_snap)
    })
    .ok();
    if let Some((ptr, anim_snap)) = resolved {
        for snap in active_transitions_for_element(ptr, target.slot, target.generation) {
            items.push(wrap_css_transition(vm, target.doc_id, snap)?);
        }
        if let Some(snap) = anim_snap {
            items.push(wrap_css_animation(vm, target.doc_id, snap)?);
        }
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(html: &str, script: &str) -> Vec<String> {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        let _ = vm.drain_microtasks();
        state.borrow().console_logs.clone()
    }

    #[test]
    fn css_transition_get_animations_scrub_and_transitionend() {
        let logs = run(
            r#"<html><head><style>
                .t { opacity: 0; }
                .t.how { transition: all 2s linear 0s; }
                .t.to { opacity: 1; }
            </style></head><body><div class="t" id="box">hi</div></body></html>"#,
            r#"
            const el = document.getElementById("box");
            const events = [];
            el.addEventListener("transitionend", (e) => {
                events.push(e.propertyName + ":" + e.elapsedTime + ":" + e.pseudoElement);
            });
            const from = getComputedStyle(el).getPropertyValue("opacity");
            el.classList.add("how");
            el.offsetWidth;
            el.classList.add("to");
            const start = getComputedStyle(el).getPropertyValue("opacity");
            const anims = document.getAnimations();
            const elAnims = el.getAnimations();
            console.log("counts:" + anims.length + ":" + elAnims.length);
            const a = anims[0];
            console.log("prop:" + a.transitionProperty + ":" + a.effect.getTiming().duration + ":" + (a.effect.target === el));
            a.finished.then(() => console.log("finished-resolved"));
            const samples = [0.2, 0.4, 0.6, 0.8, 1.0].map((at) => {
                a.currentTime = 2000 * at;
                return getComputedStyle(el).getPropertyValue("opacity");
            });
            console.log("from:" + from + "|start:" + start + "|samples:" + samples.join(","));
            console.log("events:" + events.join(","));
            console.log("remaining:" + document.getAnimations().length);
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "counts:1:1",
                "prop:opacity:2000:true",
                "from:0|start:0|samples:0.2,0.4,0.6,0.8,1",
                "events:opacity:2:",
                "remaining:0",
                "finished-resolved",
            ]
        );
    }

    #[test]
    fn reflow_between_style_probes_preserves_transition_start() {
        let logs = run(
            r#"<html><head><style>
                .t { opacity: 0; }
                .t.to { opacity: 1; }
                .t.how { transition: all 2s linear 0s; }
            </style></head><body><div class="t" id="box">hi</div></body></html>"#,
            r#"
            const el = document.getElementById("box");
            el.offsetWidth;
            const from = getComputedStyle(el).getPropertyValue("opacity");
            el.classList.add("to");
            el.offsetWidth;
            const to = getComputedStyle(el).getPropertyValue("opacity");
            el.classList.remove("to");
            el.offsetWidth;
            el.classList.add("how");
            el.offsetWidth;
            el.classList.add("to");
            const start = getComputedStyle(el).getPropertyValue("opacity");
            const anims = document.getAnimations();
            console.log("from:" + from + "|to:" + to + "|start:" + start + "|count:" + anims.length);
            "#,
        );
        assert_eq!(logs, vec!["from:0|to:1|start:0|count:1"]);
    }

    #[test]
    fn height_allow_discrete_transition_holds_from_value() {
        let logs = run(
            r#"<html><head><style>
                .parent { height: 200px; }
                .target { width: 100px; height: 10px; display: inline-block; }
            </style></head><body><div class="parent">
                <div class="target" id="t1"></div>
                <div class="target" id="t2"></div>
                <div class="target" id="t3"></div>
                <div class="target" id="t4"></div>
            </div></body></html>"#,
            r#"
            function probe(id, from, to, easing, prop) {
                const el = document.getElementById(id);
                el.style.setProperty("height", from);
                const f = getComputedStyle(el).getPropertyValue("height");
                el.style.transitionDuration = "100s";
                el.style.transitionDelay = "-50s";
                el.style.transitionTimingFunction = easing;
                el.style.transitionProperty = prop;
                el.style.transitionBehavior = "allow-discrete";
                el.style.setProperty("height", to);
                const r = getComputedStyle(el).getPropertyValue("height");
                return f + "->" + r;
            }
            const bNeg = (8 * -0.3 - 1) / 6;
            const bPos = (8 * 0.3 - 1) / 6;
            const r1 = probe("t1", "initial", "20px", "cubic-bezier(0, " + bNeg + ", 1, " + bNeg + ")", "height");
            const r2 = probe("t2", "max-content", "stretch", "steps(1, end)", "height");
            const r3 = probe("t3", "fit-content", "20px", "cubic-bezier(0, " + bPos + ", 1, " + bPos + ")", "all");
            const r4 = probe("t4", "unset", "20px", "steps(1, end)", "all");
            console.log("t1:" + r1 + "|t2:" + r2 + "|t3:" + r3 + "|t4:" + r4);
            "#,
        );
        assert_eq!(
            logs,
            vec!["t1:0px->0px|t2:0px->0px|t3:0px->0px|t4:0px->0px"]
        );
    }

    #[test]
    fn web_animation_height_neutral_auto_flips_discretely() {
        let logs = run(
            r#"<html><head><style>
                .target { width: 100px; height: auto; display: inline-block; }
            </style></head><body><div class="target" id="t"></div></body></html>"#,
            r#"
            const el = document.getElementById("t");
            const samples = [0.3, 0.5, 0.6, 1.5].map((at) => {
                const b = (8 * at - 1) / 6;
                const easing = at === 0.5 ? "linear" : "cubic-bezier(0, " + b + ", 1, " + b + ")";
                const a = el.animate([{ offset: 1, height: "100px" }], {
                    fill: "forwards",
                    duration: 100000,
                    easing,
                });
                a.pause();
                a.currentTime = 50000;
                const v = getComputedStyle(el).getPropertyValue("height");
                a.cancel();
                return v;
            });
            console.log(samples.join(","));
            "#,
        );
        assert_eq!(logs, vec!["0px,100px,100px,100px"]);
    }

    #[test]
    fn css_animation_get_animations_scrub_with_keyframe_composition() {
        let logs = run(
            r#"<html><head><style>
                @keyframes anim {
                    from { animation-composition: add; filter: blur(10px); width: 100px; }
                    50% { animation-composition: accumulate; filter: blur(15px); width: 228px; }
                    to { animation-composition: replace; filter: blur(50px); width: 1337px; }
                }
                .anim-target {
                    animation: anim 1s;
                    animation-fill-mode: forwards;
                    animation-timing-function: linear;
                    filter: blur(5px);
                    width: 50px;
                }
            </style></head><body><div class="anim-target" id="t"></div></body></html>"#,
            r#"
            const el = document.getElementById("t");
            const anim = el.getAnimations()[0];
            console.log("name:" + anim.animationName);
            const filters = [0, 250, 500, 1000].map((t) => {
                anim.currentTime = t;
                return getComputedStyle(el).getPropertyValue("filter");
            });
            const widths = [0, 250, 500, 1000].map((t) => {
                anim.currentTime = t;
                return getComputedStyle(el).getPropertyValue("width");
            });
            console.log("filters:" + filters.join("|"));
            console.log("widths:" + widths.join("|"));
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "name:anim",
                "filters:blur(5px) blur(10px)|blur(12.5px) blur(5px)|blur(20px)|blur(50px)",
                "widths:150px|214px|278px|1337px",
            ]
        );
    }
}
