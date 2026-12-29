//! `MutationObserver` with child, attribute, and text records.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom_changes::{ChangeKind, DomChange, NodeId, Watch};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, define_method, define_readonly_prop, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_null, js_str, js_undef,
    pin_internal_gc_root, range_error, set_prop, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{read_doc_dom, with_doc_dom};
use crate::js::observer::is_callable;
use crate::js::uncaught::call_in_realm;

/// Changes that an observer asked for in one `observe` call.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
struct Options {
    subtree: bool,
    children: bool,
    attributes: bool,
    text: bool,
    old_attribute: bool,
    old_text: bool,
    /// Names of the attributes, or all of them for `None`.
    filter: Option<Vec<String>>,
}

/// One change for the callback.
#[derive(Clone, Debug)]
struct Record {
    doc_id: Option<u32>,
    target: NodeId,
    kind: ChangeKind,
    /// The observer asked for the old value.
    has_old: bool,
}

/// Observer that watches at least one node.
pub(crate) struct ObserverEntry {
    id: u64,
    owner_doc_id: Option<u32>,
    callback: JsValue,
    targets: Vec<(ElementHandle, Options)>,
    records: Vec<Record>,
}

/// Active observers of a realm, in the order in which scripts made them.
#[derive(Default)]
pub(crate) struct ObserverStore {
    pub(crate) entries: Vec<ObserverEntry>,
    gc_root: Option<Handle>,
    /// Function that calls the observers in a microtask.
    deliver: Option<Handle>,
    /// The microtask waits to run.
    is_queued: bool,
}

/// `MutationObserver.prototype` of a realm.
#[derive(Clone, Copy)]
struct ObserverProto(Handle);

/// Objects of the active observers. Scripts can drop them while they still watch nodes.
#[derive(Default)]
struct ObserverGcRoots(HashMap<u64, Handle>);

impl HostData for ObserverGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &object in self.0.values() {
            visitor(JsValue::from_handle(object));
        }
    }
}

/// State of one `MutationObserver` object.
#[derive(Clone, Debug)]
struct ObserverHandle {
    id: u64,
    owner_doc_id: Option<u32>,
    callback: JsValue,
}

impl HostData for ObserverHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.callback);
    }
}

/// Register the `MutationObserver` constructor on globals and `window`.
pub(crate) fn install_mutation_observer(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(observer_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "MutationObserver")?;
    define_method(vm, proto, "observe", Box::new(observer_observe))?;
    define_method(vm, proto, "disconnect", Box::new(observer_disconnect))?;
    define_method(vm, proto, "takeRecords", Box::new(observer_take_records))?;
    crate::js::internal_roots::pin_realm_gc_root(vm, proto);
    crate::js::internal_roots::set_realm_state(vm, ObserverProto(proto));
    crate::js::ecmar_rt::init_vm_data(vm, ObserverStore::default());
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "MutationObserver", val)?;
    vm.set_global("MutationObserver", val);
    Ok(())
}

fn observer_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Err(type_error("MutationObserver requires a callable callback"));
    }
    let (id, owner_doc_id) = with_bridge(vm, |state| {
        let next = state.next_observer_id;
        state.next_observer_id = state.next_observer_id.saturating_add(1);
        (next, state.active_doc)
    })?;
    let proto = crate::js::internal_roots::get_realm_state::<ObserverProto>(vm).map(|p| p.0);
    let handle = ObserverHandle {
        id,
        owner_doc_id,
        callback,
    };
    let proto = proto.or_else(|| vm.object_proto());
    install_host_data_object(vm, proto, handle).map(JsValue::from_handle)
}

fn read_observer(vm: &Vm, this: JsValue) -> EcmaResult<ObserverHandle> {
    get_this_data::<ObserverHandle>(vm, this)
        .cloned()
        .ok_or_else(|| type_error("invalid MutationObserver handle"))
}

