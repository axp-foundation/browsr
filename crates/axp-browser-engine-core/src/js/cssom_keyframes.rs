//! Live `CSSKeyframesRule` and `CSSKeyframeRule` objects that edit their parent sheet.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg_str, define_accessor, define_method, define_readonly_prop, install_host_data_object,
    js_null, js_str, js_undef,
};
use crate::js::idl_core_ctors::{alloc_dom_list, core_iface_proto};

use super::cssom_at_rules::normalize_keyframe_key;
use super::cssom_owner_sheet::sync_owner_style_element;
use super::cssom_rule_types::{KEYFRAME_RULE, KEYFRAMES_RULE, attach_rule_common};
use super::cssom_rules::{SheetRefData, read_ref_data, style_decl_proxy};
use super::cssom_rules_fmt::{extract_selector_text, parse_keyframes_rule, split_rule_block};
use super::cssom_sheet::{CssStyleSheetData, MAX_CSS_RULES, split_top_level_rules};

/// Replace the text of rule `idx` in `sheet` and update the owning `<style>` element.
pub(super) fn replace_sheet_rule(
    vm: &mut Vm,
    sheet: Handle,
    idx: usize,
    text: String,
) -> EcmaResult<()> {
    let Some(data) = vm.host_data_mut::<CssStyleSheetData>(sheet) else {
        return Ok(());
    };
    let Some(rule) = data.rules.get_mut(idx) else {
        return Ok(());
    };
    *rule = text;
    let owner = data.owner.clone();
    if owner.is_none() {
        return Ok(());
    }
    let css = data.rules.join("\n");
    sync_owner_style_element(vm, owner, &css)
}

fn rule_text(vm: &Vm, d: SheetRefData) -> String {
    vm.host_data::<CssStyleSheetData>(d.sheet)
        .and_then(|s| s.rules.get(d.rule_idx?).cloned())
        .unwrap_or_default()
}

/// Return the at-keyword, the animation name and the keyframe blocks of a rule.
fn keyframes_parts(text: &str) -> Option<(String, String, Vec<String>)> {
    let (name, body) = parse_keyframes_rule(text)?;
    let keyword = text.split_whitespace().next()?.to_owned();
    Some((keyword, name, split_top_level_rules(body)))
}

fn edit_keyframes(
    vm: &mut Vm,
    d: SheetRefData,
    edit: impl FnOnce(&mut String, &mut Vec<String>),
) -> EcmaResult<()> {
    let Some((idx, (keyword, mut name, mut blocks))) =
        d.rule_idx.zip(keyframes_parts(&rule_text(vm, d)))
    else {
        return Ok(());
    };
    edit(&mut name, &mut blocks);
    let text = format!("{keyword} {name} {{ {} }}", blocks.join(" "));
    replace_sheet_rule(vm, d.sheet, idx, text)
}

fn blocks_of(vm: &Vm, this: JsValue) -> Option<(SheetRefData, Vec<String>)> {
    let d = read_ref_data(vm, this)?;
    Some((d, keyframes_parts(&rule_text(vm, d))?.2))
}

fn position_of_key(blocks: &[String], key: &str) -> Option<usize> {
    let wanted = normalize_keyframe_key(key);
    blocks
        .iter()
        .rposition(|b| normalize_keyframe_key(extract_selector_text(b)) == wanted)
}

