//! Global `window`, `document`, and `console` installation for the `ecmar` DOM bridge.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::window_events::{
    window_add_event_listener, window_dispatch_event, window_get_event,
    window_remove_event_listener, window_set_event,
};

use crate::js::crypto::install_crypto_api;
use crate::js::dom_bridge_doc::build_document_object_for;
use crate::js::dom_constructors::install_dom_constructors;
use crate::js::dom_extras::{install_console_extras, install_window_extras};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_method, define_stateless_accessor, define_stateless_method,
    get_prop, js_bool, js_num, js_undef, range_error, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, install_dom_prototypes, make_element_object};
use crate::js::events::{ListenerStore, install_event_constructors};
use crate::js::location::{
    install_dom_parser_api, install_post_message_queue, window_post_message,
};
use crate::js::media_mse::install_blob_api;
use crate::js::observer::{install_mutation_observer, install_resize_observer};
use crate::js::shadow::install_custom_elements_api;
use crate::js::web_apis::install_window_web_apis;
use crate::js::web_std::install_web_std_apis;
use crate::js::web_storage::install_web_storage;

use super::dom_bridge::{BridgeData, DomBridgeState, with_bridge};

const MAX_SCROLL_COORD: f32 = 1_000_000.0;

/// Register `console`, `document`, and `window` globals on `vm`.
pub(crate) fn install_dom_globals(
    vm: &mut Vm,
    state: Rc<RefCell<DomBridgeState>>,
) -> EcmaResult<Handle> {
    set_vm_data(vm, BridgeData::new(state));
    crate::js::ecmar_rt::init_vm_data(vm, ListenerStore::default());
    let _ = crate::js::iframe::ensure_child_window_store_root(vm);
    install_post_message_queue(vm);
    let (window_obj, document_obj) = install_window_apis(vm, None)?;
    crate::js::internal_roots::pin_realm_gc_root(vm, window_obj);
    set_vm_data(vm, RootWindowRef(window_obj));
    let win_proxy = crate::js::window_proxy::create_root_window_proxy(vm, window_obj)?;
    let win_val = JsValue::from_handle(win_proxy);
    install_window_global_bindings(
        vm,
        window_obj,
        document_obj,
        &WindowLinks {
            window: win_val,
            parent: win_val,
            top: win_val,
        },
    )?;
    define_stateless_accessor(
        vm,
        window_obj,
        "frameElement",
        Some(root_frame_element),
        None,
    )?;
    finish_window(vm, window_obj)?;
    Ok(win_proxy)
}

/// Getter of `window.frameElement` in the main window. An embedder in another process stays hidden.
fn root_frame_element(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(JsValue::null())
}

/// Install the web APIs that depend on the global object being its own `window`.
pub(crate) fn finish_window(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    define_stateless_accessor(
        vm,
        window_obj,
        "event",
        Some(window_get_event),
        Some(window_set_event),
    )?;
    let window_proto = vm
        .get_global("Window")
        .and_then(|ctor| ctor.as_handle())
        .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
        .and_then(|proto| proto.as_handle());
    if window_proto.is_some()
        && let Some(mut obj) = vm.heap.obj_mut(window_obj)
    {
        obj.set_proto(window_proto);
    }
    install_window_named_globals(vm, window_obj)?;
    #[cfg(feature = "site-replay")]
    crate::js::replay_env::install_replay_env(vm, window_obj)?;
    Ok(())
}

