//! Scroll position of each document, and its `scroll` events.

use std::collections::HashMap;

use ecmar::{EcmaResult, Vm};

use crate::js::child_realm::{is_windowless_doc, with_doc_realm};
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::dom_extras::sync_scroll_globals;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::ElementHandle;
use crate::js::events_dispatch::dispatch_event_with_options;
use crate::js::iframe::{read_doc_dom, with_doc_dom};

type WindowKey = (Option<u32>, u32);
type Positions = HashMap<WindowKey, (f32, f32)>;

/// Scroll positions that the scripts of each window know.
#[derive(Default)]
struct KnownPositions {
    /// Position in `scrollX` and `scrollY`.
    shown: Positions,
    /// Position at the last `scroll` event.
    fired: Positions,
}

impl DomBridgeState {
    /// Return the scroll position of `doc_id` in CSS pixels.
    pub(crate) fn scroll_of(&self, doc_id: Option<u32>) -> (f32, f32) {
        match doc_id {
            None => self.frame_tree.page_scroll,
            Some(id) => self
                .child_frames
                .get(&id)
                .map_or((0.0, 0.0), |child| child.scroll),
        }
    }

    /// Scroll `doc_id` to `to`.
    pub(crate) fn set_scroll(&mut self, doc_id: Option<u32>, to: (f32, f32)) {
        match doc_id {
            None => {
                self.scroll_to = Some(to);
                self.frame_tree.page_scroll = to;
            }
            Some(id) => {
                if let Some(child) = self.child_frames.get_mut(&id)
                    && child.scroll != to
                {
                    child.scroll = to;
                    // The page around the frame has to paint it again.
                    self.dom_mutated = true;
                }
            }
        }
    }
}

/// Return the scroll position of `doc_id` in CSS pixels.
pub(crate) fn doc_scroll(vm: &Vm, doc_id: Option<u32>) -> (f32, f32) {
    with_bridge(vm, |state| state.scroll_of(doc_id)).unwrap_or((0.0, 0.0))
}

/// Scroll `doc_id` to `to`, as its scripts asked for.
pub(crate) fn set_doc_scroll(vm: &mut Vm, doc_id: Option<u32>, to: (f32, f32)) -> EcmaResult<()> {
    with_bridge(vm, |state| state.set_scroll(doc_id, to))?;
    show_position(vm, doc_id, to)
}

fn show_position(vm: &mut Vm, doc_id: Option<u32>, at: (f32, f32)) -> EcmaResult<()> {
    if doc_id.is_some_and(|id| is_windowless_doc(vm, id)) {
        return Ok(());
    }
    with_doc_realm(vm, doc_id, |vm| {
        sync_scroll_globals(vm, at.0, at.1);
        Ok(())
    })
}

fn live_positions(vm: &Vm) -> Positions {
    with_bridge(vm, |state| {
        let mut live = Positions::with_capacity(state.child_frames.len().saturating_add(1));
        live.insert((None, 0), state.frame_tree.page_scroll);
        for (&doc_id, child) in &state.child_frames {
            live.insert((Some(doc_id), child.generation), child.scroll);
        }
        live
    })
    .unwrap_or_default()
}

/// Return the documents whose position in `live` differs from `known`. A new document is at its top.
fn moved(live: &Positions, known: &Positions) -> Vec<(Option<u32>, (f32, f32))> {
    let mut moved: Vec<_> = live
        .iter()
        .filter(|(key, at)| known.get(key).copied().unwrap_or((0.0, 0.0)) != **at)
        .map(|(key, at)| (key.0, *at))
        .collect();
    moved.sort_unstable_by_key(|(doc_id, _)| *doc_id);
    moved
}

fn known(vm: &mut Vm) -> Option<&mut KnownPositions> {
    if get_vm_data::<KnownPositions>(vm).is_none() {
        set_vm_data(vm, KnownPositions::default());
    }
    get_vm_data_mut::<KnownPositions>(vm)
}

/// Show scripts the scrolling that happened since their last turn.
pub(crate) fn sync_scroll_positions(vm: &mut Vm) -> EcmaResult<()> {
    let live = live_positions(vm);
    let Some(known) = known(vm) else {
        return Ok(());
    };
    let changes = moved(&live, &known.shown);
    known.shown = live;
    for (doc_id, at) in changes {
        show_position(vm, doc_id, at)?;
    }
    Ok(())
}

/// Return whether an element of the document `doc_id` scrolled after its last `scroll` event.
fn has_moved_elements(vm: &Vm, doc_id: Option<u32>) -> bool {
    read_doc_dom(vm, doc_id, |state| state.dom.has_moved_elements()).unwrap_or(false)
}

/// Return whether a document or an element scrolled after its last `scroll` event.
pub(crate) fn has_scroll_events(vm: &Vm) -> bool {
    let live = live_positions(vm);
    if live
        .keys()
        .any(|&(doc_id, _)| has_moved_elements(vm, doc_id))
    {
        return true;
    }
    get_vm_data::<KnownPositions>(vm).map_or_else(
        || !moved(&live, &Positions::new()).is_empty(),
        |known| !moved(&live, &known.fired).is_empty(),
    )
}

/// Fire `scroll` and `scrollend` at each element of `doc_id` that scrolled. They do not bubble.
fn fire_at_moved_elements(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    if !has_moved_elements(vm, doc_id) {
        return Ok(());
    }
    let moved = with_doc_dom(vm, doc_id, |state| state.dom.take_moved_elements())?;
    for (slot, generation) in moved {
        for event in ["scroll", "scrollend"] {
            let handle = ElementHandle {
                slot,
                generation,
                doc_id,
            };
            let is_live = with_doc_dom(vm, doc_id, |state| {
                state.dom.get_checked(slot, generation).is_some()
            })?;
            if is_live {
                dispatch_event_with_options(handle, event, false, false, vm)?;
            }
        }
    }
    Ok(())
}

/// Fire `scroll` and `scrollend` at each document and element that scrolled.
///
/// The events of a document bubble to its window.
pub(crate) fn run_scroll_steps(vm: &mut Vm) -> EcmaResult<()> {
    let live = live_positions(vm);
    let Some(known) = known(vm) else {
        return Ok(());
    };
    let changes = moved(&live, &known.fired);
    let mut documents: Vec<_> = live.keys().map(|&(doc_id, _)| doc_id).collect();
    documents.sort_unstable();
    known.fired = live;
    for (doc_id, _) in changes {
        for event in ["scroll", "scrollend"] {
            crate::js::dom_constructors::fire_at_document(vm, doc_id, event)?;
        }
    }
    for doc_id in documents {
        fire_at_moved_elements(vm, doc_id)?;
    }
    Ok(())
}
