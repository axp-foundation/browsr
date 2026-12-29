//! Live `CSSRuleList`, `CSSStyleRule`, `CSSKeyframesRule`, and rule `CSSStyleDeclaration` proxies.

use std::any::Any;
use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_constructors::dom_interface_protos;
use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    define_symbol_iterator, get_prop, get_property_with_receiver, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef,
};
use crate::js::idl_core_ctors::core_iface_proto;

use super::cssom_keyframes::build_live_keyframes_rule;
use super::cssom_nested_helpers::{
    is_custom_prop_decl_text, read_rule_nested_css_text, read_rule_nested_items,
    rewrite_rule_block_decls, serialize_sheet_rules, split_container_condition,
};
use super::cssom_owner_sheet::sync_owner_style_element;
use super::cssom_rule_types::{
    FONT_FACE_RULE, MEDIA_RULE, STYLE_RULE, at_rule_keyword, attach_rule_common, build_sheet_rule,
    define_nested_rules, define_style_accessor,
};
pub(super) use super::cssom_rules_fmt::build_css_rule_list_proxy;
use super::cssom_rules_fmt::{
    decl_entries, extract_selector_text, format_decl_list, format_rule_css_text, get_decl_priority,
    is_group_at_rule_selector, is_media_selector, is_scope_selector, media_condition_from_selector,
    normalize_nth_selectors, parse_array_index, parse_keyframes_rule, read_prop_val_fmt,
    selector_for_rule, set_decl, split_body_ordered, split_body_parts, split_rule_block,
    strip_nested_blocks, write_prop_val_fmt,
};
use super::cssom_sheet::{CssStyleSheetData, split_top_level_rules};

#[derive(Clone, Copy)]
pub(super) struct SheetRefData {
    pub(super) sheet: Handle,
    pub(super) rule_idx: Option<usize>,
    pub(super) kf_idx: Option<usize>,
    pub(super) nested_idx: Option<usize>,
    pub(super) sub_nested_idx: Option<usize>,
    pub(super) is_font_face: bool,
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

pub(super) use super::cssom_rules_fmt::{read_ref_data, read_rule_decls};

pub(super) fn write_rule_decls(vm: &mut Vm, d: SheetRefData, new_decls: &str) -> EcmaResult<()> {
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
            let (decls, mut nested) = split_body_ordered(body, is_group_at_rule_selector(sel));
            let Some(sub) = nested.get_mut(ni) else {
                return Ok(());
            };
            let rewrite_leaf = |item: &str| rewrite_rule_block_decls(item, &cleaned);
            if let Some(si) = d.sub_nested_idx {
                let Some((sp, sbody, _)) = split_rule_block(sub) else {
                    return Ok(());
                };
                let ssel = sp.trim_end_matches('{').trim();
                let (sdecls, mut snested) =
                    split_body_ordered(sbody, is_group_at_rule_selector(ssel));
                let Some(leaf) = snested.get_mut(si) else {
                    return Ok(());
                };
                *leaf = rewrite_leaf(leaf);
                *sub = format_rule_css_text(ssel, &sdecls, &snested);
            } else {
                *sub = rewrite_leaf(sub);
            }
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
            data.owner.is_some().then(|| serialize_sheet_rules(data)),
        )
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(())
}

