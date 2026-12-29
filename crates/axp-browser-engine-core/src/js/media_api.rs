//! Script API of `<video>` and `<audio>` elements (`HTMLMediaElement`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, arg_f64, arg_str, define_accessor, define_method, get_prop,
    get_vm_data_mut, js_bool, js_null, js_num, js_str, js_undef, make_dom_exception_obj,
    make_rejected_promise, make_resolved_promise, set_prop, throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::media_playback::{
    facts_of, load_element, open_if_wanted, pause_element, playback_allowed,
};
use crate::js::media_plays::{can_play_now, has_no_usable_source, keep_alive, wait_for_play};
use crate::js::media_ranges::{build_time_ranges_object, seconds_of};
use crate::js::media_state::{
    HAVE_CURRENT_DATA, HAVE_NOTHING, MediaElementState, MediaFeed, MediaStore, NETWORK_EMPTY,
    NETWORK_IDLE,
};
use crate::js::media_types::can_play_mime;

/// Speeds other than 0 that an element accepts.
const PLAYBACK_RATES: std::ops::RangeInclusive<f64> = 0.0625..=16.0;

/// Attach `HTMLMediaElement` methods and accessors to `obj` for `<video>`/`<audio>`.
pub(crate) fn attach_media_element_api(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_method(vm, obj, "play", Box::new(media_play))?;
    define_method(vm, obj, "pause", Box::new(media_pause))?;
    define_method(vm, obj, "load", Box::new(media_load))?;
    define_method(vm, obj, "canPlayType", Box::new(media_can_play_type))?;
    define_method(vm, obj, "setMediaKeys", Box::new(media_set_media_keys))?;
    attach_media_accessors(vm, obj)
}

fn attach_media_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "src",
        Some(Box::new(media_get_src)),
        Some(Box::new(media_set_src)),
    )?;
    define_accessor(
        vm,
        obj,
        "currentSrc",
        Some(Box::new(media_get_current_src)),
        None,
    )?;
    define_accessor(vm, obj, "paused", Some(Box::new(media_get_paused)), None)?;
    define_accessor(vm, obj, "ended", Some(Box::new(media_get_ended)), None)?;
    define_accessor(
        vm,
        obj,
        "muted",
        Some(Box::new(media_get_muted)),
        Some(Box::new(media_set_muted)),
    )?;
    define_accessor(
        vm,
        obj,
        "volume",
        Some(Box::new(media_get_volume)),
        Some(Box::new(media_set_volume)),
    )?;
    define_accessor(
        vm,
        obj,
        "playbackRate",
        Some(Box::new(media_get_playback_rate)),
        Some(Box::new(media_set_playback_rate)),
    )?;
    define_accessor(
        vm,
        obj,
        "currentTime",
        Some(Box::new(media_get_current_time)),
        Some(Box::new(media_set_current_time)),
    )?;
    define_accessor(
        vm,
        obj,
        "duration",
        Some(Box::new(media_get_duration)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(media_get_ready_state)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "networkState",
        Some(Box::new(media_get_network_state)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "videoWidth",
        Some(Box::new(media_get_video_width)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "videoHeight",
        Some(Box::new(media_get_video_height)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "buffered",
        Some(Box::new(media_get_buffered)),
        None,
    )?;
    attach_media_status_accessors(vm, obj)?;
    attach_media_binding_accessors(vm, obj)
}

type Getter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

fn attach_media_status_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    let getters: [(&str, Getter); 4] = [
        ("seeking", media_get_seeking),
        ("error", media_get_error),
        ("seekable", media_get_seekable),
        ("played", media_get_played),
    ];
    for (name, getter) in getters {
        define_accessor(vm, obj, name, Some(Box::new(getter)), None)?;
    }
    define_accessor(
        vm,
        obj,
        "preservesPitch",
        Some(Box::new(media_get_keep_pitch)),
        Some(Box::new(media_set_keep_pitch)),
    )?;
    define_accessor(
        vm,
        obj,
        "defaultPlaybackRate",
        Some(Box::new(media_get_default_rate)),
        Some(Box::new(media_set_default_rate)),
    )
}

fn media_get_seeking(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(with_media_state(&handle, vm, |st| st.seeking)?))
}

fn media_get_error(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some((code, message)) = with_media_state(&handle, vm, |st| st.error.clone())? else {
        return Ok(js_null());
    };
    let error = alloc_object(vm)?;
    let message = js_str(vm, &message)?;
    set_prop(vm, error, "code", js_num(f64::from(code)))?;
    set_prop(vm, error, "message", message)?;
    Ok(JsValue::from_handle(error))
}

fn media_get_played(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let played = with_media_state(&handle, vm, |st| {
        (st.started && st.current_time > 0.0).then_some((0.0, st.current_time))
    })?;
    let ranges = build_time_ranges_object(played.into_iter().collect(), vm)?;
    Ok(JsValue::from_handle(ranges))
}

fn media_get_default_rate(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(with_media_state(&handle, vm, |st| {
        st.default_playback_rate
    })?))
}

