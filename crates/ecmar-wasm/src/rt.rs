//! Minimal generic `ecmar` object, property, method, and Promise helpers used by `ecmar-wasm`.

use ecmar::{
    EcmaError, EcmaResult, Handle, HostData, HostMethodFn, JsValue, PropertyAttributes, Vm,
};

pub(crate) fn alloc_object(vm: &mut Vm) -> EcmaResult<Handle> {
    let proto = vm.object_proto();
    vm.heap.alloc_object(proto)
}

pub(crate) fn alloc_object_with_proto(vm: &mut Vm, proto: Option<Handle>) -> EcmaResult<Handle> {
    vm.heap.alloc_object(proto)
}

pub(crate) fn alloc_array(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    vm.heap.alloc_array(vals)
}

pub(crate) fn js_str(vm: &mut Vm, s: &str) -> EcmaResult<JsValue> {
    vm.heap.alloc_string(s)
}

/// Copy the bytes of an `ArrayBuffer` or a view on one.
pub(crate) fn buffer_source_bytes(vm: &Vm, val: JsValue) -> EcmaResult<Vec<u8>> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("expected BufferSource"))?;
    if let Some(bytes) = vm.heap.buffer_bytes(handle) {
        return Ok(bytes.to_vec());
    }
    match vm.heap.cell(handle) {
        Some(ecmar::heap::CellRef::TypedArray(ta)) => {
            let byte_off = ta.byte_offset;
            let byte_len = ta
                .length
                .checked_mul(ta.kind.byte_width())
                .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
            let data = vm
                .heap
                .buffer_bytes(ta.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let end = byte_off
                .checked_add(byte_len)
                .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
            let slice = data
                .get(byte_off..end)
                .ok_or_else(|| range_error("TypedArray out of bounds"))?;
            Ok(slice.to_vec())
        }
        Some(ecmar::heap::CellRef::DataView(dv)) => {
            let data = vm
                .heap
                .buffer_bytes(dv.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let end = dv
                .byte_offset
                .checked_add(dv.byte_length)
                .ok_or_else(|| range_error("DataView bounds overflow"))?;
            let slice = data
                .get(dv.byte_offset..end)
                .ok_or_else(|| range_error("DataView out of bounds"))?;
            Ok(slice.to_vec())
        }
        _ => Err(type_error("expected BufferSource")),
    }
}

#[inline]
pub(crate) fn js_num(n: f64) -> JsValue {
    Vm::number_to_value(n)
}

#[inline]
pub(crate) const fn js_null() -> JsValue {
    JsValue::null()
}

#[inline]
pub(crate) const fn js_undef() -> JsValue {
    JsValue::undefined()
}

pub(crate) fn set_prop(vm: &mut Vm, obj: Handle, key: &str, val: JsValue) -> EcmaResult<()> {
    vm.set_property(JsValue::from_handle(obj), key, val)
}

pub(crate) fn define_method(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    f: HostMethodFn,
) -> EcmaResult<()> {
    vm.register_host_method(obj, name, f)
}

pub(crate) fn define_stateless_method(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    f: fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
) -> EcmaResult<()> {
    let val = vm.alloc_stateless_method(f)?;
    set_prop(vm, obj, name, val)
}

pub(crate) fn define_accessor(
    vm: &mut Vm,
    obj: Handle,
    name: &str,
    getter: Option<HostMethodFn>,
    setter: Option<HostMethodFn>,
) -> EcmaResult<()> {
    let getter_val = getter.map(|f| vm.alloc_host_method(f)).transpose()?;
    let setter_val = setter.map(|f| vm.alloc_host_method(f)).transpose()?;
    vm.define_accessor(
        obj,
        name,
        getter_val,
        setter_val,
        PropertyAttributes::ACCESSOR_DEFAULT,
    )
}

pub(crate) fn define_to_string_tag(vm: &mut Vm, proto: Handle, tag: &str) -> EcmaResult<()> {
    let sym_ctor = match vm.get_global("Symbol") {
        Some(v) => v,
        None => return Ok(()),
    };
    let Ok(sym_val) = vm.get_property(sym_ctor, "toStringTag") else {
        return Ok(());
    };
    let Some(h) = sym_val.as_handle() else {
        return Ok(());
    };
    if h.kind() != ecmar::HeapKind::Symbol {
        return Ok(());
    }
    let Some(sym) = vm.heap.symbol(h) else {
        return Ok(());
    };
    let tag_key = format!("\u{0001}__sym_{}", sym.id);
    let tag_val = js_str(vm, tag)?;
    vm.define_property(
        proto,
        &tag_key,
        tag_val,
        PropertyAttributes::new(false, false, true),
    )
}

pub(crate) fn get_this_data<T: HostData + 'static>(vm: &Vm, this: JsValue) -> Option<&T> {
    let mut current = this.as_handle()?;
    for _ in 0..8 {
        if let Some(proxy) = vm.heap.proxy(current) {
            if proxy.revoked {
                return None;
            }
            current = proxy.target.as_handle()?;
        } else {
            break;
        }
    }
    vm.host_data::<T>(current)
}

#[inline]
pub(crate) fn arg(args: &[JsValue], idx: usize) -> JsValue {
    args.get(idx).copied().unwrap_or_else(JsValue::undefined)
}

#[inline]
pub(crate) fn type_error(msg: &str) -> EcmaError {
    EcmaError::TypeError(msg.to_owned())
}

#[inline]
pub(crate) fn range_error(msg: &str) -> EcmaError {
    EcmaError::RangeError(msg.to_owned())
}

pub(crate) fn make_resolved_promise(vm: &mut Vm, val: JsValue) -> EcmaResult<JsValue> {
    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    let _ = vm.call_value(resolve, JsValue::undefined(), &[val])?;
    Ok(JsValue::from_handle(promise))
}

pub(crate) fn make_rejected_promise(vm: &mut Vm, reason: JsValue) -> EcmaResult<JsValue> {
    let (promise, _resolve, reject) = make_pending_promise(vm)?;
    let _ = vm.call_value(reject, JsValue::undefined(), &[reason])?;
    Ok(JsValue::from_handle(promise))
}

fn make_pending_promise(vm: &mut Vm) -> EcmaResult<(Handle, JsValue, JsValue)> {
    let ctor = vm
        .get_global("Promise")
        .ok_or_else(|| type_error("Promise constructor is not installed"))?;
    let with_resolvers = vm.get_property(ctor, "withResolvers")?;
    let obj = vm
        .call_value(with_resolvers, ctor, &[])?
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers returned non-object"))?;
    let promise = vm
        .get_property(JsValue::from_handle(obj), "promise")?
        .as_handle()
        .ok_or_else(|| type_error("Promise.withResolvers missing promise"))?;
    let resolve = vm.get_property(JsValue::from_handle(obj), "resolve")?;
    let reject = vm.get_property(JsValue::from_handle(obj), "reject")?;
    Ok((promise, resolve, reject))
}