/// Return the object that keeps the active observers alive.
fn gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ObserverStore>(vm).and_then(|store| store.gc_root) {
        return Ok(root);
    }
    let root = vm.heap.alloc_object(None)?;
    vm.set_host_data(root, Box::new(ObserverGcRoots::default()))?;
    pin_internal_gc_root(vm, root);
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        store.gc_root = Some(root);
    }
    Ok(root)
}

fn read_options(vm: &mut Vm, options: JsValue) -> EcmaResult<Options> {
    let options = options
        .as_handle()
        .ok_or_else(|| type_error("observe requires an options object"))?;
    let mut read = |name: &str| -> EcmaResult<Option<bool>> {
        let value = get_prop(vm, options, name)?;
        Ok((!value.is_undefined()).then(|| vm.is_truthy(value)))
    };
    let subtree = read("subtree")?.unwrap_or(false);
    let children = read("childList")?.unwrap_or(false);
    let attributes = read("attributes")?;
    let text = read("characterData")?;
    let old_attribute = read("attributeOldValue")?;
    let old_text = read("characterDataOldValue")?;
    let filter = get_prop(vm, options, "attributeFilter")?;
    let filter = if filter.is_undefined() {
        None
    } else {
        let list = filter
            .as_handle()
            .ok_or_else(|| type_error("attributeFilter must be a sequence"))?;
        let length = get_prop(vm, list, "length")?;
        let length = vm.to_number(length).clamp(0.0, 4096.0) as usize;
        let mut names = Vec::with_capacity(length);
        for index in 0..length {
            let name = get_prop(vm, list, &index.to_string())?;
            names.push(vm.format_value(name));
        }
        Some(names)
    };
    let options = Options {
        subtree,
        children,
        attributes: attributes.unwrap_or(old_attribute.is_some() || filter.is_some()),
        text: text.unwrap_or(old_text.is_some()),
        old_attribute: old_attribute.unwrap_or(false),
        old_text: old_text.unwrap_or(false),
        filter,
    };
    let message = if !options.children && !options.attributes && !options.text {
        "The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."
    } else if (options.old_attribute || options.filter.is_some()) && !options.attributes {
        "The options object may only set 'attributeOldValue' or 'attributeFilter' when 'attributes' is not false."
    } else if options.old_text && !options.text {
        "The options object may only set 'characterDataOldValue' when 'characterData' is not false."
    } else {
        return Ok(options);
    };
    Err(type_error(&format!(
        "Failed to execute 'observe' on 'MutationObserver': {message}"
    )))
}

fn observer_observe(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let observer = read_observer(vm, this)?;
    let target = require_live_handle(vm, arg(args, 0))?;
    let options = read_options(vm, arg(args, 1))?;
    collect_changes(vm);
    let root = gc_root(vm)?;
    let max_observers = with_bridge(vm, |state| state.limits.max_observers)?;
    let doc_id = target.doc_id;
    let store = get_vm_data_mut::<ObserverStore>(vm)
        .ok_or_else(|| type_error("MutationObserver store not initialized"))?;
    let index = store.entries.iter().position(|e| e.id == observer.id);
    if index.is_none() && store.entries.len() >= max_observers {
        return Err(range_error("maximum MutationObserver instances exceeded"));
    }
    let index = index.unwrap_or_else(|| {
        // The entries stay in the order of the observers.
        let index = store.entries.partition_point(|e| e.id < observer.id);
        let entry = ObserverEntry {
            id: observer.id,
            owner_doc_id: observer.owner_doc_id,
            callback: observer.callback,
            targets: Vec::new(),
            records: Vec::new(),
        };
        store.entries.insert(index, entry);
        index
    });
    if let Some(entry) = store.entries.get_mut(index) {
        match entry.targets.iter_mut().find(|(node, _)| *node == target) {
            Some((_, old)) => *old = options,
            None => entry.targets.push((target, options)),
        }
    }
    if let (Some(roots), Some(object)) =
        (vm.host_data_mut::<ObserverGcRoots>(root), this.as_handle())
    {
        roots.0.insert(observer.id, object);
    }
    watch_doc(vm, doc_id);
    Ok(js_undef())
}

