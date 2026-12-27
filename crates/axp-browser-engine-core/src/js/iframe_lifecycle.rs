//! Same-origin `<iframe>` lifecycle: `document.open`/`write`/`close`, child script
//! evaluation, lifecycle listener dispatch, and parent `onload` firing.

use ecmar::value::HeapKind;
use ecmar::{EcmaResult, JsValue, Vm};

use std::cell::RefCell;
use std::rc::Rc;

use crate::dom::parse_html_chunked;
use crate::dom_readiness::DocumentReadiness;
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::child_realm::with_doc_realm;
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::dom_constructors::{
    advance_readiness, begin_document_load, dispatch_dom_content_loaded, document_readiness,
};
use crate::js::ecmar_rt::{alloc_object, define_readonly_prop, js_str, js_undef};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::events::dispatch_event_on_handle;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{
    ABOUT_BLANK_HTML, child_window_store, child_window_store_mut, get_or_create_child_window,
    lookup_frame_origin, read_doc_id, swap_active_doc,
};
use crate::js::modules::{
    ImportMapModuleLoader, evaluate_module_source_with_loader, scope_iframe_module_url,
};
use crate::js::stop_timer::is_timeout_error;
use crate::js::window_events::{fire_at_window, fire_window_error};

pub(crate) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn make_simple_event(vm: &mut Vm, kind: &str, target: JsValue) -> EcmaResult<JsValue> {
    let ev = alloc_object(vm)?;
    let kind_val = js_str(vm, kind)?;
    define_readonly_prop(vm, ev, "type", kind_val)?;
    define_readonly_prop(vm, ev, "target", target)?;
    Ok(JsValue::from_handle(ev))
}

fn find_last_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len())
        .rev()
        .find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    find_last_ascii_ci(haystack, needle).is_some()
}

fn has_unclosed_script(html: &str) -> bool {
    match find_last_ascii_ci(html, "<script") {
        None => false,
        Some(open_pos) => match find_last_ascii_ci(html, "</script") {
            None => true,
            Some(close_pos) => open_pos > close_pos,
        },
    }
}

/// Reset a child iframe's document via `document.open()`.
pub(crate) fn child_doc_open(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(this);
    };
    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    let generation = with_bridge(vm, |state| {
        let parent_url = state
            .document_base_url_for(parent_doc_id)
            .map(str::to_owned);
        let (sandbox_attr, slot_gen) = {
            let prev = swap_active_doc(state, parent_doc_id);
            let node = state.dom.get(iframe_slot);
            let sb = node.and_then(|n| n.attr("sandbox")).map(str::to_owned);
            let g = node.map_or(0, |n| n.generation);
            let _ = swap_active_doc(state, prev);
            (sb, g)
        };
        let (opaque_origin, allow_scripts) =
            crate::js::iframe::parse_iframe_sandbox_flags(sandbox_attr.as_deref());
        let _ = crate::js::iframe::ensure_child_frame_doc(state, doc_id, slot_gen);
        let child = state.child_frames.get_mut(&doc_id)?;
        child.write_buf.clear();
        child.opaque_origin = opaque_origin;
        child.allow_scripts = allow_scripts;
        child.inherited_origin_url = parent_url;
        let frame_gen = child.generation;
        let empty = parse_html_chunked(ABOUT_BLANK_HTML);
        if state.active_doc == Some(doc_id) {
            state.dom = empty;
        } else {
            child.dom = empty;
        }
        state.dom_mutated = true;
        Some(frame_gen)
    })?;
    if let Some(frame_gen) = generation
        && let Some(store) = child_window_store_mut(vm)
    {
        store.executed_script_counts.remove(&(doc_id, frame_gen));
    }
    Ok(this)
}

fn child_doc_write_inner(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    trailing_newline: bool,
) -> EcmaResult<JsValue> {
    let Some(doc_id) = read_doc_id(vm, this) else {
        return Ok(js_undef());
    };
    let mut chunk = String::new();
    for &arg_val in args {
        chunk.push_str(&vm.format_value(arg_val));
    }
    if trailing_newline {
        chunk.push('\n');
    }
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let should_flush = with_bridge(vm, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id)
            && child.write_buf.len().saturating_add(chunk.len()) <= max_bytes
        {
            child.write_buf.push_str(&chunk);
            return contains_ascii_ci(&chunk, "</script")
                || contains_ascii_ci(&chunk, "</body>")
                || contains_ascii_ci(&chunk, "</html>");
        }
        false
    })?;
    if should_flush {
        flush_child_doc(vm, doc_id, false)?;
    }
    Ok(js_undef())
}

