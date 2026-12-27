//! Cross-frame plain-object and callback-argument proxy helpers for `iframe_nav`.

use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::iframe::child_window_store;
use crate::js::iframe_lifecycle::is_callable;
use crate::js::iframe_nav::{FrameProxyTarget, wrap_frame_fn_proxy};

pub(super) fn is_frame_proxy(vm: &Vm, val: JsValue) -> bool {
    let Some(h) = val.as_handle() else {
        return false;
    };
    let Some(handler_h) = vm.heap.proxy(h).and_then(|p| p.handler.as_handle()) else {
        return false;
    };
    vm.host_data::<FrameProxyTarget>(handler_h).is_some()
}

pub(super) fn is_plain_frame_object(vm: &Vm, val: JsValue, key: &str) -> bool {
    if matches!(
        key,
        "document"
            | "location"
            | "history"
            | "navigator"
            | "screen"
            | "console"
            | "performance"
            | "crypto"
            | "localStorage"
            | "sessionStorage"
            | "customElements"
            | "indexedDB"
            | "caches"
            | "parent"
            | "top"
            | "window"
            | "self"
            | "globalThis"
            | "frames"
            | "opener"
    ) {
        return false;
    }
    val.as_handle().is_some_and(|h| {
        h.kind() == HeapKind::Object && vm.heap.obj(h).is_some_and(|obj| obj.host_data().is_none())
    })
}

fn unwrap_caller_win_handle(vm: &Vm, caller_doc_id: Option<u32>) -> Option<Handle> {
    if let Some(doc_id) = caller_doc_id
        && let Some(store) = child_window_store(vm)
        && let Some(&(_, win_h)) = store.windows.get(&doc_id)
    {
        return Some(win_h);
    }
    let val = vm.get_global("window")?;
    let h = val.as_handle()?;
    if let Some(proxy) = vm.heap.proxy(h) {
        return proxy.target.as_handle();
    }
    Some(h)
}

pub(super) fn wrap_cross_frame_callback_args(
    vm: &mut Vm,
    call_args: &mut [JsValue],
    caller_doc_id: Option<u32>,
    callee_doc_id: Option<u32>,
) -> EcmaResult<()> {
    if caller_doc_id == callee_doc_id {
        return Ok(());
    }
    let Some(caller_win) = unwrap_caller_win_handle(vm, caller_doc_id) else {
        return Ok(());
    };
    let caller_data = FrameProxyTarget {
        target_doc_id: caller_doc_id,
        target_win: caller_win,
    };
    for arg_val in call_args {
        if is_callable(*arg_val) && !is_frame_proxy(vm, *arg_val) {
            *arg_val = wrap_frame_fn_proxy(vm, *arg_val, caller_data, false)?;
        }
    }
    Ok(())
}
