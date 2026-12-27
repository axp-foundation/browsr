//! Live `CSSStyleDeclaration` proxy backed by an element's inline `style` attribute.

use std::any::Any;
use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{is_supported_property, is_valid_custom_property_name, validate_property_value};
use crate::js::ecmar_rt::{
    EcmarWrapperCache, MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, arg, arg_str,
    define_method, define_readonly_prop, get_prop, get_vm_data, install_host_data_object, js_bool,
    js_num, js_str, js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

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
    if let Some(root) = get_vm_data::<StyleSharedRoot>(vm).copied()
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
    define_method(vm, proto, "setProperty", Box::new(style_set_property))?;
    define_method(vm, proto, "removeProperty", Box::new(style_remove_property))?;
    define_method(vm, proto, "item", Box::new(style_item))?;

    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(style_proxy_get))?;
    define_method(vm, handler, "set", Box::new(style_proxy_set))?;

    let shared = StyleShared { proto, handler };
    let holder = install_host_data_object(vm, None, shared)?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, StyleSharedRoot(holder));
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
        "getPropertyValue" | "setProperty" | "removeProperty" | "item" | "length"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    let Some(handle) = read_style_handle(vm, target) else {
        return Ok(js_undef());
    };
    if prop_str == "cssText" {
        let css = read_style_attr(vm, &handle);
        return js_str(vm, &css);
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
    set_style_prop(vm, &handle, &kebab, &val_str);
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

fn style_set_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return Ok(js_undef());
    };
    let name = arg_str(vm, args, 0);
    let value = arg_str(vm, args, 1);
    set_style_prop(vm, &handle, &name, &value);
    Ok(js_undef())
}

fn style_remove_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let old = get_style_prop(vm, &handle, &name);
    set_style_prop(vm, &handle, &name, "");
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

fn write_style_attr(vm: &Vm, handle: &ElementHandle, css: String) {
    let _ = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("style", css);
            state.dom_mutated = true;
        }
    });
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

fn find_declaration_key(css: &str, index: usize) -> &str {
    let mut seen = 0usize;
    for part in css.split(';') {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        if seen == index {
            return key;
        }
        seen = seen.saturating_add(1);
    }
    ""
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

fn get_style_prop(vm: &Vm, handle: &ElementHandle, name: &str) -> String {
    let key = name.trim();
    let is_custom = key.starts_with("--");
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(css) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
        else {
            return String::new();
        };
        for part in css.split(';').rev() {
            let Some((k, v)) = part.trim().split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            if !k.is_empty() && !v.is_empty() && style_key_matches(k, key, is_custom) {
                return v.to_owned();
            }
        }
        String::new()
    })
    .unwrap_or_default()
}

fn is_inline_color_prop(key: &str) -> bool {
    key.eq_ignore_ascii_case("color")
        || key.eq_ignore_ascii_case("background-color")
        || key.eq_ignore_ascii_case("border-top-color")
        || key.eq_ignore_ascii_case("border-right-color")
        || key.eq_ignore_ascii_case("border-bottom-color")
        || key.eq_ignore_ascii_case("border-left-color")
        || key.eq_ignore_ascii_case("border-block-start-color")
        || key.eq_ignore_ascii_case("border-block-end-color")
        || key.eq_ignore_ascii_case("border-inline-start-color")
        || key.eq_ignore_ascii_case("border-inline-end-color")
        || key.eq_ignore_ascii_case("outline-color")
        || key.eq_ignore_ascii_case("text-decoration-color")
        || key.eq_ignore_ascii_case("caret-color")
        || key.eq_ignore_ascii_case("accent-color")
        || key.eq_ignore_ascii_case("column-rule-color")
}

