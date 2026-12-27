//! Live `CSSRuleList`, `CSSStyleRule`, `CSSKeyframesRule`, and rule `CSSStyleDeclaration` proxies.

use std::any::Any;
use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_constructors::dom_interface_protos;
use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    define_symbol_iterator, dom_exception, get_prop, get_property_with_receiver,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
};
use crate::js::element::unwrap_proxy_target;
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto, set_instance_proto};

use super::cssom_owner_sheet::sync_owner_style_element;
use super::cssom_rules_fmt::{
    css_text_for_rule, decl_entries, extract_selector_text, format_rule_css_text, get_decl,
    is_font_face_width_desc, is_valid_nested_insert, normalize_nth_selectors, parse_array_index,
    parse_keyframes_rule, read_font_face_width_decl, selector_for_rule, set_decl,
    set_font_face_width_decl, split_body_parts, split_rule_block, strip_nested_blocks,
};
use super::cssom_sheet::{CssStyleSheetData, split_top_level_rules};

#[derive(Clone, Copy)]
struct SheetRefData {
    sheet: Handle,
    rule_idx: Option<usize>,
    kf_idx: Option<usize>,
    nested_idx: Option<usize>,
    is_font_face: bool,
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
    if let Some(ni) = d.nested_idx {
        let (_, nested) = split_body_parts(body);
        return nested
            .get(ni)
            .and_then(|sub| split_rule_block(sub).map(|(_, b, _)| b.trim().to_owned()))
            .unwrap_or_default();
    }
    match d.kf_idx {
        None => {
            let (decls, _) = split_body_parts(body);
            decls.join(" ")
        }
        Some(i) => split_top_level_rules(body)
            .get(i)
            .and_then(|kf| split_rule_block(kf).map(|(_, b, _)| b.trim().to_owned()))
            .unwrap_or_default(),
    }
}