fn observer_disconnect(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_observer(vm, this)?.id;
    collect_changes(vm);
    remove_entries(vm, |entry| entry.id == id);
    Ok(js_undef())
}

fn observer_take_records(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_observer(vm, this)?.id;
    collect_changes(vm);
    let records = get_vm_data_mut::<ObserverStore>(vm)
        .and_then(|store| store.entries.iter_mut().find(|entry| entry.id == id))
        .map(|entry| std::mem::take(&mut entry.records))
        .unwrap_or_default();
    build_records(vm, records)
}

/// Remove the observers of the document `doc_id`, and those that watch only its nodes.
pub(crate) fn remove_doc_mutation_observers(vm: &mut Vm, doc_id: Option<u32>) {
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        for entry in &mut store.entries {
            entry.targets.retain(|(node, _)| node.doc_id != doc_id);
            entry.records.retain(|record| record.doc_id != doc_id);
        }
    }
    remove_entries(vm, |entry| {
        entry.owner_doc_id == doc_id || entry.targets.is_empty()
    });
}

fn remove_entries(vm: &mut Vm, is_removed: impl Fn(&ObserverEntry) -> bool) {
    let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
        return;
    };
    let root = store.gc_root;
    let mut ids = Vec::new();
    let mut docs = Vec::new();
    store.entries.retain(|entry| {
        if !is_removed(entry) {
            return true;
        }
        ids.push(entry.id);
        docs.extend(entry.targets.iter().map(|(node, _)| node.doc_id));
        false
    });
    if let Some(roots) = root.and_then(|root| vm.host_data_mut::<ObserverGcRoots>(root)) {
        for id in ids {
            roots.0.remove(&id);
        }
    }
    docs.sort_unstable();
    docs.dedup();
    for doc_id in docs {
        watch_doc(vm, doc_id);
    }
}

/// Tell the DOM of `doc_id` which nodes the observers watch.
fn watch_doc(vm: &Vm, doc_id: Option<u32>) {
    let watched: Vec<Watch> = get_vm_data::<ObserverStore>(vm)
        .map(|store| {
            let targets = store.entries.iter().flat_map(|entry| &entry.targets);
            targets
                .filter(|(node, _)| node.doc_id == doc_id)
                .map(|(node, options)| Watch {
                    node: (node.slot, node.generation),
                    subtree: options.subtree,
                    children: options.children,
                    attributes: options.attributes,
                    text: options.text,
                })
                .collect()
        })
        .unwrap_or_default();
    let _ = read_doc_dom(vm, doc_id, |state| state.dom.watch_changes(watched));
}

/// Return the record of `change` for an observer with `targets`.
fn record_for(
    targets: &[(ElementHandle, Options)],
    doc_id: Option<u32>,
    change: &DomChange,
) -> Option<Record> {
    let mut wants_old = false;
    let mut is_wanted = false;
    for (node, options) in targets {
        let id = (node.slot, node.generation);
        let is_near = node.doc_id == doc_id
            && change.seen_by.contains(&id)
            && (options.subtree || id == change.target);
        if !is_near {
            continue;
        }
        let (wants, old) = match &change.kind {
            ChangeKind::Children { .. } => (options.children, false),
            ChangeKind::Text { .. } => (options.text, options.old_text),
            ChangeKind::Attribute { name, .. } => {
                let filter = options.filter.as_ref();
                let is_named = filter.is_none_or(|names| names.contains(name));
                (options.attributes && is_named, options.old_attribute)
            }
        };
        is_wanted |= wants;
        wants_old |= wants && old;
    }
    is_wanted.then(|| Record {
        doc_id,
        target: change.target,
        kind: change.kind.clone(),
        has_old: wants_old,
    })
}

