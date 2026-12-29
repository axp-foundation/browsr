//! `SourceBuffer`.

use axp_browser_ipc::WireStreamWork;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::events::queue_event;
use super::install::{define_all, illegal_ctor, set_null_handlers};
use super::source::reopen;
use super::state::{
    BufferData, Pending, SourceData, Update, data, data_mut, play_us, receiver, send, to_us,
};
use crate::js::buffer_source::buffer_source_bytes;
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, get_vm_data, install_host_data_object, js_bool, js_num, js_str,
    js_undef, throw_dom_exception, type_error,
};
use crate::js::idl_core_ctors::core_iface_proto;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::media_ranges::{build_time_ranges_object, seconds_of};
use crate::js::media_state::MediaStore;
use crate::js::media_types::{can_append_mime, is_bare_sound};
use crate::js::web_std::register_ctor;

/// Bytes of one order, below the size limit of a message to the host.
const MAX_PIECE_BYTES: usize = 12 * 1024 * 1024;
/// Bytes that the host keeps for pictures and for sound.
const PICTURE_BYTES: u64 = 150 * 1024 * 1024;
const SOUND_BYTES: u64 = 12 * 1024 * 1024;

const HANDLERS: [&str; 5] = [
    "onupdatestart",
    "onupdate",
    "onupdateend",
    "onerror",
    "onabort",
];

pub(super) fn install(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (_, proto) = register_ctor(vm, window, "SourceBuffer", Box::new(illegal_ctor))?;
    define_all(
        vm,
        proto,
        &[
            ("mode", get_mode, Some(set_mode)),
            ("updating", get_updating, None),
            ("buffered", get_buffered, None),
            ("timestampOffset", get_offset, Some(set_offset)),
            ("appendWindowStart", get_from, Some(set_from)),
            ("appendWindowEnd", get_until, Some(set_until)),
        ],
        &[
            ("appendBuffer", append_buffer),
            ("abort", abort),
            ("changeType", change_type),
            ("remove", remove),
        ],
    )
}

pub(super) fn create(vm: &mut Vm, source: Handle, id: u32, mime: &str) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "SourceBuffer").or_else(|| vm.object_proto());
    let no_time_stamps = is_bare_sound(mime);
    let doc_id = active_doc_id(vm);
    let buffer = BufferData {
        doc_id,
        source: Some(source),
        id,
        update: Update::None,
        pending: Default::default(),
        ranges: Vec::new(),
        bytes: 0,
        limit: limit_of(mime),
        offset: 0.0,
        from: 0.0,
        until: f64::INFINITY,
        sequence: no_time_stamps,
        no_time_stamps,
        group_start: None,
        has_init: false,
        picture_size: None,
        has_audio: false,
    };
    let buffer = install_host_data_object(vm, proto, buffer)?;
    set_null_handlers(vm, buffer, &HANDLERS)?;
    Ok(buffer)
}

fn limit_of(mime: &str) -> u64 {
    let is_sound = mime
        .trim_start()
        .get(..6)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("audio/"));
    if is_sound { SOUND_BYTES } else { PICTURE_BYTES }
}

fn invalid_state(vm: &mut Vm, message: &str) -> ecmar::EcmaError {
    throw_dom_exception(vm, "InvalidStateError", message)
}

/// Source of `buffer`, or an error when it dropped the buffer.
fn source_of(vm: &mut Vm, buffer: Handle) -> EcmaResult<Handle> {
    match data::<BufferData>(vm, buffer)?.source {
        Some(source) => Ok(source),
        None => Err(invalid_state(
            vm,
            "the MediaSource dropped this SourceBuffer",
        )),
    }
}

/// Source of `buffer`, or an error when the buffer cannot change now.
fn idle_source(vm: &mut Vm, buffer: Handle) -> EcmaResult<Handle> {
    let source = source_of(vm, buffer)?;
    if data::<BufferData>(vm, buffer)?.update != Update::None {
        return Err(invalid_state(vm, "this SourceBuffer updates"));
    }
    Ok(source)
}

fn get_mode(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let sequence = data::<BufferData>(vm, buffer)?.sequence;
    js_str(vm, if sequence { "sequence" } else { "segments" })
}

fn set_mode(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let sequence = match arg_str(vm, args, 0).as_str() {
        "sequence" => true,
        "segments" => false,
        // An attribute with fixed values ignores others.
        _ => return Ok(js_undef()),
    };
    let source = idle_source(vm, buffer)?;
    if !sequence && data::<BufferData>(vm, buffer)?.no_time_stamps {
        return Err(type_error(
            "this type has no time stamps, so its mode must be 'sequence'",
        ));
    }
    reopen(vm, source)?;
    data_mut::<BufferData>(vm, buffer)?.sequence = sequence;
    Ok(js_undef())
}

fn get_updating(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let update = data::<BufferData>(vm, buffer)?.update;
    Ok(js_bool(update != Update::None))
}

fn get_buffered(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    source_of(vm, buffer)?;
    let ranges = seconds_of(&data::<BufferData>(vm, buffer)?.ranges);
    Ok(JsValue::from_handle(build_time_ranges_object(ranges, vm)?))
}

fn get_offset(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    Ok(js_num(data::<BufferData>(vm, buffer)?.offset))
}

fn set_offset(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let offset = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !offset.is_finite() {
        return Err(type_error("timestampOffset must be a finite number"));
    }
    let source = idle_source(vm, buffer)?;
    reopen(vm, source)?;
    let buffer = data_mut::<BufferData>(vm, buffer)?;
    buffer.offset = offset;
    if buffer.sequence {
        buffer.group_start = Some(offset);
    }
    Ok(js_undef())
}

fn get_from(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    Ok(js_num(data::<BufferData>(vm, buffer)?.from))
}