/// Append HTML markup to a child iframe's document via `document.write()`.
pub(crate) fn child_doc_write(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    child_doc_write_inner(vm, this, args, false)
}

/// Append HTML markup and a trailing newline to a child iframe's document via `document.writeln()`.
pub(crate) fn child_doc_writeln(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    child_doc_write_inner(vm, this, args, true)
}

pub(crate) enum ChildScriptEntry {
    Inline(String),
    External(String),
}

pub(crate) fn collect_child_scripts(parsed: &crate::dom::SlabDom) -> Vec<ChildScriptEntry> {
    parsed
        .iter_slots()
        .filter(|s| {
            s.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
                && s.attr("type").is_none_or(|t| {
                    let l = t.trim().to_ascii_lowercase();
                    l.is_empty() || l.contains("javascript") || l == "module"
                })
        })
        .filter_map(|s| match s.attr("src") {
            Some(src) => {
                let trimmed = src.trim();
                if trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
                    && let Some(code) = crate::js::data_url::decode_data_url_script(trimmed)
                {
                    (!code.trim().is_empty()).then_some(ChildScriptEntry::Inline(code))
                } else {
                    (!trimmed.is_empty()).then(|| ChildScriptEntry::External(trimmed.to_owned()))
                }
            }
            None => {
                let text = parsed.text_content(s.slot_index);
                (!text.trim().is_empty()).then_some(ChildScriptEntry::Inline(text))
            }
        })
        .collect()
}

