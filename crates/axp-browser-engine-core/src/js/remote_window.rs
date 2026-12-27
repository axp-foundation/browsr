//! Cross-agent `WindowProxy` keyed solely by `frame_id` for strict origin isolation.

#![allow(dead_code)]

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, RealmId, Vm};
use url::Url;

use crate::engine::CrossAgentMessage;
use crate::js::cross_origin::{
    is_cross_origin_silent_key, make_accessor_desc, make_data_desc, parse_frame_index,
};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_str, define_stateless_method, get_prop, get_this_data, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root,
    set_vm_data, throw_dom_exception,
};
use crate::js::iframe::get_or_create_child_window;
use crate::js::location::{compute_next_href, validate_script_navigation_url};
use crate::js::realm_document::{DETACHED_DOC_ID, with_caller_bridge};
use crate::js::web_std::serialize_for_transfer_with_ports;
use crate::js::window_proxy::{self, LocalWindow, root_window_proxy};

const REMOTE_WINDOW_ALLOWLIST: &[&str] = &[
    "postMessage",
    "close",
    "focus",
    "blur",
    "closed",
    "frames",
    "length",
    "opener",
    "parent",
    "self",
    "top",
    "window",
    "location",
];

#[derive(Clone, Copy)]
struct RemoteWindowTarget {
    frame_id: u64,
    /// Last window of the frame in this agent, after the frame is gone.
    closed: Option<(Handle, RealmId)>,
}

impl HostData for RemoteWindowTarget {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some((window, _)) = self.closed {
            visitor(JsValue::from_handle(window));
        }
    }
}

#[derive(Clone, Copy)]
struct RemoteLocationTarget {
    frame_id: u64,
}

impl HostData for RemoteLocationTarget {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, _visitor: &mut dyn FnMut(JsValue)) {}
}

#[derive(Clone, Copy)]
struct RemoteWindowCacheRoot(Handle);

#[derive(Default)]
struct RemoteWindowCache {
    proxies: HashMap<u64, Handle>,
}

impl HostData for RemoteWindowCache {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.proxies.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn ensure_remote_window_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<RemoteWindowCacheRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, RemoteWindowCache::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, RemoteWindowCacheRoot(holder));
    Ok(holder)
}

/// Remove cached `RemoteWindow` proxy entries for torn-down `frame_ids` so GC can reclaim them.
pub(crate) fn evict_remote_windows(vm: &mut Vm, frame_ids: &[u64]) {
    if frame_ids.is_empty() {
        return;
    }
    let Some(root) = get_vm_data::<RemoteWindowCacheRoot>(vm).map(|r| r.0) else {
        return;
    };
    if let Some(cache) = vm.host_data_mut::<RemoteWindowCache>(root) {
        for fid in frame_ids {
            cache.proxies.remove(fid);
        }
    }
}

