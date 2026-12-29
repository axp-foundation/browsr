//! `Headers` and `FormData` Web API bindings for `ecmar`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    PairIterKind, alloc_array, arg, build_pair_iterator, define_method, define_symbol_iterator,
    get_this_data, install_host_data_object, js_bool, js_null, js_str, js_undef, range_error,
    throw_dom_exception, type_error,
};

use super::helpers::{
    MAX_COLLECTION_ENTRIES, collect_pairs_from_object, is_callable, max_str_bytes, read_str_arg,
    register_ctor,
};

#[derive(Clone, Default)]
struct HeadersData {
    entries: Rc<RefCell<Vec<(String, String)>>>,
}

impl HostData for HeadersData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Default)]
struct FormDataState {
    entries: Rc<RefCell<Vec<(String, String)>>>,
}

impl HostData for FormDataState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_collections(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = register_ctor(vm, window, "Headers", Box::new(headers_ctor))?;
    let _ = register_ctor(vm, window, "FormData", Box::new(form_data_ctor))?;
    Ok(())
}

/// Extract header `(name, value)` pairs if `obj` is a `Headers` instance.
pub(crate) fn extract_headers_entries(vm: &Vm, obj: Handle) -> Option<Vec<(String, String)>> {
    let data = vm.host_data::<HeadersData>(obj)?;
    data.entries.try_borrow().ok().map(|guard| guard.clone())
}

fn validate_header(name: &str, value: &str) -> EcmaResult<String> {
    let valid_name = !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        });
    if !valid_name {
        return Err(type_error("Invalid header name"));
    }
    if value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(type_error("Invalid header value"));
    }
    Ok(name.to_ascii_lowercase())
}

fn headers_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut entries = Vec::new();
    let max_bytes = max_str_bytes(vm)?;
    let init = arg(args, 0);
    if !init.is_nullish()
        && let Some(obj) = init.as_handle()
    {
        if let Some(existing) = vm.host_data::<HeadersData>(obj) {
            let guard = existing
                .entries
                .try_borrow()
                .map_err(|_| type_error("Headers re-entrancy error"))?;
            entries.clone_from(&guard);
        } else {
            let mut raw = Vec::new();
            collect_pairs_from_object(vm, obj, &mut raw, max_bytes)?;
            for (k, v) in raw {
                let norm = validate_header(&k, &v)?;
                entries.push((norm, v.trim().to_owned()));
            }
        }
    }
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        HeadersData {
            entries: Rc::new(RefCell::new(entries)),
        },
    )?;
    define_method(vm, obj, "append", Box::new(hdr_append))?;
    define_method(vm, obj, "set", Box::new(hdr_set))?;
    define_method(vm, obj, "get", Box::new(hdr_get))?;
    define_method(vm, obj, "has", Box::new(hdr_has))?;
    define_method(vm, obj, "delete", Box::new(hdr_delete))?;
    define_method(vm, obj, "forEach", Box::new(hdr_for_each))?;
    define_method(vm, obj, "entries", Box::new(hdr_entries))?;
    define_method(vm, obj, "keys", Box::new(hdr_keys))?;
    define_method(vm, obj, "values", Box::new(hdr_values))?;
    define_symbol_iterator(vm, obj, Box::new(hdr_entries))?;
    Ok(JsValue::from_handle(obj))
}

fn with_headers<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut Vec<(String, String)>) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let data = get_this_data::<HeadersData>(vm, this)
        .ok_or_else(|| type_error("invalid Headers receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| type_error("Headers re-entrancy error"))?;
    f(&mut entries)
}

fn hdr_append(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 0, "header name")?;
    let val = read_str_arg(vm, args, 1, "header value")?;
    let norm = validate_header(&name, &val)?;
    with_headers(vm, this, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(range_error("Headers entry limit exceeded"));
        }
        entries.push((norm, val.trim().to_owned()));
        Ok(())
    })?;
    Ok(js_undef())
}

fn hdr_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 0, "header name")?;
    let val = read_str_arg(vm, args, 1, "header value")?;
    let norm = validate_header(&name, &val)?;
    with_headers(vm, this, |entries| {
        entries.retain(|(k, _)| k != &norm);
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(range_error("Headers entry limit exceeded"));
        }
        entries.push((norm, val.trim().to_owned()));
        Ok(())
    })?;
    Ok(js_undef())
}

fn hdr_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 0, "header name")?;
    let norm = validate_header(&name, "")?;
    let combined = with_headers(vm, this, |entries| {
        let vals: Vec<&str> = entries
            .iter()
            .filter(|(k, _)| k == &norm)
            .map(|(_, v)| v.as_str())
            .collect();
        Ok((!vals.is_empty()).then(|| vals.join(", ")))
    })?;
    match combined {
        Some(v) => js_str(vm, &v),
        None => Ok(js_null()),
    }
}

fn hdr_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 0, "header name")?;
    let norm = validate_header(&name, "")?;
    let found = with_headers(vm, this, |entries| {
        Ok(entries.iter().any(|(k, _)| k == &norm))
    })?;
    Ok(js_bool(found))
}