pub(crate) fn resolve_child_script_src(vm: &Vm, src: &str, max_bytes: usize) -> Option<String> {
    let trimmed = src.trim();
    let prefix = trimmed.get(..5)?;
    if prefix.eq_ignore_ascii_case("blob:") {
        let (bytes, _mime) = crate::js::blob::lookup_blob(vm, trimmed)?;
        if bytes.len() > max_bytes {
            return None;
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    if prefix.eq_ignore_ascii_case("data:") {
        let resp = crate::js::fetch_api::decode_data_url(trimmed, max_bytes)?;
        return Some(String::from_utf8_lossy(&resp.body_bytes).into_owned());
    }
    None
}

fn flush_child_doc(vm: &mut Vm, doc_id: u32, is_closing: bool) -> EcmaResult<()> {
    let info = with_bridge(vm, |state| {
        let max_bytes = state.limits.max_string_bytes;
        let child = state.child_frames.get_mut(&doc_id)?;
        if is_closing {
            child.loaded = true;
        }
        let html = if is_closing {
            std::mem::take(&mut child.write_buf)
        } else {
            child.write_buf.clone()
        };
        if html.is_empty() {
            return None;
        }
        let parsed = parse_html_chunked(&html);
        let scripts = collect_child_scripts(&parsed);
        let complete_count = if !is_closing && has_unclosed_script(&html) {
            scripts.len().saturating_sub(1)
        } else {
            scripts.len()
        };
        let generation = child.generation;
        if state.active_doc == Some(doc_id) {
            state.dom = parsed;
        } else {
            child.dom = parsed;
        }
        state.dom_mutated = true;
        Some((generation, max_bytes, scripts, complete_count))
    })?;
    let Some((generation, max_bytes, scripts, complete_count)) = info else {
        return Ok(());
    };
    let already_executed = child_window_store(vm)
        .and_then(|store| {
            store
                .executed_script_counts
                .get(&(doc_id, generation))
                .copied()
        })
        .unwrap_or(0);
    if complete_count <= already_executed {
        return Ok(());
    }
    if let Some(store) = child_window_store_mut(vm) {
        store
            .executed_script_counts
            .insert((doc_id, generation), complete_count);
    }
    let mut batch = Vec::new();
    for entry in scripts
        .into_iter()
        .take(complete_count)
        .skip(already_executed)
    {
        let source = match entry {
            ChildScriptEntry::Inline(code) => Some(code),
            ChildScriptEntry::External(src) => {
                let resolved = resolve_child_script_src(vm, &src, max_bytes);
                let is_inline_scheme = src.get(..5).is_some_and(|p| {
                    p.eq_ignore_ascii_case("blob:") || p.eq_ignore_ascii_case("data:")
                });
                if resolved.is_none() && is_inline_scheme {
                    report_child_script_error(
                        vm,
                        doc_id,
                        &format!("Failed to resolve script src: {src}"),
                    );
                }
                resolved
            }
        };
        if let Some(code) = source
            && !code.trim().is_empty()
        {
            batch.push(code);
        }
    }
    if !batch.is_empty() {
        eval_written_doc_scripts(vm, doc_id, generation, &batch);
    }
    Ok(())
}

fn eval_written_doc_scripts(vm: &mut Vm, doc_id: u32, generation: u32, scripts: &[String]) {
    let allow_scripts = with_bridge(vm, |state| {
        state
            .child_frames
            .get(&doc_id)
            .is_none_or(|c| c.allow_scripts)
    })
    .unwrap_or(true);
    if !allow_scripts {
        return;
    }
    for src in scripts {
        if let Err(err) = eval_child_script_in_context(vm, doc_id, generation, src) {
            report_child_script_error(vm, doc_id, &err.to_string());
        }
    }
}

pub(crate) fn report_child_script_error(vm: &mut Vm, doc_id: u32, err_msg: &str) {
    let _ = fire_window_error(vm, Some(doc_id), err_msg, None);
}

/// Finalize a child iframe's `document.write()` buffer via `document.close()`.
pub(crate) fn child_doc_close(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = read_doc_id(vm, this) {
        flush_child_doc(vm, doc_id, true)?;
    }
    Ok(js_undef())
}

/// Return the currently active child-frame document id, or `None` for the top document.
pub(crate) fn active_doc_id(vm: &Vm) -> Option<u32> {
    with_bridge(vm, |s| s.active_doc).ok().flatten()
}

/// Invoke `callback(this, args)` inside `doc_id`'s browsing context.
///
/// Returns `Ok(None)` without calling `callback` when `doc_id` refers to a detached frame.
pub(crate) fn call_in_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
    callback: JsValue,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<Option<JsValue>> {
    with_doc_context(vm, doc_id, |vm| vm.call_value(callback, this, args))
}

/// Drain unhandled promise rejections from `vm` and dispatch `unhandledrejection`
/// events on `window` inside `doc_id`.
pub(crate) fn drain_unhandled_rejections(vm: &mut Vm, doc_id: Option<u32>) {
    let reasons = vm.take_unhandled_rejections();
    if reasons.is_empty() {
        return;
    }
    let _ = with_bridge(vm, |s| s.record_unhandled_rejections(doc_id, &reasons));
    let _ = with_doc_context(vm, doc_id, |vm| {
        for reason in reasons {
            let reason = js_str(vm, &reason)?;
            let _ = fire_at_window(
                vm,
                doc_id,
                "PromiseRejectionEvent",
                "unhandledrejection",
                true,
                &[("reason", reason), ("promise", js_undef())],
            );
        }
        Ok(())
    });
}

/// Run `f` in the realm of `target_doc_id` and run the microtasks that it queues.
///
/// Returns `Ok(None)` without invoking `f` if `target_doc_id` refers to a detached frame.
pub(crate) fn with_doc_context<T>(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    f: impl FnOnce(&mut Vm) -> EcmaResult<T>,
) -> EcmaResult<Option<T>> {
    let Some(doc_id) = target_doc_id else {
        let res = with_doc_realm(vm, None, f);
        let _ = vm.drain_microtasks();
        return res.map(Some);
    };
    if with_bridge(vm, |s| s.active_doc)? == Some(doc_id) {
        return f(vm).map(Some);
    }
    if !with_bridge(vm, |s| s.child_frames.contains_key(&doc_id))? {
        return Ok(None);
    }
    let _ = vm.drain_microtasks();
    let res = with_doc_realm(vm, Some(doc_id), f);
    let _ = vm.drain_microtasks();
    res.map(Some)
}

/// Evaluate `source` as a script of child iframe `(doc_id, generation)`.
pub(crate) fn eval_child_script_in_context(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    source: &str,
) -> EcmaResult<JsValue> {
    get_or_create_child_window(vm, doc_id, generation)?;
    let result = with_doc_realm(vm, Some(doc_id), |vm| {
        let result = vm.eval_source(source);
        let _ = vm.drain_microtasks();
        result
    });
    drain_unhandled_rejections(vm, Some(doc_id));
    result
}

/// Evaluate an ES module of child iframe `(doc_id, generation)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn eval_child_module_in_context(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    entry_url: &str,
    source: &str,
    loader: Option<&Rc<ImportMapModuleLoader>>,
    shared: &Rc<RefCell<DomBridgeState>>,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    get_or_create_child_window(vm, doc_id, generation)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let scoped_entry = scope_iframe_module_url(doc_id, generation, entry_url);
    with_doc_realm(vm, Some(doc_id), |vm| {
        let result = evaluate_module_source_with_loader(
            source,
            Some(&scoped_entry),
            loader,
            shared,
            vm,
            watchdog,
        );
        let _ = vm.drain_microtasks();
        Ok(result)
    })
    .map_err(|e| CoreEngineError::Script(e.to_string()))?
}

/// Dispatch child `DOMContentLoaded` + child `window` `load`, then parent `<iframe>` `onload`.
pub(crate) fn dispatch_iframe_lifecycle_and_load(
    vm: &mut Vm,
    iframe_slot: u32,
    generation: u32,
) -> EcmaResult<()> {
    get_or_create_child_window(vm, iframe_slot, generation)?;
    let res = with_doc_realm(vm, Some(iframe_slot), |vm| {
        if document_readiness(vm, Some(iframe_slot))? == DocumentReadiness::Complete {
            begin_document_load(vm, Some(iframe_slot))?;
        }
        dispatch_dom_content_loaded(vm, Some(iframe_slot))?;
        advance_readiness(vm, Some(iframe_slot), DocumentReadiness::Complete)?;
        fire_at_window(vm, Some(iframe_slot), "Event", "load", false, &[]).map(|_| ())
    });
    let _ = vm.drain_microtasks();
    res?;
    fire_parent_iframe_onload(vm, iframe_slot, generation)
}

fn fire_parent_iframe_onload(vm: &mut Vm, doc_id: u32, generation: u32) -> EcmaResult<()> {
    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    with_doc_realm(vm, parent_doc_id, |vm| {
        fire_iframe_onload_in(vm, doc_id, generation, parent_doc_id, iframe_slot)
    })
}

/// Call one `onload` handler. An exception becomes a window `error` event, and only the stop signal
/// of the turn propagates, so the next handler and the parent's own `load` still run.
fn call_load_handler(
    vm: &mut Vm,
    parent_doc_id: Option<u32>,
    handler: JsValue,
    iframe: JsValue,
    event: JsValue,
) -> EcmaResult<()> {
    let Err(err) = vm.call_value(handler, iframe, &[event]) else {
        return Ok(());
    };
    let message = err.to_string();
    if is_timeout_error(&CoreEngineError::Script(message.clone())) {
        return Err(err);
    }
    fire_window_error(vm, parent_doc_id, &message, None).map(|_| ())
}

/// Fire `load` on the `<iframe>` element: attribute handler, property handler, then listeners.
pub(crate) fn fire_iframe_onload_in(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    parent_doc_id: Option<u32>,
    iframe_slot: u32,
) -> EcmaResult<()> {
    let parent_handle = ElementHandle {
        slot: iframe_slot,
        generation,
        doc_id: parent_doc_id,
    };
    let iframe_obj = make_element_object(parent_handle.clone(), vm)?;
    let iframe_val = JsValue::from_handle(iframe_obj);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, iframe_val);
    let res = (|| -> EcmaResult<()> {
        if let Some(cb) =
            crate::js::inline_handlers::attribute_handler(vm, &parent_handle, "onload")
        {
            let ev = make_simple_event(vm, "load", iframe_val)?;
            call_load_handler(vm, parent_doc_id, cb, iframe_val, ev)?;
        }
        let prop_handler = child_window_store(vm).and_then(|store| {
            store
                .onload_handlers
                .get(&doc_id)
                .or_else(|| store.onload_handlers.get(&iframe_slot))
                .filter(|(g, _)| *g == generation)
                .map(|(_, cb)| *cb)
        });
        if let Some(cb) = prop_handler {
            push_gc_root(vm, cb);
            let ev = make_simple_event(vm, "load", iframe_val)?;
            call_load_handler(vm, parent_doc_id, cb, iframe_val, ev)?;
        }
        let _ = dispatch_event_on_handle(parent_handle, "load", vm)?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}
