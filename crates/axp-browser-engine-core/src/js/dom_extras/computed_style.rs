//! `window.getComputedStyle` implementation with two-tier stylesheet and per-element caching.

use std::any::Any;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, HeapKind, HostData, JsValue, Vm};

use crate::css::{
    ColorScheme, CompiledStylesheet, ComputedStyle, CustomPropScope, InteractionState, MediaEnv,
};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::cssom_owner_sheet::{hash_adopted_styles, live_shadow_extra_css};
use crate::js::cssom_sheet::{active_adopted_css_for_doc, active_shadow_adopted_css_for_doc};
use crate::js::dom_index::{FxBuildHasher, FxHashMap};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_readonly_prop,
    define_symbol_iterator, get_prop, get_this_data, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_bool, js_num, js_str, js_undef, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::iframe::with_doc_dom;

use super::computed_style_ext::{format_length, serialize_computed_style};
use super::computed_style_layout::resolve_layout_values;
use super::computed_style_pseudo::{
    PseudoEltKind, apply_highlight_pseudo_rules, parse_pseudo_elt_arg,
};
use super::computed_style_serialize::layout_style_if_needed;
use super::media_query::current_media_env;

const MAX_TOPOLOGY_HOPS: usize = 256;

pub(super) struct ComputedStyleData {
    pub(super) props: HashMap<String, String>,
    pub(super) ordered_keys: Vec<String>,
}

struct PendingLayout {
    style: ComputedStyle,
    env: MediaEnv,
}

struct LiveComputedStyle {
    handle: Option<ElementHandle>,
    pseudo: Option<&'static str>,
    snapshot_key: Option<StylesheetCacheKey>,
    snapshot_mutation_epoch: u64,
    pending_layout: Option<Box<PendingLayout>>,
    data: ComputedStyleData,
}

impl HostData for LiveComputedStyle {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct CachedElementStyle {
    style: ComputedStyle,
    custom_props: Option<Arc<CustomPropScope>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct StylesheetCacheKey {
    pub(super) doc_id: Option<u32>,
    viewport_w: u32,
    viewport_h: u32,
    color_scheme: ColorScheme,
    adopted_hash: u64,
    style_epoch: u64,
    style_topology_hash: u64,
}

pub(super) struct ComputedStyleCache {
    pub(super) valid: bool,
    pub(super) key: StylesheetCacheKey,
    pub(super) compiled: CompiledStylesheet,
    mutation_epoch: u64,
    element_styles: FxHashMap<u32, CachedElementStyle>,
}

enum CacheUpdate {
    None,
    InsertElement {
        mutation_epoch: u64,
        slot: u32,
        entry: Box<CachedElementStyle>,
    },
    ReplaceCache(ComputedStyleCache),
}

/// Invalidate the cached computed styles if cached for child iframe `doc_id`.
pub(crate) fn invalidate_computed_style_cache(vm: &mut Vm, doc_id: u32) {
    if let Some(cache) = get_vm_data_mut::<ComputedStyleCache>(vm)
        && cache.key.doc_id == Some(doc_id)
    {
        cache.valid = false;
        cache.element_styles.clear();
    }
}

/// Implementation of `window.getComputedStyle(element)`.
pub(super) fn window_get_computed_style(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = read_handle_from_value(vm, arg(args, 0));
    let pseudo_kind = match args.get(1).copied() {
        Some(v) if !v.is_undefined() && !v.is_null() => {
            let s = arg_str(vm, args, 1);
            parse_pseudo_elt_arg(&s)
        }
        _ => PseudoEltKind::None,
    };
    let (data, handle, pseudo, snapshot_key, snapshot_mutation_epoch, pending_layout) =
        match (handle, pseudo_kind) {
            (Some(h), PseudoEltKind::Highlight(pseudo)) => {
                let (mut d, k, m, pending) = resolve_computed_style_snapshot(vm, &h);
                let adopted = active_adopted_css_for_doc(vm, h.doc_id);
                let _ = with_doc_dom(vm, h.doc_id, |state| {
                    if state.dom.get_checked(h.slot, h.generation).is_some() {
                        apply_highlight_pseudo_rules(&state.dom, h.slot, &pseudo, &adopted, &mut d);
                    }
                });
                (d, None, None, Some(k), m, pending)
            }
            (Some(h), PseudoEltKind::Generated(pseudo)) => {
                let (d, k, m, pending) = resolve_generated_pseudo_snapshot(vm, &h, pseudo);
                (d, Some(h), Some(pseudo), Some(k), m, pending)
            }
            (_, PseudoEltKind::Invalid) | (None, _) => (
                ComputedStyleData {
                    props: HashMap::new(),
                    ordered_keys: Vec::new(),
                },
                None,
                None,
                None,
                0,
                None,
            ),
            (Some(h), PseudoEltKind::None | PseudoEltKind::Other) => {
                let (d, k, m, pending) = resolve_computed_style_snapshot(vm, &h);
                (d, Some(h), None, Some(k), m, pending)
            }
        };
    let len = data.ordered_keys.len() as f64;
    let live = LiveComputedStyle {
        handle,
        pseudo,
        snapshot_key,
        snapshot_mutation_epoch,
        pending_layout,
        data,
    };
    let obj = install_host_data_object(vm, vm.object_proto(), live)?;
    define_readonly_prop(vm, obj, "length", js_num(len))?;
    define_method(
        vm,
        obj,
        "getPropertyValue",
        Box::new(computed_get_property_value),
    )?;
    define_method(vm, obj, "item", Box::new(computed_item))?;
    define_method(vm, obj, "setProperty", Box::new(|_, _, _| Ok(js_undef())))?;
    define_method(
        vm,
        obj,
        "removeProperty",
        Box::new(|vm, _, _| js_str(vm, "")),
    )?;
    define_symbol_iterator(vm, obj, Box::new(computed_symbol_iterator))?;
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(computed_proxy_get))?;
    define_method(vm, handler, "has", Box::new(computed_proxy_has))?;
    define_method(vm, handler, "set", Box::new(|_, _, _| Ok(js_bool(false))))?;
    define_method(vm, handler, "ownKeys", Box::new(computed_proxy_own_keys))?;
    define_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        Box::new(computed_proxy_get_own_prop_desc),
    )?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(obj),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn parse_array_index(prop: &str) -> Option<usize> {
    if prop.is_empty() || !prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop.len() > 1 && prop.starts_with('0') {
        return None;
    }
    prop.parse::<usize>().ok()
}

fn current_snapshot_state(vm: &Vm, handle: &ElementHandle) -> Option<(StylesheetCacheKey, u64)> {
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, handle.doc_id);
    let shadow_adopted = active_shadow_adopted_css_for_doc(vm, handle.doc_id);
    let adopted_hash = hash_adopted_styles(&adopted, &shadow_adopted);
    with_doc_dom(vm, handle.doc_id, |state| {
        let dom = &state.dom;
        let _node = dom.get_checked(handle.slot, handle.generation)?;
        let key = StylesheetCacheKey {
            doc_id: handle.doc_id,
            viewport_w: env.viewport_width.to_bits(),
            viewport_h: env.viewport_height.to_bits(),
            color_scheme: env.color_scheme,
            adopted_hash,
            style_epoch: dom.style_epoch(),
            style_topology_hash: hash_style_topology(dom),
        };
        Some((key, dom.mutation_epoch()))
    })
    .ok()
    .flatten()
}

