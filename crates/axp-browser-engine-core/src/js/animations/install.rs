//! Interfaces of Web Animations on `window`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_extras::set_style_prop;
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, get_prop, js_bool, js_null, js_num, js_str,
    js_undef, string_of, throw_dom_exception, type_error,
};
use crate::js::element::make_element_object;
use crate::js::idl_core_ctors::{NativeCtor, illegal_ctor, install_one_ctor};
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::observer::is_callable;

use super::animation::{
    AnimationState, Source, View, alloc_animation, cancel, finish, hide_effect, pause, play,
    reverse, seek, set_effect, set_rate, set_start, show_effect, state, state_mut, this_animation,
    view,
};
use super::effect::{self, EffectState, effect_state};
use super::events::call_listeners;

/// Install `Animation`, `KeyframeEffect`, and the interfaces around them.
pub(crate) fn install_animation_interfaces(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for name in ["AnimationEffect", "AnimationTimeline", "DocumentTimeline"] {
        install_one_ctor(vm, window, name, illegal_ctor)?;
    }
    if let Some((_, proto)) =
        install_one_ctor(vm, window, "KeyframeEffect", effect::keyframe_effect_ctor)?
    {
        install_effect_members(vm, proto)?;
    }
    if let Some((_, proto)) = install_one_ctor(vm, window, "Animation", animation_ctor)? {
        install_time_members(vm, proto)?;
        install_object_members(vm, proto)?;
        install_methods(vm, proto)?;
        install_event_target(vm, proto)?;
    }
    for (name, member) in [
        ("CSSAnimation", "animationName"),
        ("CSSTransition", "transitionProperty"),
    ] {
        if let Some((_, proto)) = install_one_ctor(vm, window, name, illegal_ctor)? {
            define_accessor(vm, proto, member, Some(Box::new(css_name)), None)?;
        }
    }
    Ok(())
}

fn css_name(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let animation = this_animation(vm, this)?;
    let name = match state(vm, animation).map(|s| &s.source) {
        Some(Source::Css(css)) => css.running.name.clone(),
        _ => String::new(),
    };
    js_str(vm, &name)
}

fn install_effect_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    let accessors: [(&str, NativeCtor, NativeCtor); 3] = [
        ("target", effect::get_target, effect::set_target),
        ("pseudoElement", effect::get_pseudo, effect::set_pseudo),
        ("composite", effect::get_composite, effect::set_composite),
    ];
    for (name, get, set) in accessors {
        define_accessor(vm, proto, name, Some(Box::new(get)), Some(Box::new(set)))?;
    }
    let methods: [(&str, NativeCtor); 5] = [
        ("getKeyframes", effect::get_keyframes),
        ("setKeyframes", effect::set_keyframes),
        ("getTiming", effect::get_timing),
        ("getComputedTiming", effect::get_computed_timing),
        ("updateTiming", effect::update_timing),
    ];
    for (name, method) in methods {
        define_method(vm, proto, name, Box::new(method))?;
    }
    Ok(())
}

/// `new Animation(effect, timeline)`.
fn animation_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let effect = effect_arg(vm, arg(args, 0))?;
    let doc_id = effect
        .and_then(|e| effect_state(vm, e)?.target.as_ref()?.doc_id)
        .or_else(|| active_doc_id(vm));
    alloc_animation(vm, doc_id, Source::Script, effect, "Animation").map(JsValue::from_handle)
}

fn effect_arg(vm: &Vm, value: JsValue) -> EcmaResult<Option<Handle>> {
    if value.is_nullish() {
        return Ok(None);
    }
    value
        .as_handle()
        .filter(|&h| vm.host_data::<EffectState>(h).is_some())
        .map(Some)
        .ok_or_else(|| type_error("The effect of an Animation must be an AnimationEffect or null"))
}

fn viewed(vm: &Vm, this: JsValue) -> EcmaResult<View> {
    let animation = this_animation(vm, this)?;
    view(vm, animation).ok_or_else(|| type_error("Illegal invocation"))
}

fn number_or_null(value: Option<f64>) -> JsValue {
    value.map_or_else(js_null, js_num)
}

