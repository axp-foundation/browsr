//! `KeyframeEffect` wrapper object (`getTiming`, `getKeyframes`) and logical/physical mixing.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::KeyframeComposite;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, define_method, define_readonly_prop, js_null, js_num, js_str,
    set_prop,
};
use crate::js::element::{ElementHandle, make_element_object};

use super::animate_interp::{AnimationOptions, Keyframe};

/// Build a JS `KeyframeEffect`-compatible object for `Animation.prototype.effect`.
pub(super) fn build_effect_object(
    vm: &mut Vm,
    target: ElementHandle,
    opts: &AnimationOptions,
    keyframes: Vec<Keyframe>,
) -> EcmaResult<Handle> {
    let eff = alloc_object(vm)?;
    let target_h = make_element_object(target, vm)?;
    let _ = define_readonly_prop(vm, eff, "target", JsValue::from_handle(target_h));
    let _ = define_readonly_prop(vm, eff, "pseudoElement", js_null());
    let (dur, delay, fill, iter_start, iters, dir, easing) = (
        opts.duration_ms,
        opts.delay_ms,
        opts.fill.clone(),
        opts.iteration_start,
        opts.iterations,
        opts.direction.clone(),
        opts.easing.clone(),
    );
    define_method(
        vm,
        eff,
        "getTiming",
        Box::new(move |vm, _, _| {
            let t = alloc_object(vm)?;
            let _ = set_prop(vm, t, "duration", js_num(dur));
            let _ = set_prop(vm, t, "delay", js_num(delay));
            let _ = set_prop(vm, t, "endDelay", js_num(0.0));
            let f = js_str(vm, &fill)?;
            let _ = set_prop(vm, t, "fill", f);
            let _ = set_prop(vm, t, "iterationStart", js_num(iter_start));
            let _ = set_prop(vm, t, "iterations", js_num(iters));
            let d = js_str(vm, &dir)?;
            let _ = set_prop(vm, t, "direction", d);
            let e = js_str(vm, &easing)?;
            let _ = set_prop(vm, t, "easing", e);
            Ok(JsValue::from_handle(t))
        }),
    )?;
    define_method(
        vm,
        eff,
        "getKeyframes",
        Box::new(move |vm, _, _| {
            let mut out = Vec::with_capacity(keyframes.len());
            for kf in &keyframes {
                let obj = alloc_object(vm)?;
                let _ = set_prop(vm, obj, "offset", js_num(kf.offset));
                let _ = set_prop(vm, obj, "computedOffset", js_num(kf.offset));
                let e = js_str(vm, &kf.easing)?;
                let _ = set_prop(vm, obj, "easing", e);
                let comp_str = match kf.composite {
                    None => "auto",
                    Some(KeyframeComposite::Replace) => "replace",
                    Some(KeyframeComposite::Add) => "add",
                    Some(KeyframeComposite::Accumulate) => "accumulate",
                };
                let c = js_str(vm, comp_str)?;
                let _ = set_prop(vm, obj, "composite", c);
                for (k, v) in &kf.styles {
                    let js_key = kebab_to_camel(k);
                    let js_val = js_str(vm, v)?;
                    let _ = set_prop(vm, obj, &js_key, js_val);
                }
                out.push(JsValue::from_handle(obj));
            }
            let arr = alloc_array(vm, out)?;
            Ok(JsValue::from_handle(arr))
        }),
    )?;
    Ok(eff)
}

/// Convert a kebab-case CSS property name to camelCase (`--*` custom properties stay verbatim).
pub(super) fn kebab_to_camel(prop: &str) -> String {
    if prop.starts_with("--") {
        return prop.to_owned();
    }
    let mut out = String::with_capacity(prop.len());
    let mut upper = false;
    for ch in prop.chars() {
        if ch == '-' {
            upper = true;
        } else if upper {
            out.push(ch.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Logical properties that map to the given physical property in default horizontal-tb LTR flow.
pub(super) fn logical_aliases_for_physical(prop: &str) -> &'static [&'static str] {
    match prop {
        "height" => &["block-size"],
        "width" => &["inline-size"],
        "min-height" => &["min-block-size"],
        "min-width" => &["min-inline-size"],
        "max-height" => &["max-block-size"],
        "max-width" => &["max-inline-size"],
        "margin-left" => &["margin-inline-start", "margin-inline", "margin"],
        "margin-right" => &["margin-inline-end", "margin-inline", "margin"],
        "margin-top" => &["margin-block-start", "margin-block", "margin"],
        "margin-bottom" => &["margin-block-end", "margin-block", "margin"],
        "padding-left" => &["padding-inline-start", "padding-inline", "padding"],
        "padding-right" => &["padding-inline-end", "padding-inline", "padding"],
        "padding-top" => &["padding-block-start", "padding-block", "padding"],
        "padding-bottom" => &["padding-block-end", "padding-block", "padding"],
        "left" => &["inset-inline-start", "inset-inline", "inset"],
        "right" => &["inset-inline-end", "inset-inline", "inset"],
        "top" => &["inset-block-start", "inset-block", "inset"],
        "bottom" => &["inset-block-end", "inset-block", "inset"],
        _ => &[],
    }
}

/// Look up a physical property value on a keyframe, falling back to logical aliases when absent.
pub(super) fn lookup_prop_or_logical_alias<'a>(
    styles: &'a std::collections::HashMap<String, String>,
    prop: &str,
) -> Option<&'a str> {
    if let Some(v) = styles.get(prop) {
        return Some(v.as_str());
    }
    for &alias in logical_aliases_for_physical(prop) {
        if let Some(v) = styles.get(alias) {
            return Some(v.as_str());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn kebab_to_camel_preserves_custom_props() {
        assert_eq!(kebab_to_camel("block-size"), "blockSize");
        assert_eq!(kebab_to_camel("margin-inline-start"), "marginInlineStart");
        assert_eq!(kebab_to_camel("--my-prop"), "--my-prop");
    }

    #[test]
    fn logical_alias_lookup_prefers_physical_when_present() {
        let mut m = HashMap::new();
        m.insert("block-size".to_owned(), "200px".to_owned());
        assert_eq!(lookup_prop_or_logical_alias(&m, "height"), Some("200px"));
        m.insert("height".to_owned(), "300px".to_owned());
        assert_eq!(lookup_prop_or_logical_alias(&m, "height"), Some("300px"));

        let mut mm = HashMap::new();
        mm.insert("margin-inline".to_owned(), "200px".to_owned());
        assert_eq!(
            lookup_prop_or_logical_alias(&mm, "margin-right"),
            Some("200px")
        );
    }
}
