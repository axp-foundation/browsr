//! `MutationObserver` record serialization and bounded delivery drain loop.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, define_readonly_prop, get_vm_data_mut, js_null, js_str, js_undef,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::call_in_doc;

use super::observer::{MutationRecordData, ObserverStore, get_or_build_observer_object};

pub(super) fn build_record_array(
    vm: &mut Vm,
    records: Vec<MutationRecordData>,
) -> EcmaResult<JsValue> {
    let mut items = Vec::with_capacity(records.len());
    for rec in records {
        let added = elem_nodes_array(vm, rec.added_nodes)?;
        let removed = elem_nodes_array(vm, rec.removed_nodes)?;
        let attr_val = rec
            .attribute_name
            .as_deref()
            .map_or_else(|| Ok(js_null()), |n| js_str(vm, n))?;
        let target_val = JsValue::from_handle(make_element_object(rec.target, vm)?);
        let type_val = js_str(vm, rec.record_type)?;
        let obj = alloc_object(vm)?;
        crate::js::idl_core_ctors::set_instance_proto(vm, obj, "MutationRecord");
        define_readonly_prop(vm, obj, "type", type_val)?;
        define_readonly_prop(vm, obj, "target", target_val)?;
        define_readonly_prop(vm, obj, "attributeName", attr_val)?;
        define_readonly_prop(vm, obj, "addedNodes", added)?;
        define_readonly_prop(vm, obj, "removedNodes", removed)?;
        let prev_val = match rec.previous_sibling {
            Some(h) => JsValue::from_handle(make_element_object(h, vm)?),
            None => js_null(),
        };
        let next_val = match rec.next_sibling {
            Some(h) => JsValue::from_handle(make_element_object(h, vm)?),
            None => js_null(),
        };
        define_readonly_prop(vm, obj, "previousSibling", prev_val)?;
        define_readonly_prop(vm, obj, "nextSibling", next_val)?;
        items.push(JsValue::from_handle(obj));
    }
    Ok(JsValue::from_handle(alloc_array(vm, items)?))
}

fn elem_nodes_array(vm: &mut Vm, nodes: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    let mut vals = Vec::with_capacity(nodes.len());
    for h in nodes {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

/// Drain pending `MutationObserver` records into registered callbacks up to `max_observer_drains`.
pub(crate) fn drain_mutation_observers(
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(vm, |state| state.limits.max_observer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        store.notify_queued = false;
    }
    for _ in 0..max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let pending = {
            let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
                return Ok(());
            };
            let Some(entry) = store
                .entries
                .iter_mut()
                .find(|e| e.active && !e.records.is_empty())
            else {
                return Ok(());
            };
            let records = std::mem::take(&mut entry.records);
            (entry.id, entry.owner_doc_id, entry.callback, records)
        };
        let (observer_id, owner_doc_id, callback, records) = pending;
        let mark = save_gc_roots(vm);
        push_gc_root(vm, callback);
        let res = (|| -> Result<(), CoreEngineError> {
            let records_val = build_record_array(vm, records)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            push_gc_root(vm, records_val);
            let observer_val = JsValue::from_handle(
                get_or_build_observer_object(vm, observer_id)
                    .map_err(|e| CoreEngineError::Script(e.to_string()))?,
            );
            push_gc_root(vm, observer_val);
            let _ = call_in_doc(
                vm,
                owner_doc_id,
                callback,
                js_undef(),
                &[records_val, observer_val],
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            Ok(())
        })();
        restore_gc_roots(vm, mark);
        res?;
    }
    Ok(())
}