fn rewrite_rule_selector(vm: &mut Vm, d: SheetRefData, new_sel: &str) -> EcmaResult<()> {
    let raw_trimmed = new_sel.replace('\0', "\u{FFFD}");
    let raw_trimmed = raw_trimmed.trim();
    if raw_trimmed.is_empty() {
        return Ok(());
    }
    let is_nested = d.nested_idx.is_some();
    let is_relative_nested = is_nested
        && raw_trimmed
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'>' | b'+' | b'~'));
    let normalized = if is_nested && raw_trimmed.contains('&') {
        if !crate::css::is_valid_nested_style_selector(raw_trimmed) {
            return Ok(());
        }
        let probe = raw_trimmed.replace('&', ":scope");
        let probe = if is_relative_nested {
            format!(":scope {probe}")
        } else {
            probe
        };
        normalize_nth_selectors(&probe).map(|_| raw_trimmed.to_owned())
    } else if is_relative_nested {
        let probe = format!(":scope {raw_trimmed}");
        normalize_nth_selectors(&probe).and_then(|s| {
            s.strip_prefix(":scope ")
                .map(|rest| rest.trim_start().to_owned())
        })
    } else {
        normalize_nth_selectors(raw_trimmed)
    };
    let Some(trimmed) = normalized.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let trimmed = trimmed.as_str();
    let (owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Ok(());
        };
        let Some(rule) = d.rule_idx.and_then(|ri| data.rules.get_mut(ri)) else {
            return Ok(());
        };
        let Some((p, body, _)) = split_rule_block(rule) else {
            return Ok(());
        };
        let outer_sel = p.trim_end_matches('{').trim();
        let (decls, mut nested) = split_body_ordered(body, is_group_at_rule_selector(outer_sel));
        *rule = if let Some(ni) = d.nested_idx {
            let Some((_, nbody, _)) = nested.get(ni).and_then(|sub| split_rule_block(sub)) else {
                return Ok(());
            };
            let (ndecls, nnested) = split_body_ordered(nbody, is_group_at_rule_selector(trimmed));
            nested[ni] = format_rule_css_text(trimmed, &ndecls, &nnested);
            format_rule_css_text(outer_sel, &decls, &nested)
        } else {
            format_rule_css_text(trimmed, &decls, &nested)
        };
        (
            data.owner.clone(),
            data.owner.is_some().then(|| serialize_sheet_rules(data)),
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

type TrapFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;

pub(super) fn wrap_proxy(
    vm: &mut Vm,
    target: Handle,
    get: TrapFn,
    set: Option<TrapFn>,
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
    read_prop_val_fmt(d.is_font_face, decls, name)
}

fn write_prop_val(
    d: SheetRefData,
    decls: &str,
    name: &str,
    value: &str,
    important: bool,
) -> Option<String> {
    write_prop_val_fmt(d.is_font_face, decls, name, value, important)
}

pub(super) fn style_decl_proxy(vm: &mut Vm, d: SheetRefData) -> EcmaResult<Handle> {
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
                .map(|d| read_prop_val(d, &read_rule_decls(vm, d), &arg_str(vm, args, 0)))
                .unwrap_or_default();
            js_str(vm, &val)
        }),
    )?;
    define_method(
        vm,
        target,
        "getPropertyPriority",
        Box::new(|vm, this, args| {
            let prio = read_ref_data(vm, this)
                .map(|d| get_decl_priority(&read_rule_decls(vm, d), &arg_str(vm, args, 0)))
                .unwrap_or("");
            js_str(vm, prio)
        }),
    )?;
    define_method(
        vm,
        target,
        "setProperty",
        Box::new(|vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_undef());
            };
            let name = arg_str(vm, args, 0);
            let val = if arg(args, 1).is_null() {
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
            let prio = raw_prio.trim();
            let important = if prio.is_empty() {
                false
            } else if prio.eq_ignore_ascii_case("important") {
                true
            } else {
                return Ok(js_undef());
            };
            if let Some(next) = write_prop_val(d, &read_rule_decls(vm, d), &name, &val, important) {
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
            let old = read_prop_val(d, &decls, &name);
            if let Some(next) = set_decl(&decls, &name, "", false) {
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
            js_str(
                vm,
                decl_entries(&read_rule_decls(vm, d))
                    .nth(idx)
                    .map_or("", |(k, _)| k),
            )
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
        "getPropertyValue" | "getPropertyPriority" | "setProperty" | "removeProperty" | "item"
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
        return js_str(vm, &format_decl_list(&decls));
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
    } else if let Some(next) = write_prop_val(
        d,
        &read_rule_decls(vm, d),
        &css_prop_kebab(&prop),
        &val,
        false,
    ) {
        write_rule_decls(vm, d, &next)?;
    }
    Ok(js_bool(true))
}

fn read_rule_css_text(vm: &Vm, d: SheetRefData) -> String {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| {
            Some(read_rule_nested_css_text(
                s,
                d.rule_idx?,
                d.nested_idx,
                d.sub_nested_idx,
            ))
        })
        .unwrap_or_default()
}

