//! Keyframe parsing, timing progression, and inline style application for Web Animations.

use std::collections::HashMap;

use ecmar::heap::CellRef;
use ecmar::{Handle, JsValue, Vm};

use crate::css::{
    CompiledStylesheet, InteractionState, KeyframeComposite, Length, compose_css_value,
    eval_timing_function, interpolate_css_value_with_options,
};
use crate::js::dom_extras::{camel_to_kebab, current_media_env, set_style_prop};
use crate::js::ecmar_rt::{get_prop, js_str};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;

#[derive(Clone)]
pub(super) struct Keyframe {
    pub(super) offset: f64,
    pub(super) easing: String,
    pub(super) composite: Option<KeyframeComposite>,
    pub(super) styles: HashMap<String, String>,
}

#[derive(Clone)]
pub(super) struct AnimationOptions {
    pub(super) duration_ms: f64,
    pub(super) fill: String,
    pub(super) iterations: f64,
    pub(super) iteration_start: f64,
    pub(super) delay_ms: f64,
    pub(super) easing: String,
    pub(super) direction: String,
    pub(super) composite: KeyframeComposite,
    pub(super) id: String,
}

impl Default for AnimationOptions {
    fn default() -> Self {
        Self {
            duration_ms: 0.0,
            fill: "none".to_owned(),
            iterations: 1.0,
            iteration_start: 0.0,
            delay_ms: 0.0,
            easing: "linear".to_owned(),
            direction: "normal".to_owned(),
            composite: KeyframeComposite::Replace,
            id: String::new(),
        }
    }
}

impl AnimationOptions {
    pub(super) fn active_end_time(&self) -> f64 {
        if !self.iterations.is_finite() {
            return f64::INFINITY;
        }
        self.delay_ms.max(0.0) + self.duration_ms * self.iterations
    }

    pub(super) fn commits_on_finish(&self) -> bool {
        self.fill == "forwards" || self.fill == "both"
    }

    pub(super) fn active_progress(&self, current_time: f64) -> Option<f64> {
        let active_dur = self.duration_ms * self.iterations;
        if current_time < self.delay_ms {
            return matches!(self.fill.as_str(), "backwards" | "both").then_some(0.0);
        }
        if active_dur.is_finite() && current_time >= self.delay_ms + active_dur {
            return matches!(self.fill.as_str(), "forwards" | "both").then_some(1.0);
        }
        let elapsed = (current_time - self.delay_ms).max(0.0);
        let overall = if self.duration_ms <= 0.0 {
            1.0
        } else {
            elapsed / self.duration_ms
        };
        let pos = overall + self.iteration_start;
        let at_end = active_dur.is_finite() && overall >= self.iterations && self.iterations > 0.0;
        let iter = if at_end {
            (pos - 1.0).floor().max(0.0)
        } else {
            pos.floor()
        };
        let raw = if at_end {
            1.0
        } else {
            (pos - iter).clamp(0.0, 1.0)
        };
        let odd = (iter as i64).rem_euclid(2) == 1;
        let rev = match self.direction.as_str() {
            "reverse" => true,
            "alternate" => odd,
            "alternate-reverse" => !odd,
            _ => false,
        };
        let directed = if rev { 1.0 - raw } else { raw };
        Some(f64::from(eval_timing_function(
            &self.easing,
            directed as f32,
        )))
    }
}

fn anim_prop_precedence(prop: &str) -> u8 {
    match prop {
        "margin-inline" | "margin-block" | "padding-inline" | "padding-block" | "inset-inline"
        | "inset-block" | "border-inline" | "border-block" => 0,
        "margin" | "padding" | "inset" | "border" | "border-width" | "border-style"
        | "border-color" => 1,
        "block-size"
        | "inline-size"
        | "min-block-size"
        | "min-inline-size"
        | "max-block-size"
        | "max-inline-size"
        | "margin-inline-start"
        | "margin-inline-end"
        | "margin-block-start"
        | "margin-block-end"
        | "padding-inline-start"
        | "padding-inline-end"
        | "padding-block-start"
        | "padding-block-end"
        | "inset-inline-start"
        | "inset-inline-end"
        | "inset-block-start"
        | "inset-block-end" => 2,
        _ => 3,
    }
}