fn refresh_computed_style_if_stale(vm: &mut Vm, target: JsValue) {
    let actual = unwrap_computed_target(vm, target);
    let Some((handle, pseudo, prev_key, prev_epoch)) =
        get_this_data::<LiveComputedStyle>(vm, actual).and_then(|live| {
            live.handle.as_ref().map(|h| {
                (
                    h.clone(),
                    live.pseudo,
                    live.snapshot_key,
                    live.snapshot_mutation_epoch,
                )
            })
        })
    else {
        return;
    };
    let Some((cur_key, cur_epoch)) = current_snapshot_state(vm, &handle) else {
        return;
    };
    if prev_key == Some(cur_key) && prev_epoch == cur_epoch {
        return;
    }
    let (data, new_key, new_epoch, pending_layout) = match pseudo {
        Some(p) => resolve_generated_pseudo_snapshot(vm, &handle, p),
        None => resolve_computed_style_snapshot(vm, &handle),
    };
    if let Some(obj) = actual.as_handle()
        && let Some(live) = vm.host_data_mut::<LiveComputedStyle>(obj)
    {
        live.data = data;
        live.snapshot_key = Some(new_key);
        live.snapshot_mutation_epoch = new_epoch;
        live.pending_layout = pending_layout;
    }
}

fn computed_symbol_iterator(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    refresh_computed_style_if_stale(vm, this);
    let actual = unwrap_computed_target(vm, this);
    let keys: Vec<String> = get_this_data::<LiveComputedStyle>(vm, actual)
        .map(|live| live.data.ordered_keys.clone())
        .unwrap_or_default();
    let mut vals = Vec::with_capacity(keys.len());
    for k in keys {
        vals.push(js_str(vm, &k)?);
    }
    let arr = alloc_array(vm, vals)?;
    if let Some(sym_ctor) = crate::js::ecmar_rt::original_symbol(vm)
        && let Ok(sym_iter) = vm.get_property(sym_ctor, "iterator")
        && !sym_iter.is_undefined()
        && let Ok(iter_fn) = vm.get_property(JsValue::from_handle(arr), "values")
    {
        return vm.call_value(iter_fn, JsValue::from_handle(arr), &[]);
    }
    Ok(JsValue::from_handle(arr))
}

fn computed_proxy_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    refresh_computed_style_if_stale(vm, target);
    let actual = unwrap_computed_target(vm, target);
    let len = get_this_data::<LiveComputedStyle>(vm, actual)
        .map_or(0, |live| live.data.ordered_keys.len());
    let mut keys = Vec::with_capacity(len);
    for i in 0..len {
        keys.push(js_str(vm, &i.to_string())?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn computed_proxy_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        return Ok(js_undef());
    }
    let prop_str = arg_str(vm, args, 1);
    refresh_computed_style_if_stale(vm, target);
    let actual = unwrap_computed_target(vm, target);
    if let Some(idx) = parse_array_index(&prop_str)
        && let Some(name) = get_this_data::<LiveComputedStyle>(vm, actual)
            .and_then(|live| live.data.ordered_keys.get(idx))
            .cloned()
    {
        let desc = alloc_object(vm)?;
        let val = js_str(vm, &name)?;
        set_prop(vm, desc, "value", val)?;
        set_prop(vm, desc, "writable", js_bool(false))?;
        set_prop(vm, desc, "enumerable", js_bool(true))?;
        set_prop(vm, desc, "configurable", js_bool(true))?;
        return Ok(JsValue::from_handle(desc));
    }
    Ok(js_undef())
}