/// Build the live `CSSKeyframesRule` for rule `ri` of `sheet`.
pub(super) fn build_live_keyframes_rule(
    vm: &mut Vm,
    sheet: Handle,
    ri: usize,
) -> EcmaResult<Handle> {
    let d = SheetRefData {
        sheet,
        rule_idx: Some(ri),
        kf_idx: None,
        nested_idx: None,
        sub_nested_idx: None,
        is_font_face: false,
    };
    let proto = core_iface_proto(vm, "CSSKeyframesRule").or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    attach_rule_common(
        vm,
        obj,
        "CSSKeyframesRule",
        KEYFRAMES_RULE,
        Some(sheet),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let text = read_ref_data(vm, this)
                .map(|d| rule_text(vm, d))
                .unwrap_or_default();
            js_str(vm, &text)
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "name",
        Some(Box::new(|vm, this, _| {
            let name = read_ref_data(vm, this)
                .and_then(|d| keyframes_parts(&rule_text(vm, d)))
                .map(|(_, name, _)| name)
                .unwrap_or_default();
            js_str(vm, &name)
        })),
        Some(Box::new(|vm, this, args| {
            let next = arg_str(vm, args, 0).trim().to_owned();
            if !next.is_empty()
                && let Some(d) = read_ref_data(vm, this)
            {
                edit_keyframes(vm, d, |name, _| *name = next)?;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(vm, obj, "cssRules", Some(Box::new(get_rules)), None)?;
    define_method(vm, obj, "appendRule", Box::new(append_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(delete_rule))?;
    define_method(vm, obj, "findRule", Box::new(find_rule))?;
    Ok(obj)
}

fn get_rules(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut items = Vec::new();
    if let Some((d, blocks)) = blocks_of(vm, this) {
        for ki in 0..blocks.len() {
            let kf = build_live_keyframe(vm, d, ki, this.as_handle())?;
            items.push(JsValue::from_handle(kf));
        }
    }
    alloc_dom_list(vm, items, "CSSRuleList").map(JsValue::from_handle)
}

fn append_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let block = arg_str(vm, args, 0).trim().to_owned();
    if split_rule_block(&block).is_some()
        && let Some((d, blocks)) = blocks_of(vm, this)
        && blocks.len() < MAX_CSS_RULES
    {
        edit_keyframes(vm, d, |_, blocks| blocks.push(block))?;
    }
    Ok(js_undef())
}

fn delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let key = arg_str(vm, args, 0);
    if let Some((d, blocks)) = blocks_of(vm, this)
        && let Some(pos) = position_of_key(&blocks, &key)
    {
        edit_keyframes(vm, d, |_, blocks| {
            blocks.remove(pos);
        })?;
    }
    Ok(js_undef())
}

fn find_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let key = arg_str(vm, args, 0);
    let Some((d, blocks)) = blocks_of(vm, this) else {
        return Ok(js_null());
    };
    match position_of_key(&blocks, &key) {
        Some(pos) => build_live_keyframe(vm, d, pos, this.as_handle()).map(JsValue::from_handle),
        None => Ok(js_null()),
    }
}

fn keyframe_text(vm: &Vm, this: JsValue) -> Option<String> {
    let (d, blocks) = blocks_of(vm, this)?;
    blocks.get(d.kf_idx?).cloned()
}

fn build_live_keyframe(
    vm: &mut Vm,
    parent: SheetRefData,
    ki: usize,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let d = SheetRefData {
        kf_idx: Some(ki),
        ..parent
    };
    let proto = core_iface_proto(vm, "CSSKeyframeRule").or_else(|| vm.object_proto());
    let obj = install_host_data_object(vm, proto, d)?;
    attach_rule_common(
        vm,
        obj,
        "CSSKeyframeRule",
        KEYFRAME_RULE,
        Some(d.sheet),
        parent_rule,
    )?;
    define_accessor(
        vm,
        obj,
        "keyText",
        Some(Box::new(|vm, this, _| {
            let text = keyframe_text(vm, this).unwrap_or_default();
            js_str(vm, extract_selector_text(&text))
        })),
        Some(Box::new(|vm, this, args| {
            let key = arg_str(vm, args, 0).trim().to_owned();
            if let Some(d) = read_ref_data(vm, this)
                && let Some(ki) = d.kf_idx
                && is_keyframe_selector(&key)
            {
                edit_keyframes(vm, d, |_, blocks| {
                    if let Some(block) = blocks.get_mut(ki)
                        && let Some((_, body, _)) = split_rule_block(block)
                    {
                        *block = format!("{key} {{ {} }}", body.trim());
                    }
                })?;
            }
            Ok(js_undef())
        })),
    )?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(|vm, this, _| {
            let text = keyframe_text(vm, this).unwrap_or_default();
            js_str(vm, &text)
        })),
        None,
    )?;
    let style = style_decl_proxy(vm, d)?;
    define_readonly_prop(vm, obj, "style", JsValue::from_handle(style))?;
    Ok(obj)
}

fn is_keyframe_selector(text: &str) -> bool {
    text.split(',').all(|part| {
        let key = normalize_keyframe_key(part);
        key.strip_suffix('%')
            .and_then(|n| n.parse::<f64>().ok())
            .is_some_and(|n| (0.0..=100.0).contains(&n))
    })
}
