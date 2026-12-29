//! Promises of `play()` that wait for data, and elements that stay alive while they play.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    get_vm_data, js_undef, make_dom_exception_obj, make_pending_promise, pin_internal_gc_root,
    set_vm_data,
};
use crate::js::element::make_element_object;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::media_playback::MediaFacts;
use crate::js::media_state::{
    HAVE_CURRENT_DATA, HAVE_FUTURE_DATA, HAVE_NOTHING, MediaElementState, MediaFeed, MediaKey,
    MediaStore, NETWORK_NO_SOURCE,
};

/// Most `play()` promises that wait for one element.
const MAX_WAITING_PLAYS: usize = 64;

#[derive(Clone, Copy)]
struct WaitingPlaysRoot(Handle);

/// `(resolve, reject)` of the `play()` promises that wait for data.
#[derive(Default)]
struct WaitingPlays {
    by_element: HashMap<MediaKey, Vec<(JsValue, JsValue)>>,
}

impl HostData for WaitingPlays {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (resolve, reject) in self.by_element.values().flatten() {
            visitor(*resolve);
            visitor(*reject);
        }
    }
}

/// Return a promise that settles when the element plays or gives up.
pub(crate) fn wait_for_play(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<JsValue> {
    let root = match get_vm_data::<WaitingPlaysRoot>(vm).copied() {
        Some(root) => root.0,
        None => {
            let holder = vm.heap.alloc_object(None)?;
            vm.set_host_data(holder, Box::new(WaitingPlays::default()))?;
            pin_internal_gc_root(vm, holder);
            set_vm_data(vm, WaitingPlaysRoot(holder));
            holder
        }
    };
    let (promise, resolve, reject) = make_pending_promise(vm)?;
    if let Some(plays) = vm.host_data_mut::<WaitingPlays>(root) {
        let waiting = plays.by_element.entry(facts.key).or_default();
        if waiting.len() < MAX_WAITING_PLAYS {
            waiting.push((resolve, reject));
        }
    }
    Ok(JsValue::from_handle(promise))
}

/// Take the promises of the element at `key` without an answer to them.
pub(super) fn take_plays(vm: &mut Vm, key: MediaKey) -> Vec<(JsValue, JsValue)> {
    get_vm_data::<WaitingPlaysRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<WaitingPlays>(root.0))
        .and_then(|plays| plays.by_element.remove(&key))
        .unwrap_or_default()
}

/// Resolve the waiting `play()` promises, or reject them with an error name and message.
pub(super) fn settle_plays(
    vm: &mut Vm,
    key: MediaKey,
    result: Result<(), (&str, &str)>,
) -> EcmaResult<()> {
    for (resolve, reject) in take_plays(vm, key) {
        match result {
            Ok(()) => vm.call_value(resolve, js_undef(), &[js_undef()])?,
            Err((name, message)) => {
                let error = make_dom_exception_obj(vm, name, message)?;
                vm.call_value(reject, js_undef(), &[error])?
            }
        };
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct LiveElementsRoot(Handle);

/// Elements that load or play. A page can drop its last reference to them.
#[derive(Default)]
struct LiveElements {
    by_key: HashMap<MediaKey, JsValue>,
}

impl HostData for LiveElements {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for element in self.by_key.values() {
            visitor(*element);
        }
    }
}

fn live_elements_mut(vm: &mut Vm) -> Option<&mut LiveElements> {
    let root = get_vm_data::<LiveElementsRoot>(vm).copied()?;
    vm.host_data_mut::<LiveElements>(root.0)
}

/// Keep the element at `key` until it has nothing more to do.
pub(super) fn keep_alive(vm: &mut Vm, key: MediaKey) -> EcmaResult<()> {
    let element = make_element_object(key.handle(), vm)?;
    if get_vm_data::<LiveElementsRoot>(vm).is_none() {
        let mark = save_gc_roots(vm);
        push_gc_root(vm, JsValue::from_handle(element));
        let holder = vm.heap.alloc_object(None);
        restore_gc_roots(vm, mark);
        let holder = holder?;
        vm.set_host_data(holder, Box::new(LiveElements::default()))?;
        pin_internal_gc_root(vm, holder);
        set_vm_data(vm, LiveElementsRoot(holder));
    }
    if let Some(live) = live_elements_mut(vm) {
        live.by_key.insert(key, JsValue::from_handle(element));
    }
    Ok(())
}

/// Let go of the elements that neither load nor play.
pub(super) fn release_idle_elements(vm: &mut Vm) {
    let Some(live) = live_elements_mut(vm) else {
        return;
    };
    if live.by_key.is_empty() {
        return;
    }
    let mut kept = std::mem::take(&mut live.by_key);
    let media = get_vm_data::<MediaStore>(vm);
    kept.retain(|key, _| {
        media
            .and_then(|media| media.elements.get(key))
            .is_some_and(is_busy)
    });
    if let Some(live) = live_elements_mut(vm) {
        live.by_key = kept;
    }
}

fn is_busy(st: &MediaElementState) -> bool {
    let plays = !st.paused && !st.ended;
    let loads = st.player.is_some() && st.ready_state < HAVE_CURRENT_DATA && st.error.is_none();
    plays || loads || !st.events.is_empty()
}

/// `true` when the element has data to play from its present position.
pub(crate) fn can_play_now(st: &MediaElementState) -> bool {
    st.feed == MediaFeed::Object || st.ready_state >= HAVE_FUTURE_DATA
}

/// `true` when the element has a source that failed.
pub(crate) fn has_no_usable_source(st: &MediaElementState) -> bool {
    st.ready_state == HAVE_NOTHING && (st.network_state == NETWORK_NO_SOURCE || st.error.is_some())
}
