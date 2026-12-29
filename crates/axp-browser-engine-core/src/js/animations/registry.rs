//! Animations and playback events that the page keeps alive.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    get_vm_data, install_host_data_object, pin_internal_gc_root, set_vm_data,
};

/// Kind of an event that an `Animation` object gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaybackEventKind {
    Finish,
    Cancel,
    Remove,
}

impl PlaybackEventKind {
    pub(super) const fn event_type(self) -> &'static str {
        match self {
            Self::Finish => "finish",
            Self::Cancel => "cancel",
            Self::Remove => "remove",
        }
    }
}

/// Event that waits for the next frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct PlaybackEvent {
    pub(super) animation: Handle,
    pub(super) kind: PlaybackEventKind,
    pub(super) current_ms: Option<f64>,
    pub(super) timeline_ms: f64,
}

/// Animations of all documents of the page.
#[derive(Default)]
pub(super) struct Registry {
    last_id: u64,
    /// Script animations that run or have an effect, in the order of their start.
    pub(super) active: BTreeMap<u64, Handle>,
    /// Objects for CSS transitions and animations, by document record and number.
    pub(super) css: HashMap<(usize, u64), Handle>,
    pub(super) events: Vec<PlaybackEvent>,
}

impl HostData for Registry {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        let events = self.events.iter().map(|e| &e.animation);
        for &handle in self.active.values().chain(self.css.values()).chain(events) {
            visitor(JsValue::from_handle(handle));
        }
    }
}

#[derive(Clone, Copy)]
struct RegistryRoot(Handle);

/// Return the registry, if the page used animations.
pub(super) fn registry(vm: &Vm) -> Option<&Registry> {
    let root = get_vm_data::<RegistryRoot>(vm)?.0;
    vm.host_data::<Registry>(root)
}

/// Return the registry for a change, if the page used animations.
pub(super) fn registry_mut(vm: &mut Vm) -> Option<&mut Registry> {
    let root = get_vm_data::<RegistryRoot>(vm)?.0;
    vm.host_data_mut::<Registry>(root)
}

/// Change the registry. The first call makes it.
pub(super) fn with_registry<R: Default>(
    vm: &mut Vm,
    f: impl FnOnce(&mut Registry) -> R,
) -> EcmaResult<R> {
    if get_vm_data::<RegistryRoot>(vm).is_none() {
        let holder = install_host_data_object(vm, None, Registry::default())?;
        pin_internal_gc_root(vm, holder);
        set_vm_data(vm, RegistryRoot(holder));
    }
    Ok(registry_mut(vm).map(f).unwrap_or_default())
}

/// Return the number of a new script animation.
pub(super) fn next_id(vm: &mut Vm) -> EcmaResult<u64> {
    with_registry(vm, |registry| {
        registry.last_id += 1;
        registry.last_id
    })
}
