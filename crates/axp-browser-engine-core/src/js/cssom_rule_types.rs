//! `CSSRule` type constants, `CSSMediaRule`, `CSSSupportsRule`, and the rules nested in them.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::parse_selector_list_strict;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, get_this_data_mut, install_host_data_object, js_null, js_num, js_str, js_undef,
    range_error, throw_dom_exception,
};
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto, set_instance_proto};

use super::cssom_at_rules::{
    build_font_face_rule, build_import_rule, build_keyframes_rule, build_namespace_rule,
};
use super::cssom_media_list::{
    MediaListOwner, build_media_list, read_media_list_text, set_media_list_owner,
};
use super::cssom_rule_style::{build_rule_style_decl, read_rule_style_css};
use super::cssom_sheet::{CssStyleSheetData, MAX_CSS_RULES, split_top_level_rules};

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

struct StyleRuleData {
    selector_text: String,
    style: Handle,
}

impl HostData for StyleRuleData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.style));
    }
}

struct GroupingRuleData {
    is_media: bool,
    condition_text: String,
    media: Option<Handle>,
    rules: Vec<String>,
    parent_sheet: Option<Handle>,
    /// Position and current text in the parent sheet, when edits must reach that sheet.
    sheet_slot: Option<(usize, String)>,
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

pub(super) fn split_rule_block(raw: &str) -> Option<(&str, &str)> {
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

/// Build a `CSSRuleList` by parsing each CSS rule string into its concrete rule object.
pub(super) fn build_css_rule_list(
    vm: &mut Vm,
    rules: &[String],
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let mut items = Vec::with_capacity(rules.len());
    for raw in rules {
        let rule_obj = parse_css_rule(vm, raw, parent_sheet, parent_rule)?;
        items.push(JsValue::from_handle(rule_obj));
    }
    alloc_dom_list(vm, items, "CSSRuleList")
}

/// Parse a single CSS rule string into its corresponding CSSOM rule object.
pub(super) fn parse_css_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let trimmed = raw.trim();
    if trimmed.starts_with('@') {
        let kw = at_rule_keyword(trimmed);
        return match kw.as_str() {
            "media" => build_grouping_rule(vm, trimmed, true, parent_sheet, parent_rule),
            "supports" => build_grouping_rule(vm, trimmed, false, parent_sheet, parent_rule),
            "keyframes" | "-webkit-keyframes" => {
                build_keyframes_rule(vm, trimmed, parent_sheet, parent_rule)
            }
            "font-face" => build_font_face_rule(vm, trimmed, parent_sheet, parent_rule),
            "font-feature-values" => {
                super::cssom_font_feature_values::build_font_feature_values_rule(
                    vm,
                    trimmed,
                    parent_sheet,
                    parent_rule,
                )
            }
            "page" => build_unknown_rule(
                vm,
                trimmed,
                "CSSPageRule",
                PAGE_RULE,
                parent_sheet,
                parent_rule,
            ),
            "import" => build_import_rule(vm, trimmed, parent_sheet, parent_rule),
            "namespace" => build_namespace_rule(vm, trimmed, parent_sheet, parent_rule),
            _ => build_unknown_rule(vm, trimmed, "CSSRule", 0.0, parent_sheet, parent_rule),
        };
    }
    build_style_rule(vm, trimmed, parent_sheet, parent_rule)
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

fn build_unknown_rule(
    vm: &mut Vm,
    raw: &str,
    iface: &str,
    rule_type: f64,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let obj = alloc_object(vm)?;
    attach_rule_common(vm, obj, iface, rule_type, parent_sheet, parent_rule)?;
    let val = js_str(vm, raw)?;
    define_readonly_prop(vm, obj, "cssText", val)?;
    Ok(obj)
}

fn build_style_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (sel, body) = split_rule_block(raw).unwrap_or((raw, ""));
    let style = build_rule_style_decl(vm, body)?;
    let proto = core_iface_proto(vm, "CSSStyleRule");
    let obj = install_host_data_object(
        vm,
        proto,
        StyleRuleData {
            selector_text: sel.to_owned(),
            style,
        },
    )?;
    attach_rule_common(
        vm,
        obj,
        "CSSStyleRule",
        STYLE_RULE,
        parent_sheet,
        parent_rule,
    )?;
    define_accessor(
        vm,
        obj,
        "selectorText",
        Some(Box::new(|vm, this, _| {
            let s = get_this_data::<StyleRuleData>(vm, this)
                .map(|d| d.selector_text.clone())
                .unwrap_or_default();
            js_str(vm, &s)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0).trim().to_owned();
            if parse_selector_list_strict(&next).is_ok()
                && let Some(d) = get_this_data_mut::<StyleRuleData>(vm, this)
            {
                d.selector_text = next;
            }
            Ok(js_undef())
        })),
    )?;
    define_readonly_prop(vm, obj, "style", JsValue::from_handle(style))?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let out = get_this_data::<StyleRuleData>(vm, this)
                .map(|d| {
                    let body = read_rule_style_css(vm, d.style);
                    if body.is_empty() {
                        format!("{} {{ }}", d.selector_text)
                    } else {
                        format!("{} {{ {} }}", d.selector_text, body)
                    }
                })
                .unwrap_or_default();
            js_str(vm, &out)
        })),
        None,
    )?;
    Ok(obj)
}

