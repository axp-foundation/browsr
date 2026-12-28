//! CSSOM (`CSSStyleSheet`, `adoptedStyleSheets`, real `getComputedStyle` serialization),
//! CSSOM View layout geometry (`getBoundingClientRect`, `offset*`, `client*`, `scroll*`,
//! `elementFromPoint`, `elementsFromPoint`), and `document.fonts` (`FontFaceSet` / `FontFace`).

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::SlabDom;
use crate::js::doc_layout_cache::{
    compute_doc_fragment_geom_with_scroll, compute_doc_layout, compute_doc_layout_with_scroll,
    invalidate_doc_layout_cache,
};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, get_prop, get_this_data, get_this_data_mut,
    get_vm_data, install_host_data_object, js_bool, js_num, js_undef, make_resolved_promise,
    pin_internal_gc_root, range_error, set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::cssom_nested_helpers::{
    RuleCascadeClass, classify_rule_cascade, validate_and_canonicalize_style_rule,
};
use super::cssom_owner_sheet::{
    doc_get_stylesheets, el_get_sheet, sheet_get_owner_node, sync_owner_sheet_disabled,
    sync_owner_style_element,
};
use super::cssom_rules::build_css_rule_list_proxy;

pub(super) const MAX_CSS_RULES: usize = 4_096;
const MAX_ADOPTED_SHEETS: usize = 64;

/// Host data attached to each `CSSStyleSheet` JS object.
#[derive(Debug, Default)]
pub(super) struct CssStyleSheetData {
    pub(super) rules: Vec<String>,
    pub(super) rule_objects: Vec<Option<Handle>>,
    pub(super) inserted_nested_decls: HashMap<usize, Vec<String>>,
    disabled: bool,
    pub(super) owner: Option<ElementHandle>,
    css_rules_proxy: Option<Handle>,
    media: Option<Handle>,
}

impl HostData for CssStyleSheetData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in [self.css_rules_proxy, self.media].into_iter().flatten() {
            visitor(JsValue::from_handle(h));
        }
        for h in self.rule_objects.iter().copied().flatten() {
            visitor(JsValue::from_handle(h));
        }
    }
}

#[derive(Default)]
pub(super) struct AdoptedSheetsGcRoot {
    sheets: HashMap<Option<u32>, Vec<Handle>>,
    pub(super) owner_sheets: HashMap<(Option<u32>, u32, u32), Handle>,
}

impl HostData for AdoptedSheetsGcRoot {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in self.sheets.values().flatten() {
            visitor(JsValue::from_handle(*h));
        }
        for h in self.owner_sheets.values() {
            visitor(JsValue::from_handle(*h));
        }
    }
}

#[derive(Default)]
struct AdoptedSheetsState {
    gc_root: Option<Handle>,
}

/// Install `CSSStyleSheet`, `document.adoptedStyleSheets`, real layout geometry getters/methods,
/// `document.elementFromPoint` / `elementsFromPoint`, and `document.fonts` / `FontFace`.
pub(crate) fn install_cssom_and_geometry_apis(
    vm: &mut Vm,
    window: Handle,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    ensure_adopted_gc_root(vm)?;
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _, _| {
        build_css_stylesheet(vm, Vec::new(), None).map(JsValue::from_handle)
    }))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "CSSStyleSheet")?;
    crate::js::internal_roots::pin_realm_gc_root(vm, proto);
    crate::js::internal_roots::set_realm_state(vm, CssStyleSheetProto(proto));
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "CSSStyleSheet", val)?;
    vm.set_global("CSSStyleSheet", val);
    install_adopted_stylesheets_accessor(vm, doc)?;
    for ctor in ["HTMLLinkElement", "HTMLStyleElement"] {
        if let Some(proto) = crate::js::dom_constructors::html_proto_for_ctor(vm, ctor) {
            define_accessor(vm, proto, "sheet", Some(Box::new(el_get_sheet)), None)?;
        }
    }
    install_geometry_apis(vm, doc, el_proto)?;
    super::cssom_fonts::install_font_apis(vm, window, doc)
}

/// Return `true` if `doc_id` has any active (non-disabled, non-empty) adopted stylesheet.
#[must_use]
pub(crate) fn has_adopted_css_for_doc(vm: &Vm, doc_id: Option<u32>) -> bool {
    let Some(handles) = adopted_gc_root(vm).and_then(|gc| gc.sheets.get(&doc_id)) else {
        return false;
    };
    handles.iter().any(|&h| {
        vm.host_data::<CssStyleSheetData>(h)
            .is_some_and(|s| !s.disabled && !s.rules.is_empty())
    })
}

/// Return active (non-disabled) CSS rule texts from `document.adoptedStyleSheets` for `doc_id`.
#[must_use]
pub(crate) fn active_adopted_css_for_doc(vm: &Vm, doc_id: Option<u32>) -> Vec<String> {
    let Some(handles) = adopted_gc_root(vm).and_then(|gc| gc.sheets.get(&doc_id)) else {
        return Vec::new();
    };
    handles
        .iter()
        .filter_map(|&h| vm.host_data::<CssStyleSheetData>(h))
        .filter(|s| !s.disabled && !s.rules.is_empty())
        .map(|s| s.rules.join("\n"))
        .collect()
}

fn adopted_gc_root(vm: &Vm) -> Option<&AdoptedSheetsGcRoot> {
    let root = get_vm_data::<AdoptedSheetsState>(vm)?.gc_root?;
    vm.host_data::<AdoptedSheetsGcRoot>(root)
}

