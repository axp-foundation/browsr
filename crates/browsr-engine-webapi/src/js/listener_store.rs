//! Event listeners of windows, documents, and nodes.
//!
//! A node object holds the callbacks of its listeners, so a node and a listener that refers to it
//! go away together. The callbacks of windows and documents live as long as their document.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_index::FxHashMap;
use crate::js::dom_node_budget::reclaim_dead_detached_dom_nodes;
use crate::js::ecmar_cache::{WrapperCacheKey, get_cached_wrapper};
use crate::js::ecmar_rt::{
    arg, get_vm_data, get_vm_data_mut, js_undef, pin_internal_gc_root, range_error, type_error,
};
use crate::js::ecmar_tree_group_store::ElementWrapperData;
use crate::js::element::{ElementHandle, unwrap_proxy_target};
use crate::js::events::{
    is_default_passive_dom_target, is_default_passive_event, is_valid_listener,
    parse_listener_options, parse_listener_options_full,
};
use crate::js::events_dispatch::{current_handler, event_on_prop};
use crate::js::web_apis::{arg_str_cow, string_args};

fn key_of(handle: &ElementHandle) -> WrapperCacheKey {
    (handle.doc_id, handle.slot, handle.generation)
}

/// One registered listener.
#[derive(Clone)]
pub(crate) struct ListenerEntry {
    pub(super) id: u64,
    pub(super) event_type: String,
    pub(super) capture: bool,
    pub(super) once: bool,
    pub(super) passive: bool,
    /// The target had an `on<event>` handler already, and that one runs first.
    pub(super) is_after_handler: bool,
    pub(super) callback: JsValue,
    /// The object of the node holds the callback. Without that object the entry is dead.
    on_node: bool,
}

/// Callbacks of windows and documents.
#[derive(Default)]
struct DocumentCallbacks {
    by_id: FxHashMap<u64, JsValue>,
}

impl HostData for DocumentCallbacks {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &callback in self.by_id.values() {
            visitor(callback);
        }
    }
}

/// All listeners of a page.
#[derive(Default)]
pub(crate) struct ListenerStore {
    last_id: u64,
    by_target: FxHashMap<WrapperCacheKey, Vec<ListenerEntry>>,
    id_to_target: FxHashMap<u64, WrapperCacheKey>,
    pub(super) capture_count: usize,
    document_callbacks: Option<Handle>,
}

impl ListenerStore {
    fn take(&mut self, id: u64) -> Option<(WrapperCacheKey, ListenerEntry)> {
        let key = self.id_to_target.remove(&id)?;
        let list = self.by_target.get_mut(&key)?;
        let entry = list.remove(list.iter().position(|entry| entry.id == id)?);
        if list.is_empty() {
            self.by_target.remove(&key);
        }
        self.capture_count -= usize::from(entry.capture);
        Some((key, entry))
    }

    /// Forget the listeners of the target at `key`.
    fn drop_target(&mut self, key: WrapperCacheKey) {
        for entry in self.by_target.remove(&key).unwrap_or_default() {
            self.id_to_target.remove(&entry.id);
            self.capture_count -= usize::from(entry.capture);
        }
    }

    /// Forget the listeners of every target that `is_gone`. Return their numbers.
    fn drop_targets(&mut self, is_gone: impl Fn(&WrapperCacheKey) -> bool) -> Vec<u64> {
        let mut dropped = Vec::new();
        let mut captures = 0;
        self.by_target.retain(|key, list| {
            if !is_gone(key) {
                return true;
            }
            captures += list.iter().filter(|entry| entry.capture).count();
            dropped.extend(list.iter().map(|entry| entry.id));
            false
        });
        for id in &dropped {
            self.id_to_target.remove(id);
        }
        self.capture_count -= captures;
        dropped
    }
}

/// The object that holds the callbacks of the node at `key`, if script has one.
fn node_object(vm: &Vm, key: WrapperCacheKey) -> Option<Handle> {
    let target = unwrap_proxy_target(vm, get_cached_wrapper(vm, key)?);
    let data = vm.host_data::<ElementWrapperData>(target)?;
    (key_of(&data.handle) == key).then_some(target)
}

/// `true` when the object of the node at `key` died, and the callbacks with it.
fn is_dead(vm: &Vm, key: WrapperCacheKey, list: &[ListenerEntry]) -> bool {
    // All callbacks of a node die together.
    let Some(entry) = list.iter().rfind(|entry| entry.on_node) else {
        return false;
    };
    !node_object(vm, key)
        .and_then(|object| vm.host_data::<ElementWrapperData>(object))
        .is_some_and(|data| data.listeners.iter().any(|(id, _)| *id == entry.id))
}

/// Listeners of `handle`, in the order of registration.
pub(super) fn listeners_at<'a>(vm: &'a Vm, handle: &ElementHandle) -> &'a [ListenerEntry] {
    let key = key_of(handle);
    let list = get_vm_data::<ListenerStore>(vm).and_then(|store| store.by_target.get(&key));
    match list {
        Some(list) if !is_dead(vm, key, list) => list,
        _ => &[],
    }
}