fn read_rule_selector(vm: &Vm, d: SheetRefData) -> String {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?))
        .map(|r| selector_for_rule(r, d.nested_idx, d.sub_nested_idx))
        .unwrap_or_default()
}

fn nested_rule_at(
    vm: &mut Vm,
    parent_d: SheetRefData,
    parent_obj: Handle,
    idx: usize,
    missing: JsValue,
) -> EcmaResult<JsValue> {
    let sub = vm
        .host_data::<CssStyleSheetData>(parent_d.sheet)
        .and_then(|s| {
            read_rule_nested_items(s, parent_d.rule_idx?, parent_d.nested_idx)
                .get(idx)
                .cloned()
        });
    match sub {
        Some(t) => {
            let (ni, si) = match parent_d.nested_idx {
                None => (idx, None),
                Some(pni) => (pni, Some(idx)),
            };
            let obj = build_nested_rule_obj(
                vm,
                parent_d.sheet,
                parent_d.rule_idx.unwrap_or(0),
                ni,
                si,
                &t,
                Some(parent_obj),
            )?;
            Ok(JsValue::from_handle(obj))
        }
        None => Ok(missing),
    }
}

pub(super) fn build_nested_rule_list_proxy(
    vm: &mut Vm,
    parent_d: SheetRefData,
    parent_obj: Handle,
) -> EcmaResult<Handle> {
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
        .and_then(|s| Some(read_rule_nested_items(s, d.rule_idx?, d.nested_idx).len()))
        .unwrap_or(0)
}

fn define_css_text_accessor(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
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
    )
}

pub(super) fn build_nested_rule_obj(
    vm: &mut Vm,
    sheet: Handle,
    ri: usize,
    ni: usize,
    si: Option<usize>,
    css: &str,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let d = SheetRefData {
        sheet,
        rule_idx: Some(ri),
        kf_idx: None,
        nested_idx: Some(ni),
        sub_nested_idx: si,
        is_font_face: false,
    };
    let is_custom_decl = is_custom_prop_decl_text(css);
    let sel = if is_custom_decl {
        ""
    } else {
        extract_selector_text(css)
    };
    let is_style = !is_custom_decl && !sel.is_empty() && !sel.starts_with('@') && css.contains('{');
    let is_scope = !is_custom_decl && is_scope_selector(sel);
    let is_media = !is_custom_decl && is_media_selector(sel);
    let is_nested_decl = is_custom_decl
        || (!is_style
            && !is_scope
            && !is_media
            && !css.trim_start().starts_with('@')
            && !css.contains('{'));
    let (iface, rule_type) = if is_style {
        ("CSSStyleRule", STYLE_RULE)
    } else if is_media && core_iface_proto(vm, "CSSMediaRule").is_some() {
        ("CSSMediaRule", MEDIA_RULE)
    } else if is_scope && core_iface_proto(vm, "CSSScopeRule").is_some() {
        ("CSSScopeRule", 0.0)
    } else if is_nested_decl && core_iface_proto(vm, "CSSNestedDeclarations").is_some() {
        ("CSSNestedDeclarations", 0.0)
    } else {
        ("CSSRule", 0.0)
    };
    let proto = core_iface_proto(vm, iface).or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    attach_rule_common(vm, obj, iface, rule_type, Some(sheet), parent_rule)?;
    define_css_text_accessor(vm, obj)?;
    if is_scope || is_media {
        if is_media {
            let cond = media_condition_from_selector(sel);
            let owner = super::cssom_media_list::MediaListOwner::NestedRule(d);
            let media_h =
                super::cssom_media_list::build_media_list_with_owner(vm, &cond, Some(owner))?;
            define_accessor(
                vm,
                obj,
                "conditionText",
                Some(Box::new(move |vm, _, _| {
                    js_str(
                        vm,
                        &super::cssom_media_list::read_media_list_text(vm, media_h),
                    )
                })),
                None,
            )?;
            define_readonly_prop(vm, obj, "media", JsValue::from_handle(media_h))?;
        }
        define_nested_rules(vm, obj, d)?;
        return Ok(obj);
    }
    if is_nested_decl {
        define_style_accessor(vm, obj, d)?;
        return Ok(obj);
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
                    let selector = arg_str(vm, args, 0);
                    rewrite_rule_selector(vm, d, &selector)?;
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
                    let css = arg_str(vm, args, 0);
                    write_rule_decls(vm, d, &css)?;
                }
                Ok(js_undef())
            })),
        )?;
    }
    Ok(obj)
}