/// Move the changes of all watched documents to the observers.
fn collect_changes(vm: &mut Vm) {
    let mut docs: Vec<Option<u32>> = get_vm_data::<ObserverStore>(vm)
        .map(|store| {
            let targets = store.entries.iter().flat_map(|entry| &entry.targets);
            targets.map(|(node, _)| node.doc_id).collect()
        })
        .unwrap_or_default();
    if docs.is_empty() {
        return;
    }
    docs.sort_unstable();
    docs.dedup();
    let max_records = with_bridge(vm, |state| state.limits.max_mutation_records).unwrap_or(0);
    for doc_id in docs {
        let Ok(changes) = with_doc_dom(vm, doc_id, |state| state.dom.take_changes()) else {
            continue;
        };
        let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
            return;
        };
        for entry in &mut store.entries {
            let room = max_records.saturating_sub(entry.records.len());
            let records = changes
                .iter()
                .filter_map(|change| record_for(&entry.targets, doc_id, change));
            entry.records.extend(records.take(room));
        }
    }
}

/// Return the script object of `node`, or `null` when the node is gone.
fn node_value(vm: &mut Vm, doc_id: Option<u32>, node: Option<NodeId>) -> EcmaResult<JsValue> {
    let Some((slot, generation)) = node else {
        return Ok(js_null());
    };
    let is_live = with_doc_dom(vm, doc_id, |state| {
        state.dom.get_checked(slot, generation).is_some()
    })?;
    if !is_live {
        return Ok(js_null());
    }
    let handle = ElementHandle {
        slot,
        generation,
        doc_id,
    };
    let object = JsValue::from_handle(make_element_object(handle, vm)?);
    push_gc_root(vm, object);
    Ok(object)
}

fn node_array(vm: &mut Vm, doc_id: Option<u32>, nodes: Vec<NodeId>) -> EcmaResult<JsValue> {
    let mut values = Vec::with_capacity(nodes.len());
    for node in nodes {
        let value = node_value(vm, doc_id, Some(node))?;
        if !value.is_nullish() {
            values.push(value);
        }
    }
    let array = JsValue::from_handle(alloc_array(vm, values)?);
    push_gc_root(vm, array);
    Ok(array)
}

fn build_record(vm: &mut Vm, record: Record) -> EcmaResult<JsValue> {
    let doc_id = record.doc_id;
    let object = alloc_object(vm)?;
    push_gc_root(vm, JsValue::from_handle(object));
    crate::js::idl_core_ctors::set_instance_proto(vm, object, "MutationRecord");
    let (record_type, name, old) = match &record.kind {
        ChangeKind::Children { .. } => ("childList", None, None),
        ChangeKind::Attribute { name, old } => ("attributes", Some(name.clone()), old.clone()),
        ChangeKind::Text { old } => ("characterData", None, Some(old.clone())),
    };
    let old = old.filter(|_| record.has_old);
    let (added, removed, previous, next) = match record.kind {
        ChangeKind::Children {
            added,
            removed,
            previous,
            next,
        } => (added, removed, previous, next),
        _ => (Vec::new(), Vec::new(), None, None),
    };
    let string = |vm: &mut Vm, text: Option<String>| match text {
        Some(text) => js_str(vm, &text),
        None => Ok(js_null()),
    };
    let fields = [
        ("type", js_str(vm, record_type)?),
        ("target", node_value(vm, doc_id, Some(record.target))?),
        ("addedNodes", node_array(vm, doc_id, added)?),
        ("removedNodes", node_array(vm, doc_id, removed)?),
        ("previousSibling", node_value(vm, doc_id, previous)?),
        ("nextSibling", node_value(vm, doc_id, next)?),
        ("attributeName", string(vm, name)?),
        ("attributeNamespace", js_null()),
        ("oldValue", string(vm, old)?),
    ];
    for (name, value) in fields {
        define_readonly_prop(vm, object, name, value)?;
    }
    Ok(JsValue::from_handle(object))
}

fn build_records(vm: &mut Vm, records: Vec<Record>) -> EcmaResult<JsValue> {
    let mark = save_gc_roots(vm);
    let array = (|| {
        let mut items = Vec::with_capacity(records.len());
        for record in records {
            items.push(build_record(vm, record)?);
        }
        alloc_array(vm, items).map(JsValue::from_handle)
    })();
    restore_gc_roots(vm, mark);
    array
}