/// Forget the listeners of nodes that are gone.
pub(super) fn drop_dead_listeners(vm: &mut Vm) {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return;
    };
    let dead: std::collections::HashSet<WrapperCacheKey> = store
        .by_target
        .iter()
        .filter(|(key, list)| is_dead(vm, **key, list))
        .map(|(key, _)| *key)
        .collect();
    if !dead.is_empty()
        && let Some(store) = get_vm_data_mut::<ListenerStore>(vm)
    {
        let _ = store.drop_targets(|key| dead.contains(key));
    }
}

fn document_callbacks(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ListenerStore>(vm).and_then(|s| s.document_callbacks) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(DocumentCallbacks::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        store.document_callbacks = Some(holder);
    }
    Ok(holder)
}

fn document_callbacks_mut(vm: &mut Vm) -> Option<&mut DocumentCallbacks> {
    let root = get_vm_data::<ListenerStore>(vm)?.document_callbacks?;
    vm.host_data_mut::<DocumentCallbacks>(root)
}

/// Remove the listeners of the document `doc_id` of an `<iframe>`, with its window and nodes.
pub(crate) fn remove_doc_listeners(vm: &mut Vm, doc_id: u32) {
    let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
        return;
    };
    let dropped = store.drop_targets(|key| key.0 == Some(doc_id));
    if let Some(callbacks) = document_callbacks_mut(vm) {
        for id in dropped {
            callbacks.by_id.remove(&id);
        }
    }
}

/// Fail when the page has too many listeners, also without those of dead nodes.
fn check_room(vm: &mut Vm, limit: usize) -> EcmaResult<()> {
    let is_full = |vm: &Vm| {
        get_vm_data::<ListenerStore>(vm).is_some_and(|store| store.id_to_target.len() >= limit)
    };
    if !is_full(vm) {
        return Ok(());
    }
    let _ = vm.collect_garbage();
    let _ = reclaim_dead_detached_dom_nodes(vm);
    drop_dead_listeners(vm);
    if is_full(vm) {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    Ok(())
}

/// Register a DOM event listener on a resolved `ElementHandle` (including `Document`).
pub(crate) fn add_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (max_string, max_total, max_per_target) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    let args = &string_args(vm, args, &[0])?;
    let event_type = arg_str_cow(vm, args, 0);
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let event_type = event_type.into_owned();
    let (capture, once, passive) = parse_listener_options_full(vm, arg(args, 2));
    let passive = passive.unwrap_or_else(|| {
        is_default_passive_event(&event_type) && is_default_passive_dom_target(vm, &handle)
    });
    let is_after_handler = current_handler(vm, &handle, &event_on_prop(&event_type))
        .0
        .is_some();
    let key = key_of(&handle);
    let present = listeners_at(vm, &handle);
    if present
        .iter()
        .any(|e| e.event_type == event_type && e.capture == capture && e.callback == callback)
    {
        return Ok(js_undef());
    }
    if present.len() >= max_per_target {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    let has_none = present.is_empty();
    check_room(vm, max_total)?;
    let holder = node_object(vm, key);
    let root = match holder {
        Some(object) => object,
        None => document_callbacks(vm)?,
    };
    let store =
        get_vm_data_mut::<ListenerStore>(vm).ok_or_else(|| type_error("listener store missing"))?;
    if has_none {
        // Only entries of an object that died are left here.
        store.drop_target(key);
    }
    let id = store.last_id.wrapping_add(1);
    store.last_id = id;
    store.id_to_target.insert(id, key);
    store.capture_count += usize::from(capture);
    store.by_target.entry(key).or_default().push(ListenerEntry {
        id,
        event_type,
        capture,
        once,
        passive,
        is_after_handler,
        callback,
        on_node: holder.is_some(),
    });
    if holder.is_none() {
        if let Some(callbacks) = vm.host_data_mut::<DocumentCallbacks>(root) {
            callbacks.by_id.insert(id, callback);
        }
    } else if let Some(data) = vm.host_data_mut::<ElementWrapperData>(root) {
        data.listeners.push((id, callback));
    }
    Ok(js_undef())
}

/// Remove a DOM event listener registered on a resolved `ElementHandle` (including `Document`).
pub(crate) fn remove_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    let event_type = arg_str_cow(vm, args, 0);
    let found = listeners_at(vm, &handle)
        .iter()
        .find(|entry| {
            entry.event_type == event_type.as_ref()
                && entry.capture == capture
                && entry.callback == callback
        })
        .map(|entry| entry.id);
    if let Some(id) = found {
        remove_listener_by_id(id, vm);
    }
    Ok(js_undef())
}

pub(super) fn remove_listener_by_id(id: u64, vm: &mut Vm) {
    let taken = get_vm_data_mut::<ListenerStore>(vm).and_then(|store| store.take(id));
    let Some((key, entry)) = taken else {
        return;
    };
    if !entry.on_node {
        if let Some(callbacks) = document_callbacks_mut(vm) {
            callbacks.by_id.remove(&id);
        }
    } else if let Some(object) = node_object(vm, key)
        && let Some(data) = vm.host_data_mut::<ElementWrapperData>(object)
    {
        data.listeners.retain(|(other, _)| *other != id);
    }
}