fn media_set_default_rate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let rate = arg_rate(vm, args)?;
    with_media_state(&handle, vm, |st| {
        if st.default_playback_rate != rate {
            st.default_playback_rate = rate;
            st.queue("ratechange");
        }
    })?;
    Ok(js_undef())
}

/// Read a playback speed, or fail as the standard says.
fn arg_rate(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<f64> {
    let rate = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !rate.is_finite() {
        return Err(type_error("the playback rate must be a finite number"));
    }
    if rate != 0.0 && !PLAYBACK_RATES.contains(&rate) {
        let message = format!("the playback rate {rate} is not in the supported range");
        return Err(throw_dom_exception(vm, "NotSupportedError", &message));
    }
    Ok(rate)
}

fn media_get_keep_pitch(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(with_media_state(&handle, vm, |st| st.keep_pitch)?))
}

fn media_set_keep_pitch(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let keep = arg_bool(vm, args, 0);
    with_media_state(&handle, vm, |st| st.keep_pitch = keep)?;
    Ok(js_undef())
}

fn attach_media_binding_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        obj,
        "mediaKeys",
        Some(Box::new(media_get_media_keys)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "srcObject",
        Some(Box::new(media_get_src_object)),
        Some(Box::new(media_set_src_object)),
    )?;
    Ok(())
}

pub(super) fn with_media_state<R>(
    handle: &ElementHandle,
    vm: &mut Vm,
    f: impl FnOnce(&mut MediaElementState) -> R,
) -> EcmaResult<R> {
    let facts = facts_of(vm, handle)?;
    let store = get_vm_data_mut::<MediaStore>(vm)
        .ok_or_else(|| type_error("media store not initialized"))?;
    Ok(f(store.state_of(&facts)))
}

fn media_play(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let facts = facts_of(vm, &handle)?;
    if with_media_state(&handle, vm, |st| {
        st.feed == MediaFeed::None && st.network_state == NETWORK_EMPTY
    })? {
        load_element(vm, &facts)?;
    }
    let paused = with_media_state(&handle, vm, |st| st.paused)?;
    if paused && !playback_allowed(vm, &facts)? {
        let err =
            make_dom_exception_obj(vm, "NotAllowedError", "play() requires user activation.")?;
        return make_rejected_promise(vm, err);
    }
    if with_media_state(&handle, vm, |st| has_no_usable_source(st))? {
        let err = make_dom_exception_obj(
            vm,
            "NotSupportedError",
            "The element has no supported source.",
        )?;
        return make_rejected_promise(vm, err);
    }
    let ready = with_media_state(&handle, vm, |st| {
        if st.ended {
            st.seek(0.0);
        }
        st.wants_data = true;
        st.can_autoplay = false;
        let ready = can_play_now(st);
        if std::mem::take(&mut st.paused) {
            st.queue("play");
            st.queue(if ready { "playing" } else { "waiting" });
        }
        ready
    })?;
    keep_alive(vm, facts.key)?;
    open_if_wanted(vm, &facts)?;
    if ready {
        make_resolved_promise(vm, js_undef())
    } else {
        wait_for_play(vm, &facts)
    }
}

fn media_pause(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let facts = facts_of(vm, &handle)?;
    pause_element(vm, &facts)?;
    Ok(js_undef())
}

fn media_load(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let facts = facts_of(vm, &handle)?;
    load_element(vm, &facts)?;
    Ok(js_undef())
}

fn media_can_play_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let mime = arg_str(vm, args, 0);
    js_str(vm, can_play_mime(&mime))
}