pub(super) fn eval_styles_at(
    keyframes: &[Keyframe],
    props: &[String],
    underlying: &HashMap<String, String>,
    effect_composite: KeyframeComposite,
    progress: f64,
    allow_keywords: bool,
) -> Vec<(String, String)> {
    let mut ordered: Vec<&String> = props.iter().collect();
    ordered.sort_by_key(|p| anim_prop_precedence(p));
    ordered
        .into_iter()
        .filter_map(|prop| {
            eval_prop_at(
                keyframes,
                prop,
                underlying,
                effect_composite,
                progress,
                allow_keywords,
            )
            .map(|v| (prop.clone(), v))
        })
        .collect()
}

fn eval_prop_at(
    keyframes: &[Keyframe],
    prop: &str,
    underlying: &HashMap<String, String>,
    effect_composite: KeyframeComposite,
    progress: f64,
    allow_keywords: bool,
) -> Option<String> {
    let base = underlying.get(prop).map(String::as_str).unwrap_or("");
    let mut stops: Vec<(f64, String, &str)> = Vec::new();
    for kf in keyframes {
        if let Some(raw) = super::animate_effect::lookup_prop_or_logical_alias(&kf.styles, prop) {
            let comp = kf.composite.unwrap_or(effect_composite);
            stops.push((
                kf.offset,
                compose_css_value(prop, base, raw, comp),
                kf.easing.as_str(),
            ));
        }
    }
    if stops.is_empty() {
        return None;
    }
    if stops.first().is_some_and(|s| s.0 > 0.0) {
        stops.insert(0, (0.0, base.to_owned(), "linear"));
    }
    if stops.last().is_some_and(|s| s.0 < 1.0) {
        stops.push((1.0, base.to_owned(), "linear"));
    }
    if stops.len() == 1 {
        return Some(stops[0].1.clone());
    }
    let idx = stops
        .windows(2)
        .position(|w| progress >= w[0].0 && progress <= w[1].0)
        .unwrap_or(if progress < stops[0].0 {
            0
        } else {
            stops.len() - 2
        });
    let (a, b) = (&stops[idx], &stops[idx + 1]);
    let span = b.0 - a.0;
    let seg_t = if span.abs() < 1e-9 {
        1.0
    } else {
        (progress - a.0) / span
    };
    let eased = eval_timing_function(a.2, seg_t as f32);
    Some(interpolate_css_value_with_options(
        prop,
        &a.1,
        &b.1,
        eased,
        allow_keywords,
    ))
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            vm.heap.cell(h),
            Some(CellRef::Function(_) | CellRef::NativeFn(_) | CellRef::Proxy(_))
        )
    })
}

fn normalize_anim_prop(key: &str) -> String {
    if key.starts_with("--") {
        key.to_owned()
    } else if key == "cssOffset" {
        "offset".to_owned()
    } else if key == "cssFloat" {
        "float".to_owned()
    } else {
        camel_to_kebab(key).into_owned()
    }
}

fn is_non_animatable_prop(prop: &str) -> bool {
    matches!(prop, "writing-mode" | "direction")
}

pub(super) fn parse_keyframes(vm: &mut Vm, val: JsValue) -> (Vec<Keyframe>, Vec<String>) {
    let Some(h) = val.as_handle() else {
        return (Vec::new(), Vec::new());
    };
    let mut frames = if let Some(items) = vm.heap.array(h).map(|s| s.to_vec()) {
        parse_keyframe_array(vm, &items)
    } else {
        parse_keyframe_object(vm, h)
    };
    for kf in &mut frames {
        kf.styles.retain(|k, _| !is_non_animatable_prop(k));
    }
    frames.retain(|kf| !kf.styles.is_empty());
    distribute_offsets(&mut frames);
    frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    let mut props = Vec::new();
    for kf in &frames {
        for k in kf.styles.keys() {
            if !props.contains(k) {
                props.push(k.clone());
            }
        }
    }
    (frames, props)
}

