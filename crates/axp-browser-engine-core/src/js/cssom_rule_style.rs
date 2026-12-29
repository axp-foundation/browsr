//! Standalone `CSSStyleDeclaration` objects for CSSOM rules (`CSSStyleRule`,
//! `CSSKeyframeRule`, `CSSFontFaceRule`).

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, get_prop,
    get_property_with_receiver, install_host_data_object, js_bool, js_num, js_str, js_undef,
};
use crate::js::element::unwrap_proxy_target;

/// Host data attached to a standalone rule `CSSStyleDeclaration`.
#[derive(Debug, Default)]
struct RuleStyleData {
    decls: Vec<(String, String)>,
}

impl RuleStyleData {
    fn from_css(css: &str) -> Self {
        Self {
            decls: parse_declarations(css),
        }
    }

    fn serialize(&self) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.decls.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let (val, important) = strip_important(v);
            out.push_str(k);
            out.push_str(": ");
            out.push_str(val);
            if important {
                out.push_str(" !important");
            }
            out.push(';');
        }
        out
    }

    fn get_value(&self, name: &str) -> &str {
        let key = name.trim();
        self.decls
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map_or("", |(_, v)| strip_important(v).0)
    }

    fn get_priority(&self, name: &str) -> &str {
        let key = name.trim();
        self.decls
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .filter(|(_, v)| strip_important(v).1)
            .map_or("", |_| "important")
    }

    fn set_value(&mut self, name: &str, value: &str) {
        self.set_value_with_priority(name, value, false);
    }

    fn set_value_with_priority(&mut self, name: &str, value: &str, important: bool) {
        let key = name.trim();
        let val = value.trim();
        if key.is_empty() {
            return;
        }
        if val.is_empty() {
            self.decls.retain(|(k, _)| !k.eq_ignore_ascii_case(key));
            return;
        }
        let is_custom = key.starts_with("--");
        if !is_custom && !crate::css::validate_property_value(key, val) {
            return;
        }
        let mut stored_val = if is_custom {
            val.to_owned()
        } else {
            crate::js::dom_extras::canonicalize_decimal_token(key, val)
                .unwrap_or_else(|| val.to_owned())
        };
        if important {
            stored_val.push_str(" !important");
        }
        let stored_key = if is_custom {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        if let Some((_, existing)) = self
            .decls
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
        {
            *existing = stored_val;
        } else {
            self.decls.push((stored_key, stored_val));
        }
    }
}

impl HostData for RuleStyleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct RuleStyleHandlerRoot(Handle);

fn ensure_rule_style_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) =
        crate::js::internal_roots::get_realm_state::<RuleStyleHandlerRoot>(vm).copied()
    {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(rule_style_proxy_get))?;
    define_method(vm, handler, "set", Box::new(rule_style_proxy_set))?;
    define_method(vm, handler, "has", Box::new(rule_style_proxy_has))?;
    crate::js::internal_roots::pin_realm_gc_root(vm, handler);
    crate::js::internal_roots::set_realm_state(vm, RuleStyleHandlerRoot(handler));
    Ok(handler)
}

pub(super) fn strip_important(raw: &str) -> (&str, bool) {
    let t = raw.trim();
    const IMP: &str = "important";
    if let Some(rest_len) = t.len().checked_sub(IMP.len())
        && t.get(rest_len..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(IMP))
        && let Some(head) = t[..rest_len].trim_end().strip_suffix('!')
    {
        return (head.trim_end(), true);
    }
    (t, false)
}

fn parse_declarations(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in crate::css::split_declarations(css) {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        let stored_key = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        if let Some((_, existing)) = out
            .iter_mut()
            .find(|(ek, _): &&mut (String, String)| ek.eq_ignore_ascii_case(&stored_key))
        {
            *existing = val.to_owned();
        } else {
            out.push((stored_key, val.to_owned()));
        }
    }
    out
}

