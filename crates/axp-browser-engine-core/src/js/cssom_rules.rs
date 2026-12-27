//! Live `CSSRuleList`, `CSSStyleRule`, `CSSKeyframesRule`, and rule `CSSStyleDeclaration` proxies.

use std::any::Any;
use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::css::{is_supported_property, is_valid_custom_property_name, validate_property_value};
use crate::js::dom_constructors::dom_interface_protos;
use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop,
    get_property_with_receiver, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef,
};
use crate::js::element::unwrap_proxy_target;
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto, set_instance_proto};

use super::cssom_owner_sheet::sync_owner_style_element;
use super::cssom_sheet::{CssStyleSheetData, split_top_level_rules};

fn extract_selector_text(rule: &str) -> &str {
    rule.split_once('{').map_or("", |(sel, _)| sel.trim())
}

fn parse_array_index(key: &str) -> Option<usize> {
    (!key.is_empty()
        && key.bytes().all(|b| b.is_ascii_digit())
        && (key.len() == 1 || !key.starts_with('0')))
    .then(|| key.parse().ok())
    .flatten()
}

fn parse_keyframes_rule(rule: &str) -> Option<(String, &str)> {
    let rest = rule.trim().strip_prefix('@')?;
    let kw_len = rest
        .bytes()
        .position(|b| b.is_ascii_whitespace() || matches!(b, b'{' | b'"' | b'\''))?;
    let kw = &rest[..kw_len];
    if !kw.eq_ignore_ascii_case("keyframes") && !kw.eq_ignore_ascii_case("-webkit-keyframes") {
        return None;
    }
    let (prelude, body_plus) = rest[kw_len..].split_once('{')?;
    let body = body_plus.rsplit_once('}')?.0;
    let raw = prelude.trim();
    let name = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(raw);
    Some((name.to_owned(), body))
}

fn split_rule_block(rule: &str) -> Option<(&str, &str, &str)> {
    let (open, close) = (rule.find('{')?, rule.rfind('}')?);
    (close > open).then_some((&rule[..=open], &rule[open + 1..close], &rule[close..]))
}

fn decl_entries(decls: &str) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    decls.split(';').filter_map(|p| {
        let (k, v) = p.trim().split_once(':')?;
        let (k, v) = (k.trim(), v.trim());
        (!k.is_empty() && !v.is_empty()).then_some((k, v))
    })
}

fn key_eq(a: &str, b: &str) -> bool {
    if b.starts_with("--") {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

fn get_decl(decls: &str, name: &str) -> String {
    let key = name.trim();
    decl_entries(decls)
        .rev()
        .find(|(k, _)| key_eq(k, key))
        .map_or_else(String::new, |(_, v)| v.to_owned())
}

fn set_decl(decls: &str, name: &str, value: &str) -> Option<String> {
    let (key, val) = (name.trim(), value.trim());
    let ok = if val.is_empty() {
        is_supported_property(key) || is_valid_custom_property_name(key)
    } else {
        validate_property_value(key, val)
    };
    if !ok {
        return None;
    }
    let mut parts: Vec<String> = decl_entries(decls)
        .filter(|(k, _)| !key_eq(k, key))
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    if !val.is_empty() {
        let k = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        parts.push(format!("{k}: {val}"));
    }
    Some(parts.join("; "))
}

#[derive(Clone, Copy)]
struct SheetRefData {
    sheet: Handle,
    rule_idx: Option<usize>,
    kf_idx: Option<usize>,
}

impl HostData for SheetRefData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.sheet));
    }
}

fn read_ref_data(vm: &Vm, val: JsValue) -> Option<SheetRefData> {
    vm.host_data::<SheetRefData>(unwrap_proxy_target(vm, val.as_handle()?))
        .copied()
}

fn read_rule_decls(vm: &Vm, d: SheetRefData) -> String {
    let Some(rule) = vm
        .host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?))
    else {
        return String::new();
    };
    let Some((_, body, _)) = split_rule_block(rule) else {
        return String::new();
    };
    match d.kf_idx {
        None => body.trim().to_owned(),
        Some(i) => split_top_level_rules(body)
            .get(i)
            .and_then(|kf| split_rule_block(kf).map(|(_, b, _)| b.trim().to_owned()))
            .unwrap_or_default(),
    }
}

fn write_rule_decls(vm: &mut Vm, d: SheetRefData, new_decls: &str) -> EcmaResult<()> {
    let (owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Ok(());
        };
        let Some(ri) = d.rule_idx else {
            return Ok(());
        };
        let Some(rule) = data.rules.get_mut(ri) else {
            return Ok(());
        };
        let Some((p, body, s)) = split_rule_block(rule) else {
            return Ok(());
        };
        *rule = match d.kf_idx {
            None => format!("{p} {new_decls} {s}"),
            Some(ki) => {
                let mut kfs = split_top_level_rules(body);
                let Some((kp, _, ks)) = kfs.get(ki).and_then(|k| split_rule_block(k)) else {
                    return Ok(());
                };
                kfs[ki] = format!("{kp} {new_decls} {ks}");
                format!("{p} {} {s}", kfs.join(" "))
            }
        };
        (
            data.owner.clone(),
            data.owner.is_some().then(|| data.rules.join("\n")),
        )
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(())
}

