//! Live `CSSStyleDeclaration` proxy backed by an element's inline `style` attribute.

use crate::css::{is_supported_property, is_valid_custom_property_name, validate_property_value};
use crate::js::ecmar_rt::{
    EcmarWrapperCache, MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, arg, arg_str,
    define_method, define_readonly_prop, get_prop, get_vm_data, install_host_data_object, js_bool,
    js_num, js_str, js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;
use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use std::any::Any;
use std::borrow::Cow;

use super::style_canon::{
    canonicalize_inline_value, expand_four_sides_inline, expand_grid_placement_inline,
    expand_list_style_inline, expand_logical_pair_inline, four_sides_longhands,
    get_four_sides_shorthand, get_grid_placement_shorthand, get_logical_pair_shorthand,
    grid_placement_longhands, is_inline_color_prop, logical_pair_longhands,
};
use super::style_shorthands::{
    canonicalize_timing_function_list, expand_place_pair, get_animation_shorthand,
    get_column_rule_shorthand, get_place_shorthand, place_shorthand_longhands,
};

#[derive(Clone, Copy)]
struct StyleSharedRoot(Handle);

#[derive(Clone, Copy)]
struct StyleProxyCacheRoot(Handle);

fn ensure_style_proxy_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, StyleProxyCacheRoot(holder));
    Ok(holder)
}

/// Evict cached inline `style` proxies belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_style_proxies(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        cache.evict(|(d, _, _)| *d == Some(doc_id));
    }
}

#[derive(Clone, Copy)]
struct StyleShared {
    proto: Handle,
    handler: Handle,
}

impl HostData for StyleShared {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
        visitor(JsValue::from_handle(self.handler));
    }
}

fn ensure_style_shared(vm: &mut Vm) -> EcmaResult<StyleShared> {
    if let Some(root) = crate::js::internal_roots::get_realm_state::<StyleSharedRoot>(vm).copied()
        && let Some(shared) = vm.host_data::<StyleShared>(root.0).copied()
    {
        return Ok(shared);
    }
    let proto = match crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.css_style_declaration_proto)
    {
        Some(p) => p,
        None => alloc_object(vm)?,
    };
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "CSSStyleDeclaration")?;
    define_readonly_prop(vm, proto, "length", js_num(0.0))?;
    define_method(
        vm,
        proto,
        "getPropertyValue",
        Box::new(style_get_property_value),
    )?;
    define_method(
        vm,
        proto,
        "getPropertyPriority",
        Box::new(style_get_property_priority),
    )?;
    define_method(vm, proto, "setProperty", Box::new(style_set_property))?;
    define_method(vm, proto, "removeProperty", Box::new(style_remove_property))?;
    define_method(vm, proto, "item", Box::new(style_item))?;

    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(style_proxy_get))?;
    define_method(vm, handler, "set", Box::new(style_proxy_set))?;
    define_method(vm, handler, "has", Box::new(style_proxy_has))?;

    let shared = StyleShared { proto, handler };
    let holder = install_host_data_object(vm, None, shared)?;
    crate::js::internal_roots::pin_realm_gc_root(vm, holder);
    crate::js::internal_roots::set_realm_state(vm, StyleSharedRoot(holder));
    Ok(shared)
}

/// Property getter for `el.style`.
pub(crate) fn element_get_style(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let proxy = build_element_style_proxy(vm, handle)?;
    Ok(JsValue::from_handle(proxy))
}

/// Property setter for `el.style` (`[PutForwards=cssText]`).
pub(crate) fn element_set_style(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let css = arg_str(vm, args, 0);
    write_style_attr(vm, &handle, css);
    Ok(js_undef())
}

struct StyleProxyData {
    element: ElementHandle,
    owner_wrapper: Option<Handle>,
}

