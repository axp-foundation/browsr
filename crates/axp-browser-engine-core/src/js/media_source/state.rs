//! Script state behind the media source objects.

use std::any::Any;
use std::collections::{HashMap, VecDeque};

use axp_browser_ipc::{
    NO_APPEND_LIMIT_US, WireAppendRules, WireRealtimeCommand, WireStreamOrder, WireStreamWork,
};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    get_this_data, get_vm_data, get_vm_data_mut, pin_internal_gc_root, set_vm_data, type_error,
};
use crate::js::media_state::{MediaKey, MediaStore};

/// Value of `MediaSource.readyState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ready {
    Closed,
    Open,
    Ended,
}

/// State of a `MediaSource`.
pub(super) struct SourceData {
    pub(super) doc_id: Option<u32>,
    pub(super) ready: Ready,
    /// Seconds. NaN while closed, infinite for a live stream.
    pub(super) duration: f64,
    pub(super) live_seekable: Option<(f64, f64)>,
    /// The element that plays the source, and its player in the host.
    pub(super) attached: Option<(MediaKey, u64)>,
    pub(super) next_buffer: u32,
    /// `sourceBuffers` and `activeSourceBuffers`.
    pub(super) all: Handle,
    pub(super) active: Handle,
}

/// State of a `SourceBufferList`.
#[derive(Default)]
pub(super) struct ListData {
    pub(super) doc_id: Option<u32>,
    pub(super) buffers: Vec<Handle>,
}

/// Order that the host did not answer yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pending {
    /// Nothing in the page waits for it.
    Quiet,
    /// A piece of an append. More pieces follow.
    Piece,
    /// The answer ends the present append or removal.
    Finish,
}

/// The running operation of a `SourceBuffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Update {
    None,
    Append,
    Remove,
}

/// State of a `SourceBuffer`.
pub(super) struct BufferData {
    pub(super) doc_id: Option<u32>,
    /// `None` after the source dropped the buffer.
    pub(super) source: Option<Handle>,
    pub(super) id: u32,
    pub(super) update: Update,
    pub(super) pending: VecDeque<Pending>,
    /// Parts with data, in microseconds.
    pub(super) ranges: Vec<(u64, u64)>,
    /// Bytes in the host that cannot go.
    pub(super) bytes: u64,
    pub(super) limit: u64,
    pub(super) offset: f64,
    pub(super) from: f64,
    pub(super) until: f64,
    pub(super) sequence: bool,
    /// The type has no time stamps, so only the sequence mode works.
    pub(super) no_time_stamps: bool,
    /// Start of the next group of frames in sequence mode, in seconds.
    pub(super) group_start: Option<f64>,
    /// The first track data arrived.
    pub(super) has_init: bool,
    pub(super) picture_size: Option<(u32, u32)>,
    pub(super) has_audio: bool,
}

impl BufferData {
    pub(super) fn rules(&mut self) -> WireAppendRules {
        WireAppendRules {
            offset_us: to_us(self.offset),
            from_us: to_us(self.from),
            until_us: if self.until.is_finite() {
                to_us(self.until)
            } else {
                NO_APPEND_LIMIT_US
            },
            sequence: self.sequence,
            group_start_us: self.group_start.take().map(to_us),
        }
    }
}

/// Seconds as microseconds. The cast saturates.
pub(super) fn to_us(seconds: f64) -> i64 {
    (seconds * 1e6).round() as i64
}

macro_rules! host_data {
    ($type:ty, |$this:ident, $visit:ident| $trace:block) => {
        impl HostData for $type {
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
            fn trace(&self, $visit: &mut dyn FnMut(JsValue)) {
                let $this = self;
                $trace
            }
        }
    };
}

host_data!(SourceData, |this, visit| {
    visit(JsValue::from_handle(this.all));
    visit(JsValue::from_handle(this.active));
});
host_data!(ListData, |this, visit| {
    for buffer in &this.buffers {
        visit(JsValue::from_handle(*buffer));
    }
});
host_data!(BufferData, |this, visit| {
    if let Some(source) = this.source {
        visit(JsValue::from_handle(source));
    }
});