/// Install the web APIs of `doc_id` in the current realm.
///
/// Returns the global object and the `Document` object.
pub(crate) fn install_window_apis(
    vm: &mut Vm,
    doc_id: Option<u32>,
) -> EcmaResult<(Handle, Handle)> {
    crate::js::ecmar_rt::capture_original_intrinsics(vm)?;
    let _ = install_dom_prototypes(vm)?;
    if let Some(node_proto) = crate::js::element::dom_prototypes(vm).map(|p| p.node_proto) {
        define_stateless_method(
            vm,
            node_proto,
            "getRootNode",
            crate::js::dom_bridge_doc::node_get_root_node,
        )?;
    }

    let window_obj = vm
        .get_global("globalThis")
        .and_then(|v| v.as_handle())
        .map_or_else(|| alloc_object(vm), Ok)?;
    install_dom_constructors(vm, window_obj)?;

    let console_obj = alloc_object(vm)?;
    define_method(vm, console_obj, "log", Box::new(console_log))?;
    install_console_extras(vm, console_obj)?;
    vm.set_global("console", JsValue::from_handle(console_obj));
    let document_obj = build_document_object_for(vm, doc_id)?;
    crate::js::internal_roots::pin_realm_gc_root(vm, document_obj);
    if doc_id.is_none() {
        set_vm_data(
            vm,
            crate::js::dom_bridge_doc::MainDocumentHandle(document_obj),
        );
    }
    define_method(vm, window_obj, "scrollTo", Box::new(window_scroll_to))?;
    define_method(vm, window_obj, "postMessage", Box::new(window_post_message))?;
    set_prop(vm, window_obj, "screenX", js_num(0.0))?;
    set_prop(vm, window_obj, "screenY", js_num(0.0))?;
    for (k, v) in [("document", document_obj), ("console", console_obj)] {
        set_prop(vm, window_obj, k, JsValue::from_handle(v))?;
    }

    if let Some(doc_proto) = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.html_document_proto.or(p.document_proto))
        && let Some(mut obj) = vm.heap.obj_mut(document_obj)
    {
        obj.set_proto(Some(doc_proto));
    }
    crate::js::ecmar_rt::define_to_string_tag(vm, window_obj, "Window")?;
    install_dom_parser_api(vm, window_obj)?;
    install_event_constructors(vm, window_obj)?;
    install_window_web_apis(vm, window_obj)?;
    install_web_std_apis(vm, window_obj)?;
    install_blob_api(vm, window_obj)?;
    install_web_storage(vm, window_obj)?;
    install_crypto_api(vm, window_obj)?;
    install_mutation_observer(vm, window_obj)?;
    install_resize_observer(vm, window_obj)?;
    install_custom_elements_api(vm, window_obj)?;
    install_window_extras(vm, window_obj)?;
    install_extended_web_apis(vm, window_obj, document_obj)?;
    crate::js::idl_core_ctors::install_core_idl_constructors(vm, window_obj)?;
    crate::js::idl_ctor_apply::apply_idl_ctor_metadata(vm, window_obj)?;
    install_inherited_object_globals(vm);
    vm.set_global("globalThis", JsValue::from_handle(window_obj));
    Ok((window_obj, document_obj))
}

/// Expose `Object.prototype` methods as bare globals, because `window` inherits them.
fn install_inherited_object_globals(vm: &mut Vm) {
    if let Some(obj_proto) = vm.object_proto() {
        for name in [
            "hasOwnProperty",
            "isPrototypeOf",
            "propertyIsEnumerable",
            "toString",
            "toLocaleString",
            "valueOf",
        ] {
            if vm.get_global(name).is_none()
                && let Ok(prop) = vm.get_property(JsValue::from_handle(obj_proto), name)
                && !prop.is_undefined()
            {
                vm.set_global(name, prop);
            }
        }
    }
}

/// Global object of the main window.
#[derive(Clone, Copy)]
pub(crate) struct RootWindowRef(pub(crate) Handle);

/// Windows that `window`, `parent` and `top` refer to.
pub(crate) struct WindowLinks {
    /// Proxy of the window itself.
    pub(crate) window: JsValue,
    /// Proxy of the parent window, or of the window itself without a parent.
    pub(crate) parent: JsValue,
    /// Proxy of the topmost window.
    pub(crate) top: JsValue,
}

pub(crate) type WindowMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

