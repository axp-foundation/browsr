//! Child `<iframe>` `location` construction, `src` resets, `blob:` loading, and
//! top-level declaration scanning.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, get_this_data, install_host_data_object, js_str,
    type_error,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{ChildWindowHandle, child_window_store_mut, ensure_child_frame_doc};
use crate::js::iframe_lifecycle::{
    ChildScriptEntry, collect_child_scripts, dispatch_iframe_lifecycle_and_load,
    eval_child_script_in_context, report_child_script_error, resolve_child_script_src,
};
use crate::js::location::{
    compute_next_hash, compute_next_href, compute_next_search, is_hash_only_change,
    validate_script_navigation_url,
};

/// Build a child iframe's `location` JS object bound to `(doc_id, iframe_slot, generation)`.
pub(crate) fn build_child_location(vm: &mut Vm, window: &ChildWindowHandle) -> EcmaResult<Handle> {
    let loc = install_host_data_object(vm, vm.object_proto(), *window)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, JsValue::from_handle(loc));
    let res = attach_child_location_accessors(vm, loc);
    restore_gc_roots(vm, mark);
    res.map(|()| loc)
}

fn attach_child_location_accessors(vm: &mut Vm, loc: Handle) -> EcmaResult<()> {
    type UrlPartFn = fn(Url) -> String;
    let ro: [(&str, UrlPartFn); 5] = [
        ("protocol", |p| format!("{}:", p.scheme())),
        ("host", |p| {
            p.host_str().map_or_else(String::new, |h| {
                p.port()
                    .map_or_else(|| h.to_owned(), |pt| format!("{h}:{pt}"))
            })
        }),
        ("hostname", |p| p.host_str().unwrap_or_default().to_owned()),
        ("port", |p| {
            p.port().map_or_else(String::new, |v| v.to_string())
        }),
        ("pathname", |p| p.path().to_owned()),
    ];
    for (name, extract) in ro {
        define_accessor(
            vm,
            loc,
            name,
            Some(Box::new(move |vm, t, _| child_loc_part(vm, t, extract))),
            None,
        )?;
    }
    define_accessor(
        vm,
        loc,
        "origin",
        Some(Box::new(|vm, t, _| {
            let h = require_same_origin_child_loc(vm, t, "location.origin")?;
            let origin = with_bridge(vm, |st| st.document_origin_for(Some(h.doc_id)))?;
            js_str(vm, &origin)
        })),
        None,
    )?;
    define_accessor(
        vm,
        loc,
        "href",
        Some(Box::new(child_loc_href)),
        Some(Box::new(child_loc_set_href)),
    )?;
    define_accessor(
        vm,
        loc,
        "search",
        Some(Box::new(|vm, t, _| {
            child_loc_part(vm, t, |p| {
                p.query()
                    .filter(|q| !q.is_empty())
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default()
            })
        })),
        Some(Box::new(|vm, t, a| {
            let _ = require_same_origin_child_loc(vm, t, "location.search")?;
            let cur = read_child_loc_url(vm, t);
            let next = compute_next_search(&cur, &arg_str(vm, a, 0));
            if let Some(valid) = validate_script_navigation_url(&cur, &next) {
                crate::js::iframe::navigate_child_iframe(vm, t, &valid)?;
            }
            Ok(JsValue::undefined())
        })),
    )?;
    define_accessor(
        vm,
        loc,
        "hash",
        Some(Box::new(child_loc_get_hash)),
        Some(Box::new(child_loc_set_hash)),
    )?;
    define_method(vm, loc, "toString", Box::new(child_loc_href))?;
    define_method(vm, loc, "assign", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "replace", Box::new(child_loc_set_href))?;
    define_method(vm, loc, "reload", Box::new(child_loc_reload))?;
    Ok(())
}

fn child_loc_get_hash(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    child_loc_part(vm, t, |p| {
        p.fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default()
    })
}