fn computed_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop_str = arg_str(vm, args, 1);
    if prop_str == "length" {
        refresh_computed_style_if_stale(vm, target);
        let actual = unwrap_computed_target(vm, target);
        let len = get_this_data::<LiveComputedStyle>(vm, actual)
            .map_or(0, |live| live.data.ordered_keys.len());
        return Ok(js_num(len as f64));
    }
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "item" | "setProperty" | "removeProperty"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    refresh_computed_style_if_stale(vm, target);
    if let Some(idx) = parse_array_index(&prop_str) {
        let actual = unwrap_computed_target(vm, target);
        let found = get_this_data::<LiveComputedStyle>(vm, actual)
            .and_then(|live| live.data.ordered_keys.get(idx))
            .cloned();
        return match found {
            Some(name) => js_str(vm, &name),
            None => Ok(js_undef()),
        };
    }
    let val = lookup_computed_prop(vm, target, &prop_str);
    js_str(vm, &val)
}

fn computed_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let prop_str = arg_str(vm, args, 1);
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "item" | "length" | "setProperty" | "removeProperty" | "cssFloat"
    ) {
        return Ok(js_bool(true));
    }
    refresh_computed_style_if_stale(vm, target);
    if let Some(idx) = parse_array_index(&prop_str) {
        let actual = unwrap_computed_target(vm, target);
        let present = get_this_data::<LiveComputedStyle>(vm, actual)
            .is_some_and(|live| idx < live.data.ordered_keys.len());
        return Ok(js_bool(present));
    }
    if prop_str.starts_with("--") {
        let actual = unwrap_computed_target(vm, target);
        let present = get_this_data::<LiveComputedStyle>(vm, actual)
            .is_some_and(|live| live.data.props.contains_key(prop_str.as_str()));
        return Ok(js_bool(present));
    }
    let kebab = super::style::camel_to_kebab(&prop_str);
    if crate::css::lookup_property(&kebab).is_some() {
        return Ok(js_bool(true));
    }
    let actual = unwrap_computed_target(vm, target);
    let present = get_this_data::<LiveComputedStyle>(vm, actual)
        .is_some_and(|live| live.data.props.contains_key(kebab.as_ref()));
    Ok(js_bool(present))
}

fn computed_get_property_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    refresh_computed_style_if_stale(vm, this);
    let name = arg_str(vm, args, 0);
    let val = lookup_computed_prop(vm, this, &name);
    js_str(vm, &val)
}

fn unwrap_computed_target(vm: &Vm, val: JsValue) -> JsValue {
    if let Some(h) = val.as_handle()
        && let Some(p) = vm.heap.proxy(h)
    {
        return p.target;
    }
    val
}

fn computed_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    refresh_computed_style_if_stale(vm, this);
    let target = unwrap_computed_target(vm, this);
    let idx = vm.to_number(arg(args, 0));
    let key = if idx.is_finite() && idx >= 0.0 {
        get_this_data::<LiveComputedStyle>(vm, target)
            .and_then(|live| live.data.ordered_keys.get(idx as usize))
            .cloned()
            .unwrap_or_default()
    } else {
        String::new()
    };
    js_str(vm, &key)
}

fn is_layout_dependent_prop(key: &str) -> bool {
    matches!(
        key,
        "width"
            | "height"
            | "inline-size"
            | "block-size"
            | "grid-template-columns"
            | "grid-template-rows"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "inset-inline"
            | "inset-inline-start"
            | "inset-inline-end"
            | "inset-block"
            | "inset-block-start"
            | "inset-block-end"
            | "margin-left"
            | "margin-right"
            | "margin-inline"
            | "margin-inline-start"
            | "margin-inline-end"
            | "margin"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "padding-inline"
            | "padding-inline-start"
            | "padding-inline-end"
            | "padding-block"
            | "padding-block-start"
            | "padding-block-end"
            | "padding"
    )
}

fn ensure_layout_resolved(vm: &mut Vm, actual: JsValue) {
    let Some(obj) = actual.as_handle() else {
        return;
    };
    let taken = vm.host_data_mut::<LiveComputedStyle>(obj).and_then(|live| {
        let pending = live.pending_layout.take()?;
        let handle = live.handle.clone()?;
        let data = std::mem::replace(
            &mut live.data,
            ComputedStyleData {
                props: HashMap::new(),
                ordered_keys: Vec::new(),
            },
        );
        Some((handle, pending, data))
    });
    let Some((handle, pending, mut data)) = taken else {
        return;
    };
    resolve_layout_values(vm, &handle, &pending.style, &pending.env, &mut data);
    if let Some(live) = vm.host_data_mut::<LiveComputedStyle>(obj) {
        live.data = data;
    }
}