/// Return the canonical `WindowProxy` for `frame_id` in this agent.
///
/// Guarantees `===` identity across navigations because the proxy is keyed only by `frame_id`
/// and stores zero `Handle` references to any target document.
pub(crate) fn get_or_create_remote_window(vm: &mut Vm, frame_id: u64) -> EcmaResult<JsValue> {
    let is_main = with_bridge(vm, |st| {
        st.frame_tree.is_local_frame(frame_id)
            && st.frame_tree.doc_id_for_frame(frame_id) == Some(None)
    })?;
    if is_main {
        return Ok(root_window_proxy(vm));
    }
    let cache_root = ensure_remote_window_cache(vm)?;
    if let Some(&h) = vm
        .host_data::<RemoteWindowCache>(cache_root)
        .and_then(|c| c.proxies.get(&frame_id))
    {
        return Ok(JsValue::from_handle(h));
    }
    // The proxy outlives every document of the frame, so it must not belong to a child realm.
    let proxy = vm.with_realm(RealmId::ROOT, |vm| create_frame_proxy(vm, frame_id))?;
    if let Some(cache) = vm.host_data_mut::<RemoteWindowCache>(cache_root) {
        cache.proxies.insert(frame_id, proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

fn create_frame_proxy(vm: &mut Vm, frame_id: u64) -> EcmaResult<Handle> {
    let target = vm.heap.alloc_object(vm.object_proto())?;
    let handler = install_host_data_object(
        vm,
        vm.object_proto(),
        RemoteWindowTarget {
            frame_id,
            closed: None,
        },
    )?;
    define_stateless_method(vm, handler, "get", remote_win_get)?;
    define_stateless_method(vm, handler, "set", remote_win_set)?;
    define_stateless_method(vm, handler, "has", remote_win_has)?;
    define_stateless_method(vm, handler, "getOwnPropertyDescriptor", remote_win_desc)?;
    define_stateless_method(vm, handler, "defineProperty", remote_win_define)?;
    define_stateless_method(vm, handler, "deleteProperty", remote_win_delete)?;
    define_stateless_method(vm, handler, "getPrototypeOf", remote_win_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", remote_win_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", remote_is_extensible)?;
    define_stateless_method(vm, handler, "preventExtensions", remote_prevent_extensions)?;
    define_stateless_method(vm, handler, "ownKeys", remote_win_own_keys)?;

    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

/// Make the proxy of `frame_id` show `window`, a global object of this agent.
pub(crate) fn bind_frame_window(vm: &mut Vm, frame_id: u64, window: Handle) -> EcmaResult<JsValue> {
    let proxy = get_or_create_remote_window(vm, frame_id)?;
    if let Some(h) = proxy.as_handle() {
        vm.heap.set_proxy_target(h, JsValue::from_handle(window));
    }
    Ok(proxy)
}

/// Disconnect the proxy of `frame_id` from its document.
///
/// After a navigation the proxy waits for the next document. After removal (`closed`) it keeps
/// the last window, as script can still use a window that it holds.
pub(crate) fn release_frame_window(
    vm: &mut Vm,
    frame_id: u64,
    closed: Option<(Handle, RealmId)>,
) -> EcmaResult<()> {
    let proxy = get_vm_data::<RemoteWindowCacheRoot>(vm)
        .and_then(|r| vm.host_data::<RemoteWindowCache>(r.0))
        .and_then(|c| c.proxies.get(&frame_id).copied());
    let Some(proxy) = proxy else {
        return Ok(());
    };
    if closed.is_some() {
        let handler = vm.heap.proxy(proxy).and_then(|p| p.handler.as_handle());
        if let Some(target) = handler.and_then(|h| vm.host_data_mut::<RemoteWindowTarget>(h)) {
            target.closed = closed;
        }
        return Ok(());
    }
    let empty = vm.with_realm(RealmId::ROOT, |vm| vm.heap.alloc_object(vm.object_proto()))?;
    vm.heap.set_proxy_target(proxy, JsValue::from_handle(empty));
    Ok(())
}

/// Bind `window.parent`, `window.top`, and `window.frameElement` on this agent's root window
/// when the agent's primary document is a child frame of a remote parent/top frame.
pub(crate) fn sync_root_window_frame_bindings(vm: &mut Vm) -> EcmaResult<()> {
    let info = with_bridge(vm, |st| {
        let self_fid = st.frame_tree.frame_id_for_doc(None)?;
        let parent_fid = st.frame_tree.parent_of(self_fid);
        let top_fid = st.frame_tree.root_frame_id();
        let parent_remote = parent_fid.filter(|&pid| !st.frame_tree.is_local_frame(pid));
        let top_remote =
            (top_fid != self_fid && !st.frame_tree.is_local_frame(top_fid)).then_some(top_fid);
        Some((parent_remote, top_remote))
    })?;
    let Some((parent_remote, top_remote)) = info else {
        return Ok(());
    };
    let Some(win_h) = vm.get_global("window").and_then(|v| v.as_handle()) else {
        return Ok(());
    };
    if let Some(pid) = parent_remote {
        let proxy = get_or_create_remote_window(vm, pid)?;
        let _ = crate::js::ecmar_rt::set_prop(vm, win_h, "parent", proxy);
        vm.set_global("parent", proxy);
        let _ = crate::js::ecmar_rt::set_prop(vm, win_h, "frameElement", js_null());
        vm.set_global("frameElement", js_null());
    }
    if let Some(tid) = top_remote {
        let proxy = get_or_create_remote_window(vm, tid)?;
        let _ = crate::js::ecmar_rt::set_prop(vm, win_h, "top", proxy);
        vm.set_global("top", proxy);
    }
    crate::js::dom_extras::sync_active_viewport_globals(vm);
    Ok(())
}

/// Return the window behind a frame proxy `handler` when the window is in this agent.
fn local_window(vm: &mut Vm, handler: JsValue) -> EcmaResult<Option<LocalWindow>> {
    let Some(target) = get_this_data::<RemoteWindowTarget>(vm, handler).copied() else {
        return Ok(None);
    };
    if let Some((window, realm)) = target.closed {
        return Ok(Some(LocalWindow {
            doc_id: Some(DETACHED_DOC_ID),
            window,
            realm,
        }));
    }
    let local = with_bridge(vm, |st| {
        if !st.frame_tree.is_local_frame(target.frame_id) {
            return None;
        }
        let doc_id = st.frame_tree.doc_id_for_frame(target.frame_id)??;
        let generation = st.child_frames.get(&doc_id)?.generation;
        Some((doc_id, generation))
    })?;
    let Some((doc_id, generation)) = local else {
        return Ok(None);
    };
    let window = get_or_create_child_window(vm, doc_id, generation)?;
    Ok(
        crate::js::child_realm::ensure_doc_realm(vm, Some(doc_id)).map(|realm| LocalWindow {
            doc_id: Some(doc_id),
            window,
            realm,
        }),
    )
}

fn throw_remote_security_error(vm: &mut Vm, frame_id: u64, prop: &str) -> ecmar::EcmaError {
    let (src_origin, dst_origin) = with_caller_bridge(vm, |st| {
        let src = st.active_document_origin();
        let dst = st
            .frame_tree
            .node(frame_id)
            .map_or_else(|| "null".to_owned(), |n| n.origin.clone());
        (src, dst)
    })
    .unwrap_or_else(|_| ("null".to_owned(), "null".to_owned()));
    throw_dom_exception(
        vm,
        "SecurityError",
        &format!(
            "Blocked a frame with origin \"{src_origin}\" from accessing a cross-origin frame (origin \"{dst_origin}\", property \"{prop}\")."
        ),
    )
}

fn parse_target_origin(vm: &mut Vm, arg_val: JsValue, sender_origin: &str) -> EcmaResult<String> {
    let raw = if arg_val.is_undefined() {
        "/".to_owned()
    } else if let Some(h) = arg_val.as_handle()
        && h.kind() == ecmar::value::HeapKind::Object
    {
        let v = get_prop(vm, h, "targetOrigin")?;
        if v.is_undefined() {
            "/".to_owned()
        } else {
            vm.format_value(v)
        }
    } else {
        vm.format_value(arg_val)
    };
    if raw == "*" {
        return Ok("*".to_owned());
    }
    if raw == "/" {
        return Ok(sender_origin.to_owned());
    }
    let Ok(parsed) = Url::parse(&raw) else {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!("Invalid target origin '{raw}'"),
        ));
    };
    Ok(parsed.origin().ascii_serialization())
}

fn queue_cross_agent_post_message(
    vm: &mut Vm,
    target_frame_id: u64,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (source_frame_id, source_origin, target_epoch) = with_caller_bridge(vm, |st| {
        let src_fid = st.frame_tree.frame_id_for_doc(st.active_doc).unwrap_or(0);
        let src_origin = st.active_document_origin();
        let epoch = st.frame_tree.node(target_frame_id).map_or(0, |n| n.epoch);
        (src_fid, src_origin, epoch)
    })?;
    let second = arg(args, 1);
    let target_origin = parse_target_origin(vm, second, &source_origin)?;
    let transfer_val = if let Some(h) = second.as_handle()
        && matches!(h.kind(), ecmar::HeapKind::Object | ecmar::HeapKind::Proxy)
    {
        vm.get_property(second, "transfer")?
    } else {
        arg(args, 2)
    };
    let ser = serialize_for_transfer_with_ports(vm, arg(args, 0), transfer_val)?;
    with_bridge(vm, |st| {
        st.outbound_agent_messages
            .push(CrossAgentMessage::PostMessage {
                target_frame_id,
                target_epoch,
                source_frame_id,
                source_origin,
                target_origin,
                payload: ser.payload,
                port_ids: ser.port_ids,
                port_peers: ser.port_peers,
            });
        for buf in ser.buffered_port_messages {
            st.outbound_agent_messages
                .push(CrossAgentMessage::PortMessage {
                    port_id: buf.port_id,
                    peer_id: buf.peer_id,
                    payload: buf.payload,
                    transferred_port_ids: buf.transferred_port_ids,
                    transferred_port_peers: buf.transferred_port_peers,
                });
        }
    })?;
    Ok(js_undef())
}

fn queue_cross_agent_navigation(
    vm: &mut Vm,
    target_frame_id: u64,
    raw_url: String,
    replace: bool,
) -> EcmaResult<()> {
    let (caller_base, source_frame_id, source_origin) = with_caller_bridge(vm, |st| {
        let base = st
            .document_base_url_for(st.active_doc)
            .unwrap_or("about:blank")
            .to_owned();
        let src_fid = st.frame_tree.frame_id_for_doc(st.active_doc).unwrap_or(0);
        let src_origin = st.active_document_origin();
        (base, src_fid, src_origin)
    })?;
    let next = compute_next_href(&caller_base, raw_url);
    let Some(valid) = validate_script_navigation_url(&caller_base, &next) else {
        return Ok(());
    };
    with_bridge(vm, |st| {
        let navigation =
            axp_browser_ipc::WireNavigation::from_script(valid, replace, source_origin);
        st.outbound_agent_messages
            .push(CrossAgentMessage::Navigate {
                target_frame_id,
                navigation,
                source_frame_id,
            });
    })
}

fn make_remote_action_fn(vm: &mut Vm, frame_id: u64, kind: &'static str) -> EcmaResult<JsValue> {
    vm.alloc_host_method(Box::new(move |vm, _this, call_args| match kind {
        "postMessage" => queue_cross_agent_post_message(vm, frame_id, call_args),
        "focus" => {
            with_bridge(vm, |st| {
                st.outbound_agent_messages.push(CrossAgentMessage::Focus {
                    target_frame_id: frame_id,
                });
            })?;
            Ok(js_undef())
        }
        "blur" => {
            with_bridge(vm, |st| {
                st.outbound_agent_messages.push(CrossAgentMessage::Blur {
                    target_frame_id: frame_id,
                });
            })?;
            Ok(js_undef())
        }
        "close" => {
            with_bridge(vm, |st| {
                st.outbound_agent_messages.push(CrossAgentMessage::Close {
                    target_frame_id: frame_id,
                });
            })?;
            Ok(js_undef())
        }
        _ => Ok(js_undef()),
    }))
}

fn remote_win_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(window) = local_window(vm, this)? {
        return window_proxy::window_get(vm, &window, args);
    }
    let Some(target) = get_this_data::<RemoteWindowTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    remote_allowed_value(vm, target.frame_id, &key)
}

fn remote_allowed_value(vm: &mut Vm, frame_id: u64, key: &str) -> EcmaResult<JsValue> {
    match key {
        "postMessage" => make_remote_action_fn(vm, frame_id, "postMessage"),
        "focus" => make_remote_action_fn(vm, frame_id, "focus"),
        "blur" => make_remote_action_fn(vm, frame_id, "blur"),
        "close" => make_remote_action_fn(vm, frame_id, "close"),
        "location" => make_remote_location_proxy(vm, frame_id),
        "closed" => {
            let closed = with_bridge(vm, |st| {
                st.frame_tree.node(frame_id).is_none_or(|n| n.closed)
            })?;
            Ok(js_bool(closed))
        }
        "window" | "self" | "frames" => get_or_create_remote_window(vm, frame_id),
        "opener" => Ok(js_null()),
        "parent" => {
            let parent_id = with_bridge(vm, |st| st.frame_tree.parent_of(frame_id))?;
            get_or_create_remote_window(vm, parent_id.unwrap_or(frame_id))
        }
        "top" => {
            let top_id = with_bridge(vm, |st| st.frame_tree.root_frame_id())?;
            get_or_create_remote_window(vm, top_id)
        }
        "length" => {
            let count = with_bridge(vm, |st| st.frame_tree.children_of(frame_id).len())?;
            Ok(js_num(count as f64))
        }
        other => {
            if let Some(idx) = parse_frame_index(other) {
                let child = with_bridge(vm, |st| {
                    st.frame_tree.children_of(frame_id).get(idx).copied()
                })?;
                return match child {
                    Some(cid) => get_or_create_remote_window(vm, cid),
                    None => Ok(js_undef()),
                };
            }
            Err(throw_remote_security_error(vm, frame_id, other))
        }
    }
}

fn remote_win_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(window) = local_window(vm, this)? {
        return window_proxy::window_set(vm, &window, args);
    }
    let Some(target) = get_this_data::<RemoteWindowTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if key != "location" {
        return Err(throw_remote_security_error(vm, target.frame_id, &key));
    }
    let raw = vm.format_value(arg(args, 2));
    queue_cross_agent_navigation(vm, target.frame_id, raw, false).map(|()| js_bool(true))
}