fn child_loc_set_hash(vm: &mut Vm, t: JsValue, a: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_same_origin_child_loc(vm, t, "location.hash")?;
    let old_url = read_child_loc_url(vm, t);
    let next_url = compute_next_hash(&old_url, &arg_str(vm, a, 0));
    write_child_loc_url(vm, t, next_url.clone());
    crate::js::location::dispatch_hashchange(vm, Some(h.doc_id), &old_url, &next_url);
    Ok(JsValue::undefined())
}

fn read_child_loc_url(vm: &Vm, this: JsValue) -> String {
    get_this_data::<ChildWindowHandle>(vm, this)
        .and_then(|h| {
            with_bridge(vm, |st| {
                st.child_frames.get(&h.doc_id).map(|c| c.url.clone())
            })
            .ok()
            .flatten()
        })
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| "about:blank".to_owned())
}

/// Return the URL that relative URLs of the child document resolve against.
///
/// An `about:blank` document uses the URL of the document that created it.
fn read_child_base_url(vm: &Vm, this: JsValue) -> Option<String> {
    let doc_id = get_this_data::<ChildWindowHandle>(vm, this)?.doc_id;
    with_bridge(vm, |st| {
        st.document_base_url_for(Some(doc_id)).map(str::to_owned)
    })
    .ok()
    .flatten()
}

fn write_child_loc_url(vm: &Vm, this: JsValue, next: String) {
    if let Some(id) = get_this_data::<ChildWindowHandle>(vm, this).map(|h| h.doc_id) {
        let _ = with_bridge(vm, |st| {
            if let Some(frame) = st.child_frames.get_mut(&id) {
                frame.url = next;
            }
        });
    }
}

fn require_same_origin_child_loc(
    vm: &mut Vm,
    this: JsValue,
    prop: &str,
) -> EcmaResult<ChildWindowHandle> {
    crate::js::remote_location::deny_remote_location_receiver(vm, this, prop)?;
    if let Some(target_doc_id) = crate::js::cross_origin::is_cross_origin_location_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc_id,
            prop,
        ));
    }
    let Some(h) = get_this_data::<ChildWindowHandle>(vm, this).copied() else {
        return Err(type_error("Illegal invocation"));
    };
    if crate::js::cross_origin::is_cross_origin_target(vm, Some(h.doc_id)) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            Some(h.doc_id),
            prop,
        ));
    }
    Ok(h)
}

fn child_loc_part(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(Url) -> String,
) -> EcmaResult<JsValue> {
    let _ = require_same_origin_child_loc(vm, this, "location")?;
    let u = read_child_loc_url(vm, this);
    let part = Url::parse(&u).map_or_else(|_| String::new(), f);
    js_str(vm, &part)
}

fn child_loc_href(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = require_same_origin_child_loc(vm, this, "location.href")?;
    let u = read_child_loc_url(vm, this);
    let s = Url::parse(&u).map_or(u, |p| p.to_string());
    js_str(vm, &s)
}

fn child_loc_reload(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = require_same_origin_child_loc(vm, this, "location.reload")
        .map(|_| read_child_loc_url(vm, this))?;
    if let Some(valid) = validate_script_navigation_url(&current, &current) {
        crate::js::iframe::navigate_child_iframe(vm, this, &valid)?;
    }
    Ok(JsValue::undefined())
}

pub(crate) fn child_loc_set_href(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    crate::js::remote_location::deny_remote_location_receiver(vm, this, "href")?;
    if let Some(target_doc_id) = crate::js::cross_origin::is_cross_origin_location_proxy(vm, this) {
        return Err(crate::js::cross_origin::throw_cross_origin_security_error(
            vm,
            target_doc_id,
            "location.href",
        ));
    }
    let raw = arg_str(vm, args, 0);
    let raw = crate::js::location::resolve_for_caller(vm, raw);
    let current = read_child_loc_url(vm, this);
    let base = read_child_base_url(vm, this).unwrap_or_else(|| current.clone());
    let raw = compute_next_href(&base, raw);
    let next = raw.clone();
    if is_hash_only_change(&current, &next) {
        write_child_loc_url(vm, this, next);
    } else if let Some(valid) = validate_script_navigation_url(&current, &raw) {
        crate::js::iframe::navigate_child_iframe(vm, this, &valid)?;
    }
    Ok(JsValue::undefined())
}