fn parse_keyframe_array(vm: &mut Vm, items: &[JsValue]) -> Vec<Keyframe> {
    let mut out = Vec::with_capacity(items.len());
    for &item in items {
        let Some(fh) = item.as_handle() else {
            continue;
        };
        let keys = object_keys(vm, fh);
        let (mut offset, mut easing, mut composite) = (f64::NAN, "linear".to_owned(), None);
        let mut styles = HashMap::new();
        for key in keys {
            let Ok(v) = get_prop(vm, fh, &key) else {
                continue;
            };
            if key == "offset" && !v.is_nullish() {
                let n = vm.to_number(v);
                if n.is_finite() {
                    offset = n.clamp(0.0, 1.0);
                }
            } else if key == "easing" && !v.is_nullish() {
                easing = vm.format_value(v);
            } else if key == "composite" && !v.is_nullish() {
                composite = KeyframeComposite::parse(&vm.format_value(v));
            } else if !v.is_nullish() {
                styles.insert(normalize_anim_prop(&key), vm.format_value(v));
            }
        }
        out.push(Keyframe {
            offset,
            easing,
            composite,
            styles,
        });
    }
    out
}

fn parse_keyframe_object(vm: &mut Vm, fh: Handle) -> Vec<Keyframe> {
    let keys = object_keys(vm, fh);
    let (mut easing, mut composite) = ("linear".to_owned(), None);
    let mut columns: Vec<(String, Vec<String>)> = Vec::new();
    let mut max_len = 0usize;
    for key in keys {
        let Ok(v) = get_prop(vm, fh, &key) else {
            continue;
        };
        if key == "offset" || v.is_nullish() {
            continue;
        }
        if key == "easing" {
            easing = vm.format_value(v);
            continue;
        }
        if key == "composite" {
            composite = KeyframeComposite::parse(&vm.format_value(v));
            continue;
        }
        let vals = v
            .as_handle()
            .and_then(|ah| vm.heap.array(ah))
            .map(|items| items.iter().map(|x| vm.format_value(*x)).collect())
            .unwrap_or_else(|| vec![vm.format_value(v)]);
        max_len = max_len.max(vals.len());
        columns.push((normalize_anim_prop(&key), vals));
    }
    let mut out: Vec<Keyframe> = (0..max_len)
        .map(|_| Keyframe {
            offset: f64::NAN,
            easing: easing.clone(),
            composite,
            styles: HashMap::new(),
        })
        .collect();
    for (prop, vals) in columns {
        let n = vals.len();
        for (i, val) in vals.into_iter().enumerate() {
            let idx = if max_len <= 1 || n == max_len {
                i
            } else {
                (i * (max_len - 1)) / n.saturating_sub(1).max(1)
            };
            if let Some(kf) = out.get_mut(idx) {
                kf.styles.insert(prop.clone(), val);
            }
        }
    }
    out
}