fn hdr_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = read_str_arg(vm, args, 0, "header name")?;
    let norm = validate_header(&name, "")?;
    with_headers(vm, this, |entries| {
        entries.retain(|(k, _)| k != &norm);
        Ok(())
    })?;
    Ok(js_undef())
}

fn headers_snapshot(vm: &Vm, this: JsValue) -> EcmaResult<Vec<(String, String)>> {
    with_headers(vm, this, |entries| {
        let mut keys: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
        keys.sort();
        keys.dedup();
        Ok(keys
            .into_iter()
            .map(|k| {
                let vals: Vec<&str> = entries
                    .iter()
                    .filter(|(ek, _)| ek == &k)
                    .map(|(_, v)| v.as_str())
                    .collect();
                (k, vals.join(", "))
            })
            .collect::<Vec<_>>())
    })
}

fn hdr_for_each(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("forEach requires a callable"));
    }
    let pairs = headers_snapshot(vm, this)?;
    for (k, v) in pairs {
        let v_js = js_str(vm, &v)?;
        let k_js = js_str(vm, &k)?;
        let _ = vm.call_value(cb, js_undef(), &[v_js, k_js, this])?;
    }
    Ok(js_undef())
}

fn hdr_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Entries)
}

fn hdr_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Keys)
}

fn hdr_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let pairs = headers_snapshot(vm, this)?;
    build_pair_iterator(vm, pairs, PairIterKind::Values)
}

fn is_owned_by_form(
    dom: &crate::dom::SlabDom,
    form_slot: u32,
    form_node: &crate::dom::NodeSlot,
    sub_slot: u32,
) -> bool {
    let Some(sub_node) = dom.get(sub_slot) else {
        return false;
    };
    if let Some(form_attr) = sub_node.attr("form")
        && !form_attr.is_empty()
    {
        return form_node.attr("id") == Some(form_attr);
    }
    let mut cur = sub_node.parent;
    let mut hops = 0usize;
    while cur != crate::dom::NO_NODE && hops < 512 {
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("form")) {
            return cur == form_slot;
        }
        cur = node.parent;
        hops += 1;
    }
    false
}

/// Return the submit button in `submitter_val`, or an error when `form_h` does not own it.
pub(crate) fn validate_submitter(
    vm: &mut Vm,
    form_h: Option<&crate::js::element::ElementHandle>,
    submitter_val: JsValue,
) -> EcmaResult<Option<crate::js::element::ElementHandle>> {
    if submitter_val.is_nullish() {
        return Ok(None);
    }
    let Some(sub_h) = crate::js::element::read_handle_from_value(vm, submitter_val) else {
        return Err(type_error("The specified element is not a submit button."));
    };
    let is_submit = crate::js::iframe::with_doc_dom(vm, sub_h.doc_id, |state| {
        state
            .dom
            .get_checked(sub_h.slot, sub_h.generation)
            .is_some_and(crate::js::activation::is_submit_button)
    })?;
    if !is_submit {
        return Err(type_error("The specified element is not a submit button."));
    }
    let owned = match form_h {
        Some(fh) if fh.doc_id == sub_h.doc_id => {
            crate::js::iframe::with_doc_dom(vm, fh.doc_id, |state| {
                let Some(form_node) = state.dom.get_checked(fh.slot, fh.generation) else {
                    return false;
                };
                if !form_node
                    .tag()
                    .is_some_and(|t| t.eq_ignore_ascii_case("form"))
                {
                    return false;
                }
                is_owned_by_form(&state.dom, fh.slot, form_node, sub_h.slot)
            })?
        }
        _ => false,
    };
    if !owned {
        return Err(throw_dom_exception(
            vm,
            "NotFoundError",
            "The specified element is not owned by this form element.",
        ));
    }
    Ok(Some(sub_h))
}

fn form_data_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let form_val = arg(args, 0);
    let submitter_val = arg(args, 1);
    let initial = if !form_val.is_nullish() {
        let form = crate::js::element::read_handle_from_value(vm, form_val);
        let submitter = validate_submitter(vm, form.as_ref(), submitter_val)?;
        match form {
            Some(form) => crate::js::activation::form_entries(vm, &form, submitter.as_ref())?
                .into_iter()
                .map(crate::js::activation::FormEntry::into_pair)
                .collect(),
            None => Vec::new(),
        }
    } else if !submitter_val.is_nullish() {
        let _ = validate_submitter(vm, None, submitter_val)?;
        Vec::new()
    } else {
        Vec::new()
    };
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        FormDataState {
            entries: std::rc::Rc::new(std::cell::RefCell::new(initial)),
        },
    )?;
    define_method(vm, obj, "append", Box::new(fd_append))?;
    define_method(vm, obj, "set", Box::new(fd_set))?;
    define_method(vm, obj, "get", Box::new(fd_get))?;
    define_method(vm, obj, "getAll", Box::new(fd_get_all))?;
    define_method(vm, obj, "has", Box::new(fd_has))?;
    define_method(vm, obj, "delete", Box::new(fd_delete))?;
    define_method(vm, obj, "forEach", Box::new(fd_for_each))?;
    define_method(vm, obj, "entries", Box::new(fd_entries))?;
    define_method(vm, obj, "keys", Box::new(fd_keys))?;
    define_method(vm, obj, "values", Box::new(fd_values))?;
    define_symbol_iterator(vm, obj, Box::new(fd_entries))?;
    Ok(JsValue::from_handle(obj))
}