fn write_rule_decls(vm: &mut Vm, d: SheetRefData, new_decls: &str) -> EcmaResult<()> {
    let cleaned = strip_nested_blocks(new_decls);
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
        let sel = p.trim_end_matches('{').trim();
        *rule = if let Some(ni) = d.nested_idx {
            let (decls, mut nested) = split_body_parts(body);
            let Some((np, _, ns)) = nested.get(ni).and_then(|sub| split_rule_block(sub)) else {
                return Ok(());
            };
            nested[ni] = format!("{np} {cleaned} {ns}");
            format_rule_css_text(sel, &decls, &nested)
        } else {
            match d.kf_idx {
                None => {
                    let (_, nested) = split_body_parts(body);
                    let decl_list: Vec<String> = decl_entries(&cleaned)
                        .map(|(k, v)| format!("{k}: {v};"))
                        .collect();
                    format_rule_css_text(sel, &decl_list, &nested)
                }
                Some(ki) => {
                    let mut kfs = split_top_level_rules(body);
                    let Some((kp, _, ks)) = kfs.get(ki).and_then(|k| split_rule_block(k)) else {
                        return Ok(());
                    };
                    kfs[ki] = format!("{kp} {cleaned} {ks}");
                    format!("{p} {} {s}", kfs.join(" "))
                }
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

fn rewrite_rule_selector(vm: &mut Vm, d: SheetRefData, new_sel: &str) -> EcmaResult<()> {
    let Some(trimmed) = normalize_nth_selectors(new_sel.trim()).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let trimmed = trimmed.as_str();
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
        let Some((p, body, _)) = split_rule_block(rule) else {
            return Ok(());
        };
        let (decls, mut nested) = split_body_parts(body);
        *rule = if let Some(ni) = d.nested_idx {
            let Some((_, nbody, _)) = nested.get(ni).and_then(|sub| split_rule_block(sub)) else {
                return Ok(());
            };
            let (ndecls, nnested) = split_body_parts(nbody);
            nested[ni] = format_rule_css_text(trimmed, &ndecls, &nnested);
            format_rule_css_text(p.trim_end_matches('{').trim(), &decls, &nested)
        } else {
            format_rule_css_text(trimmed, &decls, &nested)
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

fn read_prop_val(d: SheetRefData, decls: &str, name: &str) -> String {
    if d.is_font_face && is_font_face_width_desc(name) { return read_font_face_width_decl(decls); }
    let raw = get_decl(decls, name);
    if d.is_font_face && name.trim().eq_ignore_ascii_case("font-feature-settings") && !raw.is_empty() {
        return serialize_font_feature_settings(&raw).unwrap_or_default();
    }
    raw
}

fn write_prop_val(d: SheetRefData, decls: &str, name: &str, value: &str) -> Option<String> {
    if d.is_font_face && is_font_face_width_desc(name) { return set_font_face_width_decl(decls, value); }
    if d.is_font_face && name.trim().eq_ignore_ascii_case("font-feature-settings") {
        let ser = if value.trim().is_empty() { String::new() } else { serialize_font_feature_settings(value)? };
        return set_decl(decls, name, &ser);
    }
    set_decl(decls, name, value)
}

fn style_decl_proxy(vm: &mut Vm, d: SheetRefData) -> EcmaResult<Handle> {
    let proto = dom_interface_protos(vm).and_then(|p| p.css_style_declaration_proto).or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, d)?;
    define_method(vm, target, "getPropertyValue", Box::new(|vm, this, args| {
        let val = read_ref_data(vm, this).map(|d| read_prop_val(d, &read_rule_decls(vm, d), &arg_str(vm, args, 0))).unwrap_or_default();
        js_str(vm, &val)
    }))?;
    define_method(vm, target, "setProperty", Box::new(|vm, this, args| {
        if let Some(d) = read_ref_data(vm, this) && let Some(next) = write_prop_val(d, &read_rule_decls(vm, d), &arg_str(vm, args, 0), &arg_str(vm, args, 1)) {
            write_rule_decls(vm, d, &next)?;
        }
        Ok(js_undef())
    }))?;
    define_method(vm, target, "removeProperty", Box::new(|vm, this, args| {
        let Some(d) = read_ref_data(vm, this) else { return js_str(vm, ""); };
        let (name, decls) = (arg_str(vm, args, 0), read_rule_decls(vm, d));
        let old = read_prop_val(d, &decls, &name);
        if let Some(next) = set_decl(&decls, &name, "") { write_rule_decls(vm, d, &next)?; }
        js_str(vm, &old)
    }))?;
    define_method(vm, target, "item", Box::new(|vm, this, args| {
        let Some(d) = read_ref_data(vm, this) else { return js_str(vm, ""); };
        let n = vm.to_number(arg(args, 0));
        let idx = if n.is_finite() && n >= 0.0 { n as usize } else { usize::MAX };
        js_str(vm, decl_entries(&read_rule_decls(vm, d)).nth(idx).map_or("", |(k, _)| k))
    }))?;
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
        return get_property_with_receiver(vm, tobj, &format!("\u{0001}__sym_{}", sym.id), receiver);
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
    js_str(vm, &read_prop_val(d, &decls, &css_prop_kebab(&prop)))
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
    } else if let Some(next) = write_prop_val(d, &read_rule_decls(vm, d), &css_prop_kebab(&prop), &val)
    {
        write_rule_decls(vm, d, &next)?;
    }
    Ok(js_bool(true))
}

fn read_rule_css_text(vm: &Vm, d: SheetRefData) -> String {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?))
        .map(|r| css_text_for_rule(r, d.nested_idx))
        .unwrap_or_default()
}

fn read_rule_selector(vm: &Vm, d: SheetRefData) -> String {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?))
        .map(|r| selector_for_rule(r, d.nested_idx))
        .unwrap_or_default()
}

