//! Script API about the pictures of a `<video>`: `requestVideoFrameCallback` and
//! `getVideoPlaybackQuality`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_method, define_readonly_prop, get_vm_data, get_vm_data_mut,
    js_num, js_undef, pin_internal_gc_root, set_vm_data, type_error,
};
use crate::js::element::require_live_handle;
use crate::js::events::is_callable;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::idl_core_ctors::set_instance_proto;
use crate::js::media_api::with_media_state;
use crate::js::media_state::{MediaKey, MediaStore};
use crate::js::uncaught::call_listener;

/// Most callbacks that wait for the next picture of one element.
const MAX_WAITING: usize = 1024;

#[derive(Clone, Copy)]
struct FrameCallbacksRoot(Handle);

/// `(id, callback)` pairs that wait for the next picture.
#[derive(Default)]
struct FrameCallbacks {
    last_id: u32,
    by_element: HashMap<MediaKey, Vec<(u32, JsValue)>>,
}

impl HostData for FrameCallbacks {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (_, callback) in self.by_element.values().flatten() {
            visitor(*callback);
        }
    }
}

/// Attach the methods to the prototype of `<video>` elements.
pub(super) fn attach_video_frame_api(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_method(
        vm,
        proto,
        "getVideoPlaybackQuality",
        Box::new(get_video_playback_quality),
    )?;
    define_method(
        vm,
        proto,
        "requestVideoFrameCallback",
        Box::new(request_video_frame_callback),
    )?;
    define_method(
        vm,
        proto,
        "cancelVideoFrameCallback",
        Box::new(cancel_video_frame_callback),
    )
}

fn get_video_playback_quality(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let element = require_live_handle(vm, this)?;
    let frames = with_media_state(&element, vm, |st| st.frames.clone())?;
    let now_ms = with_bridge(vm, |state| state.elapsed_ms())?;
    let quality = alloc_object(vm)?;
    set_instance_proto(vm, quality, "VideoPlaybackQuality");
    for (name, value) in [
        ("creationTime", now_ms),
        (
            "totalVideoFrames",
            f64::from(frames.shown) + f64::from(frames.dropped),
        ),
        ("droppedVideoFrames", f64::from(frames.dropped)),
        ("corruptedVideoFrames", 0.0),
    ] {
        define_readonly_prop(vm, quality, name, js_num(value))?;
    }
    Ok(JsValue::from_handle(quality))
}

fn callbacks_mut(vm: &mut Vm) -> Option<&mut FrameCallbacks> {
    let root = get_vm_data::<FrameCallbacksRoot>(vm).copied()?;
    vm.host_data_mut::<FrameCallbacks>(root.0)
}

fn request_video_frame_callback(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key = MediaKey::of(&require_live_handle(vm, this)?);
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Err(type_error("the callback is not a function"));
    }
    if get_vm_data::<FrameCallbacksRoot>(vm).is_none() {
        let holder = vm.heap.alloc_object(None)?;
        vm.set_host_data(holder, Box::new(FrameCallbacks::default()))?;
        pin_internal_gc_root(vm, holder);
        set_vm_data(vm, FrameCallbacksRoot(holder));
    }
    let store = callbacks_mut(vm).ok_or_else(|| type_error("no store for frame callbacks"))?;
    store.last_id = store.last_id.wrapping_add(1).max(1);
    let id = store.last_id;
    let waiting = store.by_element.entry(key).or_default();
    if waiting.len() < MAX_WAITING {
        waiting.push((id, callback));
    }
    Ok(js_num(f64::from(id)))
}

fn cancel_video_frame_callback(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let key = MediaKey::of(&require_live_handle(vm, this)?);
    let id = arg_f64(vm, args, 0).unwrap_or(0.0);
    if let Some(waiting) = callbacks_mut(vm).and_then(|store| store.by_element.get_mut(&key)) {
        waiting.retain(|(other, _)| f64::from(*other) != id);
    }
    Ok(js_undef())
}

/// Forget the callbacks of an element that is gone.
pub(super) fn drop_frame_callbacks(vm: &mut Vm, key: MediaKey) {
    if let Some(store) = callbacks_mut(vm) {
        store.by_element.remove(&key);
    }
}

/// Call the callbacks of each element that got a new picture in this turn.
pub(super) fn run_frame_callbacks(vm: &mut Vm, now_ms: f64) -> EcmaResult<()> {
    let Some(media) = get_vm_data_mut::<MediaStore>(vm) else {
        return Ok(());
    };
    let mut news: Vec<_> = media
        .elements
        .iter_mut()
        .filter_map(|(key, st)| Some((*key, st.frames.news.take()?, st.frames.shown)))
        .collect();
    news.sort_unstable();
    for (key, (start_us, width, height), shown) in news {
        let waiting = callbacks_mut(vm).and_then(|store| store.by_element.remove(&key));
        let Some(waiting) = waiting else {
            continue;
        };
        let mark = save_gc_roots(vm);
        for (_, callback) in &waiting {
            push_gc_root(vm, *callback);
        }
        let called = (|| -> EcmaResult<()> {
            let facts = alloc_object(vm)?;
            let value = JsValue::from_handle(facts);
            push_gc_root(vm, value);
            for (name, number) in [
                ("presentationTime", now_ms),
                ("expectedDisplayTime", now_ms),
                ("width", f64::from(width)),
                ("height", f64::from(height)),
                ("mediaTime", start_us as f64 / 1e6),
                ("presentedFrames", f64::from(shown)),
            ] {
                define_readonly_prop(vm, facts, name, js_num(number))?;
            }
            for (_, callback) in &waiting {
                let args = [js_num(now_ms), value];
                call_listener(vm, key.doc_id, *callback, js_undef(), &args)?;
            }
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        called?;
    }
    Ok(())
}
