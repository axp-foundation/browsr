//! `KeyframeEffect` wrapper object (`getTiming`, `getKeyframes`) and logical/physical mixing.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{CompiledStylesheet, ComputedStyle, InteractionState, KeyframeComposite, Length};
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, define_method, define_readonly_prop, js_null, js_num, js_str,
    set_prop,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::with_doc_dom;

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

fn fmt_margin_num(v: f32) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-6 { 0.0 } else { v });
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

fn fmt_margin_length(len: Length) -> String {
    match len {
        Length::Px(px) => format!("{}px", fmt_margin_num(px)),
        Length::Percent(pct) => format!("{}%", fmt_margin_num(pct)),
        Length::Vw(v) => format!("{}vw", fmt_margin_num(v)),
        Length::Vh(v) => format!("{}vh", fmt_margin_num(v)),
        Length::Vmin(v) => format!("{}vmin", fmt_margin_num(v)),
        Length::Vmax(v) => format!("{}vmax", fmt_margin_num(v)),
        Length::Calc { px: 0.0, pct } => format!("{}%", fmt_margin_num(pct)),
        Length::Calc { px, pct: 0.0 } => format!("{}px", fmt_margin_num(px)),
        Length::Calc { px, pct } => {
            let sign = if px >= 0.0 { "+" } else { "-" };
            format!(
                "calc({}% {sign} {}px)",
                fmt_margin_num(pct),
                fmt_margin_num(px.abs())
            )
        }
        Length::Math(id) => crate::css::format_calc(id),
        Length::MinContent => "min-content".to_owned(),
        Length::MaxContent => "max-content".to_owned(),
        Length::FitContent(None) => "fit-content".to_owned(),
        Length::FitContent(Some(id)) => format!("fit-content({})", crate::css::format_calc(id)),
        Length::Auto => "auto".to_owned(),
    }
}

fn underlying_prop_override(style: &ComputedStyle, prop: &str) -> Option<String> {
    let vertical = style.writing_mode.is_vertical();
    match prop {
        "width" if style.width == Length::Auto => Some("auto".to_owned()),
        "height" if style.height == Length::Auto => Some("auto".to_owned()),
        "inline-size" if (if vertical { style.height } else { style.width }) == Length::Auto => {
            Some("auto".to_owned())
        }
        "block-size" if (if vertical { style.width } else { style.height }) == Length::Auto => {
            Some("auto".to_owned())
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            let (idx, is_auto) = match prop {
                "margin-top" => (0, style.margin_auto.top),
                "margin-right" => (1, style.margin_auto.right),
                "margin-bottom" => (2, style.margin_auto.bottom),
                _ => (3, style.margin_auto.left),
            };
            if is_auto {
                Some("auto".to_owned())
            } else if !matches!(style.margin_lengths[idx], Length::Px(_)) {
                Some(fmt_margin_length(style.margin_lengths[idx]))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn read_underlying_overrides(
    vm: &Vm,
    target: &ElementHandle,
    props: &[String],
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let needs = props.iter().any(|p| {
        matches!(
            p.as_str(),
            "width"
                | "height"
                | "block-size"
                | "inline-size"
                | "margin-top"
                | "margin-right"
                | "margin-bottom"
                | "margin-left"
        )
    });
    if !needs {
        return out;
    }
    let env = current_media_env(vm);
    let _ = with_doc_dom(vm, target.doc_id, |state| {
        let dom = &state.dom;
        if dom.get_checked(target.slot, target.generation).is_none() {
            return;
        }
        let compiled = CompiledStylesheet::compile(dom, &env, &[]);
        let Some((style, _)) = compiled.resolve_element_with_custom_props(
            dom,
            target.slot,
            &InteractionState::default(),
        ) else {
            return;
        };
        for p in props {
            if let Some(v) = underlying_prop_override(&style, p) {
                out.insert(p.clone(), v);
            }
        }
    });
    out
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