fn mutate_nested_rules<T>(
    vm: &mut Vm,
    this: JsValue,
    f: impl FnOnce(&mut Vec<String>) -> EcmaResult<T>,
) -> EcmaResult<T> {
    let Some(d) = read_ref_data(vm, this) else {
        return Err(dom_exception("InvalidStateError", "invalid CSSStyleRule"));
    };
    let (res, owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Err(dom_exception("InvalidStateError", "invalid stylesheet"));
        };
        let Some(rule) = d.rule_idx.and_then(|ri| data.rules.get_mut(ri)) else {
            return Err(dom_exception("InvalidStateError", "rule not found"));
        };
        let Some((p, body, _)) = split_rule_block(rule) else {
            return Err(dom_exception("SyntaxError", "malformed rule block"));
        };
        let sel = p.trim_end_matches('{').trim();
        let (decls, mut nested) = split_body_parts(body);
        let res = f(&mut nested)?;
        *rule = format_rule_css_text(sel, &decls, &nested);
        (res, data.owner.clone(), data.owner.is_some().then(|| data.rules.join("\n")))
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(res)
}

fn style_rule_insert_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_rule = arg_str(vm, args, 0).trim().to_owned();
    if !is_valid_nested_insert(&raw_rule) {
        return Err(dom_exception("SyntaxError", "invalid nested CSS rule"));
    }
    let parsed_idx = args.get(1).copied().filter(|v| !v.is_undefined()).map(|v| vm.to_number(v));
    let idx = mutate_nested_rules(vm, this, |nested| {
        let idx = match parsed_idx {
            Some(n) if n.is_finite() && n >= 0.0 && n.trunc() as usize <= nested.len() => n.trunc() as usize,
            Some(_) => return Err(dom_exception("IndexSizeError", "rule index out of range")),
            None => 0,
        };
        nested.insert(idx, raw_rule);
        Ok(idx)
    })?;
    Ok(js_num(idx as f64))
}

fn style_rule_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    mutate_nested_rules(vm, this, |nested| {
        if !n.is_finite() || n < 0.0 || n.trunc() as usize >= nested.len() {
            return Err(dom_exception("IndexSizeError", "rule index out of range"));
        }
        nested.remove(n.trunc() as usize);
        Ok(())
    })?;
    Ok(js_undef())
}

fn nested_rule_at(vm: &mut Vm, parent_d: SheetRefData, parent_obj: Handle, idx: usize, missing: JsValue) -> EcmaResult<JsValue> {
    let sub = vm
        .host_data::<CssStyleSheetData>(parent_d.sheet)
        .and_then(|s| s.rules.get(parent_d.rule_idx?))
        .and_then(|rule| split_rule_block(rule).map(|(_, body, _)| body))
        .and_then(|body| {
            let (_, nested) = split_body_parts(body);
            nested.get(idx).cloned()
        });
    match sub {
        Some(t) => {
            let obj = build_nested_rule_obj(vm, parent_d.sheet, parent_d.rule_idx.unwrap_or(0), idx, &t, Some(parent_obj))?;
            Ok(JsValue::from_handle(obj))
        }
        None => Ok(missing),
    }
}

fn build_nested_rule_list_proxy(vm: &mut Vm, parent_d: SheetRefData, parent_obj: Handle) -> EcmaResult<Handle> {
    let proto = core_iface_proto(vm, "CSSRuleList").or_else(|| vm.object_proto());
    let target = install_host_data_object(vm, proto, parent_d)?;
    define_method(
        vm,
        target,
        "item",
        Box::new(move |vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_null());
            };
            let n = vm.to_number(arg(args, 0));
            if !n.is_finite() || n < 0.0 {
                return Ok(js_null());
            }
            nested_rule_at(vm, d, parent_obj, n.trunc() as usize, js_null())
        }),
    )?;
    define_symbol_iterator(
        vm,
        target,
        Box::new(move |vm, this, _args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_undef());
            };
            let len = nested_rule_count(vm, d);
            let mut vals = Vec::with_capacity(len);
            for i in 0..len {
                vals.push(nested_rule_at(vm, d, parent_obj, i, js_undef())?);
            }
            let arr = alloc_array(vm, vals)?;
            if let Ok(iter_fn) = vm.get_property(JsValue::from_handle(arr), "values") {
                return vm.call_value(iter_fn, JsValue::from_handle(arr), &[]);
            }
            Ok(JsValue::from_handle(arr))
        }),
    )?;
    let handler = alloc_object(vm)?;
    define_method(
        vm,
        handler,
        "get",
        Box::new(move |vm, _this, args| {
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
                return Ok(js_num(nested_rule_count(vm, d) as f64));
            }
            if let Some(idx) = parse_array_index(&prop) {
                return nested_rule_at(vm, d, parent_obj, idx, js_undef());
            }
            get_prop(vm, tobj, &prop)
        }),
    )?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))
}