fn remote_win_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(window) = local_window(vm, this)? {
        return window_proxy::window_has(vm, &window, args);
    }
    let Some(target) = get_this_data::<RemoteWindowTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_bool(false));
    }
    if REMOTE_WINDOW_ALLOWLIST.contains(&key.as_str()) {
        return Ok(js_bool(true));
    }
    if let Some(idx) = parse_frame_index(&key) {
        let len = with_bridge(vm, |st| st.frame_tree.children_of(target.frame_id).len())?;
        return Ok(js_bool(idx < len));
    }
    Err(throw_remote_security_error(vm, target.frame_id, &key))
}

fn remote_win_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(window) = local_window(vm, this)? {
        return window_proxy::window_own_desc(vm, &window, args);
    }
    let Some(target) = get_this_data::<RemoteWindowTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    if key == "location" {
        let fid = target.frame_id;
        let getter = vm.alloc_host_method(Box::new(move |vm, _, _| {
            make_remote_location_proxy(vm, fid)
        }))?;
        let setter = vm.alloc_host_method(Box::new(move |vm, _, call_args| {
            let raw = arg_str(vm, call_args, 0);
            queue_cross_agent_navigation(vm, fid, raw, false)?;
            Ok(js_undef())
        }))?;
        return make_accessor_desc(vm, getter, setter, false, true);
    }
    let val = remote_allowed_value(vm, target.frame_id, &key)?;
    make_data_desc(vm, val, false, false, true)
}