fn media_get_src(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = with_doc_dom(vm, handle.doc_id, |state| {
        crate::js::focus_forms::resolve_url_attr(state, &handle, "src", false)
    })?;
    js_str(vm, &src)
}

fn media_set_src(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&src, max_bytes, "media src")?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("src", src.clone());
            state.dom_mutated = true;
        }
    })?;
    let facts = facts_of(vm, &handle)?;
    load_element(vm, &facts)?;
    Ok(js_undef())
}

fn media_get_current_src(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let src = with_media_state(&handle, vm, |st| st.current_src.clone())?;
    js_str(vm, &src)
}

fn media_get_paused(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(with_media_state(&handle, vm, |st| st.paused)?))
}

fn media_get_ended(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(with_media_state(&handle, vm, |st| st.ended)?))
}

fn media_get_muted(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_bool(with_media_state(&handle, vm, |st| st.muted)?))
}

fn media_set_muted(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let muted = arg_bool(vm, args, 0);
    with_media_state(&handle, vm, |st| {
        if st.muted != muted {
            st.muted = muted;
            st.queue("volumechange");
        }
    })?;
    Ok(js_undef())
}

fn media_get_volume(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(with_media_state(&handle, vm, |st| st.volume)?))
}

fn media_set_volume(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let volume = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !volume.is_finite() {
        return Err(type_error("the volume must be a finite number"));
    }
    if !(0.0..=1.0).contains(&volume) {
        let message = format!("the volume {volume} is outside the range from 0 to 1");
        return Err(throw_dom_exception(vm, "IndexSizeError", &message));
    }
    with_media_state(&handle, vm, |st| {
        if st.volume != volume {
            st.volume = volume;
            st.queue("volumechange");
        }
    })?;
    Ok(js_undef())
}

fn media_get_playback_rate(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(with_media_state(&handle, vm, |st| {
        st.playback_rate
    })?))
}

fn media_set_playback_rate(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let rate = arg_rate(vm, args)?;
    with_media_state(&handle, vm, |st| {
        if st.playback_rate != rate {
            st.playback_rate = rate;
            st.queue("ratechange");
        }
    })?;
    Ok(js_undef())
}

fn media_get_current_time(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(with_media_state(&handle, vm, |st| st.current_time)?))
}

fn media_set_current_time(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let target = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !target.is_finite() {
        return Err(type_error("currentTime must be a finite number"));
    }
    with_media_state(&handle, vm, |st| st.seek(target))?;
    let facts = facts_of(vm, &handle)?;
    open_if_wanted(vm, &facts)?;
    Ok(js_undef())
}

fn media_get_duration(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(with_media_state(&handle, vm, |st| st.duration)?))
}

fn media_get_ready_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let state = with_media_state(&handle, vm, |st| st.ready_state)?;
    Ok(js_num(f64::from(state)))
}

fn media_get_network_state(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(with_media_state(&handle, vm, |st| {
        st.network_state
    })?)))
}

fn media_get_video_width(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(with_media_state(&handle, vm, |st| {
        st.video_width
    })?)))
}

fn media_get_video_height(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    Ok(js_num(f64::from(with_media_state(&handle, vm, |st| {
        st.video_height
    })?)))
}

fn media_get_buffered(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let ranges = with_media_state(&handle, vm, |st| match st.feed {
        MediaFeed::Stream => seconds_of(&st.stream.ranges),
        _ => loaded_range(st),
    })?;
    let obj = build_time_ranges_object(ranges, vm)?;
    Ok(JsValue::from_handle(obj))
}

/// A file counts as loaded when its size is known.
fn loaded_range(st: &MediaElementState) -> Vec<(f64, f64)> {
    let loaded = (st.metadata_loaded && st.duration > 0.0).then_some((0.0, st.duration));
    loaded.into_iter().collect()
}

fn media_get_seekable(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let ranges = with_media_state(&handle, vm, |st| {
        if st.feed != MediaFeed::Stream || st.duration.is_finite() {
            return loaded_range(st);
        }
        // A live stream names its range, or can go back to the start.
        let end = st.stream.ranges.last().map(|range| range.1 as f64 / 1e6);
        match (st.stream.live_seekable, end) {
            (Some((from, until)), end) => vec![(from, end.map_or(until, |end| end.max(until)))],
            (None, end) => end.map(|end| (0.0, end)).into_iter().collect(),
        }
    })?;
    let ranges = build_time_ranges_object(ranges, vm)?;
    Ok(JsValue::from_handle(ranges))
}