/// Tell the observers and the custom elements when the DOM of `doc_id` has new changes.
pub(crate) fn report_changes(vm: &mut Vm, doc_id: Option<u32>) {
    if crate::js::dom_constructors::has_waiting_reactions(vm, doc_id) {
        crate::js::dom_constructors::note_reactions(vm, doc_id);
    }
    let is_empty = |store: &ObserverStore| store.entries.is_empty() || store.is_queued;
    if get_vm_data::<ObserverStore>(vm).is_none_or(is_empty) {
        return;
    }
    if read_doc_dom(vm, doc_id, |state| state.dom.has_new_changes()).unwrap_or(false) {
        queue_delivery(vm);
    }
}

/// Queue the microtask that calls the observers, unless it waits already.
pub(crate) fn queue_delivery(vm: &mut Vm) {
    let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
        return;
    };
    if store.is_queued || store.entries.is_empty() {
        return;
    }
    let known = store.deliver;
    let Some(deliver) = known.or_else(|| {
        let function = vm.alloc_host_method(Box::new(deliver_records)).ok()?;
        let function = function.as_handle()?;
        pin_internal_gc_root(vm, function);
        Some(function)
    }) else {
        return;
    };
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        store.deliver = Some(deliver);
        store.is_queued = true;
    }
    vm.enqueue_microtask(JsValue::from_handle(deliver));
}

fn deliver_records(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    // Observers can run other microtasks, and those can change the DOM again.
    if let Some(store) = get_vm_data_mut::<ObserverStore>(vm) {
        store.is_queued = false;
    }
    // The end of the task reports the records that this microtask leaves.
    let _ = drain_mutation_observers(vm, None);
    Ok(js_undef())
}