pub(super) fn slot_to_el_handle(
    dom: &SlabDom,
    slot: u32,
    doc_id: Option<u32>,
) -> Option<ElementHandle> {
    let node = dom.get(slot)?;
    Some(ElementHandle {
        slot: node.slot_index,
        generation: node.generation,
        doc_id,
    })
}

/// Remove adopted stylesheets and cached layout tree belonging to child iframe `doc_id`.
pub(crate) fn cleanup_doc_cssom(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root)
        && let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root)
    {
        gc.sheets.remove(&Some(doc_id));
        gc.owner_sheets.retain(|(d, _, _), _| *d != Some(doc_id));
    }
    invalidate_doc_layout_cache(vm, doc_id);
}

pub(super) fn ensure_adopted_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(AdoptedSheetsGcRoot::default()))?;
    pin_internal_gc_root(vm, holder);
    let state = AdoptedSheetsState {
        gc_root: Some(holder),
    };
    set_vm_data(vm, state);
    Ok(holder)
}

#[derive(Clone, Copy)]
struct CssStyleSheetProto(Handle);

pub(super) fn build_css_stylesheet(
    vm: &mut Vm,
    rules: Vec<String>,
    owner: Option<ElementHandle>,
) -> EcmaResult<Handle> {
    let proto = crate::js::internal_roots::get_realm_state::<CssStyleSheetProto>(vm)
        .map(|p| p.0)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        CssStyleSheetData {
            rules,
            owner,
            ..Default::default()
        },
    )?;
    define_method(vm, obj, "replaceSync", Box::new(sheet_replace_sync))?;
    define_method(vm, obj, "replace", Box::new(sheet_replace))?;
    define_method(vm, obj, "insertRule", Box::new(sheet_insert_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(sheet_delete_rule))?;
    define_method(vm, obj, "removeRule", Box::new(sheet_remove_rule))?;
    define_method(vm, obj, "addRule", Box::new(sheet_add_rule))?;
    define_accessor(vm, obj, "cssRules", Some(Box::new(sheet_get_rules)), None)?;
    define_accessor(vm, obj, "rules", Some(Box::new(sheet_get_rules)), None)?;
    define_accessor(vm, obj, "media", Some(Box::new(sheet_get_media)), None)?;
    define_accessor(
        vm,
        obj,
        "ownerNode",
        Some(Box::new(sheet_get_owner_node)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "disabled",
        Some(Box::new(sheet_get_disabled)),
        Some(Box::new(sheet_set_disabled)),
    )?;
    Ok(obj)
}

pub(super) fn step_css_quote(quote: &mut Option<char>, escaped: &mut bool, ch: char) -> bool {
    if std::mem::replace(escaped, false) {
        return true;
    }
    if let Some(q) = *quote {
        *escaped = ch == '\\';
        if ch == q {
            *quote = None;
        }
        return true;
    }
    if ch == '\\' {
        *escaped = true;
    } else if matches!(ch, '"' | '\'') {
        *quote = Some(ch);
        return true;
    }
    false
}

/// Normalize CSS Syntax 3 escaped-EOF tokens (`\` at end of value).
pub(super) fn normalize_escaped_eof(val: &str) -> std::borrow::Cow<'_, str> {
    if !val.ends_with('\\') || val.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0 {
        return std::borrow::Cow::Borrowed(val);
    }
    let (mut quote, mut escaped, mut in_url) = (None, false, false);
    let b = val.as_bytes();
    for (i, ch) in val.char_indices() {
        let q = quote.is_some();
        if step_css_quote(&mut quote, &mut escaped, ch) || q {
            continue;
        }
        if ch == ')' {
            in_url = false;
        } else if (ch == 'u' || ch == 'U')
            && b.get(i..i + 4)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"url("))
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
        {
            in_url = true;
        }
    }
    let stem = &val[..val.len() - 1];
    std::borrow::Cow::Owned(match quote {
        Some(q) => format!("{stem}{q}"),
        None if in_url => format!("{stem}\u{FFFD})"),
        None => format!("{stem}\u{FFFD}"),
    })
}

pub(super) fn split_top_level_rules(css: &str) -> Vec<String> {
    let mut rules = Vec::new();
    let mut push = |raw: &str| {
        let s = raw.trim();
        if !s.is_empty() && rules.len() < MAX_CSS_RULES {
            rules.push(s.to_owned());
        }
    };
    let (mut start, mut depth, mut quote, mut escaped) = (0usize, 0usize, None, false);
    for (idx, ch) in css.char_indices() {
        if step_css_quote(&mut quote, &mut escaped, ch) {
            continue;
        }
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    push(&css[start..=idx]);
                    start = idx + 1;
                }
            }
            ';' if depth == 0 => {
                push(&css[start..=idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    push(&css[start..]);
    rules
}

fn sheet_replace_sync(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let css = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |s| s.limits.max_string_bytes).unwrap_or(65_536);
    check_string_limit(&css, max_bytes, "CSSStyleSheet.replaceSync")?;
    let parsed = split_top_level_rules(&css);
    let (owner, joined) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        data.rules = parsed;
        data.rule_objects.clear();
        data.inserted_nested_decls.clear();
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (data.owner.clone(), joined)
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_undef())
}

fn sheet_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = sheet_replace_sync(vm, this, args)?;
    make_resolved_promise(vm, this)
}