/// Bind the names that connect a window to itself, its document and its event methods.
pub(crate) fn install_window_global_bindings(
    vm: &mut Vm,
    window_obj: Handle,
    document_obj: Handle,
    links: &WindowLinks,
) -> EcmaResult<()> {
    for (name, val) in [
        ("window", links.window),
        ("self", links.window),
        ("globalThis", links.window),
        ("frames", links.window),
        ("parent", links.parent),
        ("top", links.top),
    ] {
        set_prop(vm, window_obj, name, val)?;
        vm.set_global(name, val);
    }
    set_prop(vm, window_obj, "opener", JsValue::null())?;
    vm.set_global("opener", JsValue::null());
    set_prop(vm, window_obj, "closed", js_bool(false))?;
    vm.set_global("closed", js_bool(false));
    crate::js::ecmar_rt::define_accessor(
        vm,
        window_obj,
        "name",
        Some(Box::new(|vm, _this, _args| {
            let name = with_bridge(vm, |state| {
                let fid = state
                    .frame_tree
                    .frame_id_for_doc(state.active_doc)
                    .unwrap_or_else(|| state.frame_tree.root_frame_id());
                state
                    .frame_tree
                    .node(fid)
                    .map(|n| n.name.clone())
                    .unwrap_or_default()
            })?;
            crate::js::ecmar_rt::js_str(vm, &name)
        })),
        Some(Box::new(|vm, _this, args| {
            let name = arg_str(vm, args, 0);
            with_bridge(vm, |state| {
                let fid = state
                    .frame_tree
                    .frame_id_for_doc(state.active_doc)
                    .unwrap_or_else(|| state.frame_tree.root_frame_id());
                state.frame_tree.set_name(fid, &name);
            })?;
            Ok(js_undef())
        })),
    )?;
    for name in ["close", "focus", "blur"] {
        let f = vm.alloc_stateless_method(crate::js::cross_origin::cross_origin_noop_fn)?;
        set_prop(vm, window_obj, name, f)?;
        vm.set_global(name, f);
    }
    vm.set_global("document", JsValue::from_handle(document_obj));
    vm.register_host_fn(
        "scrollTo",
        Box::new(|vm, args| window_scroll_to(vm, js_undef(), args)),
    )?;
    let event_methods: [(&str, WindowMethod); 3] = [
        ("addEventListener", window_add_event_listener),
        ("removeEventListener", window_remove_event_listener),
        ("dispatchEvent", window_dispatch_event),
    ];
    for (name, func) in event_methods {
        let f = vm.alloc_stateless_method(func)?;
        set_prop(vm, window_obj, name, f)?;
        vm.set_global(name, f);
    }
    vm.register_host_fn(
        "postMessage",
        Box::new(|vm, args| window_post_message(vm, js_undef(), args)),
    )
}

fn install_extended_web_apis(vm: &mut Vm, win: Handle, doc: Handle) -> EcmaResult<()> {
    crate::js::element::install_specific_element_proto_members(vm)?;
    let doc_target = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.document_proto)
        .unwrap_or(doc);
    if let Some(p) = crate::js::element::dom_prototypes(vm).map(|p| p.html_element_proto) {
        crate::js::focus_forms::install_section5_apis(vm, win, doc_target, p)?;
        crate::js::cssom_sheet::install_cssom_and_geometry_apis(vm, win, doc_target, p)?;
    }
    crate::js::streams::install_streams_apis(vm, win)?;
    crate::js::css_api::install_css_api(vm, win)?;
    crate::js::web_modern::install_modern_web_apis(vm, win, doc_target)?;
    crate::js::webaudio::install_webaudio_apis(vm, win)?;
    if let Some(p) = crate::js::element::dom_prototypes(vm).map(|p| p.html_element_proto) {
        crate::js::dom_extras::install_std_members_apis(vm, win, doc_target, p)?;
    }
    install_specialized_interface_protos(vm)?;
    Ok(())
}

fn install_specialized_interface_protos(vm: &mut Vm) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    if let Some(proto) = html_proto_for_ctor(vm, "HTMLIFrameElement") {
        crate::js::iframe::attach_iframe_accessors(vm, proto)?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLMediaElement") {
        crate::js::media_api::attach_media_element_api(vm, proto)?;
    }
    for ctor in ["HTMLAnchorElement", "HTMLAreaElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            crate::js::anchor_url::attach_anchor_url_accessors(vm, proto)?;
        }
    }
    for ctor in ["HTMLLinkElement", "HTMLBaseElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            crate::js::anchor_url::attach_href_accessor(vm, proto)?;
        }
    }
    Ok(())
}

fn console_log(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let (mut parts, mut total) = (Vec::with_capacity(args.len()), 0usize);
    for arg in args {
        let part = vm.format_value(*arg);
        total = total.saturating_add(part.len()).saturating_add(1);
        if total > max_bytes {
            return Err(range_error(&format!(
                "console.log message exceeded maximum length of {max_bytes} bytes"
            )));
        }
        parts.push(part);
    }
    let line = parts.join(" ");
    with_bridge(vm, |state| {
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(JsValue::undefined())
}

fn window_scroll_to(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let clamp = |idx: usize| {
        let raw = args.get(idx).copied().map_or(0.0, |v| vm.to_number(v));
        if raw.is_finite() {
            (raw as f32).clamp(0.0, MAX_SCROLL_COORD)
        } else {
            0.0
        }
    };
    let (x, y) = (clamp(0), clamp(1));
    with_bridge(vm, |state| state.scroll_to = Some((x, y)))?;
    crate::js::dom_extras::sync_scroll_globals(vm, x, y);
    Ok(JsValue::undefined())
}

fn is_named_element_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "a" | "applet" | "area" | "embed" | "form" | "frameset" | "img" | "object"
    )
}

