//! Clipboard of a page: `copy`, `cut`, and `paste` events, `navigator.clipboard`, and
//! `ClipboardItem`.

use std::any::Any;

use axp_browser_ipc::{MAX_COPIED_TEXT_BYTES, WireWindowMessage};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use super::editing::{delete_selection, selected_text};
use super::focus::active_element_for_doc;
use super::window_env::{data_transfer_text, new_data_transfer};
use crate::engine::CrossAgentMessage;
use crate::js::autoplay::AutoplayState;
use crate::js::blob::make_blob_object;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, get_prop,
    get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null,
    js_str, js_undef, make_dom_exception_obj, make_rejected_promise, make_resolved_promise,
    set_prop, set_vm_data, type_error,
};
use crate::js::element::ElementHandle;
use crate::js::event_ctors::{build_event_object_with_proto, event_proto_by_name};
use crate::js::events::dispatch_event_args_on_handle;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::with_doc_dom;
use crate::js::monotonic_now_ms;
use crate::js::web_apis::find_first_matching;
use crate::js::web_std::object_own_keys;

const PLAIN: &str = "text/plain";

/// Clipboard text that the scripts of one realm know.
#[derive(Debug, Default)]
struct ClipboardBuffer {
    text: String,
    /// A `copy` or `cut` event is on its way, so a listener cannot start another one.
    is_firing: bool,
}

/// What a clipboard event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardKind {
    /// The selection goes to the clipboard.
    Copy,
    /// The selection moves to the clipboard.
    Cut,
    /// The clipboard goes into the page.
    Paste,
}

impl ClipboardKind {
    /// Return the name of the event.
    pub(crate) const fn event_type(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Cut => "cut",
            Self::Paste => "paste",
        }
    }
}

fn buffer(vm: &mut Vm) -> Option<&mut ClipboardBuffer> {
    if get_vm_data::<ClipboardBuffer>(vm).is_none() {
        set_vm_data(vm, ClipboardBuffer::default());
    }
    get_vm_data_mut::<ClipboardBuffer>(vm)
}

/// Return the text that this realm copied or pasted last.
pub(super) fn read_clipboard_text(vm: &Vm) -> String {
    get_vm_data::<ClipboardBuffer>(vm).map_or_else(String::new, |c| c.text.clone())
}

/// Keep `text` for this realm. Send it to the clipboard of the person after an action of theirs.
///
/// Return whether it was sent.
fn write_clipboard_text(vm: &mut Vm, text: String) -> EcmaResult<bool> {
    let now_ms = monotonic_now_ms();
    let user_acted =
        get_vm_data::<AutoplayState>(vm).is_some_and(|state| state.has_user_activation(now_ms));
    let is_sent = user_acted && text.len() <= MAX_COPIED_TEXT_BYTES;
    if is_sent {
        let text = text.clone();
        with_bridge(vm, |st| {
            let queue = &mut st.outbound_agent_messages;
            let is_copy = |message: &CrossAgentMessage| {
                matches!(
                    message,
                    CrossAgentMessage::Window(WireWindowMessage::CopyText { .. })
                )
            };
            // Only the last text stays on a clipboard.
            queue.retain(|message| !is_copy(message));
            queue.push(CrossAgentMessage::Window(WireWindowMessage::CopyText {
                text,
            }));
        })?;
    }
    if let Some(buffer) = buffer(vm) {
        buffer.text = text;
    }
    Ok(is_sent)
}

/// Fire a clipboard event at `target`. Return whether a listener canceled it, and its text.
fn fire(
    vm: &mut Vm,
    target: &ElementHandle,
    kind: ClipboardKind,
    text: &str,
) -> EcmaResult<(bool, Option<String>)> {
    let mark = save_gc_roots(vm);
    let result = (|| {
        let given = (kind == ClipboardKind::Paste).then_some((PLAIN, text));
        let data = new_data_transfer(vm, given)?;
        push_gc_root(vm, JsValue::from_handle(data));
        let proto = event_proto_by_name(vm, "ClipboardEvent").or_else(|| vm.object_proto());
        let name = kind.event_type();
        let event = build_event_object_with_proto(vm, proto, name, true, true, None, js_null())?;
        push_gc_root(vm, JsValue::from_handle(event));
        set_prop(vm, event, "composed", js_bool(true))?;
        set_prop(vm, event, "clipboardData", JsValue::from_handle(data))?;
        let args = [JsValue::from_handle(event)];
        let proceed = dispatch_event_args_on_handle(vm, target.clone(), &args)?;
        let is_canceled = !vm.is_truthy(proceed);
        Ok((is_canceled, data_transfer_text(vm, data, PLAIN)))
    })();
    restore_gc_roots(vm, mark);
    result
}

