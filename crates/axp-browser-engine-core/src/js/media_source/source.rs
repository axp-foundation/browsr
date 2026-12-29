//! `MediaSource`.

use axp_browser_ipc::WireStreamWork;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::buffer;
use super::events::queue_event;
use super::host::{sync_element, update_duration};
use super::install::{define_all, set_null_handlers};
use super::list;
use super::state::{
    BufferData, Pending, Ready, SourceData, Update, buffers_of, data, data_mut, receiver, send,
};
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, define_method, define_readonly_prop, install_host_data_object, js_bool,
    js_num, js_str, js_undef, throw_dom_exception, type_error,
};
use crate::js::idl_core_ctors::core_iface_proto;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::media_playback::fail_element;
use crate::js::media_types::can_append_mime;
use crate::js::web_std::register_ctor;

const MAX_SOURCE_BUFFERS: usize = 16;

/// `MediaError` codes for `endOfStream(error)`.
const ERR_NETWORK: u32 = 2;
const ERR_DECODE: u32 = 3;

pub(super) fn install(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = register_ctor(vm, window, "MediaSource", Box::new(create))?;
    define_method(
        vm,
        ctor,
        "isTypeSupported",
        Box::new(|vm, _, args| Ok(js_bool(can_append_mime(&arg_str(vm, args, 0))))),
    )?;
    define_readonly_prop(vm, ctor, "canConstructInDedicatedWorker", js_bool(false))?;
    define_all(
        vm,
        proto,
        &[
            ("sourceBuffers", get_all, None),
            ("activeSourceBuffers", get_active, None),
            ("readyState", get_ready, None),
            ("duration", get_duration, Some(set_duration)),
        ],
        &[
            ("addSourceBuffer", add_source_buffer),
            ("removeSourceBuffer", remove_source_buffer),
            ("endOfStream", end_of_stream),
            ("setLiveSeekableRange", set_live_seekable),
            ("clearLiveSeekableRange", clear_live_seekable),
        ],
    )
}

fn create(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let proto = core_iface_proto(vm, "MediaSource").or_else(|| vm.object_proto());
    let all = list::create(vm)?;
    let mark = crate::js::gc_roots::save_gc_roots(vm);
    crate::js::gc_roots::push_gc_root(vm, JsValue::from_handle(all));
    let active = list::create(vm);
    if let Ok(active) = active {
        crate::js::gc_roots::push_gc_root(vm, JsValue::from_handle(active));
    }
    let doc_id = active_doc_id(vm);
    let source = active.and_then(|active| {
        let source = SourceData {
            doc_id,
            ready: Ready::Closed,
            duration: f64::NAN,
            live_seekable: None,
            attached: None,
            next_buffer: 0,
            all,
            active,
        };
        let source = install_host_data_object(vm, proto, source)?;
        set_null_handlers(
            vm,
            source,
            &["onsourceopen", "onsourceended", "onsourceclose"],
        )?;
        Ok(source)
    });
    crate::js::gc_roots::restore_gc_roots(vm, mark);
    Ok(JsValue::from_handle(source?))
}

fn get_all(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    Ok(JsValue::from_handle(data::<SourceData>(vm, source)?.all))
}

fn get_active(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    Ok(JsValue::from_handle(data::<SourceData>(vm, source)?.active))
}

fn get_ready(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let name = match data::<SourceData>(vm, source)?.ready {
        Ready::Closed => "closed",
        Ready::Open => "open",
        Ready::Ended => "ended",
    };
    js_str(vm, name)
}

fn get_duration(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    Ok(js_num(data::<SourceData>(vm, source)?.duration))
}

/// Fail unless the source is open and no buffer works.
fn require_idle(vm: &mut Vm, source: Handle) -> EcmaResult<()> {
    require_open(vm, source)?;
    let busy = buffers_of(vm, source)
        .into_iter()
        .any(|buffer| data::<BufferData>(vm, buffer).is_ok_and(|b| b.update != Update::None));
    if busy {
        let message = "a SourceBuffer of this MediaSource updates";
        return Err(throw_dom_exception(vm, "InvalidStateError", message));
    }
    Ok(())
}

fn require_open(vm: &mut Vm, source: Handle) -> EcmaResult<()> {
    if data::<SourceData>(vm, source)?.ready == Ready::Open {
        return Ok(());
    }
    let message = "the readyState of the MediaSource is not 'open'";
    Err(throw_dom_exception(vm, "InvalidStateError", message))
}

/// End of the last frame of all buffers, in seconds.
fn highest_end(vm: &Vm, source: Handle) -> f64 {
    buffers_of(vm, source)
        .into_iter()
        .filter_map(|buffer| data::<BufferData>(vm, buffer).ok()?.ranges.last().copied())
        .map(|(_, end)| end as f64 / 1e6)
        .fold(0.0, f64::max)
}

