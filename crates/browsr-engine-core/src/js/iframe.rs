//! Same-origin `<iframe>` child browsing contexts for `ecmar`.
//!
//! Each child iframe owns an isolated [`SlabDom`] tree and URL inside [`DomBridgeState`]
//! and its own script realm inside the parent VM: own globals, built-ins and web APIs. Windows of
//! one VM reach each other through their `WindowProxy`. Cross-origin and opaque-origin frames run
//! in separate VM agents.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::backend::JsLimits;
use crate::js::child_realm::{create_child_realm, is_windowless_doc, with_doc_realm};
use crate::js::dom_bridge::{DomBridgeState, build_document_object_for, with_bridge};
use crate::js::dom_bridge_install::{
    WindowLinks, WindowMethod, finish_window, install_window_apis, install_window_global_bindings,
};
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_stateless_accessor, define_stateless_method, get_this_data,
    js_null, js_str, js_undef, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe_lifecycle::{
    child_doc_close, child_doc_open, child_doc_write, child_doc_writeln,
};
pub(crate) use crate::js::iframe_lifecycle::{
    dispatch_iframe_lifecycle_and_load, eval_child_script_in_context,
};
use crate::js::iframe_src::{build_child_location, reset_iframe_for_src};
pub(crate) use crate::js::iframe_store::{
    ABOUT_BLANK_HTML, ChildFrameDoc, ChildWindowHandle, DocumentHandle, NESTED_DOC_ID_BASE,
    child_window_store, child_window_store_mut, ensure_child_frame_doc,
    ensure_child_window_store_root, lookup_frame_origin, resolve_child_doc_id, swap_active_doc,
};
use crate::js::realm_document::DETACHED_DOC_ID;

/// Parse `<iframe sandbox="...">` attribute into `(opaque_origin, allow_scripts)`.
///
/// When `sandbox` is absent, returns `(false, true)`.
/// When `sandbox` is present, `opaque_origin` is `true` unless `allow-same-origin` is listed,
/// and `allow_scripts` is `false` unless `allow-scripts` is listed.
#[must_use]
pub(crate) fn parse_iframe_sandbox_flags(sandbox_attr: Option<&str>) -> (bool, bool) {
    let Some(val) = sandbox_attr else {
        return (false, true);
    };
    let mut allow_same_origin = false;
    let mut allow_scripts = false;
    for tok in val.split_ascii_whitespace() {
        if tok.eq_ignore_ascii_case("allow-same-origin") {
            allow_same_origin = true;
        } else if tok.eq_ignore_ascii_case("allow-scripts") {
            allow_scripts = true;
        }
    }
    (!allow_same_origin, allow_scripts)
}

/// Return whether the `sandbox` attribute of an `<iframe>` keeps the frame from saving files.
#[must_use]
pub(crate) fn sandbox_blocks_files(sandbox_attr: Option<&str>) -> bool {
    sandbox_attr.is_some_and(|flags| {
        !flags
            .split_ascii_whitespace()
            .any(|flag| flag.eq_ignore_ascii_case("allow-downloads"))
    })
}

/// Resolve a JS `Document` (`DocumentHandle`) to the live document-root [`ElementHandle`].
#[must_use]
pub(crate) fn document_element_handle(vm: &Vm, this: JsValue) -> Option<ElementHandle> {
    let doc_id = get_this_data::<DocumentHandle>(vm, this)?.doc_id;
    with_target_dom(vm, doc_id, |dom, _, _| {
        let slot = dom.document_slot();
        dom.get(slot).map(|node| ElementHandle {
            slot,
            generation: node.generation,
            doc_id,
        })
    })
    .ok()
    .flatten()
}

/// Read the `doc_id` from a JS `document` receiver (`None` for the main document).
#[must_use]
pub(crate) fn read_doc_id(vm: &Vm, this: JsValue) -> Option<u32> {
    get_this_data::<DocumentHandle>(vm, this).and_then(|h| h.doc_id)
}

/// Execute `f` against `doc_id`'s [`SlabDom`] without swapping `state.active_doc`.
pub(crate) fn with_target_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &JsLimits, bool) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| {
        let has_frames = state.has_iframes();
        match state.dom_for(doc_id) {
            Some(dom) => f(dom, &state.limits, has_frames),
            None => f(&SlabDom::default(), &state.limits, false),
        }
    })
}