fn nested_rule_count(vm: &Vm, d: SheetRefData) -> usize {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?))
        .and_then(|rule| split_rule_block(rule).map(|(_, body, _)| split_body_parts(body).1.len()))
        .unwrap_or(0)
}

fn build_nested_rule_obj(
    vm: &mut Vm,
    sheet: Handle,
    ri: usize,
    ni: usize,
    css: &str,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let d = SheetRefData {
        sheet,
        rule_idx: Some(ri),
        kf_idx: None,
        nested_idx: Some(ni),
        is_font_face: false,
    };
    let proto = core_iface_proto(vm, "CSSStyleRule").or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    let sel = extract_selector_text(css);
    let is_style = !sel.is_empty() && !sel.starts_with('@');
    if !is_style {
        set_instance_proto(vm, obj, "CSSRule");
    }
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let txt = read_ref_data(vm, this)
                .map(|d| read_rule_css_text(vm, d))
                .unwrap_or_default();
            js_str(vm, &txt)
        })),
        None,
    )?;
    if let Some(parent) = parent_rule {
        define_readonly_prop(vm, obj, "parentRule", JsValue::from_handle(parent))?;
    } else {
        define_readonly_prop(vm, obj, "parentRule", js_null())?;
    }
    if is_style {
        define_accessor(
            vm,
            obj,
            "selectorText",
            Some(Box::new(|vm, this, _| {
                let s = read_ref_data(vm, this)
                    .map(|d| read_rule_selector(vm, d))
                    .unwrap_or_default();
                js_str(vm, &s)
            })),
            Some(Box::new(|vm, this, args| {
                if let Some(d) = read_ref_data(vm, this) {
                    rewrite_rule_selector(vm, d, &arg_str(vm, args, 0))?;
                }
                Ok(js_undef())
            })),
        )?;
        let st = style_decl_proxy(vm, d)?;
        define_accessor(
            vm,
            obj,
            "style",
            Some(Box::new(move |_, _, _| Ok(JsValue::from_handle(st)))),
            Some(Box::new(|vm, this, args| {
                if let Some(d) = read_ref_data(vm, this) {
                    write_rule_decls(vm, d, &arg_str(vm, args, 0))?;
                }
                Ok(js_undef())
            })),
        )?;
    }
    Ok(obj)
}

