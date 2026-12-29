//! `Element.animate()` and the two `getAnimations()` methods.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{
    CompiledStylesheet, RunningAnimation, RunningKind, RunningTime, animation_key,
    running_animations, sync_still_animations,
};
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::doc_layout_runtime::with_doc_styles;
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{alloc_array, arg, string_of};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::{read_doc_dom, read_doc_id};

use super::animation::{
    CssSource, Source, alloc_animation, has_frames, play, state, state_mut, view,
};
use super::clock::PlayState;
use super::effect::{css_effect, effect_state, new_effect};
use super::keyframes::Keyframe;
use super::registry::{registry, with_registry};
use super::timing::member;

/// `Element.prototype.animate(keyframes, options)`.
pub(crate) fn element_animate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, this)?;
    let (doc_id, options) = (target.doc_id, arg(args, 1));
    let effect = new_effect(vm, Some(target), arg(args, 0), options)?;
    let mut id = String::new();
    if let Some(dict) = options.as_handle().filter(|_| !options.is_string())
        && let Some(value) = member(vm, dict, "id")?
    {
        id = string_of(vm, value);
    }
    let animation = alloc_animation(vm, doc_id, Source::Script, Some(effect), "Animation")?;
    if let Some(state) = state_mut(vm, animation) {
        state.id = id;
    }
    play(vm, animation)?;
    Ok(JsValue::from_handle(animation))
}

/// `Document.prototype.getAnimations()`.
pub(crate) fn document_get_animations(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let key = update_styles(vm, doc_id, None)?;
    list_animations(vm, doc_id, key, |_| true)
}

/// `Element.prototype.getAnimations(options)`.
pub(crate) fn element_get_animations(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, this)?;
    let subtree = match arg(args, 0).as_handle() {
        Some(dict) => member(vm, dict, "subtree")?.is_some_and(|v| vm.is_truthy(v)),
        None => false,
    };
    let key = update_styles(vm, target.doc_id, Some(&target))?;
    let inside = if subtree {
        read_doc_dom(vm, target.doc_id, |state| {
            let mut slots = vec![target.slot];
            let mut next = 0;
            while let Some(&slot) = slots.get(next) {
                if let Some(node) = state.dom.get(slot) {
                    slots.extend(node.children.iter().copied());
                }
                next += 1;
            }
            slots
        })?
    } else {
        Vec::new()
    };
    list_animations(vm, target.doc_id, key, |found| {
        if subtree {
            inside.contains(&found.slot)
        } else {
            found.slot == target.slot && !found.is_pseudo
        }
    })
}

/// Element that an animation changes.
struct Found {
    slot: u32,
    is_pseudo: bool,
}

/// Bring the styles of `doc_id` up to date, so that new transitions and animations are known.
fn update_styles(
    vm: &mut Vm,
    doc_id: Option<u32>,
    element: Option<&ElementHandle>,
) -> EcmaResult<usize> {
    if has_frames(vm, doc_id) {
        return Ok(with_doc_styles(vm, doc_id, |dom, _| animation_key(dom))?.unwrap_or_default());
    }
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    read_doc_dom(vm, doc_id, |state| {
        let dom = &state.dom;
        let key = animation_key(dom);
        let Some(element) = element else {
            let styles = crate::css::compute_styles_with_media_and_extra(dom, &env, &extra);
            for (slot, style) in styles.iter() {
                if let Some(spec) = style.animation.as_deref()
                    && let Some(node) = dom.get(slot)
                {
                    sync_still_animations(key, slot, node.generation, Some(spec));
                }
            }
            return key;
        };
        let style = CompiledStylesheet::compile(dom, &env, &extra)
            .resolve_element_with_custom_props(dom, element.slot, &dom.interaction_state())
            .map(|(style, _)| style);
        let spec = style.as_ref().and_then(|s| s.animation.as_deref());
        sync_still_animations(key, element.slot, element.generation, spec);
        key
    })
}

fn list_animations(
    vm: &mut Vm,
    doc_id: Option<u32>,
    key: usize,
    wanted: impl Fn(&Found) -> bool,
) -> EcmaResult<JsValue> {
    let running: Vec<RunningAnimation> = read_doc_dom(vm, doc_id, |state| {
        running_animations(key)
            .into_iter()
            .filter(|r| {
                state.dom.get_checked(r.slot_index, r.generation).is_some()
                    && state.dom.is_connected(r.slot_index)
            })
            .collect()
    })?;
    let mut out = Vec::new();
    for item in running {
        let found = Found {
            slot: item.slot_index,
            is_pseudo: item.pseudo.is_some(),
        };
        if wanted(&found) {
            out.push(JsValue::from_handle(css_object(vm, doc_id, &item)?));
        }
    }
    let scripted: Vec<Handle> = registry(vm)
        .map(|r| r.active.values().copied().collect())
        .unwrap_or_default();
    for animation in scripted {
        let Some(target) = target_of(vm, animation) else {
            continue;
        };
        let is_connected = read_doc_dom(vm, doc_id, |state| {
            state.dom.get_checked(target.1, target.2).is_some() && state.dom.is_connected(target.1)
        })?;
        let is_idle = view(vm, animation).is_none_or(|v| v.state == PlayState::Idle);
        let found = Found {
            slot: target.1,
            is_pseudo: target.3,
        };
        if target.0 == doc_id && is_connected && !is_idle && wanted(&found) {
            out.push(JsValue::from_handle(animation));
        }
    }
    Ok(JsValue::from_handle(alloc_array(vm, out)?))
}

fn target_of(vm: &Vm, animation: Handle) -> Option<(Option<u32>, u32, u32, bool)> {
    let (doc_id, target) = effect_state(vm, state(vm, animation)?.effect?)?.cascade_target()?;
    let is_pseudo = target.pseudo.is_some();
    Some((doc_id, target.slot, target.generation, is_pseudo))
}

/// Return the object of a CSS transition or animation. It stays the same while that runs.
fn css_object(vm: &mut Vm, doc_id: Option<u32>, running: &RunningAnimation) -> EcmaResult<Handle> {
    let key = (running.doc, running.id);
    if let Some(known) = registry(vm).and_then(|r| r.css.get(&key).copied()) {
        return Ok(known);
    }
    let frames = match running.kind {
        RunningKind::Keyframes => rule_frames(vm, doc_id, &running.name)?,
        RunningKind::Transition => Vec::new(),
    };
    let effect = css_effect(vm, doc_id, running, frames)?;
    let interface = match running.kind {
        RunningKind::Transition => "CSSTransition",
        RunningKind::Keyframes => "CSSAnimation",
    };
    let source = Source::Css(Box::new(CssSource {
        running: running.clone(),
        last: running.time().unwrap_or(RunningTime {
            current_ms: 0.0,
            end_ms: 0.0,
            paused: false,
            pending: false,
            rate: 1.0,
        }),
        cancelled: false,
    }));
    let object = alloc_animation(vm, doc_id, source, Some(effect), interface)?;
    with_registry(vm, |registry| registry.css.insert(key, object).map(|_| ()))?;
    Ok(object)
}

/// Return the keyframes of the `@keyframes` rule `name`.
fn rule_frames(vm: &mut Vm, doc_id: Option<u32>, name: &str) -> EcmaResult<Vec<Keyframe>> {
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let stops = read_doc_dom(vm, doc_id, |state| {
        CompiledStylesheet::compile(&state.dom, &env, &extra).keyframes_named(name)
    })?;
    Ok(stops
        .into_iter()
        .map(|(offset, easing, styles)| Keyframe::of_style(offset, easing, styles))
        .collect())
}