/// Execute `f` mutably against `doc_id`'s [`SlabDom`] without swapping `state.active_doc`.
///
/// `f` can change the DOM. The observers hear of it in the next microtask.
pub(crate) fn with_target_dom_mut<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut SlabDom, &mut bool, &JsLimits, bool) -> R,
) -> EcmaResult<R> {
    let out = edit_target_dom(vm, doc_id, f)?;
    crate::js::mutation_observer::report_changes(vm, doc_id);
    Ok(out)
}

/// Execute `f` as [`with_target_dom_mut`] does, while the caller still reads script values.
///
/// The caller must call `mutation_observer::report_changes` after it.
pub(crate) fn edit_target_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut SlabDom, &mut bool, &JsLimits, bool) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| match state.target_dom_mut_parts(doc_id) {
        Some((dom, mutated, limits, has_frames)) => {
            dom.begin_change_group();
            f(dom, mutated, limits, has_frames)
        }
        None => f(&mut SlabDom::default(), &mut false, &state.limits, false),
    })
}

/// Execute `f` with `doc_id`'s [`SlabDom`] temporarily swapped into `state.dom`.
///
/// `f` can change the DOM. The observers hear of it in the next microtask.
pub(crate) fn with_doc_dom<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    change_doc_dom(vm, doc_id, |_, state| f(state))
}

/// Execute `f` as [`with_doc_dom`] does. `f` can read script values too.
pub(crate) fn change_doc_dom<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&Vm, &mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    let shared = &*vm;
    let (out, has_changes, has_reactions) = read_doc_dom(shared, doc_id, |state| {
        let out = f(shared, state);
        let has_changes = state.dom.has_new_changes();
        (out, has_changes, state.dom.has_reactions())
    })?;
    if has_changes {
        crate::js::mutation_observer::queue_delivery(vm);
    }
    if has_reactions {
        crate::js::dom_constructors::note_reactions(vm, doc_id);
    }
    Ok(out)
}

/// Execute `f`, which only reads the DOM of `doc_id`.
///
/// When `f` changes the DOM, the caller must call `mutation_observer::report_changes` after it.
pub(crate) fn read_doc_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    with_bridge(vm, |state| {
        if let Some(id) = doc_id
            && state.active_doc != Some(id)
            && !state.child_frames.contains_key(&id)
        {
            return with_empty_dom(state, f);
        }
        let prev = swap_active_doc(state, doc_id);
        state.dom.begin_change_group();
        let out = f(state);
        let _ = swap_active_doc(state, prev);
        out
    })
}

/// Run `f` on an empty document. Script that outlives its frame reads its document this way.
fn with_empty_dom<R>(state: &mut DomBridgeState, f: impl FnOnce(&mut DomBridgeState) -> R) -> R {
    let prev = swap_active_doc(state, Some(DETACHED_DOC_ID));
    let detached = std::mem::take(&mut state.dom);
    let out = f(state);
    state.dom = detached;
    let _ = swap_active_doc(state, prev);
    out
}

/// Return `true` when `tag` is `"iframe"` (ASCII case-insensitive).
#[must_use]
pub(crate) fn is_iframe_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("iframe")
}

/// Attach `iframe` accessors (`contentWindow`, `contentDocument`, `onload`, `onerror`, `src`, `srcdoc`).
pub(crate) fn attach_iframe_accessors(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    type Getter = Box<dyn Fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>>;
    type Setter = Box<dyn Fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>>;
    let ro: [(&str, Getter); 2] = [
        ("contentWindow", Box::new(element_get_content_window)),
        ("contentDocument", Box::new(element_get_content_document)),
    ];
    for (name, g) in ro {
        define_accessor(vm, obj, name, Some(g), None)?;
    }
    let rw: [(&str, Getter, Setter); 4] = [
        (
            "onload",
            Box::new(|vm, this, _| get_iframe_handler(vm, this, false)),
            Box::new(|vm, this, a| set_iframe_handler(vm, this, a, false)),
        ),
        (
            "onerror",
            Box::new(|vm, this, _| get_iframe_handler(vm, this, true)),
            Box::new(|vm, this, a| set_iframe_handler(vm, this, a, true)),
        ),
        (
            "src",
            Box::new(element_get_iframe_src),
            Box::new(element_set_iframe_src),
        ),
        (
            "srcdoc",
            Box::new(|vm, this, _| get_iframe_attr(vm, this, "srcdoc")),
            Box::new(element_set_iframe_srcdoc),
        ),
    ];
    for (name, g, s) in rw {
        define_accessor(vm, obj, name, Some(g), Some(s))?;
    }
    Ok(())
}