fn remote_win_deny(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let fid = get_this_data::<RemoteWindowTarget>(vm, this)
        .map(|t| t.frame_id)
        .unwrap_or(0);
    let key = arg_str(vm, args, 1);
    Err(throw_remote_security_error(vm, fid, &key))
}

fn remote_win_define(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    match local_window(vm, this)? {
        Some(window) => window_proxy::window_define(vm, &window, args),
        None => remote_win_deny(vm, this, args),
    }
}

fn remote_win_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    match local_window(vm, this)? {
        Some(window) => window_proxy::window_delete(vm, &window, args),
        None => remote_win_deny(vm, this, args),
    }
}

fn remote_win_get_proto(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    match local_window(vm, this)? {
        Some(window) => window_proxy::window_get_proto(vm, &window, args),
        None => remote_get_proto(vm, this, args),
    }
}

fn remote_win_set_proto(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    match local_window(vm, this)? {
        Some(window) => window_proxy::window_set_proto(vm, &window, args),
        None => remote_set_proto(vm, this, args),
    }
}

fn remote_win_own_keys(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(window) = local_window(vm, this)? {
        return window_proxy::window_own_keys(vm, &window, args);
    }
    let fid = get_this_data::<RemoteWindowTarget>(vm, this)
        .map(|t| t.frame_id)
        .unwrap_or(0);
    let count = with_bridge(vm, |st| st.frame_tree.children_of(fid).len())?;
    let mut keys = Vec::with_capacity(REMOTE_WINDOW_ALLOWLIST.len() + count);
    for idx in 0..count {
        keys.push(js_str(vm, &idx.to_string())?);
    }
    for &k in REMOTE_WINDOW_ALLOWLIST {
        keys.push(js_str(vm, k)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

/// Throw a `SecurityError` when `this` is the `Location` of a frame in another agent.
pub(crate) fn deny_remote_location_receiver(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<()> {
    let target = this
        .as_handle()
        .and_then(|h| vm.heap.proxy(h)?.handler.as_handle())
        .and_then(|h| vm.host_data::<RemoteLocationTarget>(h))
        .copied();
    match target {
        Some(target) => Err(throw_remote_security_error(
            vm,
            target.frame_id,
            &format!("location.{prop}"),
        )),
        None => Ok(()),
    }
}

fn make_remote_location_proxy(vm: &mut Vm, frame_id: u64) -> EcmaResult<JsValue> {
    let target = vm.heap.alloc_object(vm.object_proto())?;
    let handler =
        install_host_data_object(vm, vm.object_proto(), RemoteLocationTarget { frame_id })?;
    define_stateless_method(vm, handler, "get", remote_loc_get)?;
    define_stateless_method(vm, handler, "set", remote_loc_set)?;
    define_stateless_method(vm, handler, "has", remote_loc_has)?;
    define_stateless_method(vm, handler, "getOwnPropertyDescriptor", remote_loc_desc)?;
    define_stateless_method(vm, handler, "defineProperty", remote_loc_deny)?;
    define_stateless_method(vm, handler, "deleteProperty", remote_loc_deny)?;
    define_stateless_method(vm, handler, "getPrototypeOf", remote_get_proto)?;
    define_stateless_method(vm, handler, "setPrototypeOf", remote_set_proto)?;
    define_stateless_method(vm, handler, "isExtensible", remote_is_extensible)?;
    define_stateless_method(vm, handler, "preventExtensions", remote_prevent_extensions)?;
    define_stateless_method(vm, handler, "ownKeys", remote_loc_own_keys)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn make_remote_loc_replace_fn(vm: &mut Vm, frame_id: u64) -> EcmaResult<JsValue> {
    vm.alloc_host_method(Box::new(move |vm, _, call_args| {
        let raw = arg_str(vm, call_args, 0);
        queue_cross_agent_navigation(vm, frame_id, raw, true)?;
        Ok(js_undef())
    }))
}

fn remote_loc_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    if key == "replace" {
        return make_remote_loc_replace_fn(vm, target.frame_id);
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key = arg_str(vm, args, 1);
    if key == "href" {
        let raw = arg_str(vm, args, 2);
        queue_cross_agent_navigation(vm, target.frame_id, raw, false)?;
        return Ok(js_bool(true));
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_bool(false));
    }
    if matches!(key.as_str(), "href" | "replace") {
        return Ok(js_bool(true));
    }
    Err(throw_remote_security_error(
        vm,
        target.frame_id,
        &format!("location.{key}"),
    ))
}

fn remote_loc_desc(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(target) = get_this_data::<RemoteLocationTarget>(vm, this).copied() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if is_cross_origin_silent_key(vm, key_val, &key) {
        return Ok(js_undef());
    }
    match key.as_str() {
        "href" => {
            let fid = target.frame_id;
            let setter = vm.alloc_host_method(Box::new(move |vm, _, call_args| {
                let raw = arg_str(vm, call_args, 0);
                queue_cross_agent_navigation(vm, fid, raw, false)?;
                Ok(js_undef())
            }))?;
            make_accessor_desc(vm, js_undef(), setter, false, true)
        }
        "replace" => {
            let f = make_remote_loc_replace_fn(vm, target.frame_id)?;
            make_data_desc(vm, f, false, false, true)
        }
        _ => Err(throw_remote_security_error(
            vm,
            target.frame_id,
            &format!("location.{key}"),
        )),
    }
}

fn remote_loc_deny(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let fid = get_this_data::<RemoteLocationTarget>(vm, this)
        .map(|t| t.frame_id)
        .unwrap_or(0);
    let key = arg_str(vm, args, 1);
    Err(throw_remote_security_error(
        vm,
        fid,
        &format!("location.{key}"),
    ))
}

fn remote_loc_own_keys(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let k1 = js_str(vm, "href")?;
    let k2 = js_str(vm, "replace")?;
    Ok(JsValue::from_handle(alloc_array(vm, vec![k1, k2])?))
}

fn remote_get_proto(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(JsValue::null())
}

fn remote_set_proto(_vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(arg(args, 1).is_null()))
}

fn remote_is_extensible(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(true))
}

fn remote_prevent_extensions(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_bool(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::SlabDom;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, FetchCacheMap, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;
    use ecmar::Realm;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn test_realm() -> (Realm, Rc<RefCell<DomBridgeState>>) {
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            SlabDom::new(),
            JsLimits::default(),
            Some("https://a.example/".to_owned()),
            FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        (realm, state)
    }

    #[test]
    fn remote_window_eviction_clears_cache_entries() {
        let (mut realm, _state) = test_realm();
        let p1 = get_or_create_remote_window(realm.vm_mut(), 42).unwrap();
        evict_remote_windows(realm.vm_mut(), &[42]);
        let p2 = get_or_create_remote_window(realm.vm_mut(), 42).unwrap();
        assert_ne!(p1, p2);
    }

    fn realm_with_cross_origin_iframe() -> (Realm, Rc<RefCell<DomBridgeState>>, u64) {
        let (mut realm, state) = test_realm();
        let frame_id = {
            let mut st = state.borrow_mut();
            st.dom = crate::dom::parse_html_chunked(
                "<!doctype html><body><iframe src='https://b.example/'></iframe></body>",
            );
            let slot = st
                .dom
                .iter_slots()
                .find(|s| s.tag() == Some("iframe"))
                .unwrap()
                .slot_index;
            let (frame_id, _) = st.frame_tree.resolve_or_attach_child(None, slot, "");
            st.frame_tree.update_navigation(
                frame_id,
                "https://b.example/",
                "https://b.example",
                false,
                true,
            );
            st.frame_tree.detach_local_doc(frame_id);
            frame_id
        };
        realm
            .eval(
                "function errName(f) { try { f(); return 'none'; } catch (e) { return e.name; } }",
            )
            .unwrap();
        (realm, state, frame_id)
    }

    #[test]
    fn indexed_frame_is_the_cross_origin_content_window() {
        let (mut realm, _state, _) = realm_with_cross_origin_iframe();
        let out = realm
            .eval(
                r#"
                var cw = document.querySelector('iframe').contentWindow;
                var href = Object.getOwnPropertyDescriptor(location, 'href')
                    || Object.getOwnPropertyDescriptor(Object.getPrototypeOf(location), 'href');
                [window.frames[0] === cw,
                 errName(function () { return window.frames[0].document; }),
                 errName(function () { return href.get.call(cw.location); })].join('|')
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.vm().format_value(out),
            "true|SecurityError|SecurityError"
        );
    }

    #[test]
    fn removing_the_only_cross_origin_iframe_releases_its_frame() {
        for script in [
            "document.body.removeChild(document.querySelector('iframe'))",
            "document.querySelector('iframe').remove()",
            "document.body.innerHTML = ''",
            "document.body.textContent = ''",
            "document.body.replaceChildren()",
            "document.querySelector('iframe').outerHTML = '<p></p>'",
        ] {
            let (mut realm, state, frame_id) = realm_with_cross_origin_iframe();
            realm.eval(script).unwrap();
            let st = state.borrow();
            assert_eq!(st.removed_frame_ids, vec![frame_id], "{script}");
            assert!(st.frame_tree.node(frame_id).is_none(), "{script}");
        }
    }

    #[test]
    fn sandboxed_primary_document_has_an_opaque_origin() {
        let (mut realm, state, frame_id) = realm_with_cross_origin_iframe();
        {
            let mut st = state.borrow_mut();
            st.frame_tree
                .update_navigation(frame_id, "https://a.example/s", "null", true, true);
            st.frame_tree = st.frame_tree.for_agent(&HashMap::from([(frame_id, None)]));
        }
        let out = realm
            .eval("location.origin + '|' + errName(function () { return localStorage.length; })")
            .unwrap();
        assert_eq!(realm.vm().format_value(out), "null|SecurityError");
    }

    #[test]
    fn remote_window_preserves_proxy_identity() {
        let (mut realm, _state) = test_realm();
        let p1 = get_or_create_remote_window(realm.vm_mut(), 42).unwrap();
        let p2 = get_or_create_remote_window(realm.vm_mut(), 42).unwrap();
        let p3 = get_or_create_remote_window(realm.vm_mut(), 43).unwrap();
        assert_eq!(p1, p2);
        assert_ne!(p1, p3);
    }

    #[test]
    fn remote_window_blocks_disallowed_props_and_allows_post_message_and_nav() {
        let (mut realm, state) = test_realm();
        let proxy = get_or_create_remote_window(realm.vm_mut(), 77).unwrap();
        realm.vm_mut().set_global("remoteWin", proxy);

        let blocked = realm
            .eval(
                "(function(){ try { return remoteWin.document; } catch (e) { return e.name; } })()",
            )
            .unwrap();
        assert_eq!(realm.vm().format_value(blocked), "SecurityError");

        realm
            .eval("remoteWin.postMessage({ ok: true }, '*');")
            .unwrap();
        realm
            .eval("remoteWin.location = 'https://b.example/next';")
            .unwrap();
        realm
            .eval("remoteWin.location.replace('javascript:alert(1)');")
            .unwrap();
        realm
            .eval("remoteWin.location.replace('https://b.example/replaced');")
            .unwrap();

        let msgs = state.borrow().outbound_agent_messages.clone();
        assert_eq!(msgs.len(), 3);
        assert!(matches!(
            &msgs[0],
            CrossAgentMessage::PostMessage { target_frame_id: 77, target_origin, .. } if target_origin == "*"
        ));
        assert!(matches!(
            &msgs[1],
            CrossAgentMessage::Navigate { target_frame_id: 77, navigation, .. } if navigation.url == "https://b.example/next" && !navigation.replace
        ));
        assert!(matches!(
            &msgs[2],
            CrossAgentMessage::Navigate { target_frame_id: 77, navigation, .. } if navigation.url == "https://b.example/replaced" && navigation.replace
        ));
    }
}