fn object_keys(vm: &Vm, fh: Handle) -> Vec<String> {
    vm.heap
        .obj(fh)
        .map(|obj| {
            vm.shapes
                .keys(obj.shape())
                .iter()
                .filter(|k| !k.is_private())
                .map(|k| vm.shapes.key_name(*k).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn distribute_offsets(frames: &mut [Keyframe]) {
    let len = frames.len();
    if len == 0 {
        return;
    }
    if len == 1 {
        if frames[0].offset.is_nan() {
            frames[0].offset = 1.0;
        }
        return;
    }
    if frames[0].offset.is_nan() {
        frames[0].offset = 0.0;
    }
    if frames[len - 1].offset.is_nan() {
        frames[len - 1].offset = 1.0;
    }
    let mut i = 0;
    while i < len {
        if !frames[i].offset.is_nan() {
            i += 1;
            continue;
        }
        let start = i - 1;
        let mut end = i;
        while end < len && frames[end].offset.is_nan() {
            end += 1;
        }
        let (o0, o1) = (frames[start].offset, frames[end].offset);
        let span = (end - start) as f64;
        for (k, kf) in frames.iter_mut().enumerate().take(end).skip(i) {
            kf.offset = o0 + (o1 - o0) * ((k - start) as f64 / span);
        }
        i = end;
    }
}

pub(super) fn parse_options(vm: &mut Vm, val: JsValue) -> AnimationOptions {
    let mut opts = AnimationOptions::default();
    if val.is_nullish() {
        return opts;
    }
    let Some(h) = val.as_handle() else {
        let n = vm.to_number(val);
        if n.is_finite() && n > 0.0 {
            opts.duration_ms = n;
        }
        return opts;
    };
    let read_num = |vm: &mut Vm, key: &str| {
        get_prop(vm, h, key)
            .ok()
            .filter(|v| !v.is_nullish())
            .map(|v| vm.to_number(v))
    };
    let read_str = |vm: &mut Vm, key: &str| {
        get_prop(vm, h, key)
            .ok()
            .filter(|v| !v.is_nullish())
            .map(|v| vm.format_value(v))
    };
    if let Some(n) = read_num(vm, "duration")
        && n.is_finite()
        && n > 0.0
    {
        opts.duration_ms = n;
    }
    if let Some(n) = read_num(vm, "iterations")
        && !n.is_nan()
        && n >= 0.0
    {
        opts.iterations = n;
    }
    if let Some(n) = read_num(vm, "iterationStart")
        && n.is_finite()
        && n >= 0.0
    {
        opts.iteration_start = n;
    }
    if let Some(n) = read_num(vm, "delay")
        && n.is_finite()
    {
        opts.delay_ms = n;
    }
    if let Some(s) = read_str(vm, "fill") {
        opts.fill = s;
    }
    if let Some(s) = read_str(vm, "easing") {
        opts.easing = s;
    }
    if let Some(s) = read_str(vm, "direction") {
        opts.direction = s;
    }
    if let Some(s) = read_str(vm, "composite")
        && let Some(c) = KeyframeComposite::parse(&s)
    {
        opts.composite = c;
    }
    if let Some(s) = read_str(vm, "id") {
        opts.id = s;
    }
    opts
}

fn read_inline_style(vm: &Vm, target: &ElementHandle, prop: &str) -> String {
    with_doc_dom(vm, target.doc_id, |state| {
        let node = state.dom.get(target.slot)?;
        if node.generation != target.generation {
            return None;
        }
        for part in node.attr("style")?.split(';') {
            let (k, v) = part.trim().split_once(':')?;
            if k.trim().eq_ignore_ascii_case(prop) {
                return Some(v.trim().to_owned());
            }
        }
        None
    })
    .ok()
    .flatten()
    .unwrap_or_default()
}

fn is_box_sizing_prop(prop: &str) -> bool {
    matches!(prop, "width" | "height" | "block-size" | "inline-size")
}

fn read_auto_sizing_props(
    vm: &Vm,
    target: &ElementHandle,
    props: &[String],
) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    if !props.iter().any(|p| is_box_sizing_prop(p)) {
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
        let vertical = style.writing_mode.is_vertical();
        for p in props {
            let is_auto = match p.as_str() {
                "width" => style.width == Length::Auto,
                "height" => style.height == Length::Auto,
                "inline-size" => {
                    if vertical {
                        style.height == Length::Auto
                    } else {
                        style.width == Length::Auto
                    }
                }
                "block-size" => {
                    if vertical {
                        style.width == Length::Auto
                    } else {
                        style.height == Length::Auto
                    }
                }
                _ => continue,
            };
            out.insert(p.clone(), is_auto);
        }
    });
    out
}

pub(super) fn capture_underlying_styles(
    vm: &mut Vm,
    target_val: JsValue,
    target: &ElementHandle,
    props: &[String],
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut original_inline = HashMap::new();
    let mut underlying = HashMap::new();
    for p in props {
        original_inline.insert(p.clone(), read_inline_style(vm, target, p));
    }
    let auto_sizing = read_auto_sizing_props(vm, target, props);
    let global_val = vm
        .get_global("globalThis")
        .unwrap_or_else(JsValue::undefined);
    let gcs_fn = global_val
        .as_handle()
        .and_then(|g| get_prop(vm, g, "getComputedStyle").ok())
        .or_else(|| vm.get_global("getComputedStyle"));
    let gcs_obj = gcs_fn
        .filter(|v| is_callable(vm, *v))
        .and_then(|f| vm.call_value(f, global_val, &[target_val]).ok())
        .and_then(|v| v.as_handle());
    let gpv_fn = gcs_obj.and_then(|h| get_prop(vm, h, "getPropertyValue").ok());
    for p in props {
        let val = if auto_sizing.get(p).copied().unwrap_or(false) {
            "auto".to_owned()
        } else if p == "transform"
            && let Some(inline) = original_inline.get(p)
            && !inline.is_empty()
            && !needs_keyword_resolution(inline)
            && !inline.to_ascii_lowercase().contains("var(")
        {
            inline.clone()
        } else if let (Some(obj), Some(gpv)) = (gcs_obj, gpv_fn)
            && is_callable(vm, gpv)
            && let Ok(key) = js_str(vm, p)
            && let Ok(res) = vm.call_value(gpv, JsValue::from_handle(obj), &[key])
            && !res.is_nullish()
        {
            vm.format_value(res)
        } else {
            original_inline.get(p).cloned().unwrap_or_default()
        };
        underlying.insert(p.clone(), val);
    }
    (original_inline, underlying)
}

fn needs_keyword_resolution(val: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "currentcolor"
    ) || lower.contains("currentcolor")
        || lower.contains("var(")
}

const FONT_LONGHANDS: &[&str] = &[
    "font-style",
    "font-weight",
    "font-variant",
    "font-stretch",
    "font-size",
    "line-height",
    "font-family",
];

pub(super) fn expand_font_shorthand_keyframes(
    vm: &mut Vm,
    target_val: JsValue,
    target: &ElementHandle,
    keyframes: &mut [Keyframe],
    props: &mut Vec<String>,
) {
    if !props.iter().any(|p| p == "font") {
        return;
    }
    let mut saved: Vec<(&str, String)> = Vec::with_capacity(FONT_LONGHANDS.len() + 1);
    saved.push(("font", read_inline_style(vm, target, "font")));
    for &lh in FONT_LONGHANDS {
        saved.push((lh, read_inline_style(vm, target, lh)));
    }
    for kf in keyframes.iter_mut() {
        let Some(raw_font) = kf.styles.remove("font") else {
            continue;
        };
        set_style_prop(vm, target, "font", &raw_font);
        for &lh in FONT_LONGHANDS {
            if !kf.styles.contains_key(lh)
                && let Some(resolved) = read_computed_prop(vm, target_val, lh)
                && !resolved.is_empty()
            {
                kf.styles.insert(lh.to_owned(), resolved);
            }
        }
    }
    for (prop, orig) in saved {
        set_style_prop(vm, target, prop, &orig);
    }
    props.retain(|p| p != "font");
    for &lh in FONT_LONGHANDS {
        if !props.iter().any(|p| p == lh) {
            props.push(lh.to_owned());
        }
    }
}

pub(super) fn target_allows_keyword_size(vm: &mut Vm, target_val: JsValue) -> bool {
    read_computed_prop(vm, target_val, "interpolate-size")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("allow-keywords"))
}