fn set_duration(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let duration = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if duration.is_nan() || duration < 0.0 {
        return Err(type_error("the duration must be a positive number"));
    }
    require_idle(vm, source)?;
    let end = highest_end(vm, source);
    if duration < end {
        let message = format!("the duration {duration} is before the end {end} of the data");
        return Err(throw_dom_exception(vm, "InvalidStateError", &message));
    }
    update_duration(vm, source, duration)?;
    Ok(js_undef())
}

fn add_source_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let mime = arg_str(vm, args, 0);
    if mime.is_empty() {
        return Err(type_error("the type of a SourceBuffer must not be empty"));
    }
    if !can_append_mime(&mime) {
        let message = format!("the type '{mime}' is not supported");
        return Err(throw_dom_exception(vm, "NotSupportedError", &message));
    }
    if buffers_of(vm, source).len() >= MAX_SOURCE_BUFFERS {
        let message = format!("a MediaSource takes at most {MAX_SOURCE_BUFFERS} buffers");
        return Err(throw_dom_exception(vm, "QuotaExceededError", &message));
    }
    require_open(vm, source)?;
    let (id, all) = {
        let source = data_mut::<SourceData>(vm, source)?;
        source.next_buffer += 1;
        (source.next_buffer, source.all)
    };
    let created = buffer::create(vm, source, id, &mime)?;
    list::add(vm, all, created)?;
    send(vm, created, WireStreamWork::Add { mime }, Pending::Quiet)?;
    Ok(JsValue::from_handle(created))
}

fn remove_source_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let buffer = receiver::<BufferData>(vm, arg(args, 0))?;
    if !buffers_of(vm, source).contains(&buffer) {
        let message = "the SourceBuffer is not part of this MediaSource";
        return Err(throw_dom_exception(vm, "NotFoundError", message));
    }
    buffer::stop_update(vm, buffer)?;
    send(vm, buffer, WireStreamWork::Drop, Pending::Quiet)?;
    drop_buffer(vm, source, buffer)?;
    sync_element(vm, source)?;
    Ok(js_undef())
}

/// Take `buffer` out of the lists of `source`.
pub(super) fn drop_buffer(vm: &mut Vm, source: Handle, buffer: Handle) -> EcmaResult<()> {
    let (all, active) = {
        let source = data::<SourceData>(vm, source)?;
        (source.all, source.active)
    };
    list::remove(vm, active, buffer)?;
    list::remove(vm, all, buffer)?;
    data_mut::<BufferData>(vm, buffer)?.source = None;
    Ok(())
}

fn end_of_stream(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let error = arg(args, 0);
    let code = if error.is_undefined() {
        None
    } else {
        match arg_str(vm, args, 0).as_str() {
            "network" => Some(ERR_NETWORK),
            "decode" => Some(ERR_DECODE),
            other => {
                let message = format!("'{other}' is not an error of the end of a stream");
                return Err(type_error(&message));
            }
        }
    };
    require_idle(vm, source)?;
    finish(
        vm,
        source,
        code.map(|code| (code, "the page ended the stream with an error")),
    )?;
    Ok(js_undef())
}

/// End the stream, with a `MediaError` for the element when `error` is set.
pub(super) fn finish(vm: &mut Vm, source: Handle, error: Option<(u32, &str)>) -> EcmaResult<()> {
    data_mut::<SourceData>(vm, source)?.ready = Ready::Ended;
    queue_event(vm, source, "sourceended")?;
    if let Some((code, message)) = error {
        let attached = data::<SourceData>(vm, source)?.attached;
        return match attached {
            Some((key, _)) => fail_element(vm, key, code, message),
            None => Ok(()),
        };
    }
    let end = highest_end(vm, source);
    update_duration(vm, source, end)?;
    tell_end(vm, source, true)
}

fn tell_end(vm: &mut Vm, source: Handle, ended: bool) -> EcmaResult<()> {
    for buffer in buffers_of(vm, source) {
        send(vm, buffer, WireStreamWork::End { ended }, Pending::Quiet)?;
    }
    sync_element(vm, source)
}

/// Open an ended source again, because new data arrives.
pub(super) fn reopen(vm: &mut Vm, source: Handle) -> EcmaResult<()> {
    let source_data = data_mut::<SourceData>(vm, source)?;
    if source_data.ready != Ready::Ended {
        return Ok(());
    }
    source_data.ready = Ready::Open;
    queue_event(vm, source, "sourceopen")?;
    tell_end(vm, source, false)
}

fn set_live_seekable(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    let start = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    require_open(vm, source)?;
    if !(start >= 0.0 && start <= end) {
        return Err(type_error(
            "the seekable range must start at 0 or later and not end before it",
        ));
    }
    data_mut::<SourceData>(vm, source)?.live_seekable = Some((start, end));
    sync_element(vm, source)?;
    Ok(js_undef())
}

fn clear_live_seekable(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let source = receiver::<SourceData>(vm, this)?;
    require_open(vm, source)?;
    data_mut::<SourceData>(vm, source)?.live_seekable = None;
    sync_element(vm, source)?;
    Ok(js_undef())
}