fn is_xml_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or(mime).trim();
    base.eq_ignore_ascii_case("application/xml")
        || base.eq_ignore_ascii_case("text/xml")
        || base.eq_ignore_ascii_case("application/xhtml+xml")
        || base.eq_ignore_ascii_case("image/svg+xml")
        || base
            .get(base.len().saturating_sub(4)..)
            .is_some_and(|s| s.eq_ignore_ascii_case("+xml"))
}

/// Load and execute a `blob:` HTML or XML document inside child iframe `(doc_id, generation)`.
pub(crate) fn load_blob_iframe_src(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    url: &str,
    max_bytes: usize,
) -> EcmaResult<()> {
    let Some((bytes, mime)) = crate::js::blob::lookup_blob(vm, url) else {
        return Ok(());
    };
    if bytes.len() > max_bytes {
        return Ok(());
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    let parsed = if is_xml_mime(&mime) {
        let mut dom = SlabDom::new();
        crate::js::dom_html_insert::parse_xml_into_dom(&mut dom, text);
        dom
    } else {
        parse_html_chunked(text)
    };
    let scripts = if is_xml_mime(&mime) {
        Vec::new()
    } else {
        collect_child_scripts(&parsed)
    };
    replace_child_frame_dom(vm, doc_id, Some(generation), url, parsed, true)?;
    for entry in scripts {
        let code = match entry {
            ChildScriptEntry::Inline(src) => Some(src),
            ChildScriptEntry::External(src) => resolve_child_script_src(vm, &src, max_bytes),
        };
        if let Some(src) = code
            && !src.trim().is_empty()
            && let Err(err) = eval_child_script_in_context(vm, doc_id, generation, &src)
        {
            report_child_script_error(vm, doc_id, &err.to_string());
        }
    }
    with_bridge(vm, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id) {
            child.loaded = true;
        }
    })?;
    dispatch_iframe_lifecycle_and_load(vm, doc_id, generation)
}

fn replace_child_frame_dom(
    vm: &mut Vm,
    doc_id: u32,
    ensure_gen: Option<u32>,
    url: &str,
    dom: SlabDom,
    mutated: bool,
) -> EcmaResult<usize> {
    crate::js::iframe_globals::cleanup_child_frame_state_for_nav(vm, doc_id);
    with_bridge(vm, |st| {
        st.dom_indices.remove(&Some(doc_id));
        if let Some(g) = ensure_gen {
            let _ = ensure_child_frame_doc(st, doc_id, g);
        }
        if let Some(child) = st.child_frames.get_mut(&doc_id) {
            child.loaded = false;
            child.url = url.to_owned();
            child.write_buf.clear();
            if st.active_doc == Some(doc_id) {
                st.dom = dom;
            } else {
                child.dom = dom;
            }
            if mutated {
                st.dom_mutated = true;
            }
        }
        st.limits.max_string_bytes
    })
}

fn is_blob_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
}

fn is_iframe_element_connected(vm: &Vm, doc_id: u32) -> bool {
    let (parent_doc_id, iframe_slot) = crate::js::iframe::lookup_frame_origin(vm, doc_id);
    with_bridge(vm, |st| {
        st.dom_for(parent_doc_id)
            .is_some_and(|dom| crate::js::dom_index::is_connected_to_document(dom, iframe_slot))
    })
    .unwrap_or(false)
}