fn shift_cached_rule_indices(vm: &mut Vm, cached: &[Option<Handle>], delta: isize) {
    for &opt_h in cached {
        let Some(h) = opt_h else {
            continue;
        };
        let target = crate::js::element::unwrap_proxy_target(vm, h);
        if let Some(d) = vm.host_data_mut::<super::cssom_rules::SheetRefData>(target)
            && let Some(ri) = d.rule_idx
        {
            let next = if delta >= 0 {
                ri.saturating_add(delta as usize)
            } else {
                ri.saturating_sub(delta.unsigned_abs())
            };
            d.rule_idx = Some(next);
        }
    }
}

fn sheet_insert_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error(
            "CSSStyleSheet.insertRule requires at least 1 argument",
        ));
    }
    let raw_rule = arg_str(vm, args, 0).trim().to_owned();
    if raw_rule.is_empty() || (!raw_rule.contains('{') && !raw_rule.starts_with('@')) {
        return Err(throw_dom_exception(vm, "SyntaxError", "invalid CSS rule"));
    }
    let rule = validate_and_canonicalize_style_rule(&raw_rule)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid CSS selector"))?;
    let parsed_idx = args
        .get(1)
        .copied()
        .filter(|v| !v.is_undefined())
        .map(|v| vm.to_number(v));
    let len = get_this_data::<CssStyleSheetData>(vm, this).map_or(0, |d| d.rules.len());
    if parsed_idx.is_some_and(|n| !n.is_finite() || n < 0.0 || (n as usize) > len) {
        return Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            "rule index out of range",
        ));
    }
    let idx = parsed_idx.map_or(0, |n| n as usize);
    let new_class = classify_rule_cascade(&rule);
    let hierarchy_err = get_this_data::<CssStyleSheetData>(vm, this).and_then(|d| {
        if new_class == RuleCascadeClass::Other
            && d.rules[idx..]
                .iter()
                .any(|r| classify_rule_cascade(r) == RuleCascadeClass::Import)
        {
            return Some("cannot insert rule before @import");
        }
        if new_class == RuleCascadeClass::Import
            && d.rules[..idx]
                .iter()
                .any(|r| classify_rule_cascade(r) == RuleCascadeClass::Other)
        {
            return Some("cannot insert @import after regular rule");
        }
        None
    });
    if let Some(msg) = hierarchy_err {
        return Err(throw_dom_exception(vm, "HierarchyRequestError", msg));
    }
    let (idx, owner, joined, to_shift) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        if data.rules.len() >= MAX_CSS_RULES {
            return Err(range_error("CSSStyleSheet rule limit exceeded"));
        }
        data.rules.insert(idx, rule);
        if !data.inserted_nested_decls.is_empty() {
            let shifted = data
                .inserted_nested_decls
                .drain()
                .map(|(k, v)| (if k >= idx { k + 1 } else { k }, v))
                .collect();
            data.inserted_nested_decls = shifted;
        }
        if data.rule_objects.len() < data.rules.len() - 1 {
            data.rule_objects.resize(data.rules.len() - 1, None);
        }
        data.rule_objects.insert(idx, None);
        let to_shift = data.rule_objects[idx + 1..].to_vec();
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (idx, data.owner.clone(), joined, to_shift)
    };
    shift_cached_rule_indices(vm, &to_shift, 1);
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_num(idx as f64))
}

fn sheet_add_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let selector = args
        .first()
        .copied()
        .map_or_else(|| "undefined".to_owned(), |v| vm.format_value(v));
    let style = args
        .get(1)
        .copied()
        .map_or_else(|| "undefined".to_owned(), |v| vm.format_value(v));
    let rule = if style.contains(':') {
        format!("{selector} {{ {style} }}")
    } else {
        format!("{selector} {{ }}")
    };
    let rule_v = crate::js::ecmar_rt::js_str(vm, &rule)?;
    let len = get_this_data::<CssStyleSheetData>(vm, this).map_or(0, |d| d.rules.len());
    let idx_v = args
        .get(2)
        .copied()
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| js_num(len as f64));
    let _ = sheet_insert_rule(vm, this, &[rule_v, idx_v])?;
    Ok(js_num(-1.0))
}

fn delete_rule_at(vm: &mut Vm, this: JsValue, n: f64) -> EcmaResult<JsValue> {
    let len = get_this_data::<CssStyleSheetData>(vm, this).map(|d| d.rules.len());
    if len.is_some_and(|len| !n.is_finite() || n < 0.0 || (n as usize) >= len) {
        return Err(throw_dom_exception(
            vm,
            "IndexSizeError",
            "rule index out of range",
        ));
    }
    let (owner, joined, to_shift) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        let idx = n as usize;
        data.rules.remove(idx);
        if !data.inserted_nested_decls.is_empty() {
            let shifted = data
                .inserted_nested_decls
                .drain()
                .filter_map(|(k, v)| match k.cmp(&idx) {
                    std::cmp::Ordering::Less => Some((k, v)),
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some((k - 1, v)),
                })
                .collect();
            data.inserted_nested_decls = shifted;
        }
        let to_shift = if idx < data.rule_objects.len() {
            data.rule_objects.remove(idx);
            data.rule_objects[idx..].to_vec()
        } else {
            Vec::new()
        };
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (data.owner.clone(), joined, to_shift)
    };
    shift_cached_rule_indices(vm, &to_shift, -1);
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_undef())
}

fn sheet_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() {
        return Err(type_error("CSSStyleSheet.deleteRule requires 1 argument"));
    }
    delete_rule_at(vm, this, vm.to_number(arg(args, 0)))
}

