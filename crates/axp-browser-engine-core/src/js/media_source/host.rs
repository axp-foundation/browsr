//! Connects a `MediaSource` with its element and with the answers of the host.

use axp_browser_ipc::{WireMediaInfo, WireStreamInit, WireStreamState};
use ecmar::{EcmaResult, Handle, Vm};

use super::events::queue_event;
use super::list;
use super::source::{drop_buffer, finish};
use super::state::{
    BufferData, ListData, Pending, Ready, SourceData, Update, buffers_of, data, data_mut, roots,
    roots_mut,
};
use crate::js::ecmar_rt::get_vm_data_mut;
use crate::js::media_playback::element_has_metadata;
use crate::js::media_ranges::common_ranges;
use crate::js::media_state::{MediaKey, MediaStore, StreamView};

/// `MediaError` code for data that does not decode.
const ERR_DECODE: u32 = 3;

/// Connect the source behind `url` with the element. Return `false` when it cannot attach.
pub(crate) fn attach_element(
    vm: &mut Vm,
    url: &str,
    key: MediaKey,
    player_id: u64,
) -> EcmaResult<bool> {
    let Some(source) = roots(vm).and_then(|roots| roots.urls.get(url).copied()) else {
        return Ok(false);
    };
    let state = data_mut::<SourceData>(vm, source)?;
    if state.ready != Ready::Closed {
        return Ok(false);
    }
    state.ready = Ready::Open;
    state.attached = Some((key, player_id));
    roots_mut(vm)?.attached.insert(key, source);
    queue_event(vm, source, "sourceopen")?;
    Ok(true)
}

/// Close the source of the element.
pub(crate) fn detach_element(vm: &mut Vm, key: MediaKey) -> EcmaResult<()> {
    if source_of(vm, key).is_none() {
        return Ok(());
    }
    let Some(source) = roots_mut(vm)?.attached.remove(&key) else {
        return Ok(());
    };
    for buffer in buffers_of(vm, source) {
        data_mut::<BufferData>(vm, buffer)?.update = Update::None;
        drop_buffer(vm, source, buffer)?;
    }
    let state = data_mut::<SourceData>(vm, source)?;
    state.ready = Ready::Closed;
    state.duration = f64::NAN;
    state.live_seekable = None;
    state.attached = None;
    queue_event(vm, source, "sourceclose")
}

fn source_of(vm: &Vm, key: MediaKey) -> Option<Handle> {
    roots(vm)?.attached.get(&key).copied()
}

/// The player of the element ended with an error, so no order gets an answer any more.
pub(crate) fn element_failed(vm: &mut Vm, key: MediaKey) -> EcmaResult<()> {
    let Some(source) = source_of(vm, key) else {
        return Ok(());
    };
    for buffer in buffers_of(vm, source) {
        super::buffer::stop_update(vm, buffer)?;
        data_mut::<BufferData>(vm, buffer)?.pending.clear();
    }
    let state = data_mut::<SourceData>(vm, source)?;
    if state.ready == Ready::Open {
        state.ready = Ready::Ended;
        queue_event(vm, source, "sourceended")?;
    }
    Ok(())
}

