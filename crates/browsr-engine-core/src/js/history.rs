//! `window.history` API with bounded entries, state serialization, and `popstate` dispatch.

use std::collections::HashMap;

use browsr_proto::{WireHistoryContext, WireHistoryStep, WireWindowMessage};
use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::js::CrossAgentMessage;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, get_vm_data, get_vm_data_mut,
    js_num, js_str, js_undef, range_error, set_prop, throw_dom_exception, type_error,
};
use crate::js::location::{
    dispatch_hashchange, is_hash_only_change, is_same_origin_document_url, update_document_url,
};
use crate::js::web_std::{SerializedValue, deserialize_value, serialize_for_transfer};
use crate::js::window_open::is_page;

const MAX_HISTORY_URL_BYTES: usize = 2_048;
/// Largest `history.state` that the host keeps for a reload.
const MAX_KEPT_STATE_BYTES: usize = 512 * 1024;
/// Most history steps that wait for the host. The host keeps fewer entries than this.
const MAX_WAITING_STEPS: usize = 256;

#[derive(Debug, Clone)]
struct HistoryEntry {
    /// Name of the entry for the host.
    key: u32,
    url: String,
    state: SerializedValue,
    /// `history.scrollRestoration` is `manual`.
    manual_scroll: bool,
}

/// Entries of one document. The tab can have more entries on both sides.
#[derive(Default)]
struct DocHistory {
    entries: Vec<HistoryEntry>,
    index: usize,
    next_key: u32,
    /// Entries of the tab before the first one here.
    before: usize,
    /// Entries of the tab after the last one here.
    after: usize,
}

impl DocHistory {
    /// Return the history of a new document at `url`. `context` is its place in the tab.
    fn seeded(url: String, context: Option<&WireHistoryContext>) -> Self {
        let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
        let mut doc = Self::default();
        if let Some(context) = context {
            doc.before = count(context.before);
            doc.after = count(context.after);
            let current = count(context.index);
            for (index, entry) in context.entries.iter().enumerate() {
                // A redirect can lead to another site, which the other entries do not fit.
                if index != current && !is_same_origin_document_url(&url, &entry.url) {
                    if index < current {
                        doc.before = doc.before.saturating_add(1);
                    } else {
                        doc.after = doc.after.saturating_add(1);
                    }
                    continue;
                }
                let entry_url = if index == current {
                    doc.index = doc.entries.len();
                    url.clone()
                } else {
                    entry.url.clone()
                };
                doc.next_key = doc.next_key.max(entry.key.wrapping_add(1));
                doc.entries.push(HistoryEntry {
                    key: entry.key,
                    url: entry_url,
                    state: entry
                        .state
                        .as_deref()
                        .and_then(SerializedValue::from_wire_json)
                        .unwrap_or_else(SerializedValue::null),
                    manual_scroll: entry.manual_scroll,
                });
            }
        }
        if doc.entries.is_empty() {
            doc.next_key = 1;
            doc.entries.push(HistoryEntry {
                key: 0,
                url,
                state: SerializedValue::null(),
                manual_scroll: false,
            });
        }
        doc
    }

    fn current(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.index)
    }

    /// Add an entry after the current one and move to it. The oldest entry goes at the limit.
    fn push(&mut self, url: String, state: SerializedValue, max_entries: usize) -> u32 {
        let manual_scroll = self.current().is_some_and(|entry| entry.manual_scroll);
        self.entries.truncate(self.index.saturating_add(1));
        self.after = 0;
        if self.entries.len() >= max_entries.max(1) {
            self.entries.remove(0);
            self.before = self.before.saturating_add(1);
        }
        let key = self.next_key;
        self.next_key = self.next_key.wrapping_add(1);
        self.entries.push(HistoryEntry {
            key,
            url,
            state,
            manual_scroll,
        });
        self.index = self.entries.len() - 1;
        key
    }
}

/// Bounded per-document history stacks stored inside [`Vm`] host state.
#[derive(Default)]
pub(crate) struct HistoryStore {
    by_doc: HashMap<Option<u32>, DocHistory>,
}

/// Drop per-document history state for removed child iframe `doc_id`.
pub(crate) fn evict_doc_history(vm: &mut Vm, doc_id: u32) {
    if let Some(store) = get_vm_data_mut::<HistoryStore>(vm) {
        store.by_doc.remove(&Some(doc_id));
    }
}

