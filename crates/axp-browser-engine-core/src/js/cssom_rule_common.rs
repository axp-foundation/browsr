//! Shared `CSSRule` type constants and small block-parsing helpers for CSSOM rule builders.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    dom_exception, get_prop, get_this_data, get_this_data_mut, install_host_data_object, js_null,
    js_num, js_str, js_undef, range_error,
};
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto, set_instance_proto};

use super::cssom_media_list::{build_media_list, read_media_list_text};
use super::cssom_sheet::{MAX_CSS_RULES, split_top_level_rules};

pub(super) const STYLE_RULE: f64 = 1.0;
pub(super) const IMPORT_RULE: f64 = 3.0;
pub(super) const MEDIA_RULE: f64 = 4.0;
pub(super) const FONT_FACE_RULE: f64 = 5.0;
pub(super) const PAGE_RULE: f64 = 6.0;
pub(super) const KEYFRAMES_RULE: f64 = 7.0;
pub(super) const KEYFRAME_RULE: f64 = 8.0;
pub(super) const NAMESPACE_RULE: f64 = 10.0;
pub(super) const SUPPORTS_RULE: f64 = 12.0;

const CSS_RULE_CONSTANTS: &[(&str, f64)] = &[
    ("STYLE_RULE", STYLE_RULE),
    ("IMPORT_RULE", IMPORT_RULE),
    ("MEDIA_RULE", MEDIA_RULE),
    ("FONT_FACE_RULE", FONT_FACE_RULE),
    ("PAGE_RULE", PAGE_RULE),
    ("KEYFRAMES_RULE", KEYFRAMES_RULE),
    ("KEYFRAME_RULE", KEYFRAME_RULE),
    ("NAMESPACE_RULE", NAMESPACE_RULE),
    ("SUPPORTS_RULE", SUPPORTS_RULE),
];

/// Install `CSSRule` type constants on `CSSRule` constructor and `CSSRule.prototype`.
pub(crate) fn install_css_rule_constants(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let Some(ctor) = vm
        .get_global("CSSRule")
        .or_else(|| get_prop(vm, window, "CSSRule").ok())
        .and_then(|v| v.as_handle())
    else {
        return Ok(());
    };
    let proto = core_iface_proto(vm, "CSSRule");
    for &(name, val) in CSS_RULE_CONSTANTS {
        define_readonly_prop(vm, ctor, name, js_num(val))?;
        if let Some(p) = proto {
            define_readonly_prop(vm, p, name, js_num(val))?;
        }
    }
    Ok(())
}

pub(super) fn split_rule_block_pair(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim();
    let open = trimmed.find('{')?;
    let close = trimmed.rfind('}')?;
    if close <= open {
        return None;
    }
    Some((trimmed[..open].trim(), trimmed[open + 1..close].trim()))
}

pub(super) fn attach_rule_common(
    vm: &mut Vm,
    obj: Handle,
    iface: &str,
    rule_type: f64,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<()> {
    set_instance_proto(vm, obj, iface);
    define_readonly_prop(vm, obj, "type", js_num(rule_type))?;
    define_readonly_prop(
        vm,
        obj,
        "parentStyleSheet",
        parent_sheet.map_or_else(js_null, JsValue::from_handle),
    )?;
    define_readonly_prop(
        vm,
        obj,
        "parentRule",
        parent_rule.map_or_else(js_null, JsValue::from_handle),
    )?;
    Ok(())
}

pub(super) fn at_rule_keyword(trimmed: &str) -> String {
    let rest = trimmed.strip_prefix('@').unwrap_or(trimmed);
    rest.split(|c: char| c.is_ascii_whitespace() || c == '(' || c == '{' || c == ';')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub(super) fn strip_at_prefix<'a>(prelude: &'a str, kw: &str) -> &'a str {
    let rest = prelude.strip_prefix('@').unwrap_or(prelude);
    if rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw) {
        rest[kw.len()..].trim()
    } else {
        rest.trim()
    }
}

struct GroupingRuleData {
    is_media: bool,
    condition_text: String,
    media: Option<Handle>,
    rules: Vec<String>,
    parent_sheet: Option<Handle>,
}

impl HostData for GroupingRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(h) = self.media {
            visitor(JsValue::from_handle(h));
        }
        if let Some(h) = self.parent_sheet {
            visitor(JsValue::from_handle(h));
        }
    }
}

pub(super) fn build_detached_style_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    attach_rule_common(
        vm,
        obj,
        "CSSStyleRule",
        STYLE_RULE,
        parent_sheet,
        parent_rule,
    )?;
    let (sel, body) = split_rule_block_pair(raw).unwrap_or((raw, ""));
    let st = super::cssom_rule_style::build_rule_style_decl(vm, body)?;
    let sel_v = js_str(vm, sel)?;
    define_readonly_prop(vm, obj, "selectorText", sel_v)?;
    define_readonly_prop(vm, obj, "style", JsValue::from_handle(st))?;
    Ok(obj)
}

