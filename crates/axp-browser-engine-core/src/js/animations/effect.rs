//! `KeyframeEffect`: the target, the keyframes, and the timing of an animation.

use std::any::Any;
use std::sync::Arc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{
    EffectTarget, KeyframeComposite, PseudoElementKind, RunningAnimation, ScriptKeyframes,
    TimingFunction,
};
use crate::js::ecmar_rt::{
    arg, dom_exception, get_this_data, install_host_data_object, js_null, js_str, js_undef,
    string_of, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, read_element_handle};
use crate::js::idl_core_ctors::set_instance_proto;

use super::animation::{hide_effect, times_changed};
use super::keyframes::{Keyframe, composite_name, for_cascade, parse_keyframes, to_array};
use super::timing::{TimingOptions, member, wrong_word};

/// State of a `KeyframeEffect` object.
pub(super) struct EffectState {
    pub(super) target: Option<ElementHandle>,
    pub(super) pseudo: Option<PseudoElementKind>,
    frames: Vec<Keyframe>,
    composite: KeyframeComposite,
    pub(super) options: TimingOptions,
    pub(super) compiled: Arc<ScriptKeyframes>,
    /// Animation that plays the effect.
    pub(super) animation: Option<Handle>,
}

impl HostData for EffectState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(animation) = self.animation {
            visitor(JsValue::from_handle(animation));
        }
    }
}

impl EffectState {
    /// Return the element that the effect changes, as the cascade knows it.
    pub(super) fn cascade_target(&self) -> Option<(Option<u32>, EffectTarget)> {
        let target = self.target.as_ref()?;
        let effect_target = EffectTarget {
            slot: target.slot,
            generation: target.generation,
            pseudo: self.pseudo,
        };
        Some((target.doc_id, effect_target))
    }
}

/// Return the state of the effect object `effect`.
pub(super) fn effect_state(vm: &Vm, effect: Handle) -> Option<&EffectState> {
    vm.host_data::<EffectState>(effect)
}

/// Return the text form of a pseudo-element, or `null`.
fn pseudo_value(vm: &mut Vm, pseudo: Option<PseudoElementKind>) -> EcmaResult<JsValue> {
    match pseudo {
        Some(kind) => js_str(vm, kind.as_str()),
        None => Ok(js_null()),
    }
}

/// Parse the value of a `pseudoElement` member.
pub(super) fn parse_pseudo(vm: &mut Vm, value: JsValue) -> EcmaResult<Option<PseudoElementKind>> {
    if value.is_nullish() {
        return Ok(None);
    }
    let text = string_of(vm, value);
    let name = text.strip_prefix("::").unwrap_or(match text.as_str() {
        ":before" => "before",
        ":after" => "after",
        ":first-line" => "first-line",
        _ => "",
    });
    let kind = match name {
        "before" => PseudoElementKind::Before,
        "after" => PseudoElementKind::After,
        "marker" => PseudoElementKind::Marker,
        "placeholder" => PseudoElementKind::Placeholder,
        "first-line" => PseudoElementKind::FirstLine,
        "selection" => PseudoElementKind::Selection,
        "column" => PseudoElementKind::Column,
        _ => {
            return Err(dom_exception(
                "SyntaxError",
                &format!("'{text}' is not a valid pseudo-element selector."),
            ));
        }
    };
    Ok(Some(kind))
}

/// Create the effect of `animate(keyframes, options)` for `target`.
pub(super) fn new_effect(
    vm: &mut Vm,
    target: Option<ElementHandle>,
    keyframes: JsValue,
    options: JsValue,
) -> EcmaResult<Handle> {
    let frames = parse_keyframes(vm, keyframes)?;
    let timing = TimingOptions::from_value(vm, options)?;
    let (mut composite, mut pseudo) = (KeyframeComposite::Replace, None);
    if let Some(dict) = options.as_handle().filter(|_| !options.is_string()) {
        if let Some(value) = member(vm, dict, "composite")? {
            composite = parse_effect_composite(vm, value)?;
        }
        if let Some(value) = member(vm, dict, "pseudoElement")? {
            pseudo = parse_pseudo(vm, value)?;
        }
    }
    let compiled = Arc::new(for_cascade(&frames, composite));
    alloc_effect(
        vm,
        EffectState {
            target,
            pseudo,
            frames,
            composite,
            options: timing,
            compiled,
            animation: None,
        },
    )
}

fn alloc_effect(vm: &mut Vm, state: EffectState) -> EcmaResult<Handle> {
    let effect = install_host_data_object(vm, vm.object_proto(), state)?;
    set_instance_proto(vm, effect, "KeyframeEffect");
    Ok(effect)
}

/// Create the effect object of a CSS transition or animation.
pub(super) fn css_effect(
    vm: &mut Vm,
    doc_id: Option<u32>,
    running: &RunningAnimation,
    frames: Vec<Keyframe>,
) -> EcmaResult<Handle> {
    let mut options = TimingOptions::default();
    let dict = options.to_object(vm, false)?;
    for (name, value) in [
        ("duration", running.duration_ms),
        ("delay", running.delay_ms),
        ("iterations", running.iterations),
    ] {
        crate::js::ecmar_rt::set_prop(vm, dict, name, crate::js::ecmar_rt::js_num(value))?;
    }
    for (name, value) in [
        ("fill", running.fill),
        ("direction", running.direction),
        ("easing", running.easing.as_str()),
    ] {
        let value = js_str(vm, value)?;
        crate::js::ecmar_rt::set_prop(vm, dict, name, value)?;
    }
    options.update(vm, dict)?;
    let frames = match &running.values {
        Some((from, to)) => vec![
            style_frame(0.0, &running.name, from),
            style_frame(1.0, &running.name, to),
        ],
        None => frames,
    };
    let state = EffectState {
        target: Some(ElementHandle {
            slot: running.slot_index,
            generation: running.generation,
            doc_id,
        }),
        pseudo: running.pseudo,
        frames,
        composite: KeyframeComposite::Replace,
        options,
        compiled: Arc::default(),
        animation: None,
    };
    alloc_effect(vm, state)
}