/// Install `window.history` and global `history` onto `vm` and `window_obj`.
pub(crate) fn install_history_api(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    crate::js::ecmar_rt::init_vm_data(vm, HistoryStore::default());

    let history_obj = alloc_object(vm)?;
    define_accessor(
        vm,
        history_obj,
        "length",
        Some(Box::new(history_get_length)),
        None,
    )?;
    define_accessor(
        vm,
        history_obj,
        "state",
        Some(Box::new(history_get_state)),
        None,
    )?;
    define_accessor(
        vm,
        history_obj,
        "scrollRestoration",
        Some(Box::new(history_get_scroll_restoration)),
        Some(Box::new(history_set_scroll_restoration)),
    )?;
    define_method(vm, history_obj, "pushState", Box::new(history_push_state))?;
    define_method(
        vm,
        history_obj,
        "replaceState",
        Box::new(history_replace_state),
    )?;
    define_method(vm, history_obj, "back", Box::new(history_back))?;
    define_method(vm, history_obj, "forward", Box::new(history_forward))?;
    define_method(vm, history_obj, "go", Box::new(history_go))?;

    let val = JsValue::from_handle(history_obj);
    set_prop(vm, window_obj, "history", val)?;
    vm.set_global("history", val);
    Ok(())
}

fn store_mut(vm: &mut Vm) -> EcmaResult<&mut HistoryStore> {
    get_vm_data_mut::<HistoryStore>(vm).ok_or_else(|| type_error("history store not initialized"))
}

/// Return the document of the running script, with at least one entry in its history.
fn ensure_seeded(vm: &mut Vm) -> EcmaResult<Option<u32>> {
    let doc_id = with_bridge(vm, |state| state.active_doc)?;
    let is_seeded = store_mut(vm)?
        .by_doc
        .get(&doc_id)
        .is_some_and(|doc| !doc.entries.is_empty());
    if is_seeded {
        return Ok(doc_id);
    }
    let is_page = is_page(vm)?;
    let (url, context) = with_bridge(vm, |state| {
        (
            state
                .document_base_url_for(state.active_doc)
                .unwrap_or("/")
                .to_owned(),
            is_page
                .then(|| WireHistoryContext::from((*state.frame_tree.history_context()).clone())),
        )
    })?;
    let doc = DocHistory::seeded(url, context.as_ref());
    store_mut(vm)?.by_doc.insert(doc_id, doc);
    Ok(doc_id)
}

/// Queue `step` for the host when the document of the tab made it.
fn send_step(vm: &Vm, step: WireHistoryStep) -> EcmaResult<()> {
    if !is_page(vm)? {
        return Ok(());
    }
    with_bridge(vm, |st| {
        let queue = &mut st.outbound_agent_messages;
        if let WireHistoryStep::Replace { key, .. } = &step
            && let Some(CrossAgentMessage::Window(WireWindowMessage::History(last))) =
                queue.last_mut()
            && let WireHistoryStep::Replace { key: last_key, .. } = last
            && last_key == key
        {
            *last = step;
            return;
        }
        let is_push = |message: &CrossAgentMessage| {
            matches!(
                message,
                CrossAgentMessage::Window(WireWindowMessage::History(WireHistoryStep::Push { .. }))
            )
        };
        // The host drops its oldest entries too, so a script that adds many loses nothing more.
        if queue.len() >= MAX_WAITING_STEPS
            && queue.iter().filter(|m| is_push(m)).count() >= MAX_WAITING_STEPS
            && let Some(oldest) = queue.iter().position(is_push)
        {
            queue.remove(oldest);
        }
        queue.push(CrossAgentMessage::Window(WireWindowMessage::History(step)));
    })
}

/// Return `state` for the host, or `None` when it is `null` or too large.
fn kept_state(state: &SerializedValue) -> Option<String> {
    if state.byte_len() > MAX_KEPT_STATE_BYTES {
        return None;
    }
    let json = state.to_wire_json();
    (json.len() <= MAX_KEPT_STATE_BYTES).then_some(json)
}

/// Add an entry, or change the current one when `replace` is `true`.
fn store_entry(
    vm: &mut Vm,
    doc_id: Option<u32>,
    url: String,
    state: SerializedValue,
    replace: bool,
) -> EcmaResult<()> {
    let max_entries = with_bridge(vm, |st| st.limits.max_history_entries)?;
    let kept = if is_page(vm)? {
        kept_state(&state)
    } else {
        None
    };
    let doc = store_mut(vm)?.by_doc.entry(doc_id).or_default();
    let index = doc.index;
    let step = match doc.entries.get_mut(index).filter(|_| replace) {
        Some(entry) => {
            entry.url.clone_from(&url);
            entry.state = state;
            WireHistoryStep::Replace {
                url,
                key: entry.key,
                state: kept,
            }
        }
        None => WireHistoryStep::Push {
            key: doc.push(url.clone(), state, max_entries),
            url,
            state: kept,
        },
    };
    send_step(vm, step)
}