fn build_grouping_rule(
    vm: &mut Vm,
    raw: &str,
    is_media: bool,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (prelude, body) = split_rule_block(raw).unwrap_or((raw, ""));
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
            sheet_slot: None,
        },
    )?;
    attach_rule_common(vm, obj, iface, rule_type, parent_sheet, parent_rule)?;
    if let Some(media_h) = media {
        set_media_list_owner(vm, media_h, MediaListOwner::GroupingRule(obj));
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
    let (fallback_rules, parent_sheet, sheet_slot) = get_this_data::<GroupingRuleData>(vm, this)
        .map(|d| (d.rules.clone(), d.parent_sheet, d.sheet_slot.clone()))
        .unwrap_or_default();
    if let (Some(sheet), Some((idx, old))) = (parent_sheet, sheet_slot)
        && let Some((ri, live_rules)) = resolve_grouping_live_rules(vm, sheet, idx, &old)
    {
        let mut items = Vec::with_capacity(live_rules.len());
        for (ni, raw) in live_rules.iter().enumerate() {
            let obj = super::cssom_rules::build_nested_rule_obj(
                vm,
                sheet,
                ri,
                ni,
                None,
                raw,
                parent_rule,
            )?;
            items.push(JsValue::from_handle(obj));
        }
        let list = alloc_dom_list(vm, items, "CSSRuleList")?;
        return Ok(JsValue::from_handle(list));
    }
    let list = build_css_rule_list(vm, &fallback_rules, parent_sheet, parent_rule)?;
    Ok(JsValue::from_handle(list))
}

fn resolve_grouping_live_rules(
    vm: &Vm,
    sheet: Handle,
    idx: usize,
    old: &str,
) -> Option<(usize, Vec<String>)> {
    let s = vm.host_data::<CssStyleSheetData>(sheet)?;
    let ri = if s.rules.get(idx).map(String::as_str) == Some(old) {
        idx
    } else {
        s.rules.iter().position(|r| r == old)?
    };
    let rule = s.rules.get(ri)?;
    let (_, body, _) = super::cssom_rules_fmt::split_rule_block(rule)?;
    let (_, nested) = super::cssom_rules_fmt::split_body_ordered(body, true);
    Some((ri, nested))
}

fn grouping_insert_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let rule = arg_str(vm, args, 0).trim().to_owned();
    if rule.is_empty() || (!rule.contains('{') && !rule.starts_with('@')) {
        return Err(throw_dom_exception(vm, "SyntaxError", "invalid CSS rule"));
    }
    let parsed_idx = match args.get(1).copied() {
        Some(v) if !v.is_undefined() => Some(vm.to_number(v)),
        _ => None,
    };
    let len = get_this_data::<GroupingRuleData>(vm, this).map_or(0, |d| d.rules.len());
    if len >= MAX_CSS_RULES {
        return Err(range_error("CSSGroupingRule rule limit exceeded"));
    }
    let idx = match parsed_idx {
        Some(n) => {
            if !n.is_finite() || n < 0.0 || (n as usize) > len {
                return Err(throw_dom_exception(
                    vm,
                    "IndexSizeError",
                    "rule index out of range",
                ));
            }
            n as usize
        }
        None => 0,
    };
    let Some(data) = get_this_data_mut::<GroupingRuleData>(vm, this) else {
        return Ok(js_num(0.0));
    };
    data.rules.insert(idx, rule);
    write_back_grouping_rule(vm, this)?;
    Ok(js_num(idx as f64))
}