fn with_form_data<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut Vec<(String, String)>) -> EcmaResult<R>,
) -> EcmaResult<R> {
    let data = get_this_data::<FormDataState>(vm, this)
        .ok_or_else(|| type_error("invalid FormData receiver"))?;
    let mut entries = data
        .entries
        .try_borrow_mut()
        .map_err(|_| type_error("FormData re-entrancy error"))?;
    f(&mut entries)
}

fn fd_append(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    let v = read_str_arg(vm, args, 1, "FormData value")?;
    with_form_data(vm, this, |entries| {
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(range_error("FormData entry limit exceeded"));
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(js_undef())
}

fn fd_set(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    let v = read_str_arg(vm, args, 1, "FormData value")?;
    with_form_data(vm, this, |entries| {
        if let Some(pos) = entries.iter().position(|(ek, _)| ek == &k) {
            entries[pos].1 = v;
            let mut seen = false;
            entries.retain(|(ek, _)| {
                if ek != &k {
                    return true;
                }
                if !seen {
                    seen = true;
                    return true;
                }
                false
            });
            return Ok(());
        }
        if entries.len() >= MAX_COLLECTION_ENTRIES {
            return Err(range_error("FormData entry limit exceeded"));
        }
        entries.push((k, v));
        Ok(())
    })?;
    Ok(js_undef())
}

fn fd_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    let found = with_form_data(vm, this, |entries| {
        Ok(entries
            .iter()
            .find(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone()))
    })?;
    match found {
        Some(v) => js_str(vm, &v),
        None => Ok(js_null()),
    }
}

fn fd_get_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    let vals = with_form_data(vm, this, |entries| {
        Ok(entries
            .iter()
            .filter(|(ek, _)| ek == &k)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>())
    })?;
    let mut elems = Vec::with_capacity(vals.len());
    for v in vals {
        elems.push(js_str(vm, &v)?);
    }
    let arr = alloc_array(vm, elems)?;
    Ok(JsValue::from_handle(arr))
}

fn fd_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    let found = with_form_data(vm, this, |entries| {
        Ok(entries.iter().any(|(ek, _)| ek == &k))
    })?;
    Ok(js_bool(found))
}

fn fd_delete(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let k = read_str_arg(vm, args, 0, "FormData name")?;
    with_form_data(vm, this, |entries| {
        entries.retain(|(ek, _)| ek != &k);
        Ok(())
    })?;
    Ok(js_undef())
}

fn fd_for_each(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("forEach requires a callable"));
    }
    let snapshot = with_form_data(vm, this, |entries| Ok(entries.clone()))?;
    for (k, v) in snapshot {
        let v_js = js_str(vm, &v)?;
        let k_js = js_str(vm, &k)?;
        let _ = vm.call_value(cb, js_undef(), &[v_js, k_js, this])?;
    }
    Ok(js_undef())
}

fn fd_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let snapshot = with_form_data(vm, this, |entries| Ok(entries.clone()))?;
    build_pair_iterator(vm, snapshot, PairIterKind::Entries)
}

fn fd_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let snapshot = with_form_data(vm, this, |entries| Ok(entries.clone()))?;
    build_pair_iterator(vm, snapshot, PairIterKind::Keys)
}

fn fd_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let snapshot = with_form_data(vm, this, |entries| Ok(entries.clone()))?;
    build_pair_iterator(vm, snapshot, PairIterKind::Values)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn form_data_submitter_includes_button_and_validates() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
            <form id="f">
                <input name="a" value="1">
                <button id="sb" name="s" value="v">x</button>
                <button id="nb" type="button" name="n" value="no">n</button>
            </form>
            <form id="other"><button id="ob" name="o" value="ov">o</button></form>
            <button id="ext" form="f" name="e" value="ev">e</button>
            <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var f = document.getElementById("f");
                var sb = document.getElementById("sb");
                var nb = document.getElementById("nb");
                var ob = document.getElementById("ob");
                var ext = document.getElementById("ext");
                var withSub = [...new FormData(f, sb)].join("|");
                var noSub = [...new FormData(f)].join("|");
                var withExt = [...new FormData(f, ext)].join("|");
                var notBtnErr = "";
                try { new FormData(f, nb); } catch (e) { notBtnErr = e.name; }
                var notOwnedErr = "";
                try { new FormData(f, ob); } catch (e) { notOwnedErr = e.name; }
                document.getElementById("out").textContent = [
                    withSub, noSub, withExt, notBtnErr, notOwnedErr
                ].join(";");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval FormData submitter");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "a,1|s,v;a,1;a,1|e,ev;TypeError;NotFoundError"
        );
    }
}