/// Move the document to `url`, which differs only in the fragment. Return `false` when it cannot.
pub(crate) fn move_to_fragment(vm: &mut Vm, url: &str, replace: bool) -> EcmaResult<bool> {
    let doc_id = ensure_seeded(vm)?;
    if !update_document_url(vm, url.to_owned())? {
        return Ok(false);
    }
    store_entry(vm, doc_id, url.to_owned(), SerializedValue::null(), replace)?;
    Ok(true)
}

/// Fire `popstate` with the state of the current entry at the window of `doc_id`.
pub(crate) fn fire_popstate(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<()> {
    let state = history_get_state(vm, js_undef(), &[])?;
    crate::js::window_events::fire_at_window(
        vm,
        doc_id,
        "PopStateEvent",
        "popstate",
        false,
        &[("state", state)],
    )?;
    Ok(())
}

fn history_get_length(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let max_entries = with_bridge(vm, |st| st.limits.max_history_entries)?;
    let len = store_mut(vm)?.by_doc.get(&doc_id).map_or(0, |doc| {
        doc.before
            .saturating_add(doc.entries.len())
            .saturating_add(doc.after)
            .min(max_entries.max(doc.entries.len()))
    });
    Ok(js_num(len as f64))
}

fn history_get_scroll_restoration(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let is_manual = get_vm_data::<HistoryStore>(vm)
        .and_then(|store| store.by_doc.get(&doc_id)?.current())
        .is_some_and(|entry| entry.manual_scroll);
    js_str(vm, if is_manual { "manual" } else { "auto" })
}

fn history_set_scroll_restoration(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let manual_scroll = match arg_str(vm, args, 0).as_str() {
        "manual" => true,
        "auto" => false,
        _ => return Ok(js_undef()),
    };
    let changed = store_mut(vm)?.by_doc.get_mut(&doc_id).and_then(|doc| {
        let entry = doc.entries.get_mut(doc.index)?;
        let before = std::mem::replace(&mut entry.manual_scroll, manual_scroll);
        (before != manual_scroll).then_some(entry.key)
    });
    if let Some(key) = changed {
        let manual = manual_scroll;
        send_step(vm, WireHistoryStep::ScrollMode { key, manual })?;
    }
    Ok(js_undef())
}

fn history_get_state(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let serialized = {
        store_mut(vm)?
            .by_doc
            .get(&doc_id)
            .and_then(DocHistory::current)
            .map_or_else(SerializedValue::null, |entry| entry.state.clone())
    };
    deserialize_value(vm, &serialized)
}

fn is_same_origin(a: &Url, b: &Url) -> bool {
    matches!(a.scheme(), "http" | "https")
        && a.scheme() == b.scheme()
        && a.username() == b.username()
        && a.password() == b.password()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn resolve_same_origin_url(
    vm: &mut Vm,
    raw_url: &str,
    base_url: Option<&str>,
) -> EcmaResult<String> {
    check_string_limit(raw_url, MAX_HISTORY_URL_BYTES, "history URL")?;
    let trimmed = raw_url.trim_matches(|ch: char| ch.is_ascii_control() || ch == ' ');
    if trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\/")
    {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "protocol-relative history URL rejected",
        ));
    }
    if let Ok(parsed) = Url::parse(trimmed) {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "unsupported scheme in history URL",
            ));
        }
        let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) else {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin absolute history URL rejected",
            ));
        };
        if !is_same_origin(&parsed, &base_parsed) {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin absolute history URL rejected",
            ));
        }
        let resolved = parsed.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains("://") {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "invalid absolute history URL rejected",
        ));
    }
    if let Some(base_parsed) = base_url.and_then(|b| Url::parse(b).ok()) {
        let joined = base_parsed.join(trimmed).map_err(|_| {
            throw_dom_exception(vm, "SecurityError", "invalid relative history URL")
        })?;
        if !is_same_origin(&joined, &base_parsed) {
            return Err(throw_dom_exception(
                vm,
                "SecurityError",
                "cross-origin history URL rejected",
            ));
        }
        let resolved = joined.to_string();
        check_string_limit(&resolved, MAX_HISTORY_URL_BYTES, "history URL")?;
        return Ok(resolved);
    }
    if trimmed.contains(':') || trimmed.contains('\\') {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "unsupported history URL syntax rejected",
        ));
    }
    Ok(trimmed.to_owned())
}