/// Return the cached child `Document` JS object for `(doc_id, generation)`.
pub(crate) fn get_or_create_child_document(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    let cached = |vm: &Vm| {
        child_window_store(vm)
            .and_then(|s| s.documents.get(&doc_id))
            .filter(|(g, _)| *g == generation)
            .map(|(_, h)| *h)
    };
    if let Some(doc) = cached(vm) {
        return Ok(doc);
    }
    if is_windowless_doc(vm, doc_id) {
        let doc = with_doc_realm(vm, Some(doc_id), |vm| {
            build_document_object_for(vm, Some(doc_id))
        })?;
        if let Some(store) = child_window_store_mut(vm) {
            store.documents.insert(doc_id, (generation, doc));
        }
        return Ok(doc);
    }
    get_or_create_child_window(vm, doc_id, generation)?;
    cached(vm).ok_or_else(|| type_error("iframe document is not available"))
}

/// Return the global object of child frame `(doc_id, generation)`.
///
/// The first call creates a realm with its own copy of the language and web APIs.
pub(crate) fn get_or_create_child_window(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<Handle> {
    let replaced = with_bridge(vm, |state| {
        ensure_child_frame_doc(state, doc_id, generation)
    })?;
    if replaced {
        crate::js::iframe_globals::cleanup_child_frame_state(vm, doc_id);
    }
    if let Some(store) = child_window_store(vm)
        && let Some((existing_gen, obj)) = store.windows.get(&doc_id)
        && *existing_gen == generation
    {
        return Ok(*obj);
    }
    if is_windowless_doc(vm, doc_id) {
        return Err(type_error("the document has no window"));
    }
    let (parent_doc_id, iframe_slot) = lookup_frame_origin(vm, doc_id);
    let handle = ChildWindowHandle {
        iframe_slot,
        generation,
        doc_id,
        parent_doc_id,
        location: None,
    };
    create_child_realm(vm, doc_id, generation, |vm| build_child_window(vm, handle))
}

fn build_child_window(vm: &mut Vm, mut handle: ChildWindowHandle) -> EcmaResult<Handle> {
    let ChildWindowHandle {
        doc_id, generation, ..
    } = handle;
    let (window_obj, document_obj) = install_window_apis(vm, Some(doc_id))?;
    crate::js::internal_roots::pin_realm_gc_root(vm, window_obj);
    let location = build_child_location(vm, &handle)?;
    crate::js::internal_roots::pin_realm_gc_root(vm, location);
    handle.location = Some(location);
    vm.set_host_data(window_obj, Box::new(handle))?;
    crate::js::window_events::set_own_window(vm, window_obj);
    for (name, func) in [
        (
            "importNode",
            crate::js::dom_ranges::document_import_node as WindowMethod,
        ),
        ("open", child_doc_open),
        ("write", child_doc_write),
        ("writeln", child_doc_writeln),
        ("close", child_doc_close),
    ] {
        define_stateless_method(vm, document_obj, name, func)?;
    }
    if let Some(store) = child_window_store_mut(vm) {
        store.windows.insert(doc_id, (generation, window_obj));
        store.documents.insert(doc_id, (generation, document_obj));
    }
    let links = child_window_links(vm, window_obj, &handle)?;
    install_window_global_bindings(vm, window_obj, document_obj, &links)?;
    crate::js::location::record_location_object(vm, location);
    define_stateless_accessor(
        vm,
        window_obj,
        "location",
        Some(child_window_get_location),
        Some(child_window_set_location),
    )?;
    define_stateless_accessor(
        vm,
        window_obj,
        "origin",
        Some(child_window_get_origin),
        None,
    )?;
    define_stateless_accessor(
        vm,
        window_obj,
        "frameElement",
        Some(child_window_get_frame_element),
        None,
    )?;
    let frame_element = child_window_get_frame_element(vm, links.window, &[])?;
    vm.set_global("frameElement", frame_element);
    finish_window(vm, window_obj)?;
    Ok(window_obj)
}

/// Connect the frame's proxy to `window_obj` and find its parent and top windows.
fn child_window_links(
    vm: &mut Vm,
    window_obj: Handle,
    handle: &ChildWindowHandle,
) -> EcmaResult<WindowLinks> {
    let (frame_id, parent_id, top_id) = with_bridge(vm, |st| {
        // The host can supply the document of a frame before script asks for the frame.
        let frame_id = st
            .frame_tree
            .frame_id_for_doc(Some(handle.doc_id))
            .unwrap_or_else(|| {
                st.frame_tree
                    .resolve_or_attach_child(handle.parent_doc_id, handle.iframe_slot, "")
                    .0
            });
        let top_id = st.frame_tree.root_frame_id();
        let parent_id = st.frame_tree.parent_of(frame_id).unwrap_or(top_id);
        (frame_id, parent_id, top_id)
    })?;
    Ok(WindowLinks {
        window: crate::js::remote_window::bind_frame_window(vm, frame_id, window_obj)?,
        parent: crate::js::remote_window::get_or_create_remote_window(vm, parent_id)?,
        top: crate::js::remote_window::get_or_create_remote_window(vm, top_id)?,
    })
}

fn child_window_get_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "origin")?;
    let origin = with_bridge(vm, |st| st.document_origin_for(Some(h.doc_id)))?;
    js_str(vm, &origin)
}

