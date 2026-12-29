//! Global `OffscreenCanvas` constructor backed by [`Canvas2D`] inside `CanvasStore`.

use std::any::Any;

use ecmar::EcmaResult;
use ecmar::{Handle, HostData, JsValue, Vm};

use crate::js::blob::make_blob_object;
use crate::js::canvas_bridge::create_canvas2d;
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, define_accessor, define_method, get_prop, get_this_data,
    get_this_data_mut, get_vm_data_mut, js_null, js_num, js_undef, make_dom_exception_obj,
    make_rejected_promise, make_resolved_promise, range_error, set_vm_data, type_error,
};
use crate::js::paint_bridge::MAX_CANVAS_DIM;

use super::canvas::{
    build_canvas_ctx_object, ensure_surface_for_key, new_canvas_ctx_handle, with_canvas_by_key_mut,
    with_surface_mut,
};
use super::helpers::register_ctor;

/// Synthetic `doc_id` reserved for `OffscreenCanvas` surfaces inside `CanvasStore`.
///
/// Using `Some(u32::MAX)` guarantees zero collisions with DOM canvases (`doc_id: None`)
/// or child iframe documents and excludes offscreen canvases from `snapshot_canvas_frames`.
const OFFSCREEN_DOC_ID: Option<u32> = Some(u32::MAX);

#[derive(Default)]
struct OffscreenIdCounter {
    next_id: u32,
}

#[derive(Clone)]
struct OffscreenCanvasData {
    key: (Option<u32>, u32, u32),
    width: u32,
    height: u32,
    ctx_2d: Option<Handle>,
}

impl HostData for OffscreenCanvasData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(ctx) = self.ctx_2d {
            visitor(JsValue::from_handle(ctx));
        }
    }
}

/// Install the global `OffscreenCanvas` constructor and prototype methods.
pub(super) fn install_offscreen_canvas_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    crate::js::ecmar_rt::init_vm_data(vm, OffscreenIdCounter::default());
    let (_ctor, proto) = register_ctor(vm, window, "OffscreenCanvas", Box::new(offscreen_ctor))?;
    define_accessor(
        vm,
        proto,
        "width",
        Some(Box::new(offscreen_get_width)),
        Some(Box::new(offscreen_set_width)),
    )?;
    define_accessor(
        vm,
        proto,
        "height",
        Some(Box::new(offscreen_get_height)),
        Some(Box::new(offscreen_set_height)),
    )?;
    define_method(vm, proto, "getContext", Box::new(offscreen_get_context))?;
    define_method(
        vm,
        proto,
        "convertToBlob",
        Box::new(offscreen_convert_to_blob),
    )?;
    Ok(())
}

/// Return the `CanvasStore` key for an `OffscreenCanvas` JS value, if applicable.
pub(super) fn read_offscreen_canvas_key(vm: &Vm, val: JsValue) -> Option<(Option<u32>, u32, u32)> {
    let h = val.as_handle()?;
    vm.host_data::<OffscreenCanvasData>(h).map(|d| d.key)
}

/// Snapshot tuple `(origin_clean, width, height, rgba)` for an `OffscreenCanvas` surface.
pub(super) type OffscreenSurfaceSnapshot = (bool, u32, u32, Vec<u8>);

/// Read `(origin_clean, width, height, rgba)` from an `OffscreenCanvas` JS value.
pub(super) fn snapshot_offscreen_canvas(
    vm: &mut Vm,
    val: JsValue,
) -> EcmaResult<Option<OffscreenSurfaceSnapshot>> {
    let Some(key) = read_offscreen_canvas_key(vm, val) else {
        return Ok(None);
    };
    let Some(h) = val.as_handle() else {
        return Ok(None);
    };
    let (w_decl, h_decl) = vm
        .host_data::<OffscreenCanvasData>(h)
        .map_or((0, 0), |d| (d.width, d.height));
    let snap = with_canvas_by_key_mut(vm, key, |src| {
        let clean = src.is_origin_clean();
        let (w, h, px) = src
            .snapshot_rgba()
            .unwrap_or_else(|| (src.width(), src.height(), Vec::new()));
        Ok((clean, w, h, px))
    })?;
    if let Some(s) = snap {
        return Ok(Some(s));
    }
    let len = (w_decl as usize)
        .saturating_mul(h_decl as usize)
        .saturating_mul(4);
    Ok(Some((true, w_decl, h_decl, vec![0u8; len])))
}

fn next_offscreen_id(vm: &mut Vm) -> u32 {
    if let Some(counter) = get_vm_data_mut::<OffscreenIdCounter>(vm) {
        let id = counter.next_id;
        counter.next_id = counter.next_id.wrapping_add(1);
        id
    } else {
        set_vm_data(vm, OffscreenIdCounter { next_id: 1 });
        0
    }
}

fn parse_dim(vm: &Vm, args: &[JsValue], idx: usize) -> EcmaResult<u32> {
    if args.len() <= idx {
        return Err(type_error(
            "OffscreenCanvas requires width and height arguments",
        ));
    }
    let n = arg_f64(vm, args, idx).unwrap_or(0.0);
    if !n.is_finite() || n < 0.0 {
        return Ok(0);
    }
    Ok((n.floor() as u32).min(MAX_CANVAS_DIM))
}

fn offscreen_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let width = parse_dim(vm, args, 0)?;
    let height = parse_dim(vm, args, 1)?;
    let id = next_offscreen_id(vm);
    let key = (OFFSCREEN_DOC_ID, id, 0);
    let target = this
        .as_handle()
        .ok_or_else(|| type_error("OffscreenCanvas must be called with new"))?;
    vm.set_host_data(
        target,
        Box::new(OffscreenCanvasData {
            key,
            width,
            height,
            ctx_2d: None,
        }),
    )?;
    Ok(this)
}

