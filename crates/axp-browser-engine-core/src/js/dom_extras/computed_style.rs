//! `window.getComputedStyle` implementation with two-tier stylesheet and per-element caching.

use std::any::Any;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, HeapKind, HostData, JsValue, Vm};

use crate::css::{
    ColorScheme, CompiledStylesheet, ComputedStyle, CustomPropScope, Display, InteractionState,
    Length, Position, format_px,
};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::cssom_sheet::active_adopted_css_for_doc;
use crate::js::ecmar_rt::{
    ValueIterKind, alloc_array, alloc_object, arg, arg_str, build_value_iterator, define_method,
    define_readonly_prop, define_symbol_iterator, get_prop, get_property_with_receiver,
    get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut, install_host_data_object,
    js_bool, js_num, js_str, js_undef, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::iframe::with_doc_dom;

use super::computed_style_serialize::{
    format_length, serialize_computed_style, synthesize_shorthand,
};
use super::media_query::current_media_env;

const MAX_TOPOLOGY_HOPS: usize = 256;

pub(super) struct PendingLayout {
    handle: ElementHandle,
    style: ComputedStyle,
    env: crate::css::MediaEnv,
}

pub(super) struct ComputedStyleData {
    pub(super) props: HashMap<String, String>,
    pub(super) ordered_keys: Vec<String>,
    pub(super) pending_layout: Option<Box<PendingLayout>>,
}

impl HostData for ComputedStyleData {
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
struct StylesheetCacheKey {
    doc_id: Option<u32>,
    viewport_w: u32,
    viewport_h: u32,
    color_scheme: ColorScheme,
    adopted_hash: u64,
    style_epoch: u64,
    style_topology_hash: u64,
}

struct ComputedStyleCache {
    valid: bool,
    key: StylesheetCacheKey,
    compiled: CompiledStylesheet,
    mutation_epoch: u64,
    element_styles: HashMap<u32, CachedElementStyle>,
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
    let data = match read_handle_from_value(vm, arg(args, 0)) {
        Some(handle) => resolve_computed_style_data(vm, &handle),
        None => ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
            pending_layout: None,
        },
    };
    let len = data.ordered_keys.len() as f64;
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "length", js_num(len))?;
    define_method(
        vm,
        obj,
        "getPropertyValue",
        Box::new(computed_get_property_value),
    )?;
    define_method(vm, obj, "item", Box::new(computed_item))?;
    define_method(vm, obj, "setProperty", Box::new(computed_noop))?;
    define_method(vm, obj, "removeProperty", Box::new(empty_str))?;
    define_symbol_iterator(vm, obj, Box::new(computed_symbol_iterator))?;
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(computed_proxy_get))?;
    define_method(vm, handler, "set", Box::new(|_, _, _| Ok(js_bool(false))))?;
    define_method(vm, handler, "ownKeys", Box::new(computed_own_keys))?;
    define_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        Box::new(computed_get_own_prop_desc),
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

fn computed_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn empty_str(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
}

fn parse_index_key(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<usize>().ok()
}

fn computed_symbol_iterator(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = unwrap_computed_target(vm, this);
    let keys = get_this_data::<ComputedStyleData>(vm, target)
        .map(|d| d.ordered_keys.clone())
        .unwrap_or_default();
    build_value_iterator(vm, keys, ValueIterKind::Values)
}

fn computed_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let mut keys = Vec::new();
    if let Some(d) = get_this_data::<ComputedStyleData>(vm, target) {
        for i in 0..d.ordered_keys.len() {
            keys.push(js_str(vm, &i.to_string())?);
        }
    }
    alloc_array(vm, keys).map(JsValue::from_handle)
}

fn computed_get_own_prop_desc(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key = arg_str(vm, args, 1);
    let Some(idx) = parse_index_key(&key) else {
        return Ok(js_undef());
    };
    let val = get_this_data::<ComputedStyleData>(vm, target)
        .and_then(|d| d.ordered_keys.get(idx))
        .cloned();
    let Some(prop_name) = val else {
        return Ok(js_undef());
    };
    let desc = alloc_object(vm)?;
    let v = js_str(vm, &prop_name)?;
    vm.set_property(JsValue::from_handle(desc), "value", v)?;
    vm.set_property(JsValue::from_handle(desc), "writable", js_bool(false))?;
    vm.set_property(JsValue::from_handle(desc), "enumerable", js_bool(true))?;
    vm.set_property(JsValue::from_handle(desc), "configurable", js_bool(true))?;
    Ok(JsValue::from_handle(desc))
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
        return get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop_str = arg_str(vm, args, 1);
    if let Some(idx) = parse_index_key(&prop_str) {
        let name = get_this_data::<ComputedStyleData>(vm, target)
            .and_then(|d| d.ordered_keys.get(idx))
            .cloned()
            .unwrap_or_default();
        return if name.is_empty() {
            Ok(js_undef())
        } else {
            js_str(vm, &name)
        };
    }
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "item" | "length" | "setProperty" | "removeProperty"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    let val = lookup_computed_prop(vm, target, &prop_str);
    js_str(vm, &val)
}