fn media_get_media_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    let val = get_prop(vm, obj, "__axp_media_keys")?;
    if val.is_undefined() {
        Ok(js_null())
    } else {
        Ok(val)
    }
}

fn media_set_media_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let keys = arg(args, 0);
    let stored = if keys.is_nullish() {
        js_null()
    } else if crate::js::web_std::is_media_keys_object(vm, keys) {
        keys
    } else {
        let err = js_str(
            vm,
            "TypeError: setMediaKeys requires a MediaKeys object or null",
        )?;
        return make_rejected_promise(vm, err);
    };
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    set_prop(vm, obj, "__axp_media_keys", stored)?;
    make_resolved_promise(vm, js_undef())
}

fn media_get_src_object(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    let val = get_prop(vm, obj, "__axp_src_object")?;
    if val.is_undefined() {
        Ok(js_null())
    } else {
        Ok(val)
    }
}

fn media_set_src_object(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg(args, 0);
    let stored = if val.is_nullish() {
        js_null()
    } else if val.as_handle().is_some() {
        val
    } else {
        return Err(type_error("srcObject must be an object or null"));
    };
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid HTMLMediaElement receiver"))?;
    set_prop(vm, obj, "__axp_src_object", stored)?;
    let is_set = !stored.is_null();
    with_media_state(&handle, vm, |st| {
        if is_set {
            st.feed = MediaFeed::Object;
            st.ready_state = HAVE_CURRENT_DATA;
            st.network_state = NETWORK_IDLE;
        } else if st.feed == MediaFeed::Object {
            st.feed = MediaFeed::None;
            st.ready_state = HAVE_NOTHING;
            st.network_state = NETWORK_EMPTY;
        }
    })?;
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use axp_browser_proto::AutoplayPolicy;

    use super::get_vm_data_mut;
    use crate::dom::parse_html_chunked;
    use crate::js::autoplay::{AutoplayState, monotonic_now_ms};
    use crate::js::ecmar_rt::get_vm_data;
    use crate::js::ecmar_rt::set_vm_data;
    use crate::js::{JsLimits, eval_script_on_dom_with_fetch};

    #[test]
    fn video_element_playback_controls() {
        let html = r#"<!doctype html><html><body><video id="v" width="640" height="360"></video><audio id="a"></audio></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let script = r#"
            var v = document.getElementById('v');
            if (!v.paused) throw new Error('expected initial paused=true');
            if (v.videoWidth !== 0 || v.videoHeight !== 0) throw new Error('video dims before metadata');
            if (v.canPlayType('video/mp4; codecs="avc1.42E01E"') !== 'probably') throw new Error('bad canPlayType probably');
            if (v.canPlayType('video/webm') !== 'maybe') throw new Error('bad canPlayType maybe');
            if (v.canPlayType('application/x-unknown') !== '') throw new Error('bad canPlayType empty');
            v.src = 'https://example.com/clip.mp4';
            if (v.currentSrc !== 'https://example.com/clip.mp4') throw new Error('bad currentSrc');
            if (v.readyState !== 0 || v.networkState !== 2) throw new Error('bad ready/network state');
            v.volume = 2.5;
            if (v.volume !== 1.0) throw new Error('volume not clamped high');
            v.volume = -0.5;
            if (v.volume !== 0.0) throw new Error('volume not clamped low');
            v.playbackRate = 10.0;
            if (v.playbackRate !== 4.0) throw new Error('rate not clamped high');
            v.playbackRate = 0.05;
            if (v.playbackRate !== 0.25) throw new Error('rate not clamped low');
            v.muted = true;
            if (!v.muted) throw new Error('muted not set');
            var p = v.play();
            if (!p || typeof p.then !== 'function') throw new Error('play did not return Promise');
            if (v.paused) throw new Error('expected paused=false after play');
            v.currentTime = -3.0;
            if (v.currentTime !== 0.0) throw new Error('currentTime not clamped low');
            v.currentTime = 4.5;
            if (v.currentTime !== 4.5) throw new Error('currentTime not updated');
            v.pause();
            if (!v.paused) throw new Error('expected paused=true after pause');
            v.load();
            if (v.currentTime !== 0.0) throw new Error('load did not reset currentTime');
            var a = document.getElementById('a');
            if (a.videoWidth !== 0 || a.videoHeight !== 0) throw new Error('audio videoWidth/Height should be 0');
            if (v.buffered.length !== 0) throw new Error('expected empty buffered');
        "#;
        let (_outcome, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.com/"),
            JsLimits::default(),
            &crate::js::FetchCacheMap::default(),
            None,
        );
        assert!(err.is_none(), "unexpected JS error: {err:?}");
    }

    fn make_video_test_realm() -> (
        std::rc::Rc<std::cell::RefCell<crate::js::dom_bridge::DomBridgeState>>,
        ecmar::Realm,
        u32,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        use ecmar::Realm;

        use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
        use crate::js::ecmar_rt::make_vm_config;

        let html = r#"<!doctype html><html><body><video id="v"></video></body></html>"#;
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("https://example.com/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let _window = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        let video_slot = {
            let guard = state.borrow();
            (0..guard.dom.len() as u32)
                .find(|&slot| guard.dom.get(slot).and_then(|n| n.attr("id")) == Some("v"))
                .expect("video node slot")
        };
        (state, realm, video_slot)
    }

    #[test]
    fn unmuted_play_without_activation_rejects_with_not_allowed_error() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        realm
            .eval(
                r#"
                var v = document.getElementById('v');
                v.src = 'https://example.com/clip.mp4';
                var errName = '';
                v.play().catch(function(e) { errName = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let paused = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(paused), "true");
        let err_name = realm.eval("errName").unwrap();
        assert_eq!(realm.format_value(err_name), "NotAllowedError");
        let notices = get_vm_data::<AutoplayState>(realm.vm_mut())
            .map(|s| s.blocked_notices.len())
            .unwrap_or(0);
        assert_eq!(notices, 1);
    }

    #[test]
    fn muted_play_and_user_activation_respect_policy() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        realm
            .eval(
                r#"
                var v = document.getElementById('v');
                v.muted = true;
                v.srcObject = {};
                var outcome = '';
                v.play().then(function() { outcome = 'resolved'; }, function(e) { outcome = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome").unwrap();
        assert_eq!(realm.format_value(v), "resolved");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "false");

        set_vm_data(realm.vm_mut(), AutoplayState::new(AutoplayPolicy::BlockAll));
        realm
            .eval(
                r#"
                v.pause();
                var outcome2 = '';
                v.play().then(function() { outcome2 = 'resolved'; }, function(e) { outcome2 = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome2").unwrap();
        assert_eq!(realm.format_value(v), "NotAllowedError");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "true");

        let now = monotonic_now_ms();
        if let Some(ap) = get_vm_data_mut::<AutoplayState>(realm.vm_mut()) {
            ap.record_user_activation(now);
        }
        realm
            .eval(
                r#"
                var outcome3 = '';
                v.play().then(function() { outcome3 = 'resolved'; }, function(e) { outcome3 = e.name; });
            "#,
            )
            .unwrap();
        realm.drain_microtasks().unwrap();
        let v = realm.eval("outcome3").unwrap();
        assert_eq!(realm.format_value(v), "resolved");
        let v = realm.eval("v.paused").unwrap();
        assert_eq!(realm.format_value(v), "false");
    }

    #[test]
    fn src_object_stores_stream_and_updates_ready_state() {
        let (_state, mut realm, _video_slot) = make_video_test_realm();
        let js = r#"
            var v = document.getElementById('v');
            if (v.srcObject !== null) throw new Error('expected initial srcObject null');
            if (v.readyState !== 0) throw new Error('expected initial readyState 0');
            var stream = { id: 'stream-1', active: true };
            v.srcObject = stream;
            if (v.srcObject !== stream) throw new Error('srcObject identity mismatch');
            if (v.readyState !== 2) throw new Error('expected readyState 2, got ' + v.readyState);
            v.srcObject = null;
            if (v.srcObject !== null) throw new Error('expected cleared srcObject null');
            if (v.readyState !== 0) throw new Error('expected cleared readyState 0');
        "#;
        realm.eval(js).unwrap();
    }
}