/// Take the answer of the host to the oldest order for a buffer.
pub(crate) fn receive_stream_state(
    vm: &mut Vm,
    key: MediaKey,
    answer: WireStreamState,
) -> EcmaResult<()> {
    let Some(source) = source_of(vm, key) else {
        return Ok(());
    };
    let buffer = buffers_of(vm, source)
        .into_iter()
        .find(|buffer| data::<BufferData>(vm, *buffer).is_ok_and(|b| b.id == answer.buffer));
    let Some(buffer) = buffer else {
        return Ok(());
    };
    let pending = {
        let state = data_mut::<BufferData>(vm, buffer)?;
        state.ranges = answer.ranges;
        state.bytes = answer.bytes;
        let pending = state.pending.pop_front().unwrap_or(Pending::Quiet);
        if state.update == Update::Append && pending != Pending::Quiet && state.sequence {
            state.offset = answer.offset_us as f64 / 1e6;
        }
        pending
    };
    if let Some(init) = answer.init {
        take_init(vm, source, buffer, init)?;
    }
    let end = data::<BufferData>(vm, buffer)?
        .ranges
        .last()
        .map_or(0.0, |range| range.1 as f64 / 1e6);
    if end > data::<SourceData>(vm, source)?.duration {
        update_duration(vm, source, end)?;
    }
    sync_element(vm, source)?;
    if let Some(message) = answer.error {
        let state = data_mut::<BufferData>(vm, buffer)?;
        state.pending.iter_mut().for_each(|p| *p = Pending::Quiet);
        if std::mem::replace(&mut state.update, Update::None) != Update::None {
            queue_event(vm, buffer, "error")?;
            queue_event(vm, buffer, "updateend")?;
        }
        return finish(vm, source, Some((ERR_DECODE, &message)));
    }
    if pending == Pending::Finish {
        data_mut::<BufferData>(vm, buffer)?.update = Update::None;
        queue_event(vm, buffer, "update")?;
        queue_event(vm, buffer, "updateend")?;
    }
    Ok(())
}

fn take_init(vm: &mut Vm, source: Handle, buffer: Handle, init: WireStreamInit) -> EcmaResult<()> {
    if data::<SourceData>(vm, source)?.duration.is_nan() {
        let duration = init.duration_us.map_or(f64::INFINITY, |us| us as f64 / 1e6);
        update_duration(vm, source, duration)?;
    }
    let state = data_mut::<BufferData>(vm, buffer)?;
    state.has_init = true;
    state.picture_size = init.picture_size;
    state.has_audio = init.has_audio;
    let active = data::<SourceData>(vm, source)?.active;
    list::add(vm, active, buffer)
}

fn with_element<R>(
    vm: &mut Vm,
    source: Handle,
    change: impl FnOnce(&mut crate::js::media_state::MediaElementState) -> R,
) -> Option<R> {
    let (key, _) = data::<SourceData>(vm, source).ok()?.attached?;
    let store = get_vm_data_mut::<MediaStore>(vm)?;
    store.elements.get_mut(&key).map(change)
}

/// Set the duration of `source` and its element.
pub(super) fn update_duration(vm: &mut Vm, source: Handle, duration: f64) -> EcmaResult<()> {
    let state = data_mut::<SourceData>(vm, source)?;
    if state.duration == duration {
        return Ok(());
    }
    state.duration = duration;
    with_element(vm, source, |element| {
        element.duration = duration;
        element.queue("durationchange");
        if element.current_time > duration {
            element.seek(duration);
        }
    });
    Ok(())
}

/// Tell the element which data its source has.
pub(super) fn sync_element(vm: &mut Vm, source: Handle) -> EcmaResult<()> {
    let (active, ended, live_seekable, attached) = {
        let state = data::<SourceData>(vm, source)?;
        let ended = state.ready == Ready::Ended;
        (state.active, ended, state.live_seekable, state.attached)
    };
    let active = data::<ListData>(vm, active)?.buffers.clone();
    let mut tracks = Vec::with_capacity(active.len());
    let mut info = WireMediaInfo {
        duration_us: 0,
        width: 0,
        height: 0,
        has_audio: false,
    };
    for buffer in &active {
        let buffer = data::<BufferData>(vm, *buffer)?;
        tracks.push(buffer.ranges.clone());
        info.has_audio |= buffer.has_audio;
        if let Some(size) = buffer.picture_size.filter(|_| info.width == 0) {
            (info.width, info.height) = size;
        }
    }
    let view = StreamView {
        ranges: common_ranges(tracks, ended),
        ended,
        live_seekable,
    };
    // The element knows its media when each buffer had its first track data.
    let complete = !active.is_empty() && active.len() == buffers_of(vm, source).len();
    with_element(vm, source, |element| {
        element.stream = view;
        if let Some(player) = &mut element.player {
            player.starved = false;
        }
    });
    match attached {
        Some((key, _)) if complete => element_has_metadata(vm, key, info),
        _ => Ok(()),
    }
}
