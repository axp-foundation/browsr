//! `TimeRanges` JS wrapper and media address helpers.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg_f64, define_accessor, define_method, dom_exception, get_this_data,
    install_host_data_object, js_num, type_error,
};

pub(crate) const BYTES_PER_SECOND_ESTIMATE: f64 = 65_536.0;

/// Return `true` if `url` uses `http://` or `https://` (never `blob:` or `data:`).
#[must_use]
pub(crate) fn is_http_media_url(url: &str) -> bool {
    (url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://"))
        || (url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://"))
}

#[derive(Clone)]
struct TimeRangesData {
    ranges: Vec<(f64, f64)>,
}

impl HostData for TimeRangesData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Build a JS `TimeRanges` object exposing `length`, `start(index)`, and `end(index)`.
pub(crate) fn build_time_ranges_object(ranges: Vec<(f64, f64)>, vm: &mut Vm) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), TimeRangesData { ranges })?;
    define_accessor(vm, obj, "length", Some(Box::new(tr_get_length)), None)?;
    define_method(vm, obj, "start", Box::new(tr_start))?;
    define_method(vm, obj, "end", Box::new(tr_end))?;
    Ok(obj)
}

fn tr_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let data = get_this_data::<TimeRangesData>(vm, this)
        .ok_or_else(|| type_error("invalid TimeRanges receiver"))?;
    Ok(js_num(data.ranges.len() as f64))
}

fn tr_bound(vm: &mut Vm, this: JsValue, args: &[JsValue], end: bool) -> EcmaResult<JsValue> {
    let idx = arg_f64(vm, args, 0).unwrap_or(0.0).max(0.0) as usize;
    let range = get_this_data::<TimeRangesData>(vm, this)
        .ok_or_else(|| type_error("invalid TimeRanges receiver"))?
        .ranges
        .get(idx)
        .copied();
    let Some((s, e)) = range else {
        return Err(dom_exception(
            "IndexSizeError",
            "TimeRanges index out of bounds",
        ));
    };
    Ok(js_num(if end { e } else { s }))
}

fn tr_start(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    tr_bound(vm, this, args, false)
}

fn tr_end(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    tr_bound(vm, this, args, true)
}