impl HostData for StyleProxyData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(h) = self.owner_wrapper {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn read_style_handle(vm: &Vm, val: JsValue) -> Option<ElementHandle> {
    let h = val.as_handle()?;
    let target = crate::js::element::unwrap_proxy_target(vm, h);
    vm.host_data::<StyleProxyData>(target)
        .map(|d| d.element.clone())
        .or_else(|| read_handle_from_value(vm, val))
}

pub(super) fn build_element_style_proxy(vm: &mut Vm, handle: ElementHandle) -> EcmaResult<Handle> {
    let key: WrapperCacheKey = (handle.doc_id, handle.slot, handle.generation);
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0)
        && let Some(cached) = cache.get(&key)
    {
        return Ok(cached);
    }
    let shared = ensure_style_shared(vm)?;
    let target = install_host_data_object(
        vm,
        Some(shared.proto),
        StyleProxyData {
            element: handle.clone(),
            owner_wrapper: crate::js::ecmar_rt::get_cached_wrapper(vm, key),
        },
    )?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(shared.handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    let root = ensure_style_proxy_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root)
        && (cache.len() < MAX_ELEMENT_WRAPPERS || cache.get(&key).is_some())
    {
        cache.insert(key, proxy);
    }
    Ok(proxy)
}

fn style_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
    {
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_bool(false));
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        let has = vm
            .heap
            .get_own_property(target_obj, &sym_key, &vm.shapes)
            .is_some();
        return Ok(js_bool(has));
    }
    let prop_str = arg_str(vm, args, 1);
    if matches!(
        prop_str.as_str(),
        "cssText"
            | "cssFloat"
            | "getPropertyValue"
            | "getPropertyPriority"
            | "setProperty"
            | "removeProperty"
            | "item"
            | "length"
    ) {
        return Ok(js_bool(true));
    }
    let kebab = camel_to_kebab(&prop_str);
    if is_supported_property(&kebab) {
        return Ok(js_bool(true));
    }
    Ok(js_bool(
        vm.heap
            .get_own_property(target_obj, &prop_str, &vm.shapes)
            .is_some(),
    ))
}

fn style_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_undef());
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop_str = arg_str(vm, args, 1);
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "getPropertyPriority" | "setProperty" | "removeProperty" | "item"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    let Some(handle) = read_style_handle(vm, target) else {
        return Ok(js_undef());
    };
    if prop_str == "cssText" {
        let css = serialize_style_css(&read_style_attr(vm, &handle));
        return js_str(vm, &css);
    }
    if prop_str == "length" {
        let css = read_style_attr(vm, &handle);
        return Ok(js_num(declaration_parts(&css).count() as f64));
    }
    let kebab = if prop_str == "cssFloat" {
        Cow::Borrowed("float")
    } else {
        camel_to_kebab(&prop_str)
    };
    let val = get_style_prop(vm, &handle, &kebab);
    let val = if val.is_empty() && kebab.starts_with("padding") {
        "0px".to_owned()
    } else {
        val
    };
    js_str(vm, &val)
}

fn style_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
    {
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_bool(false));
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        let val = arg(args, 2);
        vm.set_property(target, &sym_key, val)?;
        return Ok(js_bool(true));
    }
    let Some(handle) = read_style_handle(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop_str = arg_str(vm, args, 1);
    let val_str = arg_str(vm, args, 2);
    if prop_str == "cssText" {
        write_style_attr(vm, &handle, val_str);
        return Ok(js_bool(true));
    }
    let kebab = if prop_str == "cssFloat" {
        Cow::Borrowed("float")
    } else {
        camel_to_kebab(&prop_str)
    };
    let (val, imp) = split_important(&val_str);
    if set_style_prop_with_priority(vm, &handle, &kebab, val, imp) {
        crate::js::observer::record_attribute_mutation(vm, handle, "style");
    }
    Ok(js_bool(true))
}

fn style_get_property_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let val = get_style_prop(vm, &handle, &name);
    js_str(vm, &val)
}

fn style_get_property_priority(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let prio = if get_style_prop_important(vm, &handle, &name) {
        "important"
    } else {
        ""
    };
    js_str(vm, prio)
}

fn style_set_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return Ok(js_undef());
    };
    let name = arg_str(vm, args, 0);
    let value = if arg(args, 1).is_null() {
        String::new()
    } else {
        arg_str(vm, args, 1)
    };
    let prio_arg = arg(args, 2);
    let raw_prio = if prio_arg.is_null() || prio_arg.is_undefined() {
        String::new()
    } else {
        arg_str(vm, args, 2)
    };
    let prio = trim_css_ws(&raw_prio);
    let important = if prio.is_empty() {
        false
    } else if prio.eq_ignore_ascii_case("important") {
        true
    } else {
        return Ok(js_undef());
    };
    if set_style_prop_with_priority(vm, &handle, &name, &value, important) {
        crate::js::observer::record_attribute_mutation(vm, handle, "style");
    }
    Ok(js_undef())
}