/// Call the observers that have records, up to `max_observer_drains` times.
pub(crate) fn drain_mutation_observers(
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let script_error = |err: ecmar::EcmaError| CoreEngineError::Script(err.to_string());
    let max_drains =
        with_bridge(vm, |state| state.limits.max_observer_drains).map_err(script_error)?;
    for _ in 0..max_drains {
        if let Some(watchdog) = watchdog {
            watchdog.check()?;
        }
        collect_changes(vm);
        let Some(store) = get_vm_data_mut::<ObserverStore>(vm) else {
            return Ok(());
        };
        let root = store.gc_root;
        let Some(entry) = store.entries.iter_mut().find(|e| !e.records.is_empty()) else {
            return Ok(());
        };
        let records = std::mem::take(&mut entry.records);
        let (id, owner_doc_id, callback) = (entry.id, entry.owner_doc_id, entry.callback);
        let observer = root
            .and_then(|root| vm.host_data::<ObserverGcRoots>(root)?.0.get(&id).copied())
            .map_or_else(js_undef, JsValue::from_handle);
        let mark = save_gc_roots(vm);
        push_gc_root(vm, observer);
        let result = build_records(vm, records).and_then(|records| {
            push_gc_root(vm, records);
            call_in_realm(vm, owner_doc_id, callback, observer, &[records, observer])
        });
        restore_gc_roots(vm, mark);
        result.map_err(script_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    /// Run `script`. Return the text that it writes to `out`.
    fn run(body: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(&format!("<body>{body}<p id=log></p></body>"));
        let cache = crate::js::FetchCacheMap::default();
        let show =
            "const name = n => !n ? '-' : n.nodeType === 3 ? `'${n.data}'` : n.id || n.localName;
            const show = r => r.type + ' ' + name(r.target) + (r.type === 'childList'
              ? ' +' + r.addedNodes.map(name) + ' -' + r.removedNodes.map(name)
                + ' ' + name(r.previousSibling) + '|' + name(r.nextSibling)
              : ' ' + r.attributeName + ' ' + r.oldValue);
            const out = [];
            const report = list => out.push(...list.map(show));
            const $ = id => document.getElementById(id);";
        let mut realm = FrameJsRealm::new(1);
        let mut eval = |script: &str| {
            realm
                .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
                .expect("script");
        };
        eval(&format!("{show}{script}"));
        eval("$('log').textContent = out.join('; ')");
        let log = dom.iter_slots().find(|n| n.attr("id") == Some("log"));
        dom.text_content(log.expect("log").slot_index)
    }

    #[test]
    fn the_records_come_in_the_order_of_the_microtasks() {
        // Each kind of change queues the observer at its place between the promises.
        let changes = [
            "t.style.height = '9px'",
            "t.style.cssText = 'height: 9px'",
            "t.setAttribute('title', 'x')",
            "t.removeAttribute('lang')",
            "t.classList.add('x')",
            "t.dataset.x = '1'",
            "t.id = 'other'",
            "t.slot = 'x'",
            "t.popover = 'auto'",
            "t.textContent = 'x'",
            "t.innerHTML = '<b>x</b>'",
            "t.append('x')",
            "t.firstChild.data = 'x'",
            "t.firstChild.remove()",
            "t.insertAdjacentHTML('beforeend', '<b>x</b>')",
            "t.insertAdjacentText('beforeend', 'x')",
        ];
        for change in changes {
            let script = format!(
                "const t = $('t'), all = {{subtree: true, childList: true, attributes: true,
                   characterData: true}};
                 new MutationObserver(() => out.push('seen')).observe(t, all);
                 Promise.resolve().then(() => {{ out.push(1);
                   Promise.resolve().then(() => out.push(3)); }});
                 {change};
                 Promise.resolve().then(() => out.push(2));"
            );
            let log = run("<p id=t lang=en>text</p>", &script);
            assert_eq!(log, "1; seen; 2; 3", "{change}");
        }
    }

    #[test]
    fn queued_callbacks_and_observers_take_turns_with_promises() {
        let log = run(
            "<p id=t></p>",
            "const t = $('t'), then = what => Promise.resolve().then(() => out.push(what));
             for (const name of ['first', 'second']) {
               new MutationObserver(() => { out.push(name); then('of ' + name); })
                 .observe(t, {attributes: true});
             }
             then(1);
             queueMicrotask(() => { out.push(2); queueMicrotask(() => out.push(5)); });
             then(3);
             t.id = 'other';
             queueMicrotask(() => out.push(4));
             setTimeout(() => out.push('timer'));
             let n = 0;
             for (let i = 0; i < 300; i++) {
               queueMicrotask(() => { if (++n === 300) out.push('all'); });
             }",
        );
        assert_eq!(
            log,
            "1; 2; 3; first; second; 4; all; 5; of first; of second; timer"
        );
    }

    #[test]
    fn a_change_in_a_promise_is_seen_before_the_next_promise() {
        let log = run(
            "<p id=t></p>",
            "let seen = 0;
             const t = $('t');
             new MutationObserver(() => { seen += 1; }).observe(t, {attributes: true});
             t.style.height = '100px';
             Promise.resolve().then(() => {
               out.push(seen);
               t.style.cssText = 'height:100px';
               Promise.resolve().then(() => out.push(seen));
             });",
        );
        assert_eq!(log, "1; 2");
    }

    #[test]
    fn text_changes_are_reported_with_the_old_text() {
        let log = run(
            "<div id=a>one</div>",
            "const t = $('a').firstChild;
             new MutationObserver(report).observe($('a'),
               {characterDataOldValue: true, subtree: true, childList: true});
             t.data = 'two'; t.appendData('!'); t.nodeValue = 'xy'; t.splitText(1)",
        );
        assert_eq!(
            log,
            "characterData 'x' null one; characterData 'x' null two; \
             characterData 'x' null two!; characterData 'x' null xy; \
             childList a +'y' - 'x'|-"
        );
    }

    #[test]
    fn every_way_to_change_children_is_reported() {
        let log = run(
            "<div id=a><i id=i></i><b id=b></b></div>",
            "new MutationObserver(report).observe($('a'), {childList: true});
             const u = document.createElement('u');
             $('a').innerHTML = '<s></s><q></q>';
             $('a').textContent = 'text';
             $('a').replaceChildren(u);
             u.outerHTML = '<em></em>';
             $('a').insertAdjacentHTML('beforeend', '<h1></h1><h2></h2>');
             $('a').lastChild.remove();
             $('a').insertBefore($('a').lastChild, $('a').firstChild)",
        );
        assert_eq!(
            log,
            "childList a +s,q -i,b -|-; childList a +'text' -s,q -|-; \
             childList a +u -'text' -|-; childList a +em -u -|-; \
             childList a +h1,h2 - em|-; childList a + -h2 h1|-; \
             childList a + -h1 em|-; childList a +h1 - -|em"
        );
    }

    #[test]
    fn every_way_to_change_attributes_is_reported() {
        let log = run(
            "<div id=a title=old></div>",
            "new MutationObserver(report).observe($('a'), {attributeOldValue: true});
             const a = $('a');
             a.title = 'new'; a.style.color = 'red'; a.dataset.x = '1'; a.hidden = true;
             a.classList.add('c'); a.removeAttribute('title')",
        );
        assert_eq!(
            log,
            "attributes a title old; attributes a style null; attributes a data-x null; \
             attributes a hidden null; attributes a class null; attributes a title new"
        );
        let filtered = run(
            "<div id=a></div>",
            "new MutationObserver(report).observe($('a'), {attributeFilter: ['title']});
             $('a').hidden = true; $('a').title = 'x'",
        );
        assert_eq!(filtered, "attributes a title null");
    }

    #[test]
    fn a_style_is_reported_when_its_text_changes_or_is_set_again() {
        let log = run(
            "<div id=a style='color: red;'></div>",
            "new MutationObserver(report).observe($('a'), {attributeFilter: ['style']});
             $('a').style.color = 'blue'; $('a').style.color = 'blue';
             $('a').setAttribute('data-x', '1');",
        );
        assert_eq!(log, "attributes a style null");
        let log = run(
            "<div id=a style='color: red;'></div>",
            "new MutationObserver(report).observe($('a'), {attributeFilter: ['style']});
             $('a').style.cssText = 'color: red;'",
        );
        assert_eq!(log, "attributes a style null");
    }

    #[test]
    fn an_attribute_that_keeps_its_value_is_reported() {
        let log = run(
            "<div id=a title=t class=c></div>",
            "new MutationObserver(report).observe($('a'), {attributeOldValue: true});
             const a = $('a');
             a.setAttribute('title', 't'); a.title = 't'; a.className = 'c'; a.id = 'a';
             a.getAttribute('title'); a.removeAttribute('lang');
             a.classList.add('c'); a.classList.remove('x'); a.classList.toggle('c', true);
             a.classList.remove('c'); out.push(a.outerHTML)",
        );
        assert_eq!(
            log,
            "<div id=\"a\" title=\"t\" class=\"\"></div>; attributes a title t; \
             attributes a title t; attributes a class c; attributes a id a; \
             attributes a class c; attributes a class c; attributes a class c"
        );
    }

    #[test]
    fn an_observer_watches_many_nodes_and_starts_again() {
        let log = run(
            "<div id=a></div><div id=b></div><div id=c></div>",
            "const m = new MutationObserver(report);
             const o = {attributes: true};
             m.observe($('a'), o); m.observe($('b'), o);
             $('a').title = '1'; $('b').title = '1'; $('c').title = '1';
             report(m.takeRecords());
             $('a').title = '2';
             m.disconnect();
             $('a').title = '3';
             m.observe($('c'), o);
             $('a').title = '4'; $('c').title = '4'",
        );
        assert_eq!(
            log,
            "attributes a title null; attributes b title null; attributes c title null"
        );
    }

    #[test]
    fn wrong_options_are_refused() {
        let log = run(
            "",
            "const m = new MutationObserver(report);
             for (const o of [{}, {subtree: true}, {attributes: false, attributeOldValue: true},
                              {characterData: false, characterDataOldValue: true}])
               try { m.observe(document, o); out.push('ok') } catch (e) { out.push(e.name) }",
        );
        assert_eq!(log, "TypeError; TypeError; TypeError; TypeError");
    }
}