fn install_time_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "playState",
        Some(Box::new(|vm, this, _| {
            let state = viewed(vm, this)?.state;
            js_str(vm, state.as_str())
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "pending",
        Some(Box::new(|vm, this, _| {
            Ok(js_bool(viewed(vm, this)?.pending))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "currentTime",
        Some(Box::new(|vm, this, _| {
            Ok(number_or_null(viewed(vm, this)?.current))
        })),
        Some(Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let value = arg(args, 0);
            if value.is_nullish() {
                if viewed(vm, this)?.current.is_some() {
                    return Err(type_error(
                        "currentTime may not be changed from resolved to unresolved",
                    ));
                }
                return Ok(js_undef());
            }
            let time = finite(vm, value, "currentTime")?;
            seek(vm, animation, time)?;
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        proto,
        "startTime",
        Some(Box::new(|vm, this, _| {
            Ok(number_or_null(viewed(vm, this)?.start))
        })),
        Some(Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let value = arg(args, 0);
            let start = if value.is_nullish() {
                None
            } else {
                Some(finite(vm, value, "startTime")?)
            };
            set_start(vm, animation, start)?;
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        proto,
        "playbackRate",
        Some(Box::new(|vm, this, _| Ok(js_num(viewed(vm, this)?.rate)))),
        Some(Box::new(update_rate)),
    )
}

fn update_rate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let animation = this_animation(vm, this)?;
    let rate = finite(vm, arg(args, 0), "playbackRate")?;
    set_rate(vm, animation, rate)?;
    Ok(js_undef())
}

fn finite(vm: &mut Vm, value: JsValue, name: &str) -> EcmaResult<f64> {
    let number = vm.to_number(value);
    if number.is_finite() {
        Ok(number)
    } else {
        Err(type_error(&format!("{name} must be a finite number")))
    }
}

type PromiseOf = fn(&AnimationState) -> JsValue;
type Slot = fn(&mut AnimationState) -> &mut JsValue;

fn install_object_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        "id",
        Some(Box::new(|vm, this, _| {
            let animation = this_animation(vm, this)?;
            let id = state(vm, animation)
                .map(|s| s.id.clone())
                .unwrap_or_default();
            js_str(vm, &id)
        })),
        Some(Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let id = arg_str(vm, args, 0);
            if let Some(state) = state_mut(vm, animation) {
                state.id = id;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        proto,
        "effect",
        Some(Box::new(|vm, this, _| {
            let animation = this_animation(vm, this)?;
            Ok(state(vm, animation)
                .and_then(|s| s.effect)
                .map_or_else(js_null, JsValue::from_handle))
        })),
        Some(Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let effect = effect_arg(vm, arg(args, 0))?;
            set_effect(vm, animation, effect)?;
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        proto,
        "timeline",
        Some(Box::new(|vm, this, _| {
            this_animation(vm, this)?;
            let document = vm.get_global("document").and_then(|d| d.as_handle());
            document.map_or(Ok(js_null()), |d| get_prop(vm, d, "timeline"))
        })),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "replaceState",
        Some(Box::new(|vm, this, _| {
            let animation = this_animation(vm, this)?;
            let name = match state(vm, animation) {
                Some(s) if s.persisted => "persisted",
                Some(s) if s.replaced => "removed",
                _ => "active",
            };
            js_str(vm, name)
        })),
        None,
    )?;
    let promises: [(&str, PromiseOf); 2] = [
        ("ready", |s| s.ready.promise),
        ("finished", |s| s.finished.promise),
    ];
    for (name, get) in promises {
        let getter = move |vm: &mut Vm, this: JsValue, _: &[JsValue]| {
            let animation = this_animation(vm, this)?;
            Ok(state(vm, animation).map_or_else(js_undef, get))
        };
        define_accessor(vm, proto, name, Some(Box::new(getter)), None)?;
    }
    let handlers: [(&str, Slot); 3] = [
        ("onfinish", |s| &mut s.onfinish),
        ("oncancel", |s| &mut s.oncancel),
        ("onremove", |s| &mut s.onremove),
    ];
    for (name, slot) in handlers {
        define_handler(vm, proto, name, slot)?;
    }
    Ok(())
}

fn define_handler(vm: &mut Vm, proto: Handle, name: &str, slot: Slot) -> EcmaResult<()> {
    let getter = move |vm: &mut Vm, this: JsValue, _: &[JsValue]| {
        let animation = this_animation(vm, this)?;
        Ok(state_mut(vm, animation).map_or_else(js_null, |s| *slot(s)))
    };
    let setter = move |vm: &mut Vm, this: JsValue, args: &[JsValue]| {
        let animation = this_animation(vm, this)?;
        let value = arg(args, 0);
        if let Some(state) = state_mut(vm, animation) {
            *slot(state) = if is_callable(value) { value } else { js_null() };
        }
        Ok(js_undef())
    };
    define_accessor(
        vm,
        proto,
        name,
        Some(Box::new(getter)),
        Some(Box::new(setter)),
    )
}

fn install_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    type Operation = fn(&mut Vm, Handle) -> EcmaResult<()>;
    let operations: [(&str, Operation); 7] = [
        ("play", play),
        ("pause", pause),
        ("reverse", reverse),
        ("finish", finish),
        ("cancel", cancel),
        ("persist", persist),
        ("commitStyles", commit_styles),
    ];
    for (name, operation) in operations {
        let method = move |vm: &mut Vm, this: JsValue, _: &[JsValue]| {
            let animation = this_animation(vm, this)?;
            operation(vm, animation)?;
            Ok(js_undef())
        };
        define_method(vm, proto, name, Box::new(method))?;
    }
    define_method(vm, proto, "updatePlaybackRate", Box::new(update_rate))
}

fn persist(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    if let Some(state) = state_mut(vm, animation) {
        state.persisted = true;
        state.replaced = false;
    }
    super::animation::times_changed(vm, animation)
}

/// Write the current values of the animation into the `style` attribute of its target.
fn commit_styles(vm: &mut Vm, animation: Handle) -> EcmaResult<()> {
    let effect = state(vm, animation)
        .and_then(|s| s.effect)
        .and_then(|e| effect_state(vm, e));
    let Some(effect) = effect else {
        return Ok(());
    };
    let Some(target) = effect.target.clone() else {
        return Ok(());
    };
    if effect.pseudo.is_some() {
        return Err(throw_dom_exception(
            vm,
            "NoModificationAllowedError",
            "Animation target is a pseudo-element.",
        ));
    }
    let names: Vec<String> = effect
        .compiled
        .property_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let element = JsValue::from_handle(make_element_object(target.clone(), vm)?);
    if !is_rendered(vm, element)? {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Target element is not rendered.",
        ));
    }
    // A replaced animation has no effect of its own, but its values count here.
    let was_replaced = state_mut(vm, animation).is_some_and(|s| std::mem::take(&mut s.replaced));
    if was_replaced {
        show_effect(vm, animation);
    }
    let mut values = Vec::with_capacity(names.len());
    for name in names {
        let value = computed_value(vm, element, &name)?;
        values.push((name, value));
    }
    if was_replaced {
        hide_effect(vm, animation);
        if let Some(state) = state_mut(vm, animation) {
            state.replaced = true;
        }
    }
    for (name, value) in values.iter().filter(|(_, value)| !value.is_empty()) {
        set_style_prop(vm, &target, name, value);
    }
    Ok(())
}

fn is_rendered(vm: &mut Vm, element: JsValue) -> EcmaResult<bool> {
    let Some(object) = element.as_handle() else {
        return Ok(false);
    };
    let check = get_prop(vm, object, "checkVisibility")?;
    let visible = vm.call_value(check, element, &[])?;
    Ok(vm.is_truthy(visible))
}

fn computed_value(vm: &mut Vm, element: JsValue, name: &str) -> EcmaResult<String> {
    let global = vm.get_global("globalThis").unwrap_or_else(js_undef);
    let Some(window) = global.as_handle() else {
        return Ok(String::new());
    };
    let get_style = get_prop(vm, window, "getComputedStyle")?;
    let style = vm.call_value(get_style, global, &[element])?;
    let Some(object) = style.as_handle() else {
        return Ok(String::new());
    };
    let get_value = get_prop(vm, object, "getPropertyValue")?;
    let name = js_str(vm, name)?;
    let value = vm.call_value(get_value, style, &[name])?;
    Ok(string_of(vm, value))
}

fn install_event_target(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        proto,
        "addEventListener",
        Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let (event_type, callback) = (arg_str(vm, args, 0), arg(args, 1));
            let once = match arg(args, 2).as_handle() {
                Some(options) => {
                    let once = get_prop(vm, options, "once")?;
                    vm.is_truthy(once)
                }
                None => false,
            };
            if is_callable(callback)
                && let Some(state) = state_mut(vm, animation)
            {
                let list = state.listeners.entry(event_type).or_default();
                if !list.iter().any(|&(known, _)| known == callback) {
                    list.push((callback, once));
                }
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        proto,
        "removeEventListener",
        Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let (event_type, callback) = (arg_str(vm, args, 0), arg(args, 1));
            if let Some(state) = state_mut(vm, animation)
                && let Some(list) = state.listeners.get_mut(&event_type)
            {
                list.retain(|&(known, _)| known != callback);
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        proto,
        "dispatchEvent",
        Box::new(|vm, this, args| {
            let animation = this_animation(vm, this)?;
            let Some(event) = arg(args, 0).as_handle() else {
                return Err(type_error("dispatchEvent requires an Event"));
            };
            let event_type = get_prop(vm, event, "type")?;
            let event_type = string_of(vm, event_type);
            call_listeners(vm, animation, &event_type, event)?;
            let prevented = get_prop(vm, event, "defaultPrevented")?;
            Ok(js_bool(!vm.is_truthy(prevented)))
        }),
    )
}