/// Load any unloaded `blob:` `<iframe>` elements within `handles` now connected to `parent_doc_id`.
pub(crate) fn maybe_load_connected_blob_iframes(
    vm: &mut Vm,
    parent_doc_id: Option<u32>,
    handles: &[crate::js::element::ElementHandle],
) {
    let Ok((pending, max_bytes)) = with_bridge(vm, |st| {
        let max_bytes = st.limits.max_string_bytes;
        let Some(dom) = st.dom_for(parent_doc_id) else {
            return (Vec::new(), max_bytes);
        };
        let mut out = Vec::new();
        let mut stack: Vec<u32> = handles.iter().map(|h| h.slot).collect();
        while let Some(slot_idx) = stack.pop() {
            let Some(node) = dom.get(slot_idx) else {
                continue;
            };
            if node.tag().is_some_and(crate::js::iframe::is_iframe_tag)
                && let Some(src) = node.attr("src")
                && is_blob_url(src)
            {
                out.push((slot_idx, node.generation, src.to_owned()));
            }
            stack.extend(node.children.iter().copied());
        }
        (out, max_bytes)
    }) else {
        return;
    };
    for (slot, generation, src) in pending {
        let doc_id = crate::js::iframe::resolve_child_doc_id(vm, parent_doc_id, slot);
        let already_loaded = with_bridge(vm, |st| {
            st.child_frames
                .get(&doc_id)
                .is_some_and(|c| c.loaded && c.generation == generation && c.url == src)
        })
        .unwrap_or(false);
        if !already_loaded {
            let _ = load_blob_iframe_src(vm, doc_id, generation, &src, max_bytes);
        }
    }
}

/// Return whether the document at `address` comes from the network.
fn is_fetched(address: &str) -> bool {
    let address = address.trim();
    !address.is_empty()
        && !["about:", "blob:", "data:", "javascript:"]
            .iter()
            .any(|scheme| {
                address
                    .get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            })
}

/// Keep the loaded document of `doc_id` while the frame loads `address`.
///
/// Return `false` when the frame has no loaded document, or when `address` needs no request.
fn keep_document(vm: &mut Vm, doc_id: u32, address: &str) -> EcmaResult<bool> {
    let is_kept = is_fetched(address)
        && with_bridge(vm, |state| {
            state.child_frames.get_mut(&doc_id).is_some_and(|child| {
                child.keeps_document |= child.loaded;
                child.loaded &= !child.keeps_document;
                child.keeps_document
            })
        })?;
    if is_kept && let Some(store) = child_window_store_mut(vm) {
        store.kept_documents.insert(doc_id);
    }
    Ok(is_kept)
}

/// End the scripts and the state of kept documents that a new document replaced.
pub(crate) fn drop_replaced_documents(vm: &mut Vm) {
    let kept: Vec<u32> = crate::js::iframe::child_window_store(vm)
        .map(|store| store.kept_documents.iter().copied().collect())
        .unwrap_or_default();
    for doc_id in kept {
        let is_replaced = with_bridge(vm, |state| {
            state
                .child_frames
                .get(&doc_id)
                .is_none_or(|child| !child.keeps_document)
        })
        .unwrap_or(false);
        if is_replaced {
            crate::js::iframe_globals::cleanup_child_frame_state_for_nav(vm, doc_id);
        }
    }
}

/// Prepare a child frame for a new `src` URL (and load `blob:` URLs when connected).
///
/// A loaded document stays until the answer of the server is here.
pub(crate) fn reset_iframe_for_src(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    value: &str,
) -> EcmaResult<()> {
    if keep_document(vm, doc_id, value)? {
        return with_bridge(vm, |state| {
            if let Some(child) = state.child_frames.get_mut(&doc_id) {
                child.refetch = true;
            }
        });
    }
    let max_bytes = replace_child_frame_dom(vm, doc_id, None, value, SlabDom::new(), false)?;
    if let Some(store) = child_window_store_mut(vm) {
        store.executed_script_counts.remove(&(doc_id, generation));
    }
    if is_blob_url(value) {
        if is_iframe_element_connected(vm, doc_id) {
            load_blob_iframe_src(vm, doc_id, generation, value, max_bytes)?;
        }
        return Ok(());
    }
    with_bridge(vm, |state| {
        if let Some(child) = state.child_frames.get_mut(&doc_id) {
            child.refetch = true;
        }
    })
}