/// Move the listeners of a node to its new place in another document.
///
/// `object` has the wrapper data of the new place already.
pub(crate) fn move_listeners(
    vm: &mut Vm,
    from: &ElementHandle,
    to: &ElementHandle,
    object: Handle,
) {
    let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
        return;
    };
    let Some(list) = store.by_target.remove(&key_of(from)) else {
        return;
    };
    for entry in &list {
        store.id_to_target.insert(entry.id, key_of(to));
    }
    let callbacks: Vec<_> = list
        .iter()
        .map(|entry| (entry.id, entry.callback))
        .collect();
    store.by_target.insert(key_of(to), list);
    if let Some(data) = vm.host_data_mut::<ElementWrapperData>(object) {
        data.listeners = callbacks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::media_playback_tests::Page;

    fn count(page: &Page) -> usize {
        get_vm_data::<ListenerStore>(page.vm()).map_or(0, |store| store.id_to_target.len())
    }

    #[test]
    fn a_removed_node_goes_away_with_a_listener_that_refers_to_it() {
        let mut page = Page::new("");
        let own = count(&page);
        page.eval(
            r#"
            var hits = 0;
            for (let i = 0; i < 50; i++) {
                const box = document.createElement('div');
                box.innerHTML = '<b><i></i></b>';
                const inner = box.querySelector('i');
                inner.addEventListener('ping', () => { hits++; box.title = 'x'; });
                box.addEventListener('ping', () => { hits++; inner.title = 'x'; }, true);
                document.body.append(box);
                inner.dispatchEvent(new Event('ping'));
                box.remove();
            }
            "#,
        );
        assert_eq!(
            (page.eval("hits"), count(&page)),
            ("100".to_owned(), own + 100)
        );
        let before = page.node_count();
        page.collect_garbage();
        assert_eq!(count(&page), own);
        assert!(page.node_count() <= before - 150);
    }

    #[test]
    fn listeners_of_dead_nodes_do_not_fill_the_page() {
        let mut page = Page::new("");
        // The limit of this page is 1,024 listeners.
        page.eval(
            r#"
            for (let i = 0; i < 3000; i++) {
                const node = document.createElement('b');
                node.addEventListener('ping', () => node.title);
            }
            "#,
        );
        assert!(count(&page) <= 1_024);
    }

    #[test]
    fn a_node_that_script_can_reach_keeps_its_listeners() {
        let mut page = Page::new("<p id=p></p>");
        page.eval(
            r#"
            var hits = [];
            (() => {
                const outer = document.createElement('div');
                const inner = outer.appendChild(document.createElement('i'));
                inner.addEventListener('ping', () => hits.push('inner'));
                outer.addEventListener('ping', () => hits.push('outer'));
                window.kept = inner;
                const shadow = p.attachShadow({ mode: 'open' });
                shadow.addEventListener('ping', () => hits.push('shadow'));
                p.addEventListener('ping', () => hits.push('p'), { once: true });
                document.addEventListener('ping', () => hits.push('document'));
                window.addEventListener('ping', () => hits.push('window'));
            })();
            "#,
        );
        page.collect_garbage();
        page.collect_garbage();
        page.eval(
            r#"
            const ping = () => new Event('ping', { bubbles: true, composed: true });
            kept.dispatchEvent(ping());
            p.shadowRoot.dispatchEvent(ping());
            p.dispatchEvent(ping());
            "#,
        );
        assert_eq!(
            page.eval("hits.join()"),
            "inner,outer,shadow,p,document,window,document,window"
        );
    }

    #[test]
    fn a_loading_image_without_a_reference_gets_its_event() {
        let mut page = Page::new("");
        page.eval(
            r#"
            var log = [];
            (() => {
                const image = new Image();
                image.addEventListener('load', () => log.push('listener'));
                image.onload = () => log.push('handler');
                image.src = 'picture.png';
            })();
            "#,
        );
        page.collect_garbage();
        let image = page.last_node("img").expect("the image is alive");
        page.collect_garbage();
        page.send_event(&image, "load");
        assert_eq!(page.eval("log.join()"), "listener,handler");
        page.collect_garbage();
        assert!(page.last_node("img").is_none());
    }

    #[test]
    fn an_adopted_node_keeps_its_listeners() {
        let mut page = Page::new("");
        page.eval(
            r#"
            var hits = 0;
            const frame = document.createElement('iframe');
            document.body.append(frame);
            const node = frame.contentDocument.createElement('b');
            const count = () => hits++;
            node.addEventListener('ping', count);
            document.body.append(node);
            node.dispatchEvent(new Event('ping'));
            node.removeEventListener('ping', count);
            node.dispatchEvent(new Event('ping'));
            "#,
        );
        assert_eq!(page.eval("hits"), "1");
    }
}