/// Objects that stay alive without a reference from script.
#[derive(Default)]
pub(super) struct Roots {
    /// Object addresses with their `MediaSource`.
    pub(super) urls: HashMap<String, Handle>,
    pub(super) attached: HashMap<MediaKey, Handle>,
    /// Events that wait for the next media turn.
    pub(super) events: VecDeque<(Handle, &'static str)>,
}

host_data!(Roots, |this, visit| {
    let handles = this.urls.values().chain(this.attached.values());
    for handle in handles.chain(this.events.iter().map(|(target, _)| target)) {
        visit(JsValue::from_handle(*handle));
    }
});

#[derive(Clone, Copy)]
struct RootsHolder(Handle);

pub(super) fn roots(vm: &Vm) -> Option<&Roots> {
    vm.host_data::<Roots>(get_vm_data::<RootsHolder>(vm)?.0)
}

pub(super) fn roots_mut(vm: &mut Vm) -> EcmaResult<&mut Roots> {
    let holder = match get_vm_data::<RootsHolder>(vm).copied() {
        Some(holder) => holder.0,
        None => {
            let holder = vm.heap.alloc_object(None)?;
            vm.set_host_data(holder, Box::new(Roots::default()))?;
            pin_internal_gc_root(vm, holder);
            set_vm_data(vm, RootsHolder(holder));
            holder
        }
    };
    vm.host_data_mut::<Roots>(holder)
        .ok_or_else(|| type_error("media source store not initialized"))
}

/// Handle of `this` when it is an object with state `T`.
pub(super) fn receiver<T: HostData + 'static>(vm: &Vm, this: JsValue) -> EcmaResult<Handle> {
    let handle = crate::js::ecmar_rt::unwrap_proxy_handle(vm, this);
    handle
        .filter(|_| get_this_data::<T>(vm, this).is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

pub(super) fn data<T: HostData + 'static>(vm: &Vm, handle: Handle) -> EcmaResult<&T> {
    vm.host_data::<T>(handle)
        .ok_or_else(|| type_error("Illegal invocation"))
}

pub(super) fn data_mut<T: HostData + 'static>(vm: &mut Vm, handle: Handle) -> EcmaResult<&mut T> {
    vm.host_data_mut::<T>(handle)
        .ok_or_else(|| type_error("Illegal invocation"))
}

/// Buffers of `source` in the order of their creation.
pub(super) fn buffers_of(vm: &Vm, source: Handle) -> Vec<Handle> {
    let list = data::<SourceData>(vm, source).map(|source| source.all);
    list.and_then(|list| data::<ListData>(vm, list))
        .map(|list| list.buffers.clone())
        .unwrap_or_default()
}

/// Send `work` for `buffer` to the host. The answer does what `pending` says.
pub(super) fn send(
    vm: &mut Vm,
    buffer: Handle,
    work: WireStreamWork,
    pending: Pending,
) -> EcmaResult<()> {
    let (source, id) = {
        let buffer = data_mut::<BufferData>(vm, buffer)?;
        buffer.pending.push_back(pending);
        (buffer.source, buffer.id)
    };
    let attached = source.and_then(|source| data::<SourceData>(vm, source).ok()?.attached);
    if let Some((_, player_id)) = attached
        && let Some(store) = get_vm_data_mut::<MediaStore>(vm)
    {
        store.commands.push_back(WireRealtimeCommand::MediaStream {
            player_id,
            order: WireStreamOrder { buffer: id, work },
        });
    }
    Ok(())
}

/// Position in microseconds of the element that plays `source`.
pub(super) fn play_us(vm: &Vm, source: Handle) -> u64 {
    let attached = data::<SourceData>(vm, source).ok().and_then(|s| s.attached);
    attached
        .and_then(|(key, _)| get_vm_data::<MediaStore>(vm)?.elements.get(&key))
        .map_or(0, |element| element.current_us())
}