fn canonicalize_inline_value(key: &str, value: &str) -> Cow<'static, str> {
    if is_inline_color_prop(key)
        && let Some(canon) = crate::css::canonicalize_inline_color(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("columns") && let Some(c) = canonicalize_columns_shorthand(value) { return Cow::Owned(c); }
    if key.eq_ignore_ascii_case("word-spacing") { return Cow::Owned(canonicalize_width_token(value)); }
    if let Some(canon) = crate::css::canonicalize_calc_length(value) {
        return Cow::Owned(canon);
    }
    if let Some(canon) = canonicalize_logical_border_prop(key, value) {
        return Cow::Owned(canon);
    }
    if (key.eq_ignore_ascii_case("filter") || key.eq_ignore_ascii_case("backdrop-filter"))
        && let Some(canon) = crate::css::canonicalize_filter_value(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("display")
        && let Some(canon) = crate::css::normalize_display_value(value)
    {
        return Cow::Borrowed(canon);
    }
    if key.eq_ignore_ascii_case("font-palette")
        && let Some(canon) = crate::css::canonicalize_palette_mix(value)
    {
        return Cow::Owned(canon);
    }
    if key.eq_ignore_ascii_case("counter-increment")
        && let Some(canon) = crate::css::canonicalize_counter_ops(value, 1)
    {
        return Cow::Owned(canon);
    }
    if (key.eq_ignore_ascii_case("counter-reset") || key.eq_ignore_ascii_case("counter-set"))
        && let Some(canon) = crate::css::canonicalize_counter_ops(value, 0)
    {
        return Cow::Owned(canon);
    }
    let is_image_prop = key.eq_ignore_ascii_case("background-image")
        || key.eq_ignore_ascii_case("content")
        || key.eq_ignore_ascii_case("border-image-source")
        || key.eq_ignore_ascii_case("list-style-image")
        || key.eq_ignore_ascii_case("mask-image");
    let is_cursor = key.eq_ignore_ascii_case("cursor");
    if is_image_prop || is_cursor {
        let allow_gradients = !is_cursor;
        if let Some(canon) = crate::css::canonicalize_image_set(value, allow_gradients) {
            return Cow::Owned(canon);
        }
        if allow_gradients && let Some(canon) = crate::css::canonicalize_gradient(value) {
            return Cow::Owned(canon);
        }
    }
    Cow::Owned(value.to_owned())
}

fn split_top_level_ws(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (idx, ch) in value.char_indices() {
        match ch {
            '(' => {
                depth = depth.saturating_add(1);
                start.get_or_insert(idx);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                start.get_or_insert(idx);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    parts.push(&value[s..idx]);
                }
            }
            _ => {
                start.get_or_insert(idx);
            }
        }
    }
    if let Some(s) = start {
        parts.push(&value[s..]);
    }
    parts
}

fn collapse_pair(a: &str, b: &str) -> String {
    if a == b {
        a.to_owned()
    } else {
        format!("{a} {b}")
    }
}

fn canonicalize_columns_shorthand(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let (head_str, tail_str) = match trimmed.split_once('/') {
        Some((h, t)) => (h.trim(), Some(t.trim())),
        None => (trimmed, None),
    };
    let toks = split_top_level_ws(head_str);
    if toks.is_empty() || toks.len() > 2 {
        return None;
    }
    let mut width: Option<String> = None;
    let mut count: Option<String> = None;
    for tok in toks {
        let lower = tok.to_ascii_lowercase();
        if lower == "auto" {
            continue;
        }
        if count.is_none()
            && !tok.is_empty()
            && tok.bytes().all(|b| b.is_ascii_digit())
            && tok.parse::<u32>().is_ok_and(|n| n >= 1)
        {
            count = Some(lower);
        } else if width.is_none() {
            width = Some(canonicalize_width_token(tok));
        } else {
            return None;
        }
    }
    let mut out = match (width, count) {
        (Some(w), Some(c)) => format!("{w} {c}"),
        (Some(w), None) => w,
        (None, Some(c)) => c,
        (None, None) => "auto".to_owned(),
    };
    if let Some(tail) = tail_str {
        let ct = canonicalize_width_token(tail);
        if ct != "auto" { out.push_str(" / "); out.push_str(&ct); }
    }
    Some(out)
}

fn canonicalize_logical_border_prop(key: &str, value: &str) -> Option<String> {
    let k = key.to_ascii_lowercase();
    match k.as_str() {
        "border-block-color" | "border-inline-color" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => crate::css::canonicalize_inline_color(a),
                [a, b] => {
                    let ca = crate::css::canonicalize_inline_color(a)?;
                    let cb = crate::css::canonicalize_inline_color(b)?;
                    Some(collapse_pair(&ca, &cb))
                }
                _ => None,
            }
        }
        "border-block-style" | "border-inline-style" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => Some(a.to_ascii_lowercase()),
                [a, b] => Some(collapse_pair(
                    &a.to_ascii_lowercase(),
                    &b.to_ascii_lowercase(),
                )),
                _ => None,
            }
        }
        "border-block-width" | "border-inline-width" => {
            let toks = split_top_level_ws(value.trim());
            match toks.as_slice() {
                [a] => Some(canonicalize_width_token(a)),
                [a, b] => {
                    let ca = canonicalize_width_token(a);
                    let cb = canonicalize_width_token(b);
                    Some(collapse_pair(&ca, &cb))
                }
                _ => None,
            }
        }
        "border-block-start-width"
        | "border-block-end-width"
        | "border-inline-start-width"
        | "border-inline-end-width" => Some(canonicalize_width_token(value)),
        _ => None,
    }
}