fn style_remove_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let old = get_style_prop(vm, &handle, &name);
    if set_style_prop_with_priority(vm, &handle, &name, "", false) {
        crate::js::observer::record_attribute_mutation(vm, handle, "style");
    }
    js_str(vm, &old)
}

fn style_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let raw_idx = arg(args, 0);
    let index = {
        let n = vm.to_number(raw_idx);
        if n.is_finite() && n >= 0.0 {
            n as usize
        } else {
            usize::MAX
        }
    };
    let css = read_style_attr(vm, &handle);
    let key = find_declaration_key(&css, index);
    js_str(vm, key)
}

fn read_style_attr(vm: &Vm, handle: &ElementHandle) -> String {
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
            .unwrap_or("")
            .to_owned()
    })
    .unwrap_or_default()
}

fn write_style_attr(vm: &mut Vm, handle: &ElementHandle, css: String) {
    let updated = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("style", css);
            state.dom_mutated = true;
            return true;
        }
        false
    })
    .unwrap_or(false);
    if updated {
        crate::js::observer::record_attribute_mutation(vm, handle.clone(), "style");
    }
}

fn push_ascii_lowercase(out: &mut String, s: &str) {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        for ch in s.chars() {
            out.push(ch.to_ascii_lowercase());
        }
    } else {
        out.push_str(s);
    }
}

fn is_css_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

pub(super) fn trim_css_ws(s: &str) -> &str {
    s.trim_matches(is_css_ws)
}

fn format_opacity_num(n: f64) -> String {
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        return format!("{}", r as i64);
    }
    let s = format!("{r:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn declaration_parts(css: &str) -> impl Iterator<Item = (&str, &str)> {
    css.split(';').filter_map(|part| {
        let (k, v) = trim_css_ws(part).split_once(':')?;
        let (key, val) = (trim_css_ws(k), trim_css_ws(v));
        (!key.is_empty() && !val.is_empty()).then_some((key, val))
    })
}

fn find_declaration_key(css: &str, index: usize) -> &str {
    declaration_parts(css).nth(index).map_or("", |(k, _)| k)
}

fn style_key_matches(existing: &str, target: &str, is_custom: bool) -> bool {
    if is_custom {
        existing == target
    } else {
        existing.eq_ignore_ascii_case(target)
    }
}

fn append_style_decl(out: &mut String, key: &str, val: &str) {
    if !out.is_empty() {
        out.push_str("; ");
    }
    if key.starts_with("--") {
        out.push_str(key);
    } else {
        push_ascii_lowercase(out, key);
    }
    out.push_str(": ");
    out.push_str(val);
}

pub(super) fn split_important(raw: &str) -> (&str, bool) {
    let trimmed = trim_css_ws(raw);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 10
        && let Some(tail) = trimmed.get(bytes.len() - 9..)
        && tail.eq_ignore_ascii_case("important")
    {
        let before = trim_css_ws(&trimmed[..bytes.len() - 9]);
        if let Some(val) = before.strip_suffix('!') {
            return (trim_css_ws(val), true);
        }
    }
    (trimmed, false)
}

fn serialize_style_css(css: &str) -> String {
    let mut out = String::new();
    for part in css.split(';') {
        let Some((k, v)) = trim_css_ws(part).split_once(':') else {
            continue;
        };
        let key = trim_css_ws(k);
        let (val, important) = split_important(v);
        if key.is_empty() || val.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        if key.starts_with("--") {
            out.push_str(key);
        } else {
            push_ascii_lowercase(&mut out, key);
        }
        out.push_str(": ");
        out.push_str(val);
        if important {
            out.push_str(" !important");
        }
        out.push(';');
    }
    out
}

