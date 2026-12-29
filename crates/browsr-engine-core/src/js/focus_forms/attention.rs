//! `visibilitychange`, and `focus` and `blur` of windows.

use browsr_proto::WirePageAttention;
use ecmar::{EcmaResult, JsValue, Vm};

use super::focus::{tell_page_blur, tell_page_focus};
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_constructors::fire_at_document;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, js_bool, set_vm_data};
use crate::js::iframe::read_doc_id;
use crate::js::window_events::fire_at_window;

/// Attention that the scripts of the page know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KnownAttention {
    hidden: bool,
    /// Frame whose window has the focus.
    window: Option<u64>,
}

fn live_attention(vm: &Vm) -> EcmaResult<KnownAttention> {
    with_bridge(vm, |state| KnownAttention {
        hidden: WirePageAttention::from(state.frame_tree.attention()) == WirePageAttention::Hidden,
        window: state.frame_tree.focused_window(),
    })
}

/// Record the attention at the start of the page, so that only a later change is an event.
pub(crate) fn note_first_attention(vm: &mut Vm) {
    if get_vm_data::<KnownAttention>(vm).is_none()
        && let Ok(live) = live_attention(vm)
    {
        set_vm_data(vm, live);
    }
}

/// Return whether a window of this process has the focus.
pub(super) fn page_has_focus(vm: &Vm) -> bool {
    live_attention(vm).is_ok_and(|live| live.window.is_some())
}

/// Record that the document `doc_id` has the focus among the frames of the page.
pub(crate) fn focus_document(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    with_bridge(vm, |state| {
        if let Some(frame_id) = state.frame_tree.frame_id_for_doc(doc_id) {
            state.frame_tree.focus_frame(frame_id);
        }
    })?;
    run_attention_steps(vm)
}

/// Tell scripts that the page came into view, went out of view, or got or lost the focus.
pub(crate) fn run_attention_steps(vm: &mut Vm) -> EcmaResult<()> {
    let live = live_attention(vm)?;
    let Some(known) = get_vm_data_mut::<KnownAttention>(vm) else {
        note_first_attention(vm);
        return Ok(());
    };
    let old = std::mem::replace(known, live);
    if old == live {
        return Ok(());
    }
    let window_moved = old.window != live.window;
    if let Some(frame_id) = old.window.filter(|_| window_moved) {
        if live.window.is_none() {
            tell_page_blur(vm)?;
        }
        fire_at_frame(vm, frame_id, "blur")?;
    }
    if old.hidden != live.hidden {
        let docs = with_bridge(vm, |state| state.frame_tree.local_docs())?;
        for doc_id in docs {
            fire_at_document(vm, doc_id, "visibilitychange")?;
        }
    }
    if let Some(frame_id) = live.window.filter(|_| window_moved) {
        fire_at_frame(vm, frame_id, "focus")?;
        if old.window.is_none() {
            tell_page_focus(vm)?;
        }
    }
    Ok(())
}

/// Fire `name` at the window of `frame_id` when this realm runs its document.
fn fire_at_frame(vm: &mut Vm, frame_id: u64, name: &str) -> EcmaResult<()> {
    let doc_id = with_bridge(vm, |state| state.frame_tree.doc_id_for_frame(frame_id))?;
    match doc_id {
        Some(doc_id) => fire_at_window(vm, doc_id, "FocusEvent", name, false, &[]).map(|_| ()),
        None => Ok(()),
    }
}

/// `document.hasFocus()`.
pub(crate) fn document_has_focus(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    with_bridge(vm, |state| state.frame_tree.has_focus(doc_id)).map(js_bool)
}