pub(super) fn try_build_at_rule(
    vm: &mut Vm,
    trimmed: &str,
    sheet: Handle,
    parent_rule: Option<Handle>,
) -> Option<EcmaResult<Handle>> {
    let kw = at_rule_keyword(trimmed);
    let res = match kw.as_str() {
        "media" => build_grouping_rule(vm, trimmed, true, Some(sheet), parent_rule),
        "supports" => build_grouping_rule(vm, trimmed, false, Some(sheet), parent_rule),
        "keyframes" | "-webkit-keyframes" => {
            super::cssom_at_rules::build_keyframes_rule(vm, trimmed, Some(sheet), parent_rule)
        }
        "font-face" => {
            super::cssom_at_rules::build_font_face_rule(vm, trimmed, Some(sheet), parent_rule)
        }
        "import" => super::cssom_at_rules::build_import_rule(vm, trimmed, Some(sheet), parent_rule),
        "namespace" => {
            super::cssom_at_rules::build_namespace_rule(vm, trimmed, Some(sheet), parent_rule)
        }
        "page" => build_page_rule(vm, trimmed, Some(sheet), parent_rule),
        _ => return None,
    };
    Some(res)
}

pub(super) fn build_page_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    attach_rule_common(vm, obj, "CSSPageRule", PAGE_RULE, parent_sheet, parent_rule)?;
    let val = js_str(vm, raw)?;
    define_readonly_prop(vm, obj, "cssText", val)?;
    Ok(obj)
}

pub(super) fn build_grouping_rule(
    vm: &mut Vm,
    raw: &str,
    is_media: bool,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (prelude, body) = split_rule_block_pair(raw).unwrap_or((raw, ""));
    let kw = if is_media { "media" } else { "supports" };
    let cond = strip_at_prefix(prelude, kw).to_owned();
    let media = if is_media {
        Some(build_media_list(vm, &cond)?)
    } else {
        None
    };
    let rules = split_top_level_rules(body);
    let iface = if is_media {
        "CSSMediaRule"
    } else {
        "CSSSupportsRule"
    };
    let rule_type = if is_media { MEDIA_RULE } else { SUPPORTS_RULE };
    let proto = core_iface_proto(vm, iface);
    let obj = install_host_data_object(
        vm,
        proto,
        GroupingRuleData {
            is_media,
            condition_text: cond,
            media,
            rules,
            parent_sheet,
        },
    )?;
    attach_rule_common(vm, obj, iface, rule_type, parent_sheet, parent_rule)?;
    if let Some(media_h) = media {
        define_readonly_prop(vm, obj, "media", JsValue::from_handle(media_h))?;
    }
    define_accessor(
        vm,
        obj,
        "conditionText",
        Some(Box::new(grouping_get_condition_text)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "cssRules",
        Some(Box::new(grouping_get_rules)),
        None,
    )?;
    define_method(vm, obj, "insertRule", Box::new(grouping_insert_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(grouping_delete_rule))?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(grouping_get_css_text)),
        None,
    )?;
    Ok(obj)
}

fn grouping_condition(vm: &Vm, data: &GroupingRuleData) -> String {
    match data.media {
        Some(mh) => read_media_list_text(vm, mh),
        None => data.condition_text.clone(),
    }
}

fn grouping_get_condition_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cond = get_this_data::<GroupingRuleData>(vm, this)
        .map(|d| grouping_condition(vm, d))
        .unwrap_or_default();
    js_str(vm, &cond)
}

fn grouping_get_rules(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let parent_rule = this.as_handle();
    let (rules, parent_sheet) = get_this_data::<GroupingRuleData>(vm, this)
        .map(|d| (d.rules.clone(), d.parent_sheet))
        .unwrap_or_default();
    let mut items = Vec::with_capacity(rules.len());
    for raw in &rules {
        let obj = build_detached_style_rule(vm, raw, parent_sheet, parent_rule)?;
        items.push(JsValue::from_handle(obj));
    }
    Ok(JsValue::from_handle(alloc_dom_list(
        vm,
        items,
        "CSSRuleList",
    )?))
}

fn grouping_insert_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let rule = arg_str(vm, args, 0).trim().to_owned();
    let parsed_idx = match args.get(1).copied() {
        Some(v) if !v.is_undefined() => Some(vm.to_number(v)),
        _ => None,
    };
    let Some(data) = get_this_data_mut::<GroupingRuleData>(vm, this) else {
        return Ok(js_num(0.0));
    };
    if data.rules.len() >= MAX_CSS_RULES {
        return Err(range_error("CSSGroupingRule rule limit exceeded"));
    }
    let idx = match parsed_idx {
        Some(n) => {
            if !n.is_finite() || n < 0.0 || (n as usize) > data.rules.len() {
                return Err(dom_exception("IndexSizeError", "rule index out of range"));
            }
            n as usize
        }
        None => 0,
    };
    data.rules.insert(idx, rule);
    Ok(js_num(idx as f64))
}

fn grouping_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    let Some(data) = get_this_data_mut::<GroupingRuleData>(vm, this) else {
        return Ok(js_undef());
    };
    if !n.is_finite() || n < 0.0 || (n as usize) >= data.rules.len() {
        return Err(dom_exception("IndexSizeError", "rule index out of range"));
    }
    data.rules.remove(n as usize);
    Ok(js_undef())
}

fn grouping_get_css_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let out = get_this_data::<GroupingRuleData>(vm, this)
        .map(|d| {
            let kw = if d.is_media { "@media" } else { "@supports" };
            let cond = grouping_condition(vm, d);
            if d.rules.is_empty() {
                format!("{kw} {cond} {{ }}")
            } else {
                format!("{kw} {cond} {{ {} }}", d.rules.join(" "))
            }
        })
        .unwrap_or_default();
    js_str(vm, &out)
}