fn style_frame(offset: f64, name: &str, value: &str) -> Keyframe {
    let styles = vec![(name.to_owned(), value.to_owned())];
    Keyframe::of_style(offset, TimingFunction::Linear, styles)
}

fn parse_effect_composite(vm: &mut Vm, value: JsValue) -> EcmaResult<KeyframeComposite> {
    let text = string_of(vm, value);
    match text.as_str() {
        "replace" | "add" | "accumulate" => KeyframeComposite::parse(&text),
        _ => None,
    }
    .ok_or_else(|| wrong_word(&text, "CompositeOperation"))
}

fn this_effect(vm: &Vm, this: JsValue) -> EcmaResult<&EffectState> {
    get_this_data::<EffectState>(vm, this).ok_or_else(|| type_error("Illegal invocation"))
}

/// Change the effect `this` and show the new form.
fn change_effect(
    vm: &mut Vm,
    this: JsValue,
    change: impl FnOnce(&mut EffectState),
) -> EcmaResult<JsValue> {
    let animation = this_effect(vm, this)?.animation;
    let Some(effect) = this.as_handle() else {
        return Ok(js_undef());
    };
    if let Some(animation) = animation {
        hide_effect(vm, animation);
    }
    if let Some(state) = vm.host_data_mut::<EffectState>(effect) {
        change(state);
        state.compiled = Arc::new(for_cascade(&state.frames, state.composite));
    }
    if let Some(animation) = animation {
        times_changed(vm, animation)?;
    }
    Ok(js_undef())
}

/// `new KeyframeEffect(target, keyframes, options)`.
pub(super) fn keyframe_effect_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(source) = get_this_data::<EffectState>(vm, arg(args, 0)) {
        let copy = EffectState {
            target: source.target.clone(),
            pseudo: source.pseudo,
            frames: source.frames.clone(),
            composite: source.composite,
            options: source.options.clone(),
            compiled: Arc::clone(&source.compiled),
            animation: None,
        };
        return alloc_effect(vm, copy).map(JsValue::from_handle);
    }
    let target = target_arg(vm, arg(args, 0))?;
    new_effect(vm, target, arg(args, 1), arg(args, 2)).map(JsValue::from_handle)
}

fn target_arg(vm: &Vm, value: JsValue) -> EcmaResult<Option<ElementHandle>> {
    if value.is_nullish() {
        return Ok(None);
    }
    read_element_handle(vm, value)
        .map(Some)
        .ok_or_else(|| type_error("The target of a KeyframeEffect must be an Element or null"))
}

pub(super) fn get_target(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    match this_effect(vm, this)?.target.clone() {
        Some(target) => make_element_object(target, vm).map(JsValue::from_handle),
        None => Ok(js_null()),
    }
}

pub(super) fn set_target(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = target_arg(vm, arg(args, 0))?;
    change_effect(vm, this, |state| state.target = target)
}

pub(super) fn get_pseudo(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let pseudo = this_effect(vm, this)?.pseudo;
    pseudo_value(vm, pseudo)
}

pub(super) fn set_pseudo(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let pseudo = parse_pseudo(vm, arg(args, 0))?;
    change_effect(vm, this, |state| state.pseudo = pseudo)
}

pub(super) fn get_composite(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let composite = this_effect(vm, this)?.composite;
    js_str(vm, composite_name(composite))
}

pub(super) fn set_composite(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let composite = parse_effect_composite(vm, arg(args, 0))?;
    change_effect(vm, this, |state| state.composite = composite)
}

pub(super) fn get_keyframes(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let frames = this_effect(vm, this)?.frames.clone();
    to_array(vm, &frames)
}

pub(super) fn set_keyframes(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let frames = parse_keyframes(vm, arg(args, 0))?;
    change_effect(vm, this, |state| state.frames = frames)
}

pub(super) fn get_timing(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let options = this_effect(vm, this)?.options.clone();
    options.to_object(vm, false).map(JsValue::from_handle)
}

pub(super) fn get_computed_timing(
    vm: &mut Vm,
    this: JsValue,
    _: &[JsValue],
) -> EcmaResult<JsValue> {
    let state = this_effect(vm, this)?;
    let (options, animation) = (state.options.clone(), state.animation);
    let (current, rate) = animation
        .and_then(|a| super::animation::view(vm, a))
        .map_or((None, 1.0), |v| (v.current, v.rate));
    options
        .to_computed_object(vm, current, rate < 0.0)
        .map(JsValue::from_handle)
}

pub(super) fn update_timing(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut options = this_effect(vm, this)?.options.clone();
    if let Some(dict) = arg(args, 0).as_handle() {
        options.update(vm, dict)?;
    }
    change_effect(vm, this, |state| state.options = options)
}
