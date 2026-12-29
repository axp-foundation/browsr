//! Minimal CSS Typed OM `Element.prototype.computedStyleMap()` implementation.
//!
//! Returns a live `StylePropertyMapReadOnly` backed by the document's cached
//! computed style snapshot (`resolve_computed_style_data`), exposing `.get()`,
//! `.getAll()`, `.has()`, and `.size`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::canonicalize_calc_size;
use crate::js::ecmar_rt::{
    alloc_array, arg_str, define_stateless_accessor, define_stateless_method, get_prop,
    get_this_data, install_host_data_object, js_bool, js_num, js_str, js_undef,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::read_doc_dom;

use super::computed_style::resolve_computed_style_data;

struct StyleMapHost {
    handle: ElementHandle,
}

impl HostData for StyleMapHost {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct StyleValueHost {
    serialized: String,
}

impl HostData for StyleValueHost {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn global_ctor_proto(vm: &mut Vm, ctor_name: &str) -> Option<Handle> {
    let fallback = vm.object_proto();
    let Some(ctor) = vm.get_global(ctor_name) else {
        return fallback;
    };
    let Some(ctor_h) = ctor.as_handle() else {
        return fallback;
    };
    get_prop(vm, ctor_h, "prototype")
        .ok()
        .and_then(|v| v.as_handle())
        .or(fallback)
}

fn normalize_prop_name(raw: &str) -> String {
    if raw.starts_with("--") {
        raw.to_owned()
    } else {
        raw.to_ascii_lowercase()
    }
}

fn alloc_css_style_value(vm: &mut Vm, serialized: String) -> EcmaResult<JsValue> {
    let proto = global_ctor_proto(vm, "CSSStyleValue");
    let obj = install_host_data_object(vm, proto, StyleValueHost { serialized })?;
    define_stateless_method(vm, obj, "toString", style_value_to_string)?;
    define_stateless_method(vm, obj, "valueOf", style_value_to_string)?;
    Ok(JsValue::from_handle(obj))
}

fn style_value_to_string(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = get_this_data::<StyleValueHost>(vm, this)
        .map(|h| h.serialized.clone())
        .unwrap_or_default();
    js_str(vm, &text)
}

fn lookup_style_value(vm: &mut Vm, this: JsValue, raw_prop: &str) -> Option<String> {
    let handle = get_this_data::<StyleMapHost>(vm, this).map(|h| h.handle.clone())?;
    let data = resolve_computed_style_data(vm, &handle);
    let key = normalize_prop_name(raw_prop);
    if is_sizing_prop(&key)
        && let Some(raw_calc) = inline_calc_size_value(vm, &handle, &key)
    {
        let font_px = data
            .props
            .get("font-size")
            .and_then(|s| s.strip_suffix("px"))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|&v| v > 0.0)
            .unwrap_or(16.0);
        if let Some(canon) = canonicalize_calc_size(&raw_calc, font_px, 16.0) {
            return Some(canon);
        }
    }
    data.props.get(&key).filter(|v| !v.is_empty()).cloned()
}

fn is_sizing_prop(key: &str) -> bool {
    matches!(
        key,
        "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height"
    )
}

fn inline_calc_size_value(vm: &Vm, handle: &ElementHandle, key: &str) -> Option<String> {
    read_doc_dom(vm, handle.doc_id, |state| {
        let css = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))?;
        for part in crate::css::split_declarations(css).rev() {
            let Some((k, v)) = part.trim().split_once(':') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case(key) {
                let val = v.trim();
                return val
                    .to_ascii_lowercase()
                    .starts_with("calc-size(")
                    .then(|| val.to_owned());
            }
        }
        None
    })
    .ok()
    .flatten()
}

fn map_get(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let prop = arg_str(vm, args, 0);
    match lookup_style_value(vm, this, &prop) {
        Some(serialized) => alloc_css_style_value(vm, serialized),
        None => Ok(js_undef()),
    }
}

fn map_get_all(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let prop = arg_str(vm, args, 0);
    let values = match lookup_style_value(vm, this, &prop) {
        Some(serialized) => vec![alloc_css_style_value(vm, serialized)?],
        None => Vec::new(),
    };
    Ok(JsValue::from_handle(alloc_array(vm, values)?))
}

fn map_has(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let prop = arg_str(vm, args, 0);
    Ok(js_bool(lookup_style_value(vm, this, &prop).is_some()))
}

fn map_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = get_this_data::<StyleMapHost>(vm, this).map(|h| h.handle.clone()) else {
        return Ok(js_num(0.0));
    };
    let data = resolve_computed_style_data(vm, &handle);
    Ok(js_num(data.ordered_keys.len() as f64))
}

/// Implementation of `Element.prototype.computedStyleMap()`.
pub(crate) fn element_computed_style_map(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let proto = global_ctor_proto(vm, "StylePropertyMapReadOnly");
    let obj = install_host_data_object(vm, proto, StyleMapHost { handle })?;
    define_stateless_method(vm, obj, "get", map_get)?;
    define_stateless_method(vm, obj, "getAll", map_get_all)?;
    define_stateless_method(vm, obj, "has", map_has)?;
    define_stateless_accessor(vm, obj, "size", Some(map_size), None)?;
    Ok(JsValue::from_handle(obj))
}