fn element_matches_window_name(slot: &crate::dom::NodeSlot, key: &str) -> bool {
    let NodeKind::Element { tag } = &slot.kind else {
        return false;
    };
    if slot.attr("id") == Some(key) {
        return true;
    }
    is_named_element_tag(tag) && slot.attr("name") == Some(key)
}

fn collect_named_matches(dom: &SlabDom, doc_id: Option<u32>, key: &str) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let max_visits = dom.len().max(65_536);
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if element_matches_window_name(slot, key) {
            out.push(ElementHandle {
                slot: idx,
                generation: slot.generation,
                doc_id,
            });
        }
        if matches!(&slot.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("template")) {
            continue;
        }
        stack.extend(slot.children.iter().rev().copied());
    }
    out
}

fn collect_all_named_elements(
    dom: &SlabDom,
    doc_id: Option<u32>,
) -> Vec<(String, Vec<ElementHandle>)> {
    let mut map: HashMap<String, Vec<ElementHandle>> = HashMap::new();
    let mut order = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let max_visits = dom.len().max(65_536);
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        let is_template = if let NodeKind::Element { tag } = &slot.kind {
            let handle = ElementHandle {
                slot: idx,
                generation: slot.generation,
                doc_id,
            };
            let id_attr = slot.attr("id").filter(|s| !s.is_empty());
            if let Some(id) = id_attr {
                push_named_handle(&mut map, &mut order, id, handle.clone());
            }
            if is_named_element_tag(tag)
                && let Some(name) = slot.attr("name").filter(|s| !s.is_empty())
                && Some(name) != id_attr
            {
                push_named_handle(&mut map, &mut order, name, handle);
            }
            tag.eq_ignore_ascii_case("template")
        } else {
            false
        };
        if is_template {
            continue;
        }
        stack.extend(slot.children.iter().rev().copied());
    }
    order
        .into_iter()
        .filter_map(|k| map.remove(&k).map(|v| (k, v)))
        .collect()
}

fn push_named_handle(
    map: &mut HashMap<String, Vec<ElementHandle>>,
    order: &mut Vec<String>,
    name: &str,
    handle: ElementHandle,
) {
    if let Some(list) = map.get_mut(name) {
        list.push(handle);
    } else {
        order.push(name.to_owned());
        map.insert(name.to_owned(), vec![handle]);
    }
}

fn wrap_named_matches(vm: &mut Vm, matches: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    match matches.len() {
        0 => Ok(js_undef()),
        1 => match matches.into_iter().next() {
            Some(handle) => Ok(JsValue::from_handle(make_element_object(handle, vm)?)),
            None => Ok(js_undef()),
        },
        _ => {
            let mut items = Vec::with_capacity(matches.len());
            for handle in matches {
                items.push(JsValue::from_handle(make_element_object(handle, vm)?));
            }
            Ok(JsValue::from_handle(
                crate::js::class_list::alloc_html_collection(vm, items)?,
            ))
        }
    }
}

pub(crate) fn lookup_window_named_access(vm: &mut Vm, key: &str) -> EcmaResult<JsValue> {
    if key.is_empty() || key.starts_with("__axp_") {
        return Ok(js_undef());
    }
    let matches = with_bridge(vm, |state| {
        let doc_id = state.active_doc;
        state
            .dom_for(doc_id)
            .map_or_else(Vec::new, |dom| collect_named_matches(dom, doc_id, key))
    })?;
    wrap_named_matches(vm, matches)
}

pub(crate) fn has_window_named_access(vm: &Vm, key: &str) -> EcmaResult<bool> {
    if key.is_empty() || key.starts_with("__axp_") {
        return Ok(false);
    }
    with_bridge(vm, |state| {
        let doc_id = state.active_doc;
        state
            .dom_for(doc_id)
            .is_some_and(|dom| !collect_named_matches(dom, doc_id, key).is_empty())
    })
}

struct InstalledWindowNamedGlobals {
    window_obj: Handle,
    entries: HashMap<String, Handle>,
}