fn read_computed_prop(vm: &mut Vm, target_val: JsValue, prop: &str) -> Option<String> {
    let global_val = vm
        .get_global("globalThis")
        .unwrap_or_else(JsValue::undefined);
    let gcs_fn = global_val
        .as_handle()
        .and_then(|g| get_prop(vm, g, "getComputedStyle").ok())
        .or_else(|| vm.get_global("getComputedStyle"))?;
    if !is_callable(vm, gcs_fn) {
        return None;
    }
    let gcs_obj = vm
        .call_value(gcs_fn, global_val, &[target_val])
        .ok()
        .and_then(|v| v.as_handle())?;
    let gpv_fn = get_prop(vm, gcs_obj, "getPropertyValue").ok()?;
    if !is_callable(vm, gpv_fn) {
        return None;
    }
    let key = js_str(vm, prop).ok()?;
    let res = vm
        .call_value(gpv_fn, JsValue::from_handle(gcs_obj), &[key])
        .ok()?;
    (!res.is_nullish()).then(|| vm.format_value(res))
}

fn prop_initial_value(prop: &str) -> Option<&'static str> {
    match prop {
        "width" | "height" | "block-size" | "inline-size" | "min-width" | "min-height"
        | "min-block-size" | "min-inline-size" | "column-count" | "column-width"
        | "column-height" => Some("auto"),
        "max-width" | "max-height" | "max-block-size" | "max-inline-size" | "background-image" => {
            Some("none")
        }
        "padding" | "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            Some("0px")
        }
        _ => None,
    }
}