fn rule_style_data(vm: &Vm, val: JsValue) -> Option<&RuleStyleData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data::<RuleStyleData>(target)
}

fn rule_style_data_mut(vm: &mut Vm, val: JsValue) -> Option<&mut RuleStyleData> {
    let h = val.as_handle()?;
    let target = unwrap_proxy_target(vm, h);
    vm.host_data_mut::<RuleStyleData>(target)
}

/// Read serialized `cssText` from a standalone rule `CSSStyleDeclaration`.
pub(super) fn read_rule_style_css(vm: &Vm, handle: Handle) -> String {
    let target = unwrap_proxy_target(vm, handle);
    vm.host_data::<RuleStyleData>(target)
        .map(RuleStyleData::serialize)
        .unwrap_or_default()
}

/// Build a standalone `CSSStyleDeclaration` proxy object initialized from `css`.
pub(super) fn build_rule_style_decl(vm: &mut Vm, css: &str) -> EcmaResult<Handle> {
    let proto = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.css_style_declaration_proto)
        .or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, RuleStyleData::from_css(css))?;
    define_accessor(
        vm,
        target,
        "cssText",
        Some(Box::new(rs_get_css_text)),
        Some(Box::new(rs_set_css_text)),
    )?;
    define_accessor(vm, target, "length", Some(Box::new(rs_get_length)), None)?;
    define_method(vm, target, "getPropertyValue", Box::new(rs_get_prop))?;
    define_method(vm, target, "getPropertyPriority", Box::new(rs_get_priority))?;
    define_method(vm, target, "setProperty", Box::new(rs_set_prop))?;
    define_method(vm, target, "removeProperty", Box::new(rs_remove_prop))?;
    define_method(vm, target, "item", Box::new(rs_item))?;
    let handler = ensure_rule_style_handler(vm)?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn rule_style_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == HeapKind::Symbol
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_undef());
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        return get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop = arg_str(vm, args, 1);
    if matches!(
        prop.as_str(),
        "getPropertyValue"
            | "getPropertyPriority"
            | "setProperty"
            | "removeProperty"
            | "item"
            | "length"
            | "cssText"
    ) {
        return get_prop(vm, target_obj, &prop);
    }
    if prop.bytes().all(|b| b.is_ascii_digit())
        && let Ok(idx) = prop.parse::<usize>()
    {
        let key = vm
            .host_data::<RuleStyleData>(target_obj)
            .and_then(|d| d.decls.get(idx))
            .map(|(k, _)| k.clone());
        return match key {
            Some(k) => js_str(vm, &k),
            None => Ok(js_undef()),
        };
    }
    let kebab = camel_to_kebab(&prop);
    let val = vm
        .host_data::<RuleStyleData>(target_obj)
        .map(|d| d.get_value(&kebab).to_owned())
        .unwrap_or_default();
    js_str(vm, &val)
}

fn rule_style_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == HeapKind::Symbol
    {
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_bool(false));
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        vm.set_property(target, &sym_key, arg(args, 2))?;
        return Ok(js_bool(true));
    }
    let prop = arg_str(vm, args, 1);
    let val = arg_str(vm, args, 2);
    if prop == "cssText" {
        if let Some(data) = vm.host_data_mut::<RuleStyleData>(target_obj) {
            data.decls = parse_declarations(&val);
        }
        return Ok(js_bool(true));
    }
    let kebab = camel_to_kebab(&prop);
    if let Some(data) = vm.host_data_mut::<RuleStyleData>(target_obj) {
        data.set_value(&kebab, &val);
    }
    Ok(js_bool(true))
}