fn update_history_entry(vm: &mut Vm, args: &[JsValue], replace: bool) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    let state = serialize_for_transfer(vm, arg(args, 0), js_undef())?;
    let (base_url, max_bytes) = with_bridge(vm, |st| {
        (
            st.document_base_url_for(st.active_doc).map(str::to_owned),
            st.limits.max_string_bytes,
        )
    })?;
    if state.byte_len() > max_bytes {
        return Err(range_error("history state size limit exceeded"));
    }
    let fallback_url = base_url.unwrap_or_else(|| "/".to_owned());
    let url_arg = arg(args, 2);
    let resolved = if !url_arg.is_nullish() {
        let raw_url = arg_str(vm, args, 2);
        if raw_url.is_empty() {
            fallback_url
        } else {
            resolve_same_origin_url(vm, &raw_url, Some(fallback_url.as_str()))?
        }
    } else {
        fallback_url
    };

    if !update_document_url(vm, resolved.clone())? {
        return Err(throw_dom_exception(
            vm,
            "SecurityError",
            "cross-origin history URL rejected",
        ));
    }
    with_bridge(vm, |state| {
        if replace {
            if let Some(last) = state.history_entries.last_mut() {
                *last = resolved.clone();
            } else if state.history_entries.len() < state.limits.max_history_entries {
                state.history_entries.push(resolved.clone());
            }
        } else if state.history_entries.len() < state.limits.max_history_entries {
            state.history_entries.push(resolved.clone());
        }
    })?;
    store_entry(vm, doc_id, resolved, state, replace)?;
    Ok(js_undef())
}

fn navigate_history_delta(vm: &mut Vm, delta: i32) -> EcmaResult<JsValue> {
    let doc_id = ensure_seeded(vm)?;
    if delta == 0 {
        return crate::js::location::location_reload(vm, js_undef(), &[]);
    }
    let index = store_mut(vm)?.by_doc.get(&doc_id).and_then(|doc| {
        let index = doc.index.checked_add_signed(isize::try_from(delta).ok()?)?;
        (index < doc.entries.len()).then_some(index)
    });
    match index {
        Some(index) => select_entry(vm, doc_id, index)?,
        // The entry belongs to another document, so the host has to load it.
        None => send_step(vm, WireHistoryStep::Go { delta })?,
    }
    Ok(js_undef())
}

/// Move the page to the entry that the host calls `key`.
pub(crate) fn traverse_to_key(vm: &mut Vm, key: u32) -> EcmaResult<()> {
    let doc_id = ensure_seeded(vm)?;
    let index = store_mut(vm)?
        .by_doc
        .get(&doc_id)
        .and_then(|doc| doc.entries.iter().position(|entry| entry.key == key));
    match index {
        Some(index) => select_entry(vm, doc_id, index),
        None => Ok(()),
    }
}

/// Move `doc_id` to its entry `index`, then fire `popstate` and `hashchange`.
fn select_entry(vm: &mut Vm, doc_id: Option<u32>, index: usize) -> EcmaResult<()> {
    let old_url = crate::js::location::current_url_string(vm)?;
    let Some(doc) = store_mut(vm)?.by_doc.get_mut(&doc_id) else {
        return Ok(());
    };
    let Some(entry) = doc.entries.get(index) else {
        return Ok(());
    };
    let (key, url, manual_scroll) = (entry.key, entry.url.clone(), entry.manual_scroll);
    doc.index = index;
    let _ = update_document_url(vm, url.clone())?;
    send_step(
        vm,
        WireHistoryStep::Select {
            key,
            restore_scroll: !manual_scroll,
        },
    )?;
    fire_popstate(vm, doc_id)?;
    if is_hash_only_change(&old_url, &url) {
        dispatch_hashchange(vm, doc_id, &old_url, &url);
    }
    Ok(())
}

fn history_push_state(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_history_entry(vm, args, false)
}

fn history_replace_state(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_history_entry(vm, args, true)
}

fn history_back(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    navigate_history_delta(vm, -1)
}

fn history_forward(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    navigate_history_delta(vm, 1)
}

fn history_go(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = arg(args, 0);
    let raw = if val.is_undefined() {
        0.0
    } else {
        vm.to_number(val)
    };
    if !raw.is_finite() {
        return Ok(js_undef());
    }
    let delta = raw.trunc().clamp(-1024.0, 1024.0) as i32;
    navigate_history_delta(vm, delta)
}
