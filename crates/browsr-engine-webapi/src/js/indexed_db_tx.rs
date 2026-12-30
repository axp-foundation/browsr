//! End of an `IDBTransaction`: `complete` and `abort`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use super::{ctors::dispatch_idb_event, has_waiting_results};
use crate::js::ecmar_rt::{get_prop, js_bool, js_undef, set_prop, type_error};
use crate::js::iframe_lifecycle::active_doc_id;

/// Implementation of `IDBTransaction.abort()`.
pub(super) fn tx_abort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let this_h = this
        .as_handle()
        .ok_or_else(|| type_error("invalid IDBTransaction receiver"))?;
    set_prop(vm, this_h, "__aborted", js_bool(true))?;
    let doc_id = active_doc_id(vm);
    let _ = dispatch_idb_event(vm, doc_id, this_h, "onabort", "abort", None);
    Ok(js_undef())
}

/// Task that completes a transaction.
struct TxEnd {
    tx: Handle,
    doc_id: Option<u32>,
}

impl HostData for TxEnd {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.tx));
    }
}

/// Fire `complete` on `tx` after the results of its requests.
pub(super) fn schedule_tx_complete(vm: &mut Vm, tx: Handle) -> EcmaResult<()> {
    let end = TxEnd {
        tx,
        doc_id: active_doc_id(vm),
    };
    let task = vm.alloc_host_fn_with_data(complete_tx, Box::new(end), "", 0)?;
    crate::js::web_apis::push_zero_delay_task(vm, task, None)
}

fn complete_tx(
    vm: &mut Vm,
    task: Handle,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let end = vm.host_data::<TxEnd>(task).map(|end| (end.tx, end.doc_id));
    let Some((tx, doc_id)) = end else {
        return Ok(js_undef());
    };
    if has_waiting_results(vm) {
        crate::js::web_apis::push_zero_delay_task(vm, JsValue::from_handle(task), None)?;
        return Ok(js_undef());
    }
    let aborted = get_prop(vm, tx, "__aborted")?;
    if aborted.as_bool() != Some(true) {
        dispatch_idb_event(vm, doc_id, tx, "oncomplete", "complete", None)?;
    }
    Ok(js_undef())
}