fn sheet_remove_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = args
        .first()
        .copied()
        .filter(|v| !v.is_undefined())
        .map_or(0.0, |v| vm.to_number(v));
    delete_rule_at(vm, this, n)
}

fn sheet_get_media(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(existing) = get_this_data::<CssStyleSheetData>(vm, this).and_then(|d| d.media) {
        return Ok(JsValue::from_handle(existing));
    }
    let media_h = super::cssom_media_list::build_media_list(vm, "")?;
    if let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) {
        data.media = Some(media_h);
    }
    Ok(JsValue::from_handle(media_h))
}

fn sheet_get_rules(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(sheet_h) = this.as_handle() else {
        return Err(type_error("invalid CSSStyleSheet instance"));
    };
    if let Some(cached) = vm
        .host_data::<CssStyleSheetData>(sheet_h)
        .and_then(|d| d.css_rules_proxy)
    {
        return Ok(JsValue::from_handle(cached));
    }
    if vm.host_data::<CssStyleSheetData>(sheet_h).is_none() {
        return Err(type_error("invalid CSSStyleSheet instance"));
    }
    let proxy = build_css_rule_list_proxy(vm, sheet_h)?;
    if let Some(data) = vm.host_data_mut::<CssStyleSheetData>(sheet_h) {
        data.css_rules_proxy = Some(proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

fn sheet_get_disabled(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CssStyleSheetData>(vm, this) else {
        return Ok(js_bool(false));
    };
    if let Some(owner) = data.owner.clone() {
        let owner_disabled = with_doc_dom(vm, owner.doc_id, |st| {
            st.dom
                .get_checked(owner.slot, owner.generation)
                .is_some_and(|n| n.attr("disabled").is_some())
        })
        .unwrap_or(data.disabled);
        return Ok(js_bool(owner_disabled));
    }
    Ok(js_bool(data.disabled))
}

fn sheet_set_disabled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = vm.is_truthy(arg(args, 0));
    let owner = if let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) {
        data.disabled = val;
        data.owner.clone()
    } else {
        None
    };
    sync_owner_sheet_disabled(vm, owner, val)?;
    Ok(js_undef())
}

fn install_adopted_stylesheets_accessor(vm: &mut Vm, doc: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        doc,
        "adoptedStyleSheets",
        Some(Box::new(doc_get_adopted_sheets)),
        Some(Box::new(doc_set_adopted_sheets)),
    )?;
    define_accessor(
        vm,
        doc,
        "styleSheets",
        Some(Box::new(doc_get_stylesheets)),
        None,
    )
}

fn doc_get_adopted_sheets(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handles = adopted_gc_root(vm)
        .and_then(|gc| gc.sheets.get(&doc_id))
        .cloned()
        .unwrap_or_default();
    let vals = handles.into_iter().map(JsValue::from_handle).collect();
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

fn doc_set_adopted_sheets(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let list_val = arg(args, 0);
    let Some(list_h) = list_val.as_handle() else {
        return Err(type_error(
            "adoptedStyleSheets must be an array of CSSStyleSheet objects",
        ));
    };
    let len_num = get_prop(vm, list_h, "length")
        .map(|v| vm.to_number(v))
        .unwrap_or(0.0);
    let len = if len_num.is_finite() && len_num >= 0.0 {
        (len_num as usize).min(MAX_ADOPTED_SHEETS)
    } else {
        0
    };
    let mut sheets = Vec::with_capacity(len);
    for idx in 0..len {
        let item = get_prop(vm, list_h, &idx.to_string())?;
        let Some(h) = item
            .as_handle()
            .filter(|&h| vm.host_data::<CssStyleSheetData>(h).is_some())
        else {
            return Err(type_error("adoptedStyleSheets item is not a CSSStyleSheet"));
        };
        sheets.push(h);
    }
    let root = ensure_adopted_gc_root(vm)?;
    if let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root) {
        gc.sheets.insert(doc_id, sheets);
    }
    Ok(js_undef())
}

fn install_geometry_apis(vm: &mut Vm, doc: Handle, html_el_proto: Handle) -> EcmaResult<()> {
    let el_proto = crate::js::element::dom_prototypes(vm)
        .map(|p| p.element_proto)
        .unwrap_or(html_el_proto);
    define_method(vm, el_proto, "getBoundingClientRect", Box::new(el_get_bcr))?;
    define_accessor(
        vm,
        html_el_proto,
        "offsetParent",
        Some(Box::new(el_offset_parent)),
        None,
    )?;
    for (name, kind, target) in [
        ("offsetTop", 0u8, html_el_proto),
        ("offsetLeft", 1, html_el_proto),
        ("offsetWidth", 2, html_el_proto),
        ("offsetHeight", 3, html_el_proto),
        ("clientTop", 4, el_proto),
        ("clientLeft", 5, el_proto),
        ("clientWidth", 6, el_proto),
        ("clientHeight", 7, el_proto),
        ("scrollWidth", 8, el_proto),
        ("scrollHeight", 9, el_proto),
    ] {
        define_accessor(
            vm,
            target,
            name,
            Some(Box::new(move |vm, this, _| el_metric(vm, this, kind))),
            None,
        )?;
    }
    define_method(
        vm,
        doc,
        "elementFromPoint",
        Box::new(doc_element_from_point),
    )?;
    define_method(
        vm,
        doc,
        "elementsFromPoint",
        Box::new(doc_elements_from_point),
    )?;
    Ok(())
}