fn get_style_prop_important(vm: &Vm, handle: &ElementHandle, name: &str) -> bool {
    let key = trim_css_ws(name);
    let is_custom = key.starts_with("--");
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(css) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
        else {
            return false;
        };
        for part in css.split(';').rev() {
            let Some((k, v)) = trim_css_ws(part).split_once(':') else {
                continue;
            };
            let k = trim_css_ws(k);
            if !k.is_empty() && style_key_matches(k, key, is_custom) {
                let (val, important) = split_important(v);
                return !val.is_empty() && important;
            }
        }
        false
    })
    .unwrap_or(false)
}

fn get_style_prop(vm: &Vm, handle: &ElementHandle, name: &str) -> String {
    let key = trim_css_ws(name);
    let is_custom = key.starts_with("--");
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(css) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
        else {
            return String::new();
        };
        if !is_custom {
            if let Some((align_name, justify_name)) = place_shorthand_longhands(key) {
                return get_place_shorthand(css, key, align_name, justify_name);
            }
            if let Some(names) = four_sides_longhands(key) {
                return get_four_sides_shorthand(css, key, names);
            }
            if let Some((start_name, end_name)) = logical_pair_longhands(key) {
                return get_logical_pair_shorthand(css, key, start_name, end_name);
            }
            if key.eq_ignore_ascii_case("column-rule") {
                return get_column_rule_shorthand(css);
            }
            if key.eq_ignore_ascii_case("animation") {
                return get_animation_shorthand(css);
            }
            if let Some((start_name, end_name)) = grid_placement_longhands(key) {
                return get_grid_placement_shorthand(css, key, start_name, end_name);
            }
        }
        let mut best: Option<(String, bool)> = None;
        for part in css.split(';').rev() {
            let Some((k, v)) = trim_css_ws(part).split_once(':') else {
                continue;
            };
            let (k, v) = (trim_css_ws(k), trim_css_ws(v));
            if k.is_empty() || v.is_empty() {
                continue;
            }
            let (v, imp) = split_important(v);
            let matched = if style_key_matches(k, key, is_custom) {
                Some(v.to_owned())
            } else if !is_custom && crate::css::contains_var_call(v) {
                four_sides_longhands(k)
                    .filter(|names| names.iter().any(|lh| lh.eq_ignore_ascii_case(key)))
                    .map(|_| String::new())
            } else if !is_custom && validate_property_value(k, v) {
                expand_place_pair(k, v)
                    .map(|p| p.to_vec())
                    .or_else(|| expand_four_sides_inline(k, v))
                    .or_else(|| expand_logical_pair_inline(k, v))
                    .or_else(|| expand_grid_placement_inline(k, v))
                    .and_then(|pairs| {
                        pairs
                            .into_iter()
                            .find(|(lh, _)| lh.eq_ignore_ascii_case(key))
                    })
                    .map(|(_, val)| val)
            } else {
                None
            };
            if let Some(val) = matched
                && best.as_ref().is_none_or(|(_, old_imp)| imp && !*old_imp)
            {
                if imp {
                    return val;
                }
                best = Some((val, imp));
            }
        }
        best.map_or_else(String::new, |(val, _)| val)
    })
    .unwrap_or_default()
}

fn expand_inline_shorthand(key: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    match key.to_ascii_lowercase().as_str() {
        "flex" => crate::css::expand_flex_shorthand(value),
        "background" => crate::css::expand_background_shorthand(value),
        "animation" => crate::css::expand_animation_shorthand(value),
        "column-rule" => crate::css::expand_column_rule_shorthand(value),
        "text-decoration" => super::style_shorthands::expand_text_decoration_shorthand(value),
        "list-style" => expand_list_style_inline(value),
        "padding" | "margin" if validate_property_value(key, value) => {
            expand_four_sides_inline(key, value)
        }
        "margin-block" | "margin-inline" | "padding-block" | "padding-inline"
            if validate_property_value(key, value) =>
        {
            expand_logical_pair_inline(key, value)
        }
        "grid-row" | "grid-column" if validate_property_value(key, value) => {
            expand_grid_placement_inline(key, value)
        }
        "place-items" | "place-content" | "place-self" if validate_property_value(key, value) => {
            expand_place_pair(key, value).map(|pairs| pairs.to_vec())
        }
        _ => None,
    }
}