fn computed_get_property_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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
    let target = unwrap_computed_target(vm, this);
    let idx = vm.to_number(arg(args, 0));
    let key = if idx.is_finite() && idx >= 0.0 {
        get_this_data::<ComputedStyleData>(vm, target)
            .and_then(|d| d.ordered_keys.get(idx as usize))
            .cloned()
            .unwrap_or_default()
    } else {
        String::new()
    };
    js_str(vm, &key)
}

fn lookup_computed_prop(vm: &mut Vm, target: JsValue, raw_name: &str) -> String {
    let actual = unwrap_computed_target(vm, target);
    let key = if raw_name.starts_with("--") {
        raw_name.to_owned()
    } else if raw_name == "cssFloat" {
        "float".to_owned()
    } else {
        camel_to_kebab(raw_name)
    };
    if is_layout_dependent_prop(&key) {
        let pending = get_this_data_mut::<ComputedStyleData>(vm, actual)
            .and_then(|d| d.pending_layout.take());
        if let Some(p) = pending
            && let Some(resolved) = compute_layout_values(vm, &p.handle, &p.style, &p.env)
            && let Some(data) = get_this_data_mut::<ComputedStyleData>(vm, actual)
        {
            apply_layout_values(data, resolved);
        }
    }
    let Some(data) = get_this_data::<ComputedStyleData>(vm, actual) else {
        return String::new();
    };
    if let Some(val) = data.props.get(&key) {
        return val.clone();
    }
    synthesize_shorthand(&data.props, &key).unwrap_or_default()
}

fn is_layout_dependent_prop(kebab: &str) -> bool {
    matches!(
        kebab,
        "width" | "height" | "top" | "right" | "bottom" | "left" | "inset"
    )
}

fn hash_adopted_styles(adopted: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    adopted.hash(&mut hasher);
    hasher.finish()
}

fn hash_style_topology(dom: &SlabDom) -> u64 {
    let style_slots = dom.style_slots();
    let mut hasher = DefaultHasher::new();
    style_slots.len().hash(&mut hasher);
    let doc_slot = dom.document_slot();
    for &slot_idx in style_slots {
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
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, handle.doc_id);
    let adopted_hash = hash_adopted_styles(&adopted);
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
                return Some((data, CacheUpdate::None, layout_style));
            }
            let (style, custom_props) =
                c.compiled
                    .resolve_element_with_custom_props(dom, handle.slot, &state_ref)?;
            let data = serialize_for_node(&style, custom_props.as_deref());
            let layout_style = layout_style_if_needed(&style);
            return Some((
                data,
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
        let compiled = CompiledStylesheet::compile(dom, &env, &extra);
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
        Some((data, CacheUpdate::ReplaceCache(cache), layout_style))
    });

    match resolved.ok().flatten() {
        Some((mut data, update, layout_style)) => {
            apply_cache_update(vm, update);
            if let Some(style) = layout_style {
                data.pending_layout = Some(Box::new(PendingLayout {
                    handle: handle.clone(),
                    style,
                    env,
                }));
            }
            data
        }
        None => ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
            pending_layout: None,
        },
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
    let mut element_styles = HashMap::with_capacity(16);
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

fn layout_style_if_needed(style: &ComputedStyle) -> Option<ComputedStyle> {
    let needs_layout = style.display != Display::None
        && (style.position != Position::Static
            || style.width == Length::Auto
            || style.height == Length::Auto);
    needs_layout.then(|| style.clone())
}

type ResolvedLayoutValues = (Option<String>, Option<String>, Option<[String; 4]>);

fn apply_layout_values(data: &mut ComputedStyleData, resolved: ResolvedLayoutValues) {
    let (width, height, insets) = resolved;
    if let Some(w) = width {
        data.props.insert("width".to_owned(), w);
    }
    if let Some(h) = height {
        data.props.insert("height".to_owned(), h);
    }
    if let Some([top, right, bottom, left]) = insets {
        data.props.insert("top".to_owned(), top);
        data.props.insert("right".to_owned(), right);
        data.props.insert("bottom".to_owned(), bottom);
        data.props.insert("left".to_owned(), left);
    }
}