/// Copy or cut for `target`: fire the event, then take the text of a listener or the selection.
///
/// A text field that the user edits with keys keeps its own selection, so `field_by_engine` leaves
/// its text to the caller. Return whether the command is done.
pub(super) fn copy_or_cut(
    vm: &mut Vm,
    target: &ElementHandle,
    kind: ClipboardKind,
    field_by_engine: bool,
) -> EcmaResult<bool> {
    match buffer(vm) {
        Some(buffer) if !buffer.is_firing => buffer.is_firing = true,
        _ => return Ok(false),
    }
    let fired = fire(vm, target, kind, "");
    if let Some(buffer) = buffer(vm) {
        buffer.is_firing = false;
    }
    let (is_canceled, text) = fired?;
    if is_canceled {
        if let Some(text) = text {
            write_clipboard_text(vm, text)?;
        }
        return Ok(true);
    }
    let active = active_element_for_doc(vm, target.doc_id);
    let Some(selected) = selected_text(vm, active.as_ref())? else {
        return Ok(false);
    };
    if selected.is_field && field_by_engine {
        return Ok(false);
    }
    if kind == ClipboardKind::Cut
        && !delete_selection(vm, active.as_ref(), target.doc_id, field_by_engine)?
    {
        return Ok(false);
    }
    write_clipboard_text(vm, selected.text)?;
    Ok(true)
}

/// Handle a copy or cut key at `target`. Return whether the page used it.
pub(crate) fn copy_by_key(
    vm: &mut Vm,
    target: &ElementHandle,
    kind: ClipboardKind,
) -> EcmaResult<bool> {
    copy_or_cut(vm, target, kind, true)
}

/// Offer pasted `text` to the listeners at `target`. Return whether one of them used it.
pub(crate) fn offer_paste(vm: &mut Vm, target: &ElementHandle, text: &str) -> EcmaResult<bool> {
    if let Some(buffer) = buffer(vm) {
        text.clone_into(&mut buffer.text);
    }
    fire(vm, target, ClipboardKind::Paste, text).map(|(is_canceled, _)| is_canceled)
}

/// Return the element of `doc_id` that gets the events of a clipboard command.
pub(super) fn command_target(
    vm: &mut Vm,
    doc_id: Option<u32>,
    active: Option<&ElementHandle>,
) -> EcmaResult<Option<ElementHandle>> {
    if let Some(active) = active {
        return Ok(Some(active.clone()));
    }
    with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .map(|body| ElementHandle { doc_id, ..body })
    })
}

/// Add `navigator.clipboard` and `ClipboardItem`.
pub(super) fn install_clipboard(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let nav_val = get_prop(vm, window, "navigator")
        .ok()
        .filter(|v| !v.is_nullish())
        .or_else(|| vm.get_global("navigator"));
    let Some(nav) = nav_val.and_then(|v| v.as_handle()) else {
        return Ok(());
    };
    let clip = alloc_object(vm)?;
    set_prop(vm, nav, "clipboard", JsValue::from_handle(clip))?;
    define_method(
        vm,
        clip,
        "readText",
        Box::new(|vm, _this, _args| {
            let text = read_clipboard_text(vm);
            let val = js_str(vm, &text)?;
            make_resolved_promise(vm, val)
        }),
    )?;
    define_method(
        vm,
        clip,
        "writeText",
        Box::new(|vm, _this, args| {
            let text = arg_str(vm, args, 0);
            write_for_script(vm, text)
        }),
    )?;
    define_method(vm, clip, "read", Box::new(clipboard_read))?;
    define_method(vm, clip, "write", Box::new(clipboard_write))?;
    let (ctor, proto) = vm.create_constructor(Box::new(clipboard_item_ctor))?;
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "ClipboardItem", 1)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ClipboardItem")?;
    define_accessor(vm, proto, "types", Some(Box::new(item_types)), None)?;
    define_method(vm, proto, "getType", Box::new(item_get_type))?;
    let ctor = JsValue::from_handle(ctor);
    set_prop(vm, window, "ClipboardItem", ctor)?;
    vm.set_global("ClipboardItem", ctor);
    Ok(())
}

/// Write `text` for a script. The promise fails when the person did not act.
fn write_for_script(vm: &mut Vm, text: String) -> EcmaResult<JsValue> {
    if write_clipboard_text(vm, text)? {
        return make_resolved_promise(vm, js_undef());
    }
    reject(
        vm,
        "NotAllowedError",
        "the clipboard needs an action of the user, and a text of at most 1 MiB",
    )
}