fn lookup_computed_prop(vm: &mut Vm, target: JsValue, raw_name: &str) -> String {
    let actual = unwrap_computed_target(vm, target);
    let key = if raw_name.starts_with("--") {
        std::borrow::Cow::Borrowed(raw_name)
    } else if raw_name == "cssFloat" {
        std::borrow::Cow::Borrowed("float")
    } else {
        let kebab = super::style::camel_to_kebab(raw_name);
        match crate::css::lookup_property(&kebab) {
            Some(meta) => std::borrow::Cow::Borrowed(meta.name),
            None => kebab,
        }
    };
    if is_layout_dependent_prop(key.as_ref()) {
        ensure_layout_resolved(vm, actual);
    }
    let Some(live) = get_this_data::<LiveComputedStyle>(vm, actual) else {
        return String::new();
    };
    if let Some(val) = live.data.props.get(key.as_ref()) {
        return val.clone();
    }
    super::computed_style_serialize::synthesize_shorthand(&live.data.props, key.as_ref())
        .unwrap_or_default()
}

fn hash_style_topology(dom: &SlabDom) -> u64 {
    let style_slots = dom.style_slots();
    let mut hasher = DefaultHasher::new();
    style_slots.len().hash(&mut hasher);
    let doc_slot = dom.document_slot();
    for &slot_idx in style_slots {
        if let Some(node) = dom.get(slot_idx) {
            node.attr("disabled").is_some().hash(&mut hasher);
        }
        let mut cur = slot_idx;
        let mut hops = 0usize;
        while cur != NO_NODE && hops <= MAX_TOPOLOGY_HOPS {
            let Some(node) = dom.get(cur) else {
                break;
            };
            cur.hash(&mut hasher);
            node.prev_sibling.hash(&mut hasher);
            if cur == doc_slot {
                break;
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        cur.hash(&mut hasher);
    }
    hasher.finish()
}

pub(super) fn resolve_computed_style_data(
    vm: &mut Vm,
    handle: &ElementHandle,
) -> ComputedStyleData {
    let (mut data, _, _, pending) = resolve_computed_style_snapshot(vm, handle);
    if let Some(p) = pending {
        resolve_layout_values(vm, handle, &p.style, &p.env, &mut data);
    }
    data
}

fn resolve_generated_pseudo_snapshot(
    vm: &mut Vm,
    handle: &ElementHandle,
    pseudo: &'static str,
) -> (
    ComputedStyleData,
    StylesheetCacheKey,
    u64,
    Option<Box<PendingLayout>>,
) {
    let pseudo_data = crate::js::doc_layout_cache::compute_doc_layout_and_styles(
        vm,
        handle.doc_id,
        |dom, _, styles| {
            dom.get_checked(handle.slot, handle.generation)?;
            let ps = match pseudo {
                "::before" => styles.pseudo_before(handle.slot),
                "::after" => styles.pseudo_after(handle.slot),
                _ => None,
            }?;
            Some(serialize_for_node(ps, None))
        },
    )
    .ok()
    .flatten();
    if let Some(data) = pseudo_data
        && let Some((key, epoch)) = current_snapshot_state(vm, handle)
    {
        return (data, key, epoch, None);
    }
    let (mut d, k, m, pending) = resolve_computed_style_snapshot(vm, handle);
    let adopted = active_adopted_css_for_doc(vm, handle.doc_id);
    let _ = with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
        {
            apply_highlight_pseudo_rules(&state.dom, handle.slot, pseudo, &adopted, &mut d);
        }
    });
    (d, k, m, pending)
}

fn resolve_computed_style_snapshot(
    vm: &mut Vm,
    handle: &ElementHandle,
) -> (
    ComputedStyleData,
    StylesheetCacheKey,
    u64,
    Option<Box<PendingLayout>>,
) {
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, handle.doc_id);
    let shadow_adopted = active_shadow_adopted_css_for_doc(vm, handle.doc_id);
    let adopted_hash = hash_adopted_styles(&adopted, &shadow_adopted);
    let fallback_key = StylesheetCacheKey {
        doc_id: handle.doc_id,
        viewport_w: env.viewport_width.to_bits(),
        viewport_h: env.viewport_height.to_bits(),
        color_scheme: env.color_scheme,
        adopted_hash,
        style_epoch: 0,
        style_topology_hash: 0,
    };
    let resolved = with_doc_dom(vm, handle.doc_id, |state| {
        let dom = &state.dom;
        let _node = dom.get_checked(handle.slot, handle.generation)?;
        let mutation_epoch = dom.mutation_epoch();
        let key = StylesheetCacheKey {
            doc_id: handle.doc_id,
            viewport_w: env.viewport_width.to_bits(),
            viewport_h: env.viewport_height.to_bits(),
            color_scheme: env.color_scheme,
            adopted_hash,
            style_epoch: dom.style_epoch(),
            style_topology_hash: hash_style_topology(dom),
        };
        let state_ref = InteractionState::default();
        if let Some(c) = get_vm_data::<ComputedStyleCache>(vm)
            && c.valid
            && c.key == key
        {
            if c.mutation_epoch == mutation_epoch
                && let Some(cached) = c.element_styles.get(&handle.slot)
            {
                let data = serialize_for_node(&cached.style, cached.custom_props.as_deref());
                let layout_style = layout_style_if_needed(&cached.style);
                return Some((data, key, mutation_epoch, CacheUpdate::None, layout_style));
            }
            let (style, custom_props) =
                c.compiled
                    .resolve_element_with_custom_props(dom, handle.slot, &state_ref)?;
            let data = serialize_for_node(&style, custom_props.as_deref());
            let layout_style = layout_style_if_needed(&style);
            return Some((
                data,
                key,
                mutation_epoch,
                CacheUpdate::InsertElement {
                    mutation_epoch,
                    slot: handle.slot,
                    entry: Box::new(CachedElementStyle {
                        style,
                        custom_props,
                    }),
                },
                layout_style,
            ));
        }

        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let shadow_extra = live_shadow_extra_css(dom, &shadow_adopted);
        let compiled = CompiledStylesheet::compile_with_shadow(dom, &env, &extra, &shadow_extra);
        let (style, custom_props) =
            compiled.resolve_element_with_custom_props(dom, handle.slot, &state_ref)?;
        let data = serialize_for_node(&style, custom_props.as_deref());
        let layout_style = layout_style_if_needed(&style);
        let cache = make_fresh_style_cache(
            key,
            compiled,
            mutation_epoch,
            handle.slot,
            style,
            custom_props,
        );
        Some((
            data,
            key,
            mutation_epoch,
            CacheUpdate::ReplaceCache(cache),
            layout_style,
        ))
    });

    match resolved.ok().flatten() {
        Some((data, key, mutation_epoch, update, layout_style)) => {
            apply_cache_update(vm, update);
            let pending = layout_style.map(|style| Box::new(PendingLayout { style, env }));
            (data, key, mutation_epoch, pending)
        }
        None => (
            ComputedStyleData {
                props: HashMap::new(),
                ordered_keys: Vec::new(),
            },
            fallback_key,
            0,
            None,
        ),
    }
}