fn compute_layout_values(
    vm: &mut Vm,
    handle: &ElementHandle,
    style: &ComputedStyle,
    env: &crate::css::MediaEnv,
) -> Option<ResolvedLayoutValues> {
    let resolved =
        crate::js::doc_layout_cache::compute_doc_layout(vm, handle.doc_id, |dom, tree| {
            let b = tree.get(handle.slot)?;
            let bw = style.border_width.max(0.0);
            let width = (style.width == Length::Auto).then(|| {
                let pad_x = style.padding.left.max(0.0) + style.padding.right.max(0.0);
                format_px((b.bounds.width - pad_x - 2.0 * bw).max(0.0))
            });
            let height = (style.height == Length::Auto).then(|| {
                let pad_y = style.padding.top.max(0.0) + style.padding.bottom.max(0.0);
                format_px((b.bounds.height - pad_y - 2.0 * bw).max(0.0))
            });
            let insets = (style.position != Position::Static).then(|| {
                let is_rel_or_sticky =
                    matches!(style.position, Position::Relative | Position::Sticky);
                let (cb_x, cb_y, cb_w, cb_h) = if style.position == Position::Fixed {
                    (0.0, 0.0, env.viewport_width, env.viewport_height)
                } else if is_rel_or_sticky
                    && let Some(parent_slot) = dom
                        .get(handle.slot)
                        .map(|n| n.parent)
                        .filter(|&p| p != NO_NODE)
                    && let Some(parent_box) = tree.get(parent_slot)
                {
                    let p_bw = parent_box.border_width.max(0.0);
                    (
                        parent_box.bounds.x + p_bw,
                        parent_box.bounds.y + p_bw,
                        (parent_box.bounds.width - 2.0 * p_bw).max(0.0),
                        (parent_box.bounds.height - 2.0 * p_bw).max(0.0),
                    )
                } else if let Some(op_slot) = b.offset_parent_slot
                    && let Some(op) = tree.get(op_slot)
                {
                    let op_bw = op.border_width.max(0.0);
                    (
                        op.bounds.x + op_bw,
                        op.bounds.y + op_bw,
                        (op.bounds.width - 2.0 * op_bw).max(0.0),
                        (op.bounds.height - 2.0 * op_bw).max(0.0),
                    )
                } else {
                    (0.0, 0.0, env.viewport_width, env.viewport_height)
                };
                if is_rel_or_sticky {
                    let (top, bottom) =
                        resolve_relative_inset_pair(style.top, style.bottom, cb_h, env);
                    let (left, right) =
                        resolve_relative_inset_pair(style.left, style.right, cb_w, env);
                    [top, right, bottom, left]
                } else {
                    [
                        resolve_inset_side(style.top, cb_h, b.bounds.y - cb_y, env),
                        resolve_inset_side(
                            style.right,
                            cb_w,
                            (cb_x + cb_w) - (b.bounds.x + b.bounds.width),
                            env,
                        ),
                        resolve_inset_side(
                            style.bottom,
                            cb_h,
                            (cb_y + cb_h) - (b.bounds.y + b.bounds.height),
                            env,
                        ),
                        resolve_inset_side(style.left, cb_w, b.bounds.x - cb_x, env),
                    ]
                }
            });
            Some((width, height, insets))
        });
    resolved.ok().flatten()
}

fn eval_inset_length(len: Length, basis: f32, env: &crate::css::MediaEnv) -> Option<f32> {
    if let Some(vp_px) = len.resolve_viewport_px(env.viewport_width, env.viewport_height) {
        return Some(vp_px);
    }
    match len {
        Length::Px(px) => Some(px),
        Length::Percent(pct) => Some(basis * pct / 100.0),
        Length::Calc { px, pct } => Some(basis * pct / 100.0 + px),
        Length::Auto | Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => None,
    }
}

fn resolve_relative_inset_pair(
    first: Length,
    second: Length,
    basis: f32,
    env: &crate::css::MediaEnv,
) -> (String, String) {
    match (
        eval_inset_length(first, basis, env),
        eval_inset_length(second, basis, env),
    ) {
        (None, None) => ("0px".to_owned(), "0px".to_owned()),
        (Some(a), None) => (format_px(a), format_px(-a)),
        (None, Some(b)) => (format_px(-b), format_px(b)),
        (Some(a), Some(_b)) => (format_px(a), format_px(-a)),
    }
}

fn resolve_inset_side(len: Length, basis: f32, auto_px: f32, env: &crate::css::MediaEnv) -> String {
    format_px(eval_inset_length(len, basis, env).unwrap_or(auto_px))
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
    serialize_computed_style(
        style,
        format_length(style.width),
        format_length(style.height),
        custom_props,
    )
}

fn camel_to_kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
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
        assert_eq!(realm.format_value(out), "50px|340px|auto|auto");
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
        assert_eq!(realm.format_value(out), "199|199|0|0||");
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
                    p.length === 200,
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
            "solid|2px|rgb(255, 0, 0)|4px 8px|1px 2px 3px 4px|hidden auto|5px|column wrap|dashed|1px|rgb(0, 255, 0)|underline|wavy|rgb(0, 0, 255)|30px|matrix(2, 0, 0, 3, 10, 20)|rgb(18, 52, 86)|start|none|2px|none|true|true|true|true|true|true"
        );
    }

    #[test]
    fn computed_style_rare_pointer_keeps_size_compact() {
        let size = std::mem::size_of::<crate::css::ComputedStyle>();
        assert!(
            size <= 512,
            "ComputedStyle unexpectedly large: {size} bytes"
        );
        let default_style = crate::css::ComputedStyle::default();
        assert!(default_style.rare.is_none());
    }
}