fn offscreen_get_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<OffscreenCanvasData>(vm, this)
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_num(f64::from(data.width)))
}

fn offscreen_set_width(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let next_w = (arg_f64(vm, args, 0).unwrap_or(0.0).max(0.0).floor() as u32).min(MAX_CANVAS_DIM);
    let (key, height, had_ctx) = {
        let data = get_this_data_mut::<OffscreenCanvasData>(vm, this)
            .ok_or_else(|| type_error("Illegal invocation"))?;
        data.width = next_w;
        (data.key, data.height, data.ctx_2d.is_some())
    };
    if had_ctx {
        ensure_surface_for_key(vm, key, next_w, height, true)?;
    }
    Ok(js_undef())
}

fn offscreen_get_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<OffscreenCanvasData>(vm, this)
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_num(f64::from(data.height)))
}

fn offscreen_set_height(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let next_h = (arg_f64(vm, args, 0).unwrap_or(0.0).max(0.0).floor() as u32).min(MAX_CANVAS_DIM);
    let (key, width, had_ctx) = {
        let data = get_this_data_mut::<OffscreenCanvasData>(vm, this)
            .ok_or_else(|| type_error("Illegal invocation"))?;
        data.height = next_h;
        (data.key, data.width, data.ctx_2d.is_some())
    };
    if had_ctx {
        ensure_surface_for_key(vm, key, width, next_h, true)?;
    }
    Ok(js_undef())
}

fn offscreen_get_context(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    if kind != "2d" {
        return Ok(js_null());
    }
    let (key, width, height, existing) = {
        let data = get_this_data::<OffscreenCanvasData>(vm, this)
            .ok_or_else(|| type_error("Illegal invocation"))?;
        (data.key, data.width, data.height, data.ctx_2d)
    };
    if let Some(ctx) = existing {
        return Ok(JsValue::from_handle(ctx));
    }
    ensure_surface_for_key(vm, key, width, height, false)?;
    let ctx = build_canvas_ctx_object(vm, this, new_canvas_ctx_handle(key.0, key.1, key.2))?;
    if let Some(data) = get_this_data_mut::<OffscreenCanvasData>(vm, this) {
        data.ctx_2d = Some(ctx);
    }
    Ok(JsValue::from_handle(ctx))
}

fn offscreen_convert_to_blob(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (key, width, height) = {
        let data = get_this_data::<OffscreenCanvasData>(vm, this)
            .ok_or_else(|| type_error("Illegal invocation"))?;
        (data.key, data.width, data.height)
    };
    let (mime, quality) = parse_convert_options(vm, args);
    let encoded = with_surface_mut(vm, key, |surface| {
        if !surface.is_origin_clean() {
            return Err(crate::js::error::WebApiError::ActionRejected(
                "canvas is tainted by cross-origin data".to_owned(),
            ));
        }
        surface.to_encoded_bytes(mime, quality)
    });
    let res = match encoded {
        Some(r) => r,
        None => match create_canvas2d(width, height) {
            Ok(mut tmp) => tmp.to_encoded_bytes(mime, quality),
            Err(e) => return Err(range_error(&e.to_string())),
        },
    };
    match res {
        Ok((bytes, actual_mime)) => {
            let blob = make_blob_object(bytes, actual_mime.to_owned(), vm)?;
            make_resolved_promise(vm, JsValue::from_handle(blob))
        }
        Err(err) => {
            let msg = err.to_string();
            let exc = if msg.contains("tainted") || msg.contains("SecurityError") {
                make_dom_exception_obj(vm, "SecurityError", &msg)?
            } else {
                make_dom_exception_obj(vm, "EncodingError", &msg)?
            };
            make_rejected_promise(vm, exc)
        }
    }
}

fn parse_convert_options(vm: &mut Vm, args: &[JsValue]) -> (&'static str, Option<f64>) {
    let Some(opts) = arg(args, 0).as_handle() else {
        return ("image/png", None);
    };
    let mime = get_prop(vm, opts, "type").ok().map_or("image/png", |v| {
        if v.is_nullish() {
            "image/png"
        } else if vm.format_value(v).trim().eq_ignore_ascii_case("image/jpeg") {
            "image/jpeg"
        } else {
            "image/png"
        }
    });
    let quality = get_prop(vm, opts, "quality").ok().and_then(|v| {
        if v.is_nullish() {
            None
        } else {
            let n = vm.to_number(v);
            n.is_finite().then_some(n)
        }
    });
    (mime, quality)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::FetchCacheMap;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn offscreen_canvas_draw_and_blit_to_canvas() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><canvas id="out" width="4" height="4"></canvas></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r##"
                var oc = new OffscreenCanvas(4, 4);
                var octx = oc.getContext("2d");
                octx.fillStyle = "#00ff00";
                octx.fillRect(0, 0, 4, 4);
                var c = document.getElementById("out");
                var ctx = c.getContext("2d");
                ctx.drawImage(oc, 0, 0);
                var px = ctx.getImageData(1, 1, 1, 1).data;
                console.log([oc.width, oc.height, px[0], px[1], px[2], px[3]].join(","));
                "##,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .unwrap_or_else(|e| panic!("eval failed: {e}"))
            .console_logs;
        assert_eq!(logs, vec!["4,4,0,255,0,255"]);
    }
}