/// Return the child window that `this` refers to. A bare call uses the window of the current realm.
pub(crate) fn window_receiver(vm: &Vm, this: JsValue) -> EcmaResult<ChildWindowHandle> {
    let receiver = if this.is_nullish() {
        crate::js::window_events::own_child_window(vm).map_or(this, JsValue::from_handle)
    } else {
        this
    };
    get_this_data::<ChildWindowHandle>(vm, receiver)
        .copied()
        .ok_or_else(|| type_error("Illegal invocation"))
}

fn require_same_origin_child_win(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<ChildWindowHandle> {
    let h = window_receiver(vm, this)?;
    if crate::js::cross_origin::is_cross_origin_target(vm, Some(h.doc_id)) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            Some(h.doc_id),
            prop,
        ));
    }
    Ok(h)
}

fn child_window_get_location(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "location")?;
    Ok(h.location.map_or_else(js_undef, JsValue::from_handle))
}

fn child_window_set_location(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "location")?;
    if let Some(loc) = h.location {
        return crate::js::iframe_src::child_loc_set_href(vm, JsValue::from_handle(loc), args);
    }
    Ok(js_undef())
}

fn child_window_get_frame_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_win(vm, this, "frameElement")?;
    let same_origin = with_bridge(vm, |st| {
        let parent_is_local = st
            .frame_tree
            .frame_id_for_doc(Some(h.doc_id))
            .and_then(|fid| st.frame_tree.parent_of(fid))
            .is_some_and(|pfid| st.frame_tree.is_local_frame(pfid));
        parent_is_local && st.is_same_origin_docs(Some(h.doc_id), h.parent_doc_id)
    })?;
    if !same_origin {
        return Ok(js_null());
    }
    let el = make_element_object(
        ElementHandle {
            slot: h.iframe_slot,
            generation: h.generation,
            doc_id: h.parent_doc_id,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(el))
}

/// Property getter for `iframe.contentWindow`.
pub(crate) fn element_get_content_window(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    if !is_connected(vm, &h)? {
        return Ok(js_null());
    }
    let (frame_id, doc_id, is_local) = with_bridge(vm, |st| {
        let (fid, did) = st.frame_tree.resolve_or_attach_child(h.doc_id, h.slot, "");
        let local = st.frame_tree.is_local_frame(fid);
        (fid, did, local)
    })?;
    if is_local {
        let _ = get_or_create_child_window(vm, doc_id, h.generation)?;
    }
    crate::js::remote_window::get_or_create_remote_window(vm, frame_id)
}

/// Return `true` when the node is in the tree of its document. Only then a frame has a window.
fn is_connected(vm: &Vm, handle: &ElementHandle) -> EcmaResult<bool> {
    read_doc_dom(vm, handle.doc_id, |state| {
        crate::js::dom_index::is_connected_to_document(&state.dom, handle.slot)
    })
}

/// Property getter for `iframe.contentDocument`.
pub(crate) fn element_get_content_document(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    if !is_connected(vm, &h)? {
        return Ok(js_null());
    }
    let is_remote = with_bridge(vm, |st| {
        st.frame_tree
            .frame_id_for_parent_slot(h.doc_id, h.slot)
            .and_then(|fid| st.frame_tree.node(fid))
            .is_some_and(|n| n.remote_process || !st.frame_tree.is_local_frame(n.frame_id))
    })?;
    if is_remote {
        return Ok(js_null());
    }
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let same_origin = with_bridge(vm, |st| {
        st.frame_tree
            .frame_id_for_doc(Some(doc_id))
            .is_some_and(|fid| st.frame_tree.is_local_frame(fid))
    })? && !crate::js::cross_origin::is_cross_origin_target(vm, Some(doc_id));
    if !same_origin {
        return Ok(js_null());
    }
    let doc = get_or_create_child_document(vm, doc_id, h.generation)?;
    Ok(JsValue::from_handle(doc))
}