fn set_from(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let from = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    idle_source(vm, buffer)?;
    let buffer = data_mut::<BufferData>(vm, buffer)?;
    if !(from >= 0.0 && from < buffer.until) {
        return Err(type_error(
            "appendWindowStart must be 0 or more and before appendWindowEnd",
        ));
    }
    buffer.from = from;
    Ok(js_undef())
}

fn get_until(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    Ok(js_num(data::<BufferData>(vm, buffer)?.until))
}

fn set_until(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let until = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    idle_source(vm, buffer)?;
    let buffer = data_mut::<BufferData>(vm, buffer)?;
    if until.is_nan() || until <= buffer.from {
        return Err(type_error(
            "appendWindowEnd must be after appendWindowStart",
        ));
    }
    buffer.until = until;
    Ok(js_undef())
}

fn append_buffer(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let bytes = buffer_source_bytes(vm, arg(args, 0))?;
    let source = idle_source(vm, buffer)?;
    let key = data::<SourceData>(vm, source)?.attached.map(|(key, _)| key);
    let failed = key.is_some_and(|key| {
        get_vm_data::<MediaStore>(vm)
            .and_then(|store| store.elements.get(&key))
            .is_some_and(|element| element.error.is_some())
    });
    if failed {
        return Err(invalid_state(vm, "the media element has an error"));
    }
    reopen(vm, source)?;
    let play_us = play_us(vm, source);
    let (kept, limit) = {
        let buffer = data::<BufferData>(vm, buffer)?;
        (buffer.bytes, buffer.limit)
    };
    if kept.saturating_add(bytes.len() as u64) > limit {
        // The numbers are from the last answer. The host looks again for the next try.
        let work = WireStreamWork::Shrink {
            play_us,
            room: bytes.len() as u64,
        };
        if data::<BufferData>(vm, buffer)?.pending.is_empty() {
            send(vm, buffer, work, Pending::Quiet)?;
        }
        let message = "the SourceBuffer is full, and no played data is left to remove";
        return Err(throw_dom_exception(vm, "QuotaExceededError", message));
    }
    let mut rules = Some(data_mut::<BufferData>(vm, buffer)?.rules());
    data_mut::<BufferData>(vm, buffer)?.update = Update::Append;
    queue_event(vm, buffer, "updatestart")?;
    let mut rest = bytes;
    loop {
        let next = (rest.len() > MAX_PIECE_BYTES).then(|| rest.split_off(MAX_PIECE_BYTES));
        let work = WireStreamWork::Append {
            bytes: rest,
            rules: rules.take(),
            play_us,
        };
        let Some(next) = next else {
            send(vm, buffer, work, Pending::Finish)?;
            return Ok(js_undef());
        };
        send(vm, buffer, work, Pending::Piece)?;
        rest = next;
    }
}

/// End the running operation of `buffer` at once.
pub(super) fn stop_update(vm: &mut Vm, buffer: Handle) -> EcmaResult<()> {
    let state = data_mut::<BufferData>(vm, buffer)?;
    if std::mem::replace(&mut state.update, Update::None) == Update::None {
        return Ok(());
    }
    state.pending.iter_mut().for_each(|p| *p = Pending::Quiet);
    queue_event(vm, buffer, "abort")?;
    queue_event(vm, buffer, "updateend")
}

fn abort(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let source = source_of(vm, buffer)?;
    if data::<SourceData>(vm, source)?.ready != super::state::Ready::Open {
        return Err(invalid_state(
            vm,
            "the readyState of the MediaSource is not 'open'",
        ));
    }
    if data::<BufferData>(vm, buffer)?.update == Update::Remove {
        return Err(invalid_state(vm, "this SourceBuffer removes a range"));
    }
    stop_update(vm, buffer)?;
    send(vm, buffer, WireStreamWork::Abort, Pending::Quiet)?;
    let buffer = data_mut::<BufferData>(vm, buffer)?;
    (buffer.from, buffer.until) = (0.0, f64::INFINITY);
    Ok(js_undef())
}

fn change_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let mime = arg_str(vm, args, 0);
    if mime.is_empty() {
        return Err(type_error("the type of a SourceBuffer must not be empty"));
    }
    let source = idle_source(vm, buffer)?;
    if !can_append_mime(&mime) {
        let message = format!("the type '{mime}' is not supported");
        return Err(throw_dom_exception(vm, "NotSupportedError", &message));
    }
    reopen(vm, source)?;
    let state = data_mut::<BufferData>(vm, buffer)?;
    state.no_time_stamps = is_bare_sound(&mime);
    state.sequence |= state.no_time_stamps;
    send(vm, buffer, WireStreamWork::Change { mime }, Pending::Quiet)?;
    Ok(js_undef())
}

fn remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let buffer = receiver::<BufferData>(vm, this)?;
    let start = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    let end = arg_f64(vm, args, 1).unwrap_or(f64::NAN);
    let source = idle_source(vm, buffer)?;
    let duration = data::<SourceData>(vm, source)?.duration;
    if duration.is_nan() || !(start >= 0.0 && start <= duration) {
        let message = format!("the start {start} is not between 0 and the duration {duration}");
        return Err(type_error(&message));
    }
    if end.is_nan() || end <= start {
        let message = format!("the end {end} is not after the start {start}");
        return Err(type_error(&message));
    }
    reopen(vm, source)?;
    data_mut::<BufferData>(vm, buffer)?.update = Update::Remove;
    queue_event(vm, buffer, "updatestart")?;
    let work = WireStreamWork::Remove {
        from_us: to_us(start),
        until_us: to_us(end),
    };
    send(vm, buffer, work, Pending::Finish)?;
    Ok(js_undef())
}
