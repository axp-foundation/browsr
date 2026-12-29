//! Events of dialogs and popovers.

use std::collections::VecDeque;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::dom_extras::make_toggle_event;
use crate::js::ecmar_rt::{get_vm_data_mut, init_vm_data, js_undef};
use crate::js::element::ElementHandle;
use crate::js::events::{dispatch_event_args_on_handle, dispatch_event_with_options};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::queue_timer_task;

/// Event that waits for its own task.
enum Waiting {
    /// `toggle`, with the state before the first change that no event reported yet.
    Toggle {
        was_open: bool,
        is_open: bool,
    },
    Close,
}

#[derive(Default)]
struct WaitingEvents(VecDeque<(ElementHandle, Waiting)>);

const fn state_name(is_open: bool) -> &'static str {
    if is_open { "open" } else { "closed" }
}

/// Fire `beforetoggle`. Return whether the change goes on.
///
/// Only a listener of an element that opens can stop it.
pub(super) fn fire_before_toggle(
    vm: &mut Vm,
    element: &ElementHandle,
    opens: bool,
) -> EcmaResult<bool> {
    let (old, new) = (state_name(!opens), state_name(opens));
    let event = make_toggle_event(vm, "beforetoggle", old, new, opens)?;
    let proceeds = dispatch_event_args_on_handle(vm, element.clone(), &[event])?;
    Ok(vm.is_truthy(proceeds) || !opens)
}

/// Fire `cancel`. Return whether the dialog closes.
pub(super) fn fire_cancel(
    vm: &mut Vm,
    dialog: &ElementHandle,
    cancelable: bool,
) -> EcmaResult<bool> {
    let proceeds = dispatch_event_with_options(dialog.clone(), "cancel", false, cancelable, vm)?;
    Ok(vm.is_truthy(proceeds) || !cancelable)
}

/// Let the page know in a later task that `element` opened or closed.
pub(super) fn queue_toggle(vm: &mut Vm, element: &ElementHandle, is_open: bool) -> EcmaResult<()> {
    init_vm_data(vm, WaitingEvents::default());
    if let Some(WaitingEvents(queue)) = get_vm_data_mut::<WaitingEvents>(vm) {
        // A page that did not see the last change gets one event for both.
        let last = queue.iter_mut().find_map(|(at, event)| match event {
            Waiting::Toggle { is_open, .. } if at == element => Some(is_open),
            _ => None,
        });
        if let Some(state) = last {
            *state = is_open;
            return Ok(());
        }
    }
    let event = Waiting::Toggle {
        was_open: !is_open,
        is_open,
    };
    queue_event(vm, element, event)
}

/// Let the page know in a later task that the dialog closed.
pub(super) fn queue_close(vm: &mut Vm, dialog: &ElementHandle) -> EcmaResult<()> {
    init_vm_data(vm, WaitingEvents::default());
    queue_event(vm, dialog, Waiting::Close)
}

fn queue_event(vm: &mut Vm, element: &ElementHandle, event: Waiting) -> EcmaResult<()> {
    let task = vm.alloc_stateless_method(fire_next)?;
    queue_timer_task(vm, task)?;
    if let Some(WaitingEvents(queue)) = get_vm_data_mut::<WaitingEvents>(vm) {
        queue.push_back((element.clone(), event));
    }
    Ok(())
}

fn fire_next(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = get_vm_data_mut::<WaitingEvents>(vm).and_then(|waiting| waiting.0.pop_front());
    let Some((element, event)) = next else {
        return Ok(js_undef());
    };
    let is_live = with_doc_dom(vm, element.doc_id, |st| {
        st.dom
            .get_checked(element.slot, element.generation)
            .is_some()
    })
    .unwrap_or(false);
    if !is_live {
        return Ok(js_undef());
    }
    match event {
        Waiting::Toggle { was_open, is_open } => {
            let (old, new) = (state_name(was_open), state_name(is_open));
            let event = make_toggle_event(vm, "toggle", old, new, false)?;
            dispatch_event_args_on_handle(vm, element, &[event])?;
        }
        Waiting::Close => {
            dispatch_event_with_options(element, "close", false, false, vm)?;
        }
    }
    Ok(js_undef())
}