fn get_iframe_attr(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = with_target_dom(vm, h.doc_id, |dom, _, _| {
        dom.get_checked(h.slot, h.generation)
            .and_then(|n| n.attr(attr))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn get_iframe_handler(vm: &mut Vm, this: JsValue, is_error: bool) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    if let Some(store) = child_window_store(vm) {
        let map = if is_error {
            &store.onerror_handlers
        } else {
            &store.onload_handlers
        };
        if let Some((g, cb)) = map.get(&doc_id)
            && *g == h.generation
        {
            return Ok(*cb);
        }
    }
    Ok(JsValue::null())
}

fn set_iframe_handler(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    is_error: bool,
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    let val = args.first().copied().unwrap_or_else(JsValue::undefined);
    if let Some(store) = child_window_store_mut(vm) {
        let map = if is_error {
            &mut store.onerror_handlers
        } else {
            &mut store.onload_handlers
        };
        if !val.is_nullish() {
            map.insert(doc_id, (h.generation, val));
        } else {
            map.remove(&doc_id);
        }
    }
    Ok(JsValue::undefined())
}

/// Property getter for `iframe.src`.
pub(crate) fn element_get_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let out = with_doc_dom(vm, handle.doc_id, |state| {
        crate::js::focus_forms::resolve_url_attr(state, &handle, "src", false)
    })?;
    js_str(vm, &out)
}

fn set_iframe_attr(vm: &mut Vm, h: &ElementHandle, attr: &str, value: &str) -> EcmaResult<()> {
    with_target_dom_mut(vm, h.doc_id, |dom, mutated, _, _| {
        if let Some(n) = dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr(attr, value.to_owned());
            *mutated = true;
        }
    })
}

/// Property setter for `iframe.src`.
pub(crate) fn element_set_iframe_src(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    set_iframe_attr(vm, &h, "src", &value)?;
    reset_iframe_for_src(vm, doc_id, h.generation, &value)?;
    Ok(JsValue::undefined())
}

/// Property setter for `iframe.srcdoc`.
pub(crate) fn element_set_iframe_srcdoc(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let doc_id = resolve_child_doc_id(vm, h.doc_id, h.slot);
    set_iframe_attr(vm, &h, "srcdoc", &value)?;
    let parsed = parse_html_chunked(&value);
    let (opaque_origin, allow_scripts) = with_target_dom(vm, h.doc_id, |dom, _, _| {
        parse_iframe_sandbox_flags(
            dom.get_checked(h.slot, h.generation)
                .and_then(|n| n.attr("sandbox")),
        )
    })?;
    crate::js::iframe_globals::cleanup_child_frame_state_for_nav(vm, doc_id);
    with_bridge(vm, |st| {
        let parent_url = st.document_base_url_for(h.doc_id).map(str::to_owned);
        let _ = ensure_child_frame_doc(st, doc_id, h.generation);
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            child.loaded = false;
            child.url = "about:srcdoc".to_owned();
            child.opaque_origin = opaque_origin;
            child.allow_scripts = allow_scripts;
            child.inherited_origin_url = parent_url;
            child.write_buf.clear();
            if st.active_doc == Some(doc_id) {
                st.dom = parsed;
            } else {
                child.dom = parsed;
            }
            st.dom_mutated = true;
        }
    })?;
    if let Some(store) = child_window_store_mut(vm) {
        store.executed_script_counts.remove(&(doc_id, h.generation));
    }
    Ok(JsValue::undefined())
}

/// Load `valid_url` in a child `<iframe>`, as `location = url` does. Its `src` attribute stays.
pub(crate) fn navigate_child_iframe(vm: &mut Vm, this: JsValue, valid_url: &str) -> EcmaResult<()> {
    let Some(h) = get_this_data::<ChildWindowHandle>(vm, this).copied() else {
        return Ok(());
    };
    let caller = crate::js::realm_document::with_caller_bridge(vm, |st| st.active_doc)?;
    crate::js::activation::navigate_iframe_to(
        vm,
        caller,
        (h.parent_doc_id, h.iframe_slot, h.generation),
        valid_url.to_owned(),
    )
}