fn install_window_named_globals(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let entries = with_bridge(vm, |state| {
        let doc_id = state.active_doc;
        state
            .dom_for(doc_id)
            .map_or_else(Vec::new, |dom| collect_all_named_elements(dom, doc_id))
    })?;
    for (name, handles) in entries {
        if name.starts_with("__axp_") || vm.get_global(&name).is_some() {
            continue;
        }
        if vm
            .heap
            .get_property_descriptor(window_obj, &name, &vm.shapes)
            .is_some()
        {
            continue;
        }
        let val = wrap_named_matches(vm, handles)?;
        if !val.is_undefined() {
            vm.set_global(name, val);
        }
    }
    // These names stay out of `entries`: `const x = document.getElementById("x")` holds the same
    // value, so a later removal of the element cannot tell the variable of the page apart.
    set_vm_data(
        vm,
        InstalledWindowNamedGlobals {
            window_obj,
            entries: HashMap::new(),
        },
    );
    Ok(())
}

fn collect_subtree_window_names(dom: &SlabDom, roots: &[u32]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<u32> = roots.iter().rev().copied().collect();
    let max_visits = dom.len().max(65_536);
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        let is_template = if let NodeKind::Element { tag } = &slot.kind {
            if let Some(id) = slot.attr("id").filter(|s| !s.is_empty())
                && !id.starts_with("__axp_")
                && !out.iter().any(|k| k == id)
            {
                out.push(id.to_owned());
            }
            if is_named_element_tag(tag)
                && let Some(name) = slot.attr("name").filter(|s| !s.is_empty())
                && !name.starts_with("__axp_")
                && !out.iter().any(|k| k == name)
            {
                out.push(name.to_owned());
            }
            tag.eq_ignore_ascii_case("template")
        } else {
            false
        };
        if is_template {
            continue;
        }
        stack.extend(slot.children.iter().rev().copied());
    }
    out
}

/// Synchronize bare-identifier `window[id]` / `window[name]` globals for elements in `root_slots`.
pub(crate) fn sync_window_named_for_slots(vm: &mut Vm, doc_id: Option<u32>, root_slots: &[u32]) {
    if root_slots.is_empty() {
        return;
    }
    let Some(window_obj) =
        crate::js::ecmar_rt::get_vm_data::<InstalledWindowNamedGlobals>(vm).map(|g| g.window_obj)
    else {
        return;
    };
    let Ok(resolved) = with_bridge(vm, |state| {
        if doc_id != state.active_doc {
            return Vec::new();
        }
        let Some(dom) = state.dom_for(doc_id) else {
            return Vec::new();
        };
        let keys = collect_subtree_window_names(dom, root_slots);
        keys.into_iter()
            .map(|k| {
                let matches = collect_named_matches(dom, doc_id, &k);
                (k, matches)
            })
            .collect::<Vec<_>>()
    }) else {
        return;
    };
    for (key, matches) in resolved {
        sync_single_window_named_key(vm, window_obj, key, matches);
    }
}