fn make_fresh_style_cache(
    key: StylesheetCacheKey,
    compiled: CompiledStylesheet,
    mutation_epoch: u64,
    slot: u32,
    style: ComputedStyle,
    custom_props: Option<Arc<CustomPropScope>>,
) -> ComputedStyleCache {
    let mut element_styles = FxHashMap::with_capacity_and_hasher(16, FxBuildHasher::default());
    element_styles.insert(
        slot,
        CachedElementStyle {
            style,
            custom_props,
        },
    );
    ComputedStyleCache {
        valid: true,
        key,
        compiled,
        mutation_epoch,
        element_styles,
    }
}

fn apply_cache_update(vm: &mut Vm, update: CacheUpdate) {
    match update {
        CacheUpdate::None => {}
        CacheUpdate::InsertElement {
            mutation_epoch,
            slot,
            entry,
        } => {
            if let Some(cache) = get_vm_data_mut::<ComputedStyleCache>(vm) {
                if cache.mutation_epoch != mutation_epoch {
                    cache.element_styles.clear();
                    cache.mutation_epoch = mutation_epoch;
                }
                cache.element_styles.insert(slot, *entry);
            }
        }
        CacheUpdate::ReplaceCache(cache) => set_vm_data(vm, cache),
    }
}

fn serialize_for_node(
    style: &ComputedStyle,
    custom_props: Option<&CustomPropScope>,
) -> ComputedStyleData {
    let mut data = serialize_computed_style(
        style,
        format_length(style.width),
        format_length(style.height),
        custom_props,
    );
    if let Some(mc) = style.multicol.as_deref() {
        let span = mc.column_span.as_str().to_owned();
        if !data.props.contains_key("column-span") {
            data.ordered_keys.push("column-span".to_owned());
        }
        data.props.insert("column-span".to_owned(), span);
    }
    data
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::cssom_sheet::install_cssom_and_geometry_apis;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;
    use crate::js::element::dom_prototypes;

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
    fn get_computed_style_on_2000_node_dom_tracks_mutations_and_custom_props() {
        let mut html = String::from(
            r#"<!doctype html><html><head><style id="main-style">
                :root { --foo: #112233; --pad: 12px; }
                .row { color: var(--foo); padding-left: var(--pad); }
                .row.active { color: #aa0000; --foo: #aa0000; display: flex; }
            </style></head><body><div id="list">"#,
        );
        for i in 0..2_000 {
            let _ = write!(html, r#"<div id="n{i}" class="row">item {i}</div>"#);
        }
        html.push_str("</div></body></html>");

        let (mut realm, _state) = setup_realm(&html);
        let out = realm
            .eval(
                r##"
                var target = document.getElementById("n1999");
                var cs1 = window.getComputedStyle(target);
                var cs1Repeat = window.getComputedStyle(target);
                var before = [
                    cs1.color,
                    cs1.paddingLeft,
                    cs1.display,
                    cs1.getPropertyValue("--foo"),
                    cs1Repeat.color === cs1.color,
                ].join("|");

                // Mutate DOM without touching <style>
                var extra = document.createElement("div");
                extra.className = "row";
                document.getElementById("list").appendChild(extra);
                target.className = "row active";
                target.style.paddingLeft = "20px";

                var cs2 = window.getComputedStyle(target);
                var afterDomMutation = [
                    cs2.color,
                    cs2.paddingLeft,
                    cs2.display,
                    cs2.getPropertyValue("--foo"),
                ].join("|");

                // Mutate <style> textContent and verify stylesheet cache invalidates
                document.getElementById("main-style").textContent =
                    ":root { --foo: #004488; --pad: 16px; } .row.active { color: #004488; --foo: #004488; display: grid; }";
                var cs3 = window.getComputedStyle(target);
                var afterStyleMutation = [
                    cs3.color,
                    cs3.display,
                    cs3.getPropertyValue("--foo"),
                ].join("|");

                before + "||" + afterDomMutation + "||" + afterStyleMutation;
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "rgb(17, 34, 51)|12px|block|#112233|true||rgb(170, 0, 0)|20px|flex|#aa0000||rgb(0, 68, 136)|grid|#004488"
        );
    }

    #[test]
    fn get_computed_style_exposes_white_space_float_text_transform_cursor() {
        let html = r#"<!doctype html><html><head><style>
            #parent {
                white-space: pre-wrap;
                float: right;
                text-transform: uppercase;
                cursor: pointer;
            }
            #def { cursor: auto; }
        </style></head><body>
            <div id="parent"><span id="child">text</span></div>
            <div id="def"></div>
        </body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var p = window.getComputedStyle(document.getElementById("parent"));
                var c = window.getComputedStyle(document.getElementById("child"));
                var d = window.getComputedStyle(document.getElementById("def"));
                [
                    p.whiteSpace,
                    p.getPropertyValue("white-space"),
                    c.whiteSpace,
                    p.cssFloat,
                    p.float,
                    p.getPropertyValue("float"),
                    c.cssFloat,
                    p.textTransform,
                    p.getPropertyValue("text-transform"),
                    c.textTransform,
                    p.cursor,
                    c.cursor,
                    d.cursor,
                    d.getPropertyValue("cursor"),
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "pre-wrap|pre-wrap|pre-wrap|right|right|right|none|uppercase|uppercase|uppercase|pointer|pointer|auto|auto"
        );
    }

    #[test]
    fn get_computed_style_resolves_insets_for_static_none_and_absolute() {
        let html = r#"<!doctype html><html><head><style>
            #st { position: static; top: 50%; right: 3px; }
            #hid { display: none; position: absolute; top: 50%; left: 10px; }
            #cb { position: relative; width: 200px; height: 100px; }
            #abs { position: absolute; top: 10px; left: 25%; width: 50px; height: 20px; }
        </style></head><body>
            <div id="st"></div>
            <div id="hid"></div>
            <div id="cb"><div id="abs"></div></div>
        </body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var st = window.getComputedStyle(document.getElementById("st"));
                var hid = window.getComputedStyle(document.getElementById("hid"));
                var abs = window.getComputedStyle(document.getElementById("abs"));
                [
                    st.top, st.right, st.bottom, st.left,
                    hid.top, hid.right, hid.bottom, hid.left,
                    abs.top, abs.left, abs.right !== "", abs.bottom !== "",
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "50%|3px|auto|auto|50%|auto|auto|10px|10px|50px|true|true"
        );
    }

    #[test]
    fn get_computed_style_insets_auto_after_pixels() {
        let html = r#"<!doctype html><html><head><style>
            #fixed { position: absolute; width: 344px; height: 172px; padding: 64px 128px; border-width: 128px 256px; border-style: solid; margin: 256px 512px; transform: scale(1); visibility: hidden; }
            #cb { position: relative; width: 368px; height: 184px; padding: 8px 16px; border-width: 16px 32px; border-style: solid; margin: 32px 64px; }
            #inflow { width: 200px; height: 100px; padding: 1px 2px; border-width: 2px 4px; border-style: solid; margin: 4px 8px; }
        </style></head><body>
            <div id="fixed"><div id="cb"><div id="inflow"><div id="test"></div></div></div></div>
        </body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var t = document.getElementById("test");
                var cb = document.getElementById("cb");
                function probe(touchCb) {
                    var res = [];
                    function run(decls) {
                        t.style.cssText = "position: absolute; " + decls;
                        if (touchCb) cb.style.cssText = "";
                        var cs = getComputedStyle(t);
                        res.push(cs.top + "," + cs.bottom);
                        t.style.cssText = "";
                        if (touchCb) cb.style.cssText = "";
                    }
                    run("top: 1px; left: 2px; bottom: 3px; right: 4px;");
                    run("top: auto; left: auto; bottom: 3px; right: 4px;");
                    run("top: 1px; left: 2px; bottom: auto; right: auto;");
                    run("top: auto; left: auto; bottom: auto; right: auto;");
                    return res.join("|");
                }
                "noCb=" + probe(false) + " withCb=" + probe(true);
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "noCb=1px,3px|197px,3px|1px,199px|15px,185px withCb=1px,3px|197px,3px|1px,199px|15px,185px"
        );
    }

    #[test]
    fn get_computed_style_supports_in_operator_for_css_properties() {
        let html = r#"<!doctype html><html><body><div id="t"></div></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var cs = window.getComputedStyle(document.getElementById("t"));
                [
                    "color" in cs,
                    "backgroundColor" in cs,
                    "background-color" in cs,
                    "cssFloat" in cs,
                    "transformOrigin" in cs,
                    "mixBlendMode" in cs,
                    "nonExistentCssPropXyz" in cs,
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "true|true|true|true|true|true|false"
        );
    }

    #[test]
    fn get_computed_style_width_auto_flex_item_uses_laid_out_width() {
        let html = r#"<!doctype html><html><head><style>
            #nav { display: flex; width: 400px; }
            #a { flex: 0 0 60px; padding: 0 5px; }
            #b { flex: 1; }
            #hidden { display: none; }
        </style></head><body>
            <div id="nav"><div id="a">one</div><div id="b">two</div></div>
            <div id="hidden"></div>
        </body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var a = window.getComputedStyle(document.getElementById("a"));
                var b = window.getComputedStyle(document.getElementById("b"));
                var h = window.getComputedStyle(document.getElementById("hidden"));
                [a.width, b.width, h.width, h.height].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "60px|330px|auto|auto");
    }

    #[test]
    fn get_computed_style_covers_all_199_chrome_longhands() {
        let html =
            r#"<!doctype html><html><body><div id="t" style="display:block">x</div></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                const P=`accent-color align-content align-items align-self animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count animation-name animation-play-state animation-timing-function appearance aspect-ratio backdrop-filter backface-visibility background-attachment background-blend-mode background-clip background-color background-image background-origin background-position-x background-position-y background-repeat background-size border-bottom-color border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width border-collapse border-image-outset border-image-repeat border-image-slice border-image-source border-image-width border-left-color border-left-style border-left-width border-right-color border-right-style border-right-width border-spacing border-top-color border-top-left-radius border-top-right-radius border-top-style border-top-width bottom box-shadow box-sizing break-after break-before break-inside caption-side caret-color clear clip clip-path color color-scheme column-count column-fill column-gap column-rule-color column-rule-style column-rule-width column-span column-width contain content cursor direction display empty-cells filter flex-basis flex-direction flex-grow flex-shrink flex-wrap float font-family font-feature-settings font-kerning font-size font-stretch font-style font-variant-caps font-variant-ligatures font-variant-numeric font-weight grid-auto-columns grid-auto-flow grid-auto-rows grid-column-end grid-column-start grid-row-end grid-row-start grid-template-areas grid-template-columns grid-template-rows height hyphens image-rendering isolation justify-content justify-items justify-self left letter-spacing line-break line-height list-style-image list-style-position list-style-type margin-bottom margin-left margin-right margin-top mask-image max-height max-width min-height min-width mix-blend-mode object-fit object-position offset-path opacity order orphans outline-color outline-offset outline-style outline-width overflow-anchor overflow-wrap overflow-x overflow-y overscroll-behavior-x overscroll-behavior-y padding-bottom padding-left padding-right padding-top perspective perspective-origin pointer-events position resize right rotate row-gap scale scroll-behavior scroll-margin-top scroll-padding-top scroll-snap-align scroll-snap-type tab-size table-layout text-align text-align-last text-decoration-color text-decoration-line text-decoration-style text-decoration-thickness text-indent text-overflow text-rendering text-shadow text-transform text-underline-offset text-underline-position top touch-action transform transform-origin transform-style transition-delay transition-duration transition-property transition-timing-function translate unicode-bidi user-select vertical-align visibility white-space widows width will-change word-break word-spacing writing-mode z-index zoom`.split(' ');
                const t = document.getElementById("t");
                const c = getComputedStyle(t);
                const camel = p => p.replace(/-(.)/g, (_, x) => x.toUpperCase());
                const a = P.filter(p => !c.getPropertyValue(p));
                const b = P.filter(p => c.getPropertyValue(p) && !c[camel(p)]);
                [P.length, c.length, a.length, b.length, a.join(','), b.join(',')].join('|');
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "199|501|0|0||");
    }

    #[test]
    fn get_computed_style_shorthands_resolved_values_inheritance_and_iteration() {
        let html = r#"<!doctype html><html><head><style>
            :root { --accent: #123456; }
            #parent {
                letter-spacing: 2px;
                text-align: center;
                user-select: none;
                border: 2px solid #ff0000;
                margin: 4px 8px;
                padding: 1px 2px 3px 4px;
                overflow: hidden auto;
                inset: 5px;
                flex-flow: column wrap;
                outline: 1px dashed #00ff00;
                text-decoration: underline wavy #0000ff;
                line-height: 1.5;
                font-size: 20px;
                transform: translate(10px, 20px) scale(2, 3);
                accent-color: var(--accent);
            }
            #child {
                text-align: initial;
                user-select: inherit;
                letter-spacing: unset;
            }
        </style></head><body><div id="parent"><span id="child">hi</span></div></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r##"
                const p = getComputedStyle(document.getElementById("parent"));
                const c = getComputedStyle(document.getElementById("child"));
                const iter = Array.from(p);
                let forOfCount = 0;
                for (const k of p) { if (k) forOfCount++; }
                [
                    p.borderTopStyle, p.borderTopWidth, p.borderTopColor,
                    p.margin, p.padding, p.overflow, p.inset, p.flexFlow,
                    p.outlineStyle, p.outlineWidth, p.outlineColor,
                    p.textDecorationLine, p.textDecorationStyle, p.textDecorationColor,
                    p.lineHeight, p.transform, p.accentColor,
                    c.textAlign, c.userSelect, c.letterSpacing,
                    c.borderTopStyle,
                    p.length >= 492,
                    p.getPropertyValue("--accent") === "#123456",
                    p.item(0) === p[0],
                    p.item(9999) === "",
                    iter.length === p.length,
                    forOfCount === p.length,
                ].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "solid|2px|rgb(255, 0, 0)|4px 8px|1px 2px 3px 4px|hidden auto|5px|column wrap|dashed|1px|rgb(0, 255, 0)|underline|wavy|rgb(0, 0, 255)|30px|matrix(2, 0, 0, 3, 10, 20)|auto|start|none|2px|none|true|true|true|true|true|true"
        );
    }

    #[test]
    fn computed_style_rare_pointer_keeps_size_compact() {
        let size = std::mem::size_of::<crate::css::ComputedStyle>();
        assert!(
            size <= 1568,
            "ComputedStyle unexpectedly large: {size} bytes"
        );
        let default_style = crate::css::ComputedStyle::default();
        assert!(default_style.rare.is_none());
    }

    #[test]
    fn layout_style_if_needed_triggers_for_calc_size_overrides() {
        use super::{ComputedStyle, layout_style_if_needed};
        use crate::css::Length;

        let mut style = ComputedStyle {
            width: Length::Px(100.0),
            height: Length::Px(50.0),
            ..ComputedStyle::default()
        };
        assert!(layout_style_if_needed(&style).is_none());
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(
                "height".to_owned(),
                "calc-size(max-content, 7.5px + size * 0.7)".to_owned(),
            );
        assert!(layout_style_if_needed(&style).is_some());
    }

    #[test]
    fn layout_style_if_needed_triggers_for_size_clamps_and_auto_margins() {
        use super::{ComputedStyle, layout_style_if_needed};
        use crate::css::Length;

        let mut clamped = ComputedStyle {
            width: Length::Px(10.0),
            height: Length::Px(10.0),
            max_width: Length::Px(8.0),
            ..ComputedStyle::default()
        };
        assert!(layout_style_if_needed(&clamped).is_some());
        clamped.max_width = Length::Auto;
        clamped.min_height = Length::Px(15.0);
        assert!(layout_style_if_needed(&clamped).is_some());

        let mut auto_margin = ComputedStyle {
            width: Length::Px(40.0),
            height: Length::Px(10.0),
            ..ComputedStyle::default()
        };
        auto_margin.margin_auto.left = true;
        assert!(layout_style_if_needed(&auto_margin).is_some());
    }

    #[test]
    fn get_computed_style_resolves_auto_margins_with_floats() {
        let html = r#"<!doctype html><html><head><style>
            .container { display: flow-root; width: 100px; padding: 5px; box-sizing: border-box; }
            .box { display: flow-root; width: 40px; height: 10px; }
            .float { float: right; width: 20px; height: 40px; }
        </style></head><body>
            <div class="container">
                <div class="float"></div>
                <div id="b1" class="box" style="margin: auto;"></div>
                <div id="b2" class="box" style="margin-left: auto;"></div>
                <div id="b3" class="box" style="margin-right: auto;"></div>
            </div>
            <div class="container" style="direction: rtl;">
                <div class="float"></div>
                <div id="b4" class="box" style="margin: auto;"></div>
                <div id="b5" class="box" style="margin-left: auto;"></div>
                <div id="b6" class="box" style="margin-right: auto;"></div>
            </div>
        </body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                ["b1", "b2", "b3", "b4", "b5", "b6"].map(id => {
                    var cs = window.getComputedStyle(document.getElementById(id));
                    return cs.marginLeft + "," + cs.marginRight;
                }).join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "15px,35px|30px,0px|0px,50px|15px,35px|30px,0px|0px,50px"
        );
    }

    #[test]
    fn get_computed_style_clamps_input_range_inline_size() {
        let html = r#"<!doctype html><html><body><input type="range" id="input"></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var input = document.getElementById("input");
                ["horizontal-tb", "vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"].map(wm => {
                    input.style = "";
                    input.style.writingMode = wm;
                    input.style.inlineSize = "10px";
                    var prop = wm === "horizontal-tb" ? "width" : "height";
                    var a = window.getComputedStyle(input)[prop];
                    input.style.maxInlineSize = "8px";
                    var b = window.getComputedStyle(input)[prop];
                    input.style.minInlineSize = "15px";
                    var c = window.getComputedStyle(input)[prop];
                    return a + "," + b + "," + c;
                }).join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "10px,8px,15px|10px,8px,15px|10px,8px,15px|10px,8px,15px|10px,8px,15px"
        );
    }

    #[test]
    fn get_computed_style_reads_before_and_after_pseudo_elements() {
        let html = r#"<!doctype html><html><head><style>
            #target:before { content: "x"; padding-left: 100px; }
            #target::after { content: "y"; padding-left: 50px; }
        </style></head><body><div id="target"></div></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                var el = document.getElementById("target");
                [
                    window.getComputedStyle(el, ":before").paddingLeft,
                    window.getComputedStyle(el, "::before").paddingLeft,
                    window.getComputedStyle(el, ":after").paddingLeft,
                    window.getComputedStyle(el, "::after").paddingLeft,
                    window.getComputedStyle(el).paddingLeft,
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "100px|100px|50px|50px|0px");
    }

    #[test]
    fn checked_toggle_updates_sibling_transform_after_prior_layout() {
        let html = r#"<!doctype html><html><head><style>
            :root { --sb-w: 300px; }
            .wrap { position: relative; }
            #toggle:not(:checked) ~ .sidebar { transform: translateX(calc(0px - var(--sb-w))); }
            .sidebar { position: fixed; left: 0; top: 0; width: var(--sb-w); height: 200px; }
        </style></head><body><div class="wrap">
            <input type="checkbox" id="toggle">
            <nav id="sb" class="sidebar">Menu</nav>
        </div></body></html>"#;
        let (mut realm, _state) = setup_realm(html);
        let out = realm
            .eval(
                r#"
                const cw = document.body.clientWidth;
                const beforeX = document.getElementById('sb').getBoundingClientRect().x;
                document.getElementById('toggle').checked = true;
                const afterX = document.getElementById('sb').getBoundingClientRect().x;
                [cw >= 1080, beforeX, afterX].join('|');
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "true|-300|0");
    }
}
