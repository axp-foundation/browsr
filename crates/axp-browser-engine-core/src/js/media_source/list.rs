//! `SourceBufferList`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::events::queue_event;
use super::install::{illegal_ctor, set_null_handlers};
use super::state::{ListData, data, data_mut, receiver};
use crate::js::ecmar_rt::{
    alloc_array, define_accessor, define_method, define_symbol_iterator, install_host_data_object,
    js_num, original_reflect, set_prop,
};
use crate::js::idl_core_ctors::core_iface_proto;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::web_std::register_ctor;

pub(super) fn install(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (_, proto) = register_ctor(vm, window, "SourceBufferList", Box::new(illegal_ctor))?;
    define_accessor(
        vm,
        proto,
        "length",
        Some(Box::new(|vm, this, _| {
            let list = receiver::<ListData>(vm, this)?;
            Ok(js_num(data::<ListData>(vm, list)?.buffers.len() as f64))
        })),
        None,
    )?;
    define_symbol_iterator(
        vm,
        proto,
        Box::new(|vm, this, _| {
            let list = receiver::<ListData>(vm, this)?;
            let buffers = data::<ListData>(vm, list)?.buffers.clone();
            let array = alloc_array(vm, buffers.into_iter().map(JsValue::from_handle).collect())?;
            let array = JsValue::from_handle(array);
            let values = vm.get_property(array, "values")?;
            vm.call_value(values, array, &[])
        }),
    )?;
    define_method(
        vm,
        proto,
        "item",
        Box::new(|vm, this, args| {
            let list = receiver::<ListData>(vm, this)?;
            let index = crate::js::ecmar_rt::arg_f64(vm, args, 0).unwrap_or(0.0);
            let buffers = &data::<ListData>(vm, list)?.buffers;
            let buffer = (index >= 0.0)
                .then(|| buffers.get(index as usize))
                .flatten();
            Ok(buffer.map_or_else(JsValue::undefined, |buffer| JsValue::from_handle(*buffer)))
        }),
    )
}

pub(super) fn create(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "SourceBufferList").or_else(|| vm.object_proto());
    let doc_id = active_doc_id(vm);
    let list = ListData {
        doc_id,
        ..ListData::default()
    };
    let list = install_host_data_object(vm, proto, list)?;
    set_null_handlers(vm, list, &["onaddsourcebuffer", "onremovesourcebuffer"])?;
    Ok(list)
}

pub(super) fn add(vm: &mut Vm, list: Handle, buffer: Handle) -> EcmaResult<()> {
    let index = {
        let buffers = &mut data_mut::<ListData>(vm, list)?.buffers;
        if buffers.contains(&buffer) {
            return Ok(());
        }
        buffers.push(buffer);
        buffers.len() - 1
    };
    set_prop(vm, list, &index.to_string(), JsValue::from_handle(buffer))?;
    queue_event(vm, list, "addsourcebuffer")
}

pub(super) fn remove(vm: &mut Vm, list: Handle, buffer: Handle) -> EcmaResult<()> {
    let left = {
        let buffers = &mut data_mut::<ListData>(vm, list)?.buffers;
        let Some(at) = buffers.iter().position(|other| *other == buffer) else {
            return Ok(());
        };
        buffers.remove(at);
        buffers.clone()
    };
    let end = crate::js::ecmar_rt::js_str(vm, &left.len().to_string())?;
    for (index, buffer) in left.iter().enumerate() {
        set_prop(vm, list, &index.to_string(), JsValue::from_handle(*buffer))?;
    }
    if let Some(reflect) = original_reflect(vm) {
        let delete = vm.get_property(reflect, "deleteProperty")?;
        vm.call_value(delete, reflect, &[JsValue::from_handle(list), end])?;
    }
    queue_event(vm, list, "removesourcebuffer")
}
