//! Global `ImageBitmap` interface and `createImageBitmap(source, ...)` helper.

use std::any::Any;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::canvas2d::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::images::decode_image_rgba;
use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    arg, arg_f64, define_accessor, define_method, get_prop, get_this_data, get_this_data_mut,
    install_host_data_object, js_num, js_undef, make_dom_exception_obj, make_rejected_promise,
    make_resolved_promise, set_vm_data, type_error,
};
use crate::js::element::read_handle_from_value;
use crate::js::fetch_response::ResponseBlobData;
use crate::js::focus_forms::lookup_image_rgba_for_element;

use super::canvas::with_canvas_by_key_mut;
use super::helpers::{register_ctor, register_fn};
use super::offscreen_canvas::snapshot_offscreen_canvas;

#[derive(Clone, Copy)]
struct ImageBitmapProto(Handle);

#[derive(Clone)]
struct ImageBitmapData {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    closed: bool,
    origin_clean: bool,
}

impl HostData for ImageBitmapData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Register the `ImageBitmap` interface and global `createImageBitmap` function.
pub(super) fn install_image_bitmap_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (_ctor, proto) = register_ctor(vm, window, "ImageBitmap", Box::new(image_bitmap_ctor))?;
    define_accessor(
        vm,
        proto,
        "width",
        Some(Box::new(image_bitmap_get_width)),
        None,
    )?;
    define_accessor(
        vm,
        proto,
        "height",
        Some(Box::new(image_bitmap_get_height)),
        None,
    )?;
    define_method(vm, proto, "close", Box::new(image_bitmap_close))?;
    crate::js::internal_roots::pin_realm_gc_root(vm, proto);
    set_vm_data(vm, ImageBitmapProto(proto));
    register_fn(
        vm,
        window,
        "createImageBitmap",
        Box::new(create_image_bitmap),
    )?;
    Ok(())
}

/// Read `(width, height, rgba, origin_clean)` from an `ImageBitmap` JS value.
pub(super) fn read_image_bitmap(vm: &Vm, val: JsValue) -> Option<(u32, u32, Vec<u8>, bool)> {
    let h = val.as_handle()?;
    let data = vm.host_data::<ImageBitmapData>(h)?;
    if data.closed || data.width == 0 || data.height == 0 {
        return None;
    }
    Some((
        data.width,
        data.height,
        data.rgba.clone(),
        data.origin_clean,
    ))
}

fn image_bitmap_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn image_bitmap_get_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<ImageBitmapData>(vm, this)
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_num(if data.closed {
        0.0
    } else {
        f64::from(data.width)
    }))
}

fn image_bitmap_get_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<ImageBitmapData>(vm, this)
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_num(if data.closed {
        0.0
    } else {
        f64::from(data.height)
    }))
}

fn image_bitmap_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data_mut::<ImageBitmapData>(vm, this)
        .ok_or_else(|| type_error("Illegal invocation"))?;
    data.closed = true;
    data.width = 0;
    data.height = 0;
    data.rgba.clear();
    Ok(js_undef())
}

fn create_image_bitmap(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = arg(args, 0);
    let decoded = match extract_source_rgba(vm, source) {
        Ok(Some(img)) => img,
        Ok(None) => {
            let err = make_dom_exception_obj(
                vm,
                "InvalidStateError",
                "The source image could not be decoded.",
            )?;
            return make_rejected_promise(vm, err);
        }
        Err(msg) => {
            let err = make_dom_exception_obj(vm, "InvalidStateError", &msg)?;
            return make_rejected_promise(vm, err);
        }
    };
    let (mut w, mut h, mut rgba, clean) = decoded;
    if args.len() >= 5 {
        let sx = arg_f64(vm, args, 1).unwrap_or(0.0).round() as i32;
        let sy = arg_f64(vm, args, 2).unwrap_or(0.0).round() as i32;
        let sw = arg_f64(vm, args, 3).unwrap_or(0.0).round() as i32;
        let sh = arg_f64(vm, args, 4).unwrap_or(0.0).round() as i32;
        if sw == 0 || sh == 0 {
            let err = make_dom_exception_obj(
                vm,
                "RangeError",
                "The crop rectangle width and height must be non-zero.",
            )?;
            return make_rejected_promise(vm, err);
        }
        let Some((cw, ch, cropped)) = crop_rgba(w, h, &rgba, sx, sy, sw, sh) else {
            let err = make_dom_exception_obj(
                vm,
                "InvalidStateError",
                "The crop rectangle exceeds maximum image dimensions.",
            )?;
            return make_rejected_promise(vm, err);
        };
        w = cw;
        h = ch;
        rgba = cropped;
    }
    let proto = crate::js::ecmar_rt::get_vm_data::<ImageBitmapProto>(vm).map(|p| p.0);
    let obj = install_host_data_object(
        vm,
        proto,
        ImageBitmapData {
            width: w,
            height: h,
            rgba,
            closed: false,
            origin_clean: clean,
        },
    )?;
    make_resolved_promise(vm, JsValue::from_handle(obj))
}

type SourceRgba = (u32, u32, Vec<u8>, bool);