fn css_prop_kebab(name: &str) -> Cow<'_, str> {
    if name == "cssFloat" {
        Cow::Borrowed("float")
    } else {
        camel_to_kebab(name)
    }
}

fn wrap_proxy(
    vm: &mut Vm,
    target: Handle,
    get: fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
    set: Option<fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>>,
) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(get))?;
    if let Some(set_fn) = set {
        define_method(vm, handler, "set", Box::new(set_fn))?;
    }
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn style_decl_proxy(vm: &mut Vm, d: SheetRefData) -> EcmaResult<Handle> {
    let proto = dom_interface_protos(vm)
        .and_then(|p| p.css_style_declaration_proto)
        .or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, d)?;
    define_method(
        vm,
        target,
        "getPropertyValue",
        Box::new(|vm, this, args| {
            let val = read_ref_data(vm, this)
                .map(|d| get_decl(&read_rule_decls(vm, d), &arg_str(vm, args, 0)))
                .unwrap_or_default();
            js_str(vm, &val)
        }),
    )?;
    define_method(
        vm,
        target,
        "setProperty",
        Box::new(|vm, this, args| {
            if let Some(d) = read_ref_data(vm, this)
                && let Some(next) = set_decl(
                    &read_rule_decls(vm, d),
                    &arg_str(vm, args, 0),
                    &arg_str(vm, args, 1),
                )
            {
                write_rule_decls(vm, d, &next)?;
            }
            Ok(js_undef())
        }),
    )?;
    define_method(
        vm,
        target,
        "removeProperty",
        Box::new(|vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return js_str(vm, "");
            };
            let (name, decls) = (arg_str(vm, args, 0), read_rule_decls(vm, d));
            let old = get_decl(&decls, &name);
            if let Some(next) = set_decl(&decls, &name, "") {
                write_rule_decls(vm, d, &next)?;
            }
            js_str(vm, &old)
        }),
    )?;
    define_method(
        vm,
        target,
        "item",
        Box::new(|vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return js_str(vm, "");
            };
            let n = vm.to_number(arg(args, 0));
            let idx = if n.is_finite() && n >= 0.0 {
                n as usize
            } else {
                usize::MAX
            };
            let decls = read_rule_decls(vm, d);
            js_str(vm, decl_entries(&decls).nth(idx).map_or("", |(k, _)| k))
        }),
    )?;
    wrap_proxy(vm, target, style_proxy_get, Some(style_proxy_set))
}

fn style_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(tobj) = target.as_handle() else {
        return Ok(js_undef());
    };
    if let Some(h) = arg(args, 1).as_handle()
        && h.kind() == HeapKind::Symbol
        && let Some(sym) = vm.heap.symbol(h)
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        return get_property_with_receiver(
            vm,
            tobj,
            &format!("\u{0001}__sym_{}", sym.id),
            receiver,
        );
    }
    let prop = arg_str(vm, args, 1);
    if matches!(
        prop.as_str(),
        "getPropertyValue" | "setProperty" | "removeProperty" | "item"
    ) {
        return get_prop(vm, tobj, &prop);
    }
    let Some(d) = read_ref_data(vm, target) else {
        return Ok(js_undef());
    };
    let decls = read_rule_decls(vm, d);
    if prop == "length" {
        return Ok(js_num(decl_entries(&decls).count() as f64));
    }
    if prop == "cssText" {
        return js_str(vm, &decls);
    }
    js_str(vm, &get_decl(&decls, &css_prop_kebab(&prop)))
}

fn style_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    if let Some(h) = arg(args, 1).as_handle()
        && h.kind() == HeapKind::Symbol
        && let Some(sym) = vm.heap.symbol(h)
    {
        vm.set_property(target, &format!("\u{0001}__sym_{}", sym.id), arg(args, 2))?;
        return Ok(js_bool(true));
    }
    let Some(d) = read_ref_data(vm, target) else {
        return Ok(js_bool(false));
    };
    let (prop, val) = (arg_str(vm, args, 1), arg_str(vm, args, 2));
    if prop == "cssText" {
        write_rule_decls(vm, d, val.trim())?;
    } else if let Some(next) = set_decl(&read_rule_decls(vm, d), &css_prop_kebab(&prop), &val) {
        write_rule_decls(vm, d, &next)?;
    }
    Ok(js_bool(true))
}