fn rule_style_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == HeapKind::Symbol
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
    let prop = arg_str(vm, args, 1);
    if matches!(
        prop.as_str(),
        "getPropertyValue"
            | "getPropertyPriority"
            | "setProperty"
            | "removeProperty"
            | "item"
            | "length"
            | "cssText"
    ) {
        return Ok(js_bool(true));
    }
    if !prop.is_empty()
        && prop.bytes().all(|b| b.is_ascii_digit())
        && let Ok(idx) = prop.parse::<usize>()
    {
        let in_bounds = vm
            .host_data::<RuleStyleData>(target_obj)
            .is_some_and(|d| idx < d.decls.len());
        return Ok(js_bool(in_bounds));
    }
    Ok(js_bool(
        vm.heap
            .get_own_property(target_obj, &prop, &vm.shapes)
            .is_some(),
    ))
}

fn rs_get_css_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let css = rule_style_data(vm, this)
        .map(RuleStyleData::serialize)
        .unwrap_or_default();
    js_str(vm, &css)
}

fn rs_set_css_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_str(vm, args, 0);
    if let Some(data) = rule_style_data_mut(vm, this) {
        data.decls = parse_declarations(&raw);
    }
    Ok(js_undef())
}

fn rs_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = rule_style_data(vm, this).map_or(0, |d| d.decls.len());
    Ok(js_num(len as f64))
}

fn rs_get_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let val = rule_style_data(vm, this)
        .map(|d| d.get_value(&name).to_owned())
        .unwrap_or_default();
    js_str(vm, &val)
}

fn rs_get_priority(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let prio = rule_style_data(vm, this)
        .map(|d| d.get_priority(&name).to_owned())
        .unwrap_or_default();
    js_str(vm, &prio)
}

fn rs_set_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let val = arg_str(vm, args, 1);
    let raw_prio = if args.len() > 2 {
        arg_str(vm, args, 2)
    } else {
        String::new()
    };
    let prio = raw_prio.trim();
    let important = if prio.is_empty() {
        false
    } else if prio.eq_ignore_ascii_case("important") {
        true
    } else {
        return Ok(js_undef());
    };
    if let Some(data) = rule_style_data_mut(vm, this) {
        data.set_value_with_priority(&name, &val, important);
    }
    Ok(js_undef())
}

fn rs_remove_prop(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let old = {
        let Some(data) = rule_style_data_mut(vm, this) else {
            return js_str(vm, "");
        };
        let prev = data.get_value(&name).to_owned();
        data.set_value(&name, "");
        prev
    };
    js_str(vm, &old)
}

fn rs_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    if !n.is_finite() || n < 0.0 {
        return js_str(vm, "");
    }
    let idx = n.trunc() as usize;
    let key = rule_style_data(vm, this)
        .and_then(|d| d.decls.get(idx))
        .map(|(k, _)| k.clone())
        .unwrap_or_default();
    js_str(vm, &key)
}

/// Return `true` when `name` is `@font-face` `font-stretch` or its alias `font-width`.
pub(super) fn is_font_face_width_desc(name: &str) -> bool {
    let k = name.trim();
    k.eq_ignore_ascii_case("font-stretch") || k.eq_ignore_ascii_case("font-width")
}

/// Validate a `@font-face` `font-stretch` / `font-width` descriptor value.
pub(super) fn is_valid_font_face_width(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return false;
    }
    let toks: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    match toks.as_slice() {
        [single] => {
            super::cssom_nested_helpers::is_font_face_width_keyword(single)
                || super::cssom_nested_helpers::is_non_neg_pct(single)
        }
        [a, b] => {
            super::cssom_nested_helpers::is_non_neg_pct(a)
                && super::cssom_nested_helpers::is_non_neg_pct(b)
        }
        _ => false,
    }
}

/// Read the effective `@font-face` `font-stretch` / `font-width` descriptor value.
pub(super) fn read_font_face_width_decl(decls: &str) -> String {
    super::cssom_rules_fmt::decl_entries(decls)
        .rev()
        .find(|(k, v)| is_font_face_width_desc(k) && is_valid_font_face_width(v))
        .map_or_else(String::new, |(_, v)| v.to_owned())
}

