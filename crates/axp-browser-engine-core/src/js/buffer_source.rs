//! Bytes of `BufferSource` arguments.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{range_error, type_error};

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