fn grouping_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    let len = get_this_data::<GroupingRuleData>(vm, this).map(|d| d.rules.len());
    if len.is_some_and(|l| !n.is_finite() || n < 0.0 || (n as usize) >= l) {
        return Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            "rule index out of range",
        ));
    }
    let Some(data) = get_this_data_mut::<GroupingRuleData>(vm, this) else {
        return Ok(js_undef());
    };
    data.rules.remove(n as usize);
    write_back_grouping_rule(vm, this)?;
    Ok(js_undef())
}

/// Build the rule at `idx` of `sheet`, so that its edits reach the sheet.
pub(super) fn build_sheet_rule(
    vm: &mut Vm,
    sheet: Handle,
    idx: usize,
    raw: &str,
) -> EcmaResult<Handle> {
    let obj = parse_css_rule(vm, raw, Some(sheet), None)?;
    if let Some(data) = vm.host_data_mut::<GroupingRuleData>(obj) {
        data.sheet_slot = Some((idx, raw.to_owned()));
    }
    Ok(obj)
}

pub(super) fn write_back_grouping_rule(vm: &mut Vm, this: JsValue) -> EcmaResult<()> {
    let Some((sheet, (idx, old))) = get_this_data::<GroupingRuleData>(vm, this)
        .and_then(|d| d.parent_sheet.zip(d.sheet_slot.clone()))
    else {
        return Ok(());
    };
    let text = grouping_css_text(vm, this);
    // The sheet can gain or lose rules after this object was built, so find the rule by its text.
    let found = vm.host_data::<CssStyleSheetData>(sheet).and_then(|s| {
        if s.rules.get(idx) == Some(&old) {
            Some(idx)
        } else {
            s.rules.iter().position(|r| *r == old)
        }
    });
    if let Some(data) = get_this_data_mut::<GroupingRuleData>(vm, this) {
        data.sheet_slot = found.map(|i| (i, text.clone()));
    }
    let Some(idx) = found else {
        return Ok(());
    };
    super::cssom_keyframes::replace_sheet_rule(vm, sheet, idx, text)
}

fn grouping_get_css_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let out = grouping_css_text(vm, this);
    js_str(vm, &out)
}

fn grouping_css_text(vm: &Vm, this: JsValue) -> String {
    get_this_data::<GroupingRuleData>(vm, this)
        .map(|d| {
            let kw = if d.is_media { "@media" } else { "@supports" };
            let cond = grouping_condition(vm, d);
            if d.rules.is_empty() {
                format!("{kw} {cond} {{\n}}")
            } else {
                let mut lines = Vec::with_capacity(d.rules.len() + 2);
                lines.push(format!("{kw} {cond} {{"));
                for r in &d.rules {
                    lines.push(format!(
                        "  {}",
                        super::cssom_rules_fmt::format_nested_block(r)
                    ));
                }
                lines.push("}".to_owned());
                lines.join("\n")
            }
        })
        .unwrap_or_default()
}

pub(super) fn define_nested_rules(
    vm: &mut Vm,
    obj: Handle,
    d: super::cssom_rules::SheetRefData,
) -> EcmaResult<()> {
    let nested_list = super::cssom_rules::build_nested_rule_list_proxy(vm, d, obj)?;
    define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(nested_list))?;
    define_method(
        vm,
        obj,
        "insertRule",
        Box::new(super::cssom_nested_helpers::style_rule_insert_rule),
    )?;
    define_method(
        vm,
        obj,
        "deleteRule",
        Box::new(super::cssom_nested_helpers::style_rule_delete_rule),
    )
}

pub(super) fn define_style_accessor(
    vm: &mut Vm,
    obj: Handle,
    d: super::cssom_rules::SheetRefData,
) -> EcmaResult<()> {
    let st = super::cssom_rules::style_decl_proxy(vm, d)?;
    define_accessor(
        vm,
        obj,
        "style",
        Some(Box::new(move |_, _, _| Ok(JsValue::from_handle(st)))),
        Some(Box::new(|vm, this, args| {
            if let Some(d) = super::cssom_rules::read_ref_data(vm, this) {
                let css = arg_str(vm, args, 0);
                super::cssom_rules::write_rule_decls(vm, d, &css)?;
            }
            Ok(js_undef())
        })),
    )
}