/// Write or remove a `@font-face` `font-stretch` / `font-width` descriptor.
pub(super) fn set_font_face_width_decl(decls: &str, value: &str) -> Option<String> {
    let val = value.trim();
    if !val.is_empty() && !is_valid_font_face_width(val) {
        return None;
    }
    let mut parts: Vec<String> = super::cssom_rules_fmt::decl_entries(decls)
        .filter(|(k, _)| !is_font_face_width_desc(k))
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    if !val.is_empty() {
        parts.push(format!("font-stretch: {val}"));
    }
    Some(parts.join("; "))
}

pub(super) fn serialize_font_feature_settings(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("normal") {
        return Some("normal".to_owned());
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let seg = part.trim();
        let first = seg.as_bytes().first().copied()?;
        if first != b'"' && first != b'\'' {
            return None;
        }
        let close = seg[1..].find(first as char)? + 1;
        let tag = &seg[1..close];
        if tag.len() != 4 || !tag.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return None;
        }
        let rest = seg[close + 1..].trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("on") {
            out.push(format!("\"{tag}\""));
        } else if rest.eq_ignore_ascii_case("off") {
            out.push(format!("\"{tag}\" 0"));
        } else if let Ok(n) = rest.parse::<u32>() {
            out.push(if n == 1 {
                format!("\"{tag}\"")
            } else {
                format!("\"{tag}\" {n}")
            });
        } else {
            return None;
        }
    }
    (!out.is_empty()).then(|| out.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_style_validates_and_canonicalizes_decimal_numbers_and_dimensions() {
        let mut data = RuleStyleData::default();
        data.set_value("line-height", "0");
        assert_eq!(data.get_value("line-height"), "0");
        data.set_value("line-height", "1.0");
        assert_eq!(data.get_value("line-height"), "1");
        data.set_value("line-height", ".1");
        assert_eq!(data.get_value("line-height"), "0.1");
        data.set_value("line-height", "0");
        data.set_value("line-height", "1.");
        assert_eq!(data.get_value("line-height"), "0");

        data.set_value("width", "0px");
        data.set_value("width", "1.0px");
        assert_eq!(data.get_value("width"), "1px");
        data.set_value("width", ".1px");
        assert_eq!(data.get_value("width"), "0.1px");
        data.set_value("width", "0px");
        data.set_value("width", "1.px");
        assert_eq!(data.get_value("width"), "0px");
    }

    #[test]
    fn rule_style_strips_important_and_reports_priority() {
        let data = RuleStyleData::from_css(
            "color: green !important; --x: red!IMPORTANT; background: blue ! important; opacity: 1;",
        );
        assert_eq!(data.get_value("color"), "green");
        assert_eq!(data.get_priority("color"), "important");
        assert_eq!(data.get_value("--x"), "red");
        assert_eq!(data.get_priority("--x"), "important");
        assert_eq!(data.get_value("background"), "blue");
        assert_eq!(data.get_priority("background"), "important");
        assert_eq!(data.get_value("opacity"), "1");
        assert_eq!(data.get_priority("opacity"), "");
        assert_eq!(data.get_priority("missing"), "");
        assert_eq!(
            data.serialize(),
            "color: green !important; --x: red !important; background: blue !important; opacity: 1;"
        );

        let mut mutable = RuleStyleData::from_css("--var2:red!important;");
        assert_eq!(mutable.serialize(), "--var2: red !important;");
        assert_eq!(mutable.get_value("--var2"), "red");
        assert_eq!(mutable.get_priority("--var2"), "important");
        mutable.set_value_with_priority("--var2", "pink", true);
        assert_eq!(mutable.serialize(), "--var2: pink !important;");
        assert_eq!(mutable.get_value("--var2"), "pink");
        assert_eq!(mutable.get_priority("--var2"), "important");
        mutable.set_value_with_priority("--var2", "blue", false);
        assert_eq!(mutable.serialize(), "--var2: blue;");
        assert_eq!(mutable.get_priority("--var2"), "");
    }
}