pub(super) fn el_client_rects_from_layout(
    vm: &mut Vm,
    handle: &ElementHandle,
) -> EcmaResult<Option<Vec<JsValue>>> {
    let (sx, sy) = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let frags = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        let frags = tree.inline_fragments(handle.slot);
        if frags.is_empty() {
            None
        } else {
            Some(
                frags
                    .iter()
                    .map(|r| {
                        (
                            f64::from(r.x - sx),
                            f64::from(r.y - sy),
                            f64::from(r.width),
                            f64::from(r.height),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        }
    })?;
    let Some(frags) = frags else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(frags.len());
    for (x, y, w, h) in frags {
        out.push(JsValue::from_handle(crate::js::dom_ranges::build_dom_rect(
            vm, x, y, w, h,
        )?));
    }
    Ok(Some(out))
}

pub(super) fn el_get_bcr(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let win_scroll = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let el_scroll = crate::js::dom_extras::ancestor_scroll_offset(vm, handle.doc_id, handle.slot);
    let layout_scroll = el_scroll.unwrap_or(win_scroll);
    let bcr_scroll = match el_scroll {
        Some((ex, ey)) => (win_scroll.0 + ex, win_scroll.1 + ey),
        None => win_scroll,
    };
    let rect_opt = compute_doc_fragment_geom_with_scroll(
        vm,
        handle.doc_id,
        handle.slot,
        layout_scroll,
        |dom, geom| {
            if let Some(g) = geom {
                let r = g.bounding_client_rect(bcr_scroll.0, bcr_scroll.1);
                return (
                    Some((
                        f64::from(r.x),
                        f64::from(r.y),
                        f64::from(r.width),
                        f64::from(r.height),
                    )),
                    false,
                );
            }
            let mut cur = dom.get(handle.slot).map(|n| n.parent);
            let mut is_svg_child = false;
            let mut steps = 0usize;
            while let Some(anc) = cur
                && anc != crate::dom::NO_NODE
                && steps < 64
            {
                let Some(node) = dom.get(anc) else { break };
                if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")) {
                    is_svg_child = true;
                    break;
                }
                cur = (node.parent != anc).then_some(node.parent);
                steps += 1;
            }
            (None, is_svg_child)
        },
    )?;
    let (x, y, w, h) = match rect_opt {
        (Some(rect), _) => rect,
        (None, true) => {
            compute_doc_layout_with_scroll(vm, handle.doc_id, layout_scroll, |_dom, tree| {
                tree.bounding_client_rect(handle.slot, bcr_scroll.0, bcr_scroll.1)
                    .map_or((0.0, 0.0, 0.0, 0.0), |r| {
                        (
                            f64::from(r.x),
                            f64::from(r.y),
                            f64::from(r.width),
                            f64::from(r.height),
                        )
                    })
            })?
        }
        (None, false) => (0.0, 0.0, 0.0, 0.0),
    };
    let obj = crate::js::dom_ranges::build_dom_rect(vm, x, y, w, h)?;
    Ok(JsValue::from_handle(obj))
}

#[cfg(test)]
use super::cssom_hit::is_null_offset_parent_element;
pub(super) use super::cssom_hit::{
    doc_element_from_point, doc_elements_from_point, el_metric, el_offset_parent, opt_handle_to_js,
};

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::css::ColorScheme;
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::dom_extras::{notify_media_query_changes, set_viewport_media};
    use crate::js::ecmar_rt::make_vm_config;
    use crate::js::element::dom_prototypes;

    use super::*;

    fn setup_realm(html: &str) -> (Realm, Rc<RefCell<DomBridgeState>>) {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let vm = realm.vm_mut();
        let window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let doc = vm
            .get_global("document")
            .and_then(|v| v.as_handle())
            .unwrap();
        let el_proto = dom_prototypes(vm).unwrap().element_proto;
        install_cssom_and_geometry_apis(vm, window, doc, el_proto).unwrap();
        (realm, state)
    }

    #[test]
    fn stylesheet_adopted_and_get_computed_style_cascade() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>
                #box { display: flex; color: #112233; --accent: #abcdef; }
            </style></head><body><div id="box">hi</div></body></html>"#,
        );
        let out = realm
            .eval(
                r##"
                var sheet = new CSSStyleSheet();
                sheet.replaceSync("#box { opacity: 0.5; z-index: 7; }");
                sheet.insertRule("#box { background-color: red; }", 1);
                var countBefore = sheet.cssRules.length;
                sheet.insertRule(".tmp { display: none; }", 0);
                sheet.deleteRule(0);
                document.adoptedStyleSheets = [sheet];
                var cs = window.getComputedStyle(document.getElementById("box"));
                [
                    countBefore,
                    sheet.cssRules.length,
                    cs.display,
                    cs.color,
                    cs.backgroundColor,
                    cs.opacity,
                    cs.zIndex,
                    cs.getPropertyValue("--accent"),
                ].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "2|2|flex|rgb(17, 34, 51)|rgb(255, 0, 0)|0.5|7|#abcdef"
        );
    }

    #[test]
    fn match_media_fires_change_on_viewport_update() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        realm
            .eval(
                r#"
                var events = [];
                var mql = window.matchMedia("(max-width: 800px)");
                mql.addEventListener("change", function(e) { events.push(e.matches + ":" + e.type); });
                mql.onchange = function(e) { events.push("on:" + e.matches); };
                var initial = mql.matches;
                "#,
            )
            .unwrap();
        set_viewport_media(realm.vm_mut(), 600.0, 900.0, ColorScheme::Dark).unwrap();
        notify_media_query_changes(realm.vm_mut()).unwrap();
        let res = realm
            .eval("[initial, mql.matches, events.join(',')].join('|')")
            .unwrap();
        assert_eq!(realm.format_value(res), "false|true|on:true,true:change");
    }

    #[test]
    fn layout_geometry_and_hit_testing() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><body style="margin:0;padding:0;">
                <div id="p" style="position:relative;left:20px;top:10px;width:200px;height:100px;border:4px solid #000;">
                    <div id="c" style="position:absolute;left:30px;top:15px;width:260px;height:180px;"></div>
                </div>
            </body></html>"#,
        );
        let out = realm
            .eval(
                r#"
                var p = document.getElementById("p");
                var c = document.getElementById("c");
                var r = p.getBoundingClientRect();
                var hit = document.elementFromPoint(40, 30);
                var stack = document.elementsFromPoint(40, 30);
                [
                    r.width, r.height,
                    p.clientWidth, p.clientHeight,
                    p.clientTop, p.clientLeft,
                    c.offsetParent === p,
                    p.scrollWidth >= 260,
                    hit !== null,
                    stack.length >= 2
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "208|108|200|100|4|4|true|true|true|true"
        );
    }

    #[test]
    fn flex_column_full_height_map_client_height() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>
                html, body { height: 100%; margin: 0; }
                body { display: flex; flex-direction: column; }
                #header { height: 55px; }
                #map { flex-grow: 1; }
            </style></head><body>
                <div id="header"></div>
                <div id="map"></div>
            </body></html>"#,
        );
        let out = realm
            .eval(
                r#"
                var map = document.getElementById("map");
                var detached = document.createElement("div");
                detached.setAttribute("width", "500");
                detached.setAttribute("height", "400");
                var dr = detached.getBoundingClientRect();
                [map.clientHeight > 600, dr.width, dr.height].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "true|0|0");
    }

    #[test]
    fn document_fonts_registers_and_checks_faces() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        let out = realm
            .eval(
                r#"
                var ff = new FontFace("BrandSans", "url(/brand.woff2)");
                var initialStatus = ff.status;
                ff.load();
                document.fonts.add(ff);
                var bad = new FontFace("BadFont", "url(data:font/woff2;base64,AAAA)");
                document.fonts.add(bad);
                [
                    document.fonts.size,
                    document.fonts.status,
                    document.fonts.check("16px BrandSans"),
                    document.fonts.check("16px UnknownFont"),
                    ff.family,
                    initialStatus,
                    ff.status,
                    bad.status
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "2|loading|false|false|BrandSans|unloaded|loading|error"
        );
    }

    #[test]
    fn document_fonts_load_returns_promise_resolving_to_array() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        realm
            .eval(
                r#"
                var loadedResult = "pending";
                var emptyResult = "pending";
                var ff = new FontFace("Material Symbols Outlined", "url(/icons.woff2)");
                document.fonts.add(ff);
                var p1 = document.fonts.load('normal 1px "Material Symbols Outlined"');
                var p2 = document.fonts.load('16px "NonExistentFont"');
                var isPromise = typeof p1.then === "function";
                p1.then(function(list) {
                    loadedResult = Array.isArray(list) + ":" + list.length + ":" + (list[0] && list[0].family);
                });
                p2.then(function(list) {
                    emptyResult = Array.isArray(list) + ":" + list.length;
                });
                "#,
            )
            .unwrap();
        let _ = realm.drain_microtasks();
        let out = realm
            .eval("[isPromise, loadedResult, emptyResult].join('|')")
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "true|true:1:Material Symbols Outlined|true:0"
        );
    }

    #[test]
    fn document_stylesheets_exposes_style_elements() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>.a { color: red; }</style></head><body></body></html>"#,
        );
        let out = realm
            .eval("document.styleSheets.length + '|' + document.styleSheets[0].cssRules[0].cssText")
            .unwrap();
        assert_eq!(realm.format_value(out), "1|.a { color: red; }");
    }

    #[test]
    fn style_element_sheet_insert_and_delete_updates_text_content() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style id="s"></style></head><body><div id="t"></div></body></html>"#,
        );
        let out = realm
            .eval(
                r##"
                var s = document.getElementById("s");
                var detached = document.createElement("style");
                var div = document.getElementById("t");
                var idx = s.sheet.insertRule("#t { color: red; }", 0);
                var afterInsert = s.textContent + "|" + s.sheet.cssRules.length + "|" + s.sheet.cssRules[0].selectorText;
                var csColor = window.getComputedStyle(div).color;
                s.sheet.deleteRule(0);
                [
                    idx,
                    s.sheet === s.sheet,
                    detached.sheet === null,
                    div.sheet === undefined,
                    afterInsert,
                    csColor,
                    s.sheet.cssRules.length,
                    s.textContent
                ].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "0|true|true|true|#t { color: red; }|1|#t|rgb(255, 0, 0)|0|"
        );
    }

    #[test]
    fn insert_rule_validates_and_canonicalizes_pseudo_elements() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style id="s"></style></head><body></body></html>"#,
        );
        let out = realm
            .eval(
                r#"
                var sheet = document.getElementById("s").sheet;
                sheet.insertRule("*::before {}", 0);
                var beforeSel = sheet.cssRules[0].selectorText;
                sheet.insertRule("*::marker {}", 1);
                var markerSel = sheet.cssRules[1].selectorText;
                sheet.insertRule("::before::marker {}", 2);
                sheet.insertRule("::part(my-part)::selection {}", 3);
                var thrown = [];
                for (var bad of ["::before *", "::before::before", "::file-selector-button::before", "::before::selection", "::selection.a", ":not(::selection)"]) {
                    try {
                        sheet.insertRule(bad + "{}", 0);
                        thrown.push("no:" + bad);
                    } catch (e) {
                        thrown.push(e.name);
                    }
                }
                try { sheet.deleteRule(99); } catch (e) { thrown.push(e.name + (e instanceof DOMException)); }
                sheet.insertRule('[title="é*::x"] *::before {}', 0);
                [beforeSel, markerSel, sheet.cssRules.length, thrown.join(","), sheet.cssRules[0].selectorText].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "::before|::marker|5|SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,IndexSizeErrortrue|[title=\"é*::x\"] ::before"
        );
    }

    #[test]
    fn stylesheet_same_object_rules_and_legacy_methods() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head>
                <style id="s">body { width: 50%; } #foo { height: 100px; }</style>
            </head><body></body></html>"#,
        );
        let out = realm
            .eval(
                r##"
                var s = document.getElementById("s").sheet;
                s.cssRules[0].tag = 1;
                s.cssRules[1].tag = 2;
                s.insertRule("#bar { margin: 10px; }", 1);
                var tagsAfterInsert = [s.cssRules[0].tag, s.cssRules[2].tag].join(",");
                s.deleteRule(1);
                var tagsAfterDelete = [s.cssRules[0].tag, s.cssRules[1].tag].join(",");
                var errs = [];
                try { s.insertRule(); } catch (e) { errs.push(e.name); }
                try { s.deleteRule(); } catch (e) { errs.push(e.name); }
                s.removeRule();
                var afterRemove = s.cssRules[0].cssText;
                var addRes = s.addRule("@media all", "#foo { color: red }");
                var isMedia = s.cssRules[1] instanceof CSSMediaRule;
                s.addRule();
                var undefText = s.cssRules[2].cssText;
                [tagsAfterInsert, tagsAfterDelete, errs.join(","), afterRemove, addRes, isMedia, undefText].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "1,2|1,2|TypeError,TypeError|#foo { height: 100px; }|-1|true|undefined { }"
        );
    }

    #[test]
    fn insert_rule_enforces_cascade_5_layer_statement_before_import_and_style_fires_load() {
        let (mut realm, _state) =
            setup_realm("<!doctype html><html><head></head><body><div id='t'></div></body></html>");
        let out = realm
            .eval(
                r##"
                var events = [];
                var s1 = document.createElement("style");
                s1.textContent = "@layer first, second;\n@import url(data:text/css,);\n@layer second { #t { color: green; } }";
                s1.onload = function(e) { events.push("load:" + e.bubbles); };
                document.head.appendChild(s1);
                var sh1 = s1.sheet;
                var errs = [];
                try { sh1.insertRule("#t { color: red; }", 0); } catch (e) { errs.push(e.name); }
                try { sh1.insertRule("#t { color: red; }", 1); } catch (e) { errs.push(e.name); }
                sh1.insertRule("@layer zero, first", 0);
                var okBeforeImport = sh1.cssRules.length;

                var s2 = document.createElement("style");
                s2.textContent = "@layer first, second;\n@layer second { #t { color: red; } }";
                document.head.appendChild(s2);
                s2.sheet.insertRule("@layer first { #t { color: green; } }", 0);
                var okNoImport = s2.sheet.cssRules.length;

                [events.join(","), errs.join(","), okBeforeImport, okNoImport].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "load:false|HierarchyRequestError,HierarchyRequestError|4|3"
        );
    }

    #[test]
    fn split_top_level_rules_skips_braces_in_quoted_strings() {
        let rules =
            split_top_level_rules(r#".parent { div:hover { content: "}"; color: green } --x: 1 }"#);
        assert_eq!(
            rules,
            vec![r#".parent { div:hover { content: "}"; color: green } --x: 1 }"#]
        );
        let inner =
            split_top_level_rules(r#"div:hover { content: "}"; background-color: red } --x: 1"#);
        assert_eq!(
            inner,
            vec![
                r#"div:hover { content: "}"; background-color: red }"#,
                "--x: 1"
            ]
        );
        let open_brace = split_top_level_rules(r#"div:hover { content: "{"; color: green }"#);
        assert_eq!(
            open_brace,
            vec![r#"div:hover { content: "{"; color: green }"#]
        );
        let escaped_quote =
            split_top_level_rules(r#"a { content: "\"}"; color: blue } b { color: red }"#);
        assert_eq!(
            escaped_quote,
            vec![r#"a { content: "\"}"; color: blue }"#, "b { color: red }"]
        );
    }

    #[test]
    fn normalize_escaped_eof_matches_css_syntax_3() {
        assert_eq!(normalize_escaped_eof(r"foo\").as_ref(), "foo\u{FFFD}");
        assert_eq!(normalize_escaped_eof(r"1foo\").as_ref(), "1foo\u{FFFD}");
        assert_eq!(
            normalize_escaped_eof(r"url(foo\").as_ref(),
            "url(foo\u{FFFD})"
        );
        assert_eq!(normalize_escaped_eof(r#""foo\"#).as_ref(), r#""foo""#);
        assert_eq!(normalize_escaped_eof(r"foo\\").as_ref(), r"foo\\");
    }

    #[test]
    fn offset_parent_is_null_for_root_html_and_all_body_elements() {
        use crate::dom::NodeKind;
        let mut dom = SlabDom::new();
        let el = |d: &mut SlabDom, tag: &str| {
            d.alloc_slot(
                NodeKind::Element {
                    tag: tag.to_owned(),
                },
                Vec::new(),
            )
        };
        let doc = dom.document_slot();
        let root_html = el(&mut dom, "html");
        dom.append_child(doc, root_html);
        let body = el(&mut dom, "body");
        dom.append_child(root_html, body);
        let other_html = el(&mut dom, "html");
        let other_body_1 = el(&mut dom, "body");
        let other_body_2 = el(&mut dom, "body");
        let other_body_3 = el(&mut dom, "body");
        dom.append_child(other_body_2, other_body_3);
        dom.append_child(other_html, other_body_2);
        dom.append_child(root_html, other_html);
        dom.append_child(root_html, other_body_1);

        assert!(is_null_offset_parent_element(&dom, root_html));
        assert!(!is_null_offset_parent_element(&dom, other_html));
        assert!(is_null_offset_parent_element(&dom, body));
        assert!(is_null_offset_parent_element(&dom, other_body_1));
        assert!(is_null_offset_parent_element(&dom, other_body_2));
        assert!(is_null_offset_parent_element(&dom, other_body_3));
    }

    #[test]
    fn style_sheet_disabled_updates_cascade_and_layout_consistently() {
        let (mut realm, state) = setup_realm(
            r#"<!doctype html><style id=a>p{color:red}</style><style id=b>p{background:#000;font-size:40px}</style><p id=t>disabled sheets</p>"#,
        );
        let p_slot = state
            .borrow()
            .dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("t"))
            .unwrap()
            .slot_index;
        let before = realm
            .eval(
                r#"
                var s0 = getComputedStyle(document.getElementById('t'));
                [s0.color, s0.backgroundColor, s0.fontSize, document.styleSheets.length].join('|');
                "#,
            )
            .unwrap();
        let before_str = realm.vm_mut().format_value(before);
        assert_eq!(before_str, "rgb(255, 0, 0)|rgb(0, 0, 0)|40px|2");

        let after = realm
            .eval(
                r#"
                document.getElementById('b').sheet.disabled = true;
                var s1 = getComputedStyle(document.getElementById('t'));
                [s1.color, s1.backgroundColor, s1.fontSize, document.styleSheets.length].join('|');
                "#,
            )
            .unwrap();
        let after_str = realm.vm_mut().format_value(after);
        assert_eq!(after_str, "rgb(255, 0, 0)|rgba(0, 0, 0, 0)|16px|2");

        let layout_style = crate::js::doc_layout_cache::compute_doc_layout_and_styles(
            realm.vm_mut(),
            None,
            |_dom, _tree, styles| styles.get(&p_slot).map(|s| (s.font_size, s.background)),
        )
        .unwrap();
        assert_eq!(layout_style, Some((16.0, None)));

        let reenabled = realm
            .eval(
                r#"
                document.getElementById('b').sheet.disabled = false;
                getComputedStyle(document.getElementById('t')).fontSize;
                "#,
            )
            .unwrap();
        assert_eq!(realm.vm_mut().format_value(reenabled), "40px");
    }

    #[test]
    fn nested_sticky_offset_top_tracks_scroller_scroll_top() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #scroller { position: relative; width: 100px; height: 200px; overflow: hidden; }
            #contents { height: 500px; width: 100%; }
            #prepadding { height: 100px; width: 100%; }
            #container { height: 300px; width: 100%; }
            #filler { height: 100px; width: 100%; }
            #outer { position: sticky; top: 50px; height: 100px; width: 100%; }
            #inner { position: sticky; top: 60px; height: 50px; width: 100%; }
        </style></head><body>
            <div id="scroller">
              <div id="contents">
                <div id="prepadding"></div>
                <div id="container">
                  <div id="filler"></div>
                  <div id="outer">
                    <div id="inner"></div>
                  </div>
                </div>
              </div>
            </div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let state = std::rc::Rc::new(std::cell::RefCell::new(
            crate::js::dom_bridge::DomBridgeState::new(
                dom,
                crate::js::backend::JsLimits::default(),
                Some("http://127.0.0.1:8080/".to_owned()),
                crate::js::FetchCacheMap::default(),
                HashMap::new(),
                HashMap::new(),
            ),
        ));
        let mut realm = ecmar::Realm::with_config(crate::js::ecmar_rt::make_vm_config(
            crate::js::backend::JsLimits::default(),
        ))
        .unwrap();
        let vm = realm.vm_mut();
        let window = crate::js::dom_bridge::install_dom_globals(vm, state).unwrap();
        let doc = vm
            .get_global("document")
            .and_then(|v| v.as_handle())
            .unwrap();
        let el_proto = crate::js::element::dom_prototypes(vm)
            .unwrap()
            .element_proto;
        install_cssom_and_geometry_apis(vm, window, doc, el_proto).unwrap();

        let out = realm
            .eval(
                r#"
                var scroller = document.getElementById("scroller");
                var outer = document.getElementById("outer");
                var inner = document.getElementById("inner");
                var res = [];
                scroller.scrollTop = 100;
                res.push(outer.offsetTop + "," + inner.offsetTop);
                scroller.scrollTop = 145;
                res.push(outer.offsetTop + "," + inner.offsetTop);
                scroller.scrollTop = 200;
                res.push(outer.offsetTop + "," + inner.offsetTop);
                scroller.scrollTop = 300;
                res.push(outer.offsetTop + "," + inner.offsetTop);
                res.join("|");
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "200,0|200,5|250,10|300,50");
    }
}