fn read_parent_computed_prop(vm: &mut Vm, target_val: JsValue, prop: &str) -> Option<String> {
    let th = target_val.as_handle()?;
    let parent = get_prop(vm, th, "parentElement").ok()?;
    parent.as_handle()?;
    read_computed_prop(vm, parent, prop)
}

fn kw_cache_key(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.to_ascii_lowercase().contains("var(") {
        trimmed.to_owned()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

pub(super) fn resolve_keyframe_keywords(
    vm: &mut Vm,
    target_val: JsValue,
    target: &ElementHandle,
    original_inline: &HashMap<String, String>,
    keyframes: &mut [Keyframe],
) {
    let mut pending: Vec<(String, String)> = Vec::new();
    for kf in keyframes.iter() {
        for (prop, val) in &kf.styles {
            let key = kw_cache_key(val);
            if needs_keyword_resolution(&key)
                && !pending.iter().any(|(p, v)| p == prop && v == &key)
            {
                pending.push((prop.clone(), key));
            }
        }
    }
    if pending.is_empty() {
        return;
    }
    let mut cache: HashMap<(String, String), String> = HashMap::new();
    let mut mutated: Vec<String> = Vec::new();
    for (prop, kw) in pending {
        if matches!(kw.as_str(), "initial" | "unset")
            && let Some(init) = prop_initial_value(&prop)
        {
            cache.insert((prop, kw), init.to_owned());
            continue;
        }
        if kw == "inherit"
            && prop == "column-count"
            && let Some(resolved) = read_parent_computed_prop(vm, target_val, &prop)
            && !resolved.is_empty()
        {
            cache.insert((prop, kw), resolved);
            continue;
        }
        set_style_prop(vm, target, &prop, &kw);
        if !mutated.contains(&prop) {
            mutated.push(prop.clone());
        }
        if let Some(resolved) = read_computed_prop(vm, target_val, &prop)
            && !resolved.is_empty()
        {
            cache.insert((prop, kw), resolved);
        }
    }
    for prop in mutated {
        let orig = original_inline.get(&prop).map(String::as_str).unwrap_or("");
        set_style_prop(vm, target, &prop, orig);
    }
    for kf in keyframes.iter_mut() {
        for (prop, val) in &mut kf.styles {
            let kw = kw_cache_key(val);
            if let Some(resolved) = cache.get(&(prop.clone(), kw)) {
                *val = resolved.clone();
            }
        }
    }
}

pub(super) fn apply_styles(vm: &Vm, target: &ElementHandle, styles: &[(String, String)]) {
    for (prop, value) in styles {
        set_style_prop(vm, target, prop, value);
    }
}

pub(super) fn restore_inline_styles(
    vm: &Vm,
    target: &ElementHandle,
    orig: &HashMap<String, String>,
) {
    for (prop, value) in orig {
        set_style_prop(vm, target, prop, value);
    }
}