fn classify_top_level_rule(vm: &mut Vm, sel: &str) -> (&'static str, f64, bool, bool, bool, bool) {
    let sel_lower = sel.to_ascii_lowercase();
    let is_style = !sel.is_empty() && !sel.starts_with('@');
    let is_font_face = sel_lower == "@font-face";
    let is_container = sel_lower.starts_with("@container")
        && sel
            .as_bytes()
            .get(10)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(');
    let is_scope = is_scope_selector(sel);
    let iface = if is_style {
        "CSSStyleRule"
    } else if is_font_face && core_iface_proto(vm, "CSSFontFaceRule").is_some() {
        "CSSFontFaceRule"
    } else if is_container && core_iface_proto(vm, "CSSContainerRule").is_some() {
        "CSSContainerRule"
    } else if is_scope && core_iface_proto(vm, "CSSScopeRule").is_some() {
        "CSSScopeRule"
    } else {
        "CSSRule"
    };
    let rule_type = if is_style {
        STYLE_RULE
    } else if is_font_face {
        FONT_FACE_RULE
    } else {
        0.0
    };
    (
        iface,
        rule_type,
        is_style,
        is_font_face,
        is_container,
        is_scope,
    )
}

pub(super) fn build_css_rule_obj(
    vm: &mut Vm,
    sheet: Handle,
    ri: usize,
    css: &str,
) -> EcmaResult<Handle> {
    if parse_keyframes_rule(css).is_some() {
        return build_live_keyframes_rule(vm, sheet, ri);
    }
    if super::cssom_font_feature_values::is_font_feature_values_rule(css) {
        return super::cssom_font_feature_values::build_font_feature_values_rule(
            vm,
            css,
            Some(sheet),
            None,
        );
    }
    if css.trim_start().starts_with('@')
        && matches!(
            at_rule_keyword(css.trim()).as_str(),
            "media" | "supports" | "import" | "namespace" | "page"
        )
    {
        return build_sheet_rule(vm, sheet, ri, css);
    }
    let sel = extract_selector_text(css);
    let (iface, rule_type, is_style, is_font_face, is_container, is_scope) =
        classify_top_level_rule(vm, sel);
    let d = SheetRefData {
        sheet,
        rule_idx: Some(ri),
        kf_idx: None,
        nested_idx: None,
        sub_nested_idx: None,
        is_font_face,
    };
    let proto = core_iface_proto(vm, iface).or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    attach_rule_common(vm, obj, iface, rule_type, Some(sheet), None)?;
    define_css_text_accessor(vm, obj)?;
    if is_container {
        let (name, query, cond) = split_container_condition(&sel[10..]);
        let (name_v, query_v, cond_v) = (js_str(vm, &name)?, js_str(vm, &query)?, js_str(vm, &cond)?);
        define_readonly_prop(vm, obj, "containerName", name_v)?;
        define_readonly_prop(vm, obj, "containerQuery", query_v)?;
        define_readonly_prop(vm, obj, "conditionText", cond_v)?;
        let nested_list = build_nested_rule_list_proxy(vm, d, obj)?;
        define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(nested_list))?;
        return Ok(obj);
    }
    if is_scope {
        define_nested_rules(vm, obj, d)?;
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
                let selector = arg_str(vm, args, 0);
                rewrite_rule_selector(vm, d, &selector)?;
            }
            Ok(js_undef())
        })),
    )?;
    if is_style {
        define_style_accessor(vm, obj, d)?;
        define_nested_rules(vm, obj, d)?;
    }
    Ok(obj)
}