fn reject(vm: &mut Vm, name: &str, message: &str) -> EcmaResult<JsValue> {
    let reason = make_dom_exception_obj(vm, name, message)?;
    make_rejected_promise(vm, reason)
}

/// Values of a `ClipboardItem`, by type.
struct ItemParts(Vec<(String, JsValue)>);

impl HostData for ItemParts {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (_, value) in &self.0 {
            visitor(*value);
        }
    }
}

fn clipboard_item_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(given) = arg(args, 0).as_handle() else {
        return Err(type_error("ClipboardItem needs one entry for each type"));
    };
    let mut parts = Vec::new();
    for kind in object_own_keys(vm, given) {
        let value = get_prop(vm, given, &kind)?;
        parts.push((kind, value));
    }
    if parts.is_empty() {
        return Err(type_error("ClipboardItem needs one entry for each type"));
    }
    let proto = vm
        .get_global("ClipboardItem")
        .and_then(|ctor| ctor.as_handle())
        .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
        .and_then(|proto| proto.as_handle())
        .or_else(|| vm.object_proto());
    let item = install_host_data_object(vm, proto, ItemParts(parts))?;
    Ok(JsValue::from_handle(item))
}

fn item_types(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let kinds: Vec<String> = get_this_data::<ItemParts>(vm, this)
        .map(|parts| parts.0.iter().map(|(kind, _)| kind.clone()).collect())
        .unwrap_or_default();
    let mut types = Vec::with_capacity(kinds.len());
    for kind in kinds {
        types.push(js_str(vm, &kind)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, types)?))
}

fn item_part(vm: &Vm, item: JsValue, kind: &str) -> Option<JsValue> {
    let parts = get_this_data::<ItemParts>(vm, item)?;
    let found = parts.0.iter().find(|(name, _)| name == kind);
    found.map(|(_, value)| *value)
}

fn item_get_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let Some(part) = item_part(vm, this, &kind) else {
        return reject(vm, "NotFoundError", "the item has no such type");
    };
    let part = make_resolved_promise(vm, part)?;
    then(vm, part, move |vm, value| {
        if value
            .as_handle()
            .is_some_and(|h| h.kind() != HeapKind::String)
        {
            return Ok(value);
        }
        let text = vm.format_value(value);
        let blob = make_blob_object(text.into_bytes(), kind.clone(), vm)?;
        Ok(JsValue::from_handle(blob))
    })
}

/// Return a promise for the result of `run` on the value of `promise`.
fn then(
    vm: &mut Vm,
    promise: JsValue,
    run: impl Fn(&mut Vm, JsValue) -> EcmaResult<JsValue> + 'static,
) -> EcmaResult<JsValue> {
    let run = vm.alloc_host_fn(Box::new(move |vm, args| run(vm, arg(args, 0))))?;
    let then = vm.get_property(promise, "then")?;
    vm.call_value(then, promise, &[run])
}

/// Native `navigator.clipboard.write(items)`. It copies the plain text of the first item.
fn clipboard_write(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let first = match arg(args, 0).as_handle() {
        Some(items) => get_prop(vm, items, "0")?,
        None => js_undef(),
    };
    let Some(part) = item_part(vm, first, PLAIN) else {
        return reject(vm, "NotAllowedError", "only text can go to the clipboard");
    };
    let part = make_resolved_promise(vm, part)?;
    let text = then(vm, part, |vm, value| {
        let Some(blob) = value.as_handle().filter(|h| h.kind() != HeapKind::String) else {
            return Ok(value);
        };
        let read = get_prop(vm, blob, "text")?;
        vm.call_value(read, value, &[])
    })?;
    then(vm, text, |vm, text| {
        let text = vm.format_value(text);
        write_for_script(vm, text)
    })
}

/// Native `navigator.clipboard.read()`.
fn clipboard_read(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = read_clipboard_text(vm);
    if text.is_empty() {
        let none = alloc_array(vm, Vec::new())?;
        return make_resolved_promise(vm, JsValue::from_handle(none));
    }
    let text = js_str(vm, &text)?;
    let given = alloc_object(vm)?;
    set_prop(vm, given, PLAIN, text)?;
    let item = clipboard_item_ctor(vm, js_undef(), &[JsValue::from_handle(given)])?;
    let items = alloc_array(vm, vec![item])?;
    make_resolved_promise(vm, JsValue::from_handle(items))
}