fn build_css_rule_obj(vm: &mut Vm, sheet: Handle, ri: usize, css: &str) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    let css_v = js_str(vm, css)?;
    define_readonly_prop(vm, obj, "cssText", css_v)?;
    if let Some((name, body)) = parse_keyframes_rule(css) {
        let iface = if core_iface_proto(vm, "CSSKeyframesRule").is_some() {
            "CSSKeyframesRule"
        } else {
            "CSSRule"
        };
        set_instance_proto(vm, obj, iface);
        let name_v = js_str(vm, &name)?;
        define_readonly_prop(vm, obj, "name", name_v)?;
        let mut items = Vec::new();
        for (ki, kf_css) in split_top_level_rules(body).iter().enumerate() {
            let kf = alloc_object(vm)?;
            set_instance_proto(vm, kf, "CSSRule");
            let key_v = js_str(vm, extract_selector_text(kf_css))?;
            let kf_css_v = js_str(vm, kf_css)?;
            let d = SheetRefData {
                sheet,
                rule_idx: Some(ri),
                kf_idx: Some(ki),
            };
            let st = style_decl_proxy(vm, d)?;
            define_readonly_prop(vm, kf, "keyText", key_v)?;
            define_readonly_prop(vm, kf, "cssText", kf_css_v)?;
            define_readonly_prop(vm, kf, "style", JsValue::from_handle(st))?;
            items.push(JsValue::from_handle(kf));
        }
        let list = alloc_dom_list(vm, items, "CSSRuleList")?;
        define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(list))?;
        return Ok(obj);
    }
    let sel = extract_selector_text(css);
    let is_style = !sel.is_empty() && !sel.starts_with('@');
    set_instance_proto(vm, obj, if is_style { "CSSStyleRule" } else { "CSSRule" });
    let sel_v = js_str(vm, sel)?;
    define_readonly_prop(vm, obj, "selectorText", sel_v)?;
    if is_style {
        let d = SheetRefData {
            sheet,
            rule_idx: Some(ri),
            kf_idx: None,
        };
        let st = style_decl_proxy(vm, d)?;
        define_readonly_prop(vm, obj, "style", JsValue::from_handle(st))?;
        let mut nested = Vec::new();
        if let Some((_, body, _)) = split_rule_block(css)
            && body.contains('{')
        {
            for sub_css in split_top_level_rules(body) {
                if sub_css.contains('{') {
                    let sub_obj = build_css_rule_obj(vm, sheet, ri, &sub_css)?;
                    nested.push(JsValue::from_handle(sub_obj));
                }
            }
        }
        let nested_list = alloc_dom_list(vm, nested, "CSSRuleList")?;
        define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(nested_list))?;
    }
    Ok(obj)
}

fn rule_at(vm: &mut Vm, sheet: Handle, idx: usize, missing: JsValue) -> EcmaResult<JsValue> {
    let text = vm
        .host_data::<CssStyleSheetData>(sheet)
        .and_then(|d| d.rules.get(idx).cloned());
    match text {
        Some(t) => build_css_rule_obj(vm, sheet, idx, &t).map(JsValue::from_handle),
        None => Ok(missing),
    }
}

/// Build a live `CSSRuleList` proxy backed by `sheet`.
pub(super) fn build_css_rule_list_proxy(vm: &mut Vm, sheet: Handle) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "CSSRuleList").or_else(|| vm.object_proto());
    let data = SheetRefData {
        sheet,
        rule_idx: None,
        kf_idx: None,
    };
    let target = install_host_data_object(vm, proto, data)?;
    define_method(
        vm,
        target,
        "item",
        Box::new(|vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_null());
            };
            let n = vm.to_number(arg(args, 0));
            if !n.is_finite() || n < 0.0 {
                return Ok(js_null());
            }
            rule_at(vm, d.sheet, n.trunc() as usize, js_null())
        }),
    )?;
    wrap_proxy(vm, target, rule_list_proxy_get, None)
}

fn rule_list_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(tobj) = target.as_handle() else {
        return Ok(js_undef());
    };
    if let Some(h) = arg(args, 1).as_handle()
        && h.kind() == HeapKind::Symbol
        && let Some(sym) = vm.heap.symbol(h)
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        return get_property_with_receiver(
            vm,
            tobj,
            &format!("\u{0001}__sym_{}", sym.id),
            receiver,
        );
    }
    let Some(d) = read_ref_data(vm, target) else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        let len = vm
            .host_data::<CssStyleSheetData>(d.sheet)
            .map_or(0, |s| s.rules.len());
        return Ok(js_num(len as f64));
    }
    if let Some(idx) = parse_array_index(&prop) {
        return rule_at(vm, d.sheet, idx, js_undef());
    }
    get_prop(vm, tobj, &prop)
}
