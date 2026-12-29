//! Events of the media source objects.

use ecmar::{EcmaResult, Handle, Vm};

use super::state::{BufferData, ListData, SourceData, roots, roots_mut};
use crate::js::events_plain::fire_plain_event;

/// Most events that wait for one turn.
const MAX_WAITING_EVENTS: usize = 4096;

/// Dispatch `event` on `target` in the next media turn.
pub(super) fn queue_event(vm: &mut Vm, target: Handle, event: &'static str) -> EcmaResult<()> {
    let events = &mut roots_mut(vm)?.events;
    if events.len() < MAX_WAITING_EVENTS {
        events.push_back((target, event));
    }
    Ok(())
}

/// `true` when events wait for a turn.
pub(crate) fn has_source_events(vm: &Vm) -> bool {
    roots(vm).is_some_and(|roots| !roots.events.is_empty())
}

/// Dispatch the events that wait now. Those that a listener causes wait for the next turn.
pub(crate) fn dispatch_source_events(vm: &mut Vm) -> EcmaResult<()> {
    if !has_source_events(vm) {
        return Ok(());
    }
    for _ in 0..roots_mut(vm)?.events.len() {
        let Some((target, event)) = roots_mut(vm)?.events.pop_front() else {
            break;
        };
        let doc_id = doc_of(vm, target);
        // An error in one listener does not stop the other events.
        let _ = fire_plain_event(vm, target, doc_id, event, &[]);
        let _ = vm.drain_microtasks();
    }
    Ok(())
}

fn doc_of(vm: &Vm, target: Handle) -> Option<u32> {
    if let Some(buffer) = vm.host_data::<BufferData>(target) {
        return buffer.doc_id;
    }
    if let Some(source) = vm.host_data::<SourceData>(target) {
        return source.doc_id;
    }
    vm.host_data::<ListData>(target)?.doc_id
}