fn build_css_rule_obj(vm: &mut Vm, sheet: Handle, ri: usize, css: &str) -> EcmaResult<Handle> {
    if let Some((name, body)) = parse_keyframes_rule(css) {
        let obj = alloc_object(vm)?;
        let css_v = js_str(vm, css)?;
        define_readonly_prop(vm, obj, "cssText", css_v)?;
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
                nested_idx: None,
                is_font_face: false,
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
    let sel_lower = sel.to_ascii_lowercase();
    let is_style = !sel.is_empty() && !sel.starts_with('@');
    let is_font_face = sel_lower == "@font-face";
    let is_container = sel_lower.starts_with("@container")
        && sel
            .as_bytes()
            .get(10)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(');
    let d = SheetRefData {
        sheet,
        rule_idx: Some(ri),
        kf_idx: None,
        nested_idx: None,
        is_font_face,
    };
    let iface = if is_style {
        "CSSStyleRule"
    } else if is_font_face && core_iface_proto(vm, "CSSFontFaceRule").is_some() {
        "CSSFontFaceRule"
    } else if is_container && core_iface_proto(vm, "CSSContainerRule").is_some() {
        "CSSContainerRule"
    } else {
        "CSSRule"
    };
    let proto = core_iface_proto(vm, iface).or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    define_readonly_prop(vm, obj, "parentRule", js_null())?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let txt = read_ref_data(vm, this)
                .map(|d| read_rule_css_text(vm, d))
                .unwrap_or_default();
            js_str(vm, &txt)
        })),
        None,
    )?;
    if is_container {
        let cond = sel[10..].trim().to_owned();
        let cond_v = js_str(vm, &cond)?;
        define_readonly_prop(vm, obj, "conditionText", cond_v)?;
        let nested_list = build_nested_rule_list_proxy(vm, d, obj)?;
        define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(nested_list))?;
        return Ok(obj);
    }
    if is_font_face {
        define_style_accessor(vm, obj, d)?;
        return Ok(obj);
    }
    define_accessor(
        vm,
        obj,
        "selectorText",
        Some(Box::new(|vm, this, _| {
            let s = read_ref_data(vm, this)
                .map(|d| read_rule_selector(vm, d))
                .unwrap_or_default();
            js_str(vm, &s)
        })),
        Some(Box::new(|vm, this, args| {
            if let Some(d) = read_ref_data(vm, this) {
                rewrite_rule_selector(vm, d, &arg_str(vm, args, 0))?;
            }
            Ok(js_undef())
        })),
    )?;
    if is_style {
        define_style_accessor(vm, obj, d)?;
        let nested_list = build_nested_rule_list_proxy(vm, d, obj)?;
        define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(nested_list))?;
        define_method(vm, obj, "insertRule", Box::new(style_rule_insert_rule))?;
        define_method(vm, obj, "deleteRule", Box::new(style_rule_delete_rule))?;
    }
    Ok(obj)
}

fn define_style_accessor(vm: &mut Vm, obj: Handle, d: SheetRefData) -> EcmaResult<()> {
    let st = style_decl_proxy(vm, d)?;
    define_accessor(vm, obj, "style", Some(Box::new(move |_, _, _| Ok(JsValue::from_handle(st)))), Some(Box::new(|vm, this, args| {
        if let Some(d) = read_ref_data(vm, this) { write_rule_decls(vm, d, &arg_str(vm, args, 0))?; }
        Ok(js_undef())
    })))
}

fn serialize_font_feature_settings(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("normal") { return Some("normal".to_owned()); }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let seg = part.trim();
        let first = seg.as_bytes().first().copied()?;
        if first != b'"' && first != b'\'' { return None; }
        let close = seg[1..].find(first as char)? + 1;
        let tag = &seg[1..close];
        if tag.len() != 4 || !tag.bytes().all(|b| (0x20..=0x7e).contains(&b)) { return None; }
        let rest = seg[close + 1..].trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("on") {
            out.push(format!("\"{tag}\""));
        } else if rest.eq_ignore_ascii_case("off") {
            out.push(format!("\"{tag}\" 0"));
        } else if let Ok(n) = rest.parse::<u32>() {
            out.push(if n == 1 { format!("\"{tag}\"") } else { format!("\"{tag}\" {n}") });
        } else {
            return None;
        }
    }
    (!out.is_empty()).then(|| out.join(", "))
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
        nested_idx: None,
        is_font_face: false,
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
    define_symbol_iterator(
        vm,
        target,
        Box::new(|vm, this, _args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_undef());
            };
            let len = vm
                .host_data::<CssStyleSheetData>(d.sheet)
                .map_or(0, |s| s.rules.len());
            let mut vals = Vec::with_capacity(len);
            for i in 0..len {
                vals.push(rule_at(vm, d.sheet, i, js_undef())?);
            }
            let arr = alloc_array(vm, vals)?;
            if let Ok(iter_fn) = vm.get_property(JsValue::from_handle(arr), "values") {
                return vm.call_value(iter_fn, JsValue::from_handle(arr), &[]);
            }
            Ok(JsValue::from_handle(arr))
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