fn extract_source_rgba(vm: &mut Vm, source: JsValue) -> Result<Option<SourceRgba>, String> {
    let Some(handle) = source.as_handle() else {
        return Ok(None);
    };
    if let Some(bm) = vm.host_data::<ImageBitmapData>(handle) {
        if bm.closed {
            return Err("The image source is detached.".to_owned());
        }
        return Ok(Some((
            bm.width,
            bm.height,
            bm.rgba.clone(),
            bm.origin_clean,
        )));
    }
    if let Some(bytes) = vm
        .host_data::<BlobData>(handle)
        .map(|b| b.bytes.as_ref().clone())
        .or_else(|| {
            vm.host_data::<ResponseBlobData>(handle)
                .map(|b| b.bytes.clone())
        })
    {
        let decoded = decode_image_rgba(&bytes).map_err(|e| e.to_string())?;
        return Ok(Some((decoded.width, decoded.height, decoded.rgba, true)));
    }
    if let Ok(Some((clean, w, h, px))) = snapshot_offscreen_canvas(vm, source) {
        if w == 0 || h == 0 {
            return Err("The offscreen canvas has zero dimensions.".to_owned());
        }
        return Ok(Some((w, h, px, clean)));
    }
    if let Some(el) = read_handle_from_value(vm, source) {
        let key = (el.doc_id, el.slot, el.generation);
        let canvas_snap = with_canvas_by_key_mut(vm, key, |src| {
            let clean = src.is_origin_clean();
            let (w, h, px) = src
                .snapshot_rgba()
                .unwrap_or_else(|| (src.width(), src.height(), Vec::new()));
            Ok((clean, w, h, px))
        })
        .map_err(|e| e.to_string())?;
        if let Some((clean, w, h, px)) = canvas_snap {
            return Ok(Some((w, h, px, clean)));
        }
        if let Some((w, h, px)) = lookup_image_rgba_for_element(vm, &el) {
            return Ok(Some((w, h, px, true)));
        }
        return Ok(None);
    }
    extract_image_data_rgba(vm, handle)
}

fn extract_image_data_rgba(vm: &mut Vm, obj: Handle) -> Result<Option<SourceRgba>, String> {
    let (Ok(w_val), Ok(h_val), Ok(data_val)) = (
        get_prop(vm, obj, "width"),
        get_prop(vm, obj, "height"),
        get_prop(vm, obj, "data"),
    ) else {
        return Ok(None);
    };
    let Some(data_handle) = data_val.as_handle() else {
        return Ok(None);
    };
    let w = vm.to_number(w_val).max(0.0) as u32;
    let h = vm.to_number(h_val).max(0.0) as u32;
    if w == 0 || h == 0 || w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
        return Ok(None);
    }
    let Some(expected) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .filter(|&n| n <= MAX_CANVAS_BYTES)
    else {
        return Err("ImageData exceeds maximum byte budget.".to_owned());
    };
    let mut bytes = Vec::with_capacity(expected);
    if let Some(CellRef::TypedArray(ta)) = vm.heap.cell(data_handle)
        && let Some(CellRef::ArrayBuffer(ab)) = vm.heap.cell(ta.buffer)
        && let Some(slice) = ab
            .data
            .get(ta.byte_offset..ta.byte_offset.saturating_add(ta.length))
        && slice.len() >= expected
    {
        bytes.extend_from_slice(&slice[..expected]);
        return Ok(Some((w, h, bytes, true)));
    }
    let len = get_prop(vm, data_handle, "length")
        .map(|v| vm.to_number(v).max(0.0) as usize)
        .unwrap_or(0);
    if len < expected {
        return Ok(None);
    }
    for idx in 0..expected {
        let v = get_prop(vm, data_handle, &idx.to_string()).map_err(|e| e.to_string())?;
        bytes.push(vm.to_number(v).clamp(0.0, 255.0) as u8);
    }
    Ok(Some((w, h, bytes, true)))
}

fn crop_rgba(
    src_w: u32,
    src_h: u32,
    src_px: &[u8],
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
) -> Option<(u32, u32, Vec<u8>)> {
    let x0 = if sw < 0 { sx.saturating_add(sw) } else { sx };
    let y0 = if sh < 0 { sy.saturating_add(sh) } else { sy };
    let cw = sw.unsigned_abs().min(MAX_CANVAS_DIM);
    let ch = sh.unsigned_abs().min(MAX_CANVAS_DIM);
    let byte_len = (cw as usize)
        .checked_mul(ch as usize)
        .and_then(|px| px.checked_mul(4))
        .filter(|&n| n <= MAX_CANVAS_BYTES)?;
    let mut out = vec![0u8; byte_len];
    for y in 0..ch {
        let sy_i = y0.saturating_add(y as i32);
        if sy_i < 0 || sy_i >= src_h as i32 {
            continue;
        }
        for x in 0..cw {
            let sx_i = x0.saturating_add(x as i32);
            if sx_i < 0 || sx_i >= src_w as i32 {
                continue;
            }
            let si = ((sy_i as usize) * (src_w as usize) + (sx_i as usize)) * 4;
            let di = ((y as usize) * (cw as usize) + (x as usize)) * 4;
            if let (Some(s), Some(d)) = (src_px.get(si..si + 4), out.get_mut(di..di + 4)) {
                d.copy_from_slice(s);
            }
        }
    }
    Some((cw, ch, out))
}