fn canonicalize_width_token(tok: &str) -> String {
    let t = tok.trim();
    if t == "0" {
        return "0px".to_owned();
    }
    let lower = t.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("calc(").and_then(|s| s.strip_suffix(')'))
        && let Some(canon) = canonicalize_calc_sum(inner)
    {
        return format!("calc({canon})");
    }
    lower
}

fn canonicalize_calc_sum(inner: &str) -> Option<String> {
    let mut terms: Vec<(bool, &str, &str)> = Vec::new();
    let mut rest = inner.trim();
    let mut neg = false;
    while !rest.is_empty() {
        let split = find_top_level_add_sub(rest);
        let raw_term = match split {
            Some((idx, _)) => &rest[..idx],
            None => rest,
        }
        .trim();
        let (t_neg, abs_term) = match raw_term.strip_prefix('-') {
            Some(s) => (!neg, s.trim()),
            None => match raw_term.strip_prefix('+') {
                Some(s) => (neg, s.trim()),
                None => (neg, raw_term),
            },
        };
        let unit_idx = abs_term
            .find(|c: char| c.is_ascii_alphabetic() || c == '%')
            .unwrap_or(abs_term.len());
        let unit = &abs_term[unit_idx..];
        if unit.is_empty() || abs_term.contains('(') || abs_term.contains('*') || abs_term.contains('/') {
            return None;
        }
        terms.push((t_neg, abs_term, unit));
        match split {
            Some((idx, next_neg)) => {
                neg = next_neg;
                rest = rest[idx + 1..].trim();
            }
            None => break,
        }
    }
    if terms.is_empty() {
        return None;
    }
    terms.sort_by_key(|(_, _, unit)| *unit);
    let mut out = String::new();
    for (i, (is_neg, abs_term, _)) in terms.into_iter().enumerate() {
        if i == 0 {
            if is_neg {
                out.push('-');
            }
            out.push_str(abs_term);
        } else if is_neg {
            out.push_str(" - ");
            out.push_str(abs_term);
        } else {
            out.push_str(" + ");
            out.push_str(abs_term);
        }
    }
    Some(out)
}

fn find_top_level_add_sub(s: &str) -> Option<(usize, bool)> {
    let bytes = s.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if matches!(bytes[i], b'+' | b'-')
            && bytes[i - 1].is_ascii_whitespace()
            && bytes[i + 1].is_ascii_whitespace()
        {
            return Some((i, bytes[i] == b'-'));
        }
    }
    None
}

fn expand_inline_shorthand(key: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    if key.eq_ignore_ascii_case("flex") {
        return crate::css::expand_flex_shorthand(value);
    }
    if key.eq_ignore_ascii_case("background") {
        return crate::css::expand_background_shorthand(value);
    }
    if key.eq_ignore_ascii_case("animation") {
        return crate::css::expand_animation_shorthand(value);
    }
    None
}

fn replace_inline_decls(css: &str, pairs: &[(&str, String)], is_custom: bool) -> String {
    let mut next = String::with_capacity(css.len() + pairs.len() * 16);
    for part in css.split(';') {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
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
    let key = name.trim();
    let new_val = value.trim();
    let is_custom = key.starts_with("--");
    if !new_val.is_empty()
        && !is_custom
        && let Some(expanded) = expand_inline_shorthand(key, new_val)
    {
        let _ = with_doc_dom(vm, handle.doc_id, |state| {
            let Some(node) = state.dom.get_mut(handle.slot) else {
                return;
            };
            if node.generation != handle.generation {
                return;
            }
            let css = node.attr("style").unwrap_or("");
            let next = replace_inline_decls(css, &expanded, false);
            node.set_attr("style", next);
            state.dom_mutated = true;
        });
        return;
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
    {
        true
    } else {
        validate_property_value(key, new_val)
    };
    if !valid {
        return;
    }
    let stored_val: Cow<'_, str> = if new_val.is_empty() {
        Cow::Borrowed("")
    } else {
        canonicalize_inline_value(key, new_val)
    };
    let _ = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return;
        };
        if node.generation != handle.generation {
            return;
        }
        let css = node.attr("style").unwrap_or("");
        let pair = [(key, stored_val.into_owned())];
        let next = replace_inline_decls(css, &pair, is_custom);
        node.set_attr("style", next);
        state.dom_mutated = true;
    });
}

pub(crate) fn camel_to_kebab(name: &str) -> Cow<'_, str> {
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return Cow::Borrowed(name);
    }
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}