fn replace_inline_decls(css: &str, pairs: &[(&str, String)], is_custom: bool) -> String {
    let mut next = String::with_capacity(css.len() + pairs.len() * 16);
    for part in css.split(';') {
        let Some((k, v)) = trim_css_ws(part).split_once(':') else {
            continue;
        };
        let (k, v) = (trim_css_ws(k), trim_css_ws(v));
        let replaced = pairs
            .iter()
            .any(|(target, _)| style_key_matches(k, target, is_custom));
        if !k.is_empty() && !v.is_empty() && !replaced {
            append_style_decl(&mut next, k, v);
        }
    }
    for (k, v) in pairs {
        if !v.is_empty() {
            append_style_decl(&mut next, k, v);
        }
    }
    next
}

pub(crate) fn set_style_prop(vm: &Vm, handle: &ElementHandle, name: &str, value: &str) {
    let (val, important) = split_important(value);
    let _ = set_style_prop_with_priority(vm, handle, name, val, important);
}

fn set_style_prop_with_priority(
    vm: &Vm,
    handle: &ElementHandle,
    name: &str,
    value: &str,
    important: bool,
) -> bool {
    let key = trim_css_ws(name);
    let new_val = trim_css_ws(value);
    let is_custom = key.starts_with("--");
    let finish_val = |v: Cow<'_, str>| -> String {
        if important && !v.is_empty() {
            format!("{v} !important")
        } else {
            v.into_owned()
        }
    };
    if !new_val.is_empty()
        && !is_custom
        && let Some(expanded) = expand_inline_shorthand(key, new_val)
    {
        return with_doc_dom(vm, handle.doc_id, |state| {
            let Some(node) = state.dom.get_mut(handle.slot) else {
                return false;
            };
            if node.generation != handle.generation {
                return false;
            }
            let css = node.attr("style").unwrap_or("");
            let next = replace_inline_decls(css, &expanded, false);
            if next == css {
                return false;
            }
            node.set_attr("style", next);
            state.dom_mutated = true;
            true
        })
        .unwrap_or(false);
    }
    let is_filter_prop =
        key.eq_ignore_ascii_case("filter") || key.eq_ignore_ascii_case("backdrop-filter");
    let valid = if new_val.is_empty() {
        is_supported_property(key) || is_valid_custom_property_name(key)
    } else if (is_inline_color_prop(key)
        && crate::css::canonicalize_inline_color(new_val).is_some())
        || (is_filter_prop && crate::css::canonicalize_filter_value(new_val).is_some())
        || (key.eq_ignore_ascii_case("display")
            && crate::css::normalize_display_value(new_val).is_some())
        || (key.eq_ignore_ascii_case("column-rule-width")
            && matches!(
                new_val.to_ascii_lowercase().as_str(),
                "thin" | "medium" | "thick"
            ))
    {
        true
    } else {
        validate_property_value(key, new_val)
    };
    if !valid {
        return false;
    }
    let stored_val: Cow<'_, str> = if new_val.is_empty() {
        Cow::Borrowed("")
    } else if key.eq_ignore_ascii_case("opacity") {
        if let Some(pct) = new_val.strip_suffix('%')
            && let Ok(n) = trim_css_ws(pct).parse::<f64>()
            && n.is_finite()
        {
            Cow::Owned(format_opacity_num((n / 100.0).clamp(0.0, 1.0)))
        } else {
            canonicalize_inline_value(key, new_val)
        }
    } else if key.eq_ignore_ascii_case("transition-timing-function") {
        if let Some(canon) = canonicalize_timing_function_list(new_val) {
            Cow::Owned(canon)
        } else {
            canonicalize_inline_value(key, new_val)
        }
    } else {
        canonicalize_inline_value(key, new_val)
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return false;
        };
        if node.generation != handle.generation {
            return false;
        }
        let css = node.attr("style").unwrap_or("");
        let pair = [(key, finish_val(stored_val))];
        let next = replace_inline_decls(css, &pair, is_custom);
        if next == css {
            return false;
        }
        node.set_attr("style", next);
        state.dom_mutated = true;
        true
    })
    .unwrap_or(false)
}

pub(crate) use super::style_shorthands::camel_to_kebab;