fn sync_single_window_named_key(
    vm: &mut Vm,
    window_obj: Handle,
    key: String,
    matches: Vec<ElementHandle>,
) {
    let installed_handle = crate::js::ecmar_rt::get_vm_data::<InstalledWindowNamedGlobals>(vm)
        .and_then(|g| g.entries.get(&key).copied());
    if let Some(existing) = vm.get_global(&key)
        && installed_handle.is_none_or(|h| existing.as_handle() != Some(h))
    {
        if let Some(g) = crate::js::ecmar_rt::get_vm_data_mut::<InstalledWindowNamedGlobals>(vm) {
            g.entries.remove(&key);
        }
        return;
    }
    if vm
        .heap
        .get_property_descriptor(window_obj, &key, &vm.shapes)
        .is_some()
    {
        if let Some(g) = crate::js::ecmar_rt::get_vm_data_mut::<InstalledWindowNamedGlobals>(vm) {
            g.entries.remove(&key);
        }
        return;
    }
    if matches.is_empty() {
        if installed_handle.is_some() {
            vm.remove_global(&key);
            if let Some(g) = crate::js::ecmar_rt::get_vm_data_mut::<InstalledWindowNamedGlobals>(vm)
            {
                g.entries.remove(&key);
            }
        }
        return;
    }
    if let Ok(val) = wrap_named_matches(vm, matches)
        && let Some(h) = val.as_handle()
    {
        vm.set_global(key.clone(), val);
        if let Some(g) = crate::js::ecmar_rt::get_vm_data_mut::<InstalledWindowNamedGlobals>(vm) {
            g.entries.insert(key, h);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn window_named_access_resolution_and_shadowing() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body>
                <pre id="dbg">hi</pre>
                <span id="dup">one</span>
                <span id="dup">two</span>
                <a name="lnk">go</a>
                <div name="plain">no</div>
                <div id="document">fake</div>
                <div id="out"></div>
            </body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var out = [
                    dbg.textContent,
                    window.dbg === dbg,
                    window["dbg"].tagName,
                    dup instanceof HTMLCollection,
                    dup.length,
                    dup[0].textContent,
                    dup[1].textContent,
                    window.lnk.tagName,
                    window.plain === undefined,
                    document.nodeType === 9,
                ];
                document.getElementById("out").textContent = out.join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval window named access");
        realm
            .eval_script(
                &mut dom,
                r#"
                var dbg = 1;
                window.lnk = 2;
                document.getElementById("out").textContent += "|" + dbg + "|" + window.lnk;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval window named access shadowing");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "hi|true|PRE|true|2|one|two|A|true|true|1|2"
        );
    }

    #[test]
    fn define_property_on_window_creates_bare_global() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                function kind() { return typeof Poly; }
                var before = kind();
                Object.defineProperty(globalThis, "Poly", {
                    configurable: true, writable: true, value: { Snapshot: 1 }
                });
                Reflect.defineProperty(window, "viaReflect", { value: 2, configurable: true });
                Object.defineProperties(self, { viaPlural: { value: 3, configurable: true } });
                window.redefined = 1;
                Object.defineProperty(window, "redefined", { value: 4, configurable: true });
                Object.defineProperty(window, Symbol.for("s"), { value: 5 });
                console.log(before, kind(), Poly.Snapshot, viaReflect, viaPlural, redefined,
                    window[Symbol.for("s")], "Poly" in window);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval window defineProperty");
        assert_eq!(logs.console_logs, vec!["undefined object 1 2 3 4 5 true"]);
    }

    #[test]
    fn window_accessors_work_as_bare_globals() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var store = 1;
                window.acc = "stale";
                Object.defineProperty(window, "acc", {
                    get: function () { return store * 10; },
                    set: function (v) { store = v; },
                    configurable: true
                });
                Object.defineProperty(window, "empty", { get: function () {} });
                var first = acc;
                window.acc = 2;
                var second = acc;
                acc = 3;
                var third = acc;
                delete window.acc;
                window.name = "tab";
                console.log(first, second, third, typeof acc, empty, "empty" in window, name);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval window accessors");
        assert_eq!(
            logs.console_logs,
            vec!["10 20 30 undefined undefined true tab"]
        );
    }

    #[test]
    fn deleting_a_window_property_removes_the_bare_global() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                function kind() { return typeof temp; }
                window.temp = 1;
                var before = kind();
                var removed = delete window.temp;
                Object.defineProperty(window, "fixed", { value: 2 });
                var kept = Reflect.deleteProperty(window, "fixed");
                console.log(before, removed, kind(), "temp" in window, kept, fixed);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval window delete");
        assert_eq!(
            logs.console_logs,
            vec!["number true undefined false false 2"]
        );
    }

    #[test]
    fn window_proxy_traps_allow_reentrant_access() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                window.base = 40;
                Object.defineProperty(window, "derived", {
                    get: function() { return window.base + 2; },
                    set: function(v) { window.base = v - 2; },
                    configurable: true
                });
                var a = window.derived;
                window.derived = 100;
                var b = window.base;
                var c = ("derived" in window);
                console.log(a, b, c);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval reentrant window proxy");
        assert_eq!(logs.console_logs, vec!["42 98 true"]);
    }

    #[test]
    fn template_clone_named_access_updates_and_cleans_up() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body>
                <main id="main"></main>
                <template id="t1"><div id="first" data-v="one"></div></template>
                <template id="t2"><div id="first" data-v="two"></div></template>
            </body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var before = typeof first;
                main.append(t1.content.cloneNode(true));
                var v1 = first.getAttribute("data-v");
                main.replaceChildren();
                var mid = typeof first;
                main.append(t2.content.cloneNode(true));
                var v2 = first.getAttribute("data-v");
                console.log(before, v1, mid, v2);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval template named access");
        assert_eq!(logs.console_logs, vec!["undefined one undefined two"]);
    }
}
