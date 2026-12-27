//! CSS `@keyframes` active progress evaluation and CSS transition interpolation tracking.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use crate::dom::{NodeSlot, SlabDom};
use crate::layout::Viewport;

use super::background_props::{CssFilter, DropShadowSpec};
use super::background_props_fmt::{
    format_background_position, format_filter, format_filter_with_current, format_object_position,
};
use super::border_format::{format_box_shadows, format_color_css, format_corner_radius};
pub(super) use super::border_format::{format_text_shadows, try_interp_text_shadow};
use super::cascade_decl::apply_cascaded_declaration;
use super::custom_props::CustomPropScope;
use super::keyframes::{AnimationFillMode, AnimationSpec, KeyframeMap};
use super::keyframes_interp::{
    KeyframeComposite, compose_css_value, filter_identity, format_transform_ops,
    format_transform_origin_css, interpolate_css_value_with_options, parse_filter_unclamped,
};
use super::style_map::FxHashMap;
use super::text_props::LineHeight;
use super::transitions::{
    AnimationDirection, AnimationIterationCount, TransitionBehavior, TransitionSpec,
};
use super::types::{Color, ComputedStyle, Display, InheritedFlags, Length, Visibility};
use super::units::LengthContext;

const MAX_TRANSITION_ENTRIES: usize = 4096;
const DEFAULT_COLOR: Color = Color { r: 0, g: 0, b: 0, a: 255 };

const TRANSITIONABLE_PROPS: &[&str] = &[
    "opacity", "color", "background-color", "background-position", "background-position-x",
    "background-position-y", "object-position", "width", "height", "min-width", "min-height",
    "max-width", "max-height", "block-size", "inline-size", "min-block-size", "min-inline-size",
    "max-block-size", "max-inline-size", "top", "right", "bottom", "left", "margin-top",
    "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right",
    "padding-bottom", "padding-left", "padding-inline-start", "padding-inline-end",
    "padding-block-start", "padding-block-end", "row-gap", "column-gap", "border-top-width",
    "border-right-width", "border-bottom-width", "border-left-width", "border-top-color",
    "border-right-color", "border-bottom-color", "border-left-color", "border-top-left-radius",
    "border-top-right-radius", "border-bottom-right-radius", "border-bottom-left-radius",
    "outline-width", "outline-color", "outline-offset", "font-size", "font-weight",
    "font-stretch", "font-style", "font-variant", "font-family", "line-height",
    "letter-spacing", "word-spacing", "text-indent", "text-decoration-line",
    "text-decoration-style", "text-decoration-thickness", "z-index", "transform",
    "transform-origin", "filter", "backdrop-filter", "box-shadow", "text-shadow",
    "visibility", "display",
];

struct PrevStyleEntry {
    generation: u32,
    style: ComputedStyle,
    custom_props: FxHashMap<String, String>,
}

#[derive(Default)]
struct TransitionCache {
    entries: FxHashMap<(usize, u32), PrevStyleEntry>,
    order: VecDeque<(usize, u32)>,
}

thread_local! {
    static IN_FULL_CASCADE: Cell<bool> = const { Cell::new(false) };
    static TRANSITION_CACHE: RefCell<TransitionCache> = RefCell::new(TransitionCache::default());
    static CURRENT_PARENT_STYLE: RefCell<Option<ComputedStyle>> = const { RefCell::new(None) };
}

pub(super) fn set_current_parent_style(parent: Option<&ComputedStyle>) {
    CURRENT_PARENT_STYLE.with(|cell| {
        *cell.borrow_mut() = parent.cloned();
    });
}

/// RAII guard marking execution inside a full-DOM `walk_cascade`.
pub(super) struct FullCascadeGuard(bool);

impl FullCascadeGuard {
    /// Enter full-DOM cascade mode, suppressing per-element transition tracking.
    pub(super) fn enter() -> Self {
        let prev = IN_FULL_CASCADE.with(|c| c.replace(true));
        Self(prev)
    }
}

impl Drop for FullCascadeGuard {
    fn drop(&mut self) {
        IN_FULL_CASCADE.with(|c| c.set(self.0));
    }
}

pub(super) fn in_full_cascade() -> bool {
    IN_FULL_CASCADE.with(Cell::get)
}

/// Evaluate active CSS `@keyframes` on `style`, including negative `animation-delay`,
/// easing functions, direction, iterations, fill modes, and forwards-fill compatibility.
pub(super) fn apply_active_keyframes(
    style: &mut ComputedStyle,
    keyframes: &KeyframeMap,
    props: Option<&CustomPropScope>,
    elapsed_ms: Option<f64>,
    vp: Viewport,
) {
    let Some(spec) = style.animation.as_deref().cloned() else {
        return;
    };
    if keyframes.is_empty() {
        return;
    }
    let Some(name) = spec.name.as_deref() else {
        return;
    };
    let Some(stops) = keyframes.get(name) else {
        return;
    };
    if stops.is_empty() {
        return;
    }
    let mut flags = InheritedFlags {
        lengths: LengthContext {
            font_size: style.font_size,
            root_font_size: style.root_font_size,
            viewport_width: vp.width,
            viewport_height: vp.height,
        },
        ..InheritedFlags::default()
    };

    // Preserve static forwards-fill snapshot behavior when no clock is set and delay >= 0.
    if elapsed_ms.is_none() && spec.delay_ms >= 0.0 {
        if spec.fills_forwards() {
            apply_final_keyframe_direct(style, &mut flags, stops, props);
            return;
        }
        if spec.delay_ms > 0.0 || spec.duration_ms <= 0.0 {
            return;
        }
    }

    let elapsed = elapsed_ms.unwrap_or(0.0);
    let Some(progress) = compute_animation_progress(&spec, elapsed) else {
        return;
    };
    let base = style.clone();
    let prop_names = collect_animated_props(stops);
    for prop in prop_names {
        let kf_stops = build_prop_stops(&base, flags, stops, &prop, props);
        if kf_stops.is_empty() {
            continue;
        }
        let val = eval_prop_stops(&kf_stops, &prop, progress, base.interpolate_size_allow_keywords);
        if prop.starts_with("--") {
            set_computed_custom_prop(style, &prop, val);
        } else if val.starts_with("calc-size(") {
            set_computed_custom_prop(style, logical_to_physical_sizing(style, &prop), val);
        } else {
            apply_cascaded_declaration(style, &mut flags, &prop, &val);
        }
    }
}

fn logical_to_physical_sizing<'a>(style: &ComputedStyle, prop: &'a str) -> &'a str {
    let vertical = style.writing_mode.is_vertical();
    match prop {
        "inline-size" => if vertical { "height" } else { "width" },
        "block-size" => if vertical { "width" } else { "height" },
        "min-inline-size" => if vertical { "min-height" } else { "min-width" },
        "min-block-size" => if vertical { "min-width" } else { "min-height" },
        "max-inline-size" => if vertical { "max-height" } else { "max-width" },
        "max-block-size" => if vertical { "max-width" } else { "max-height" },
        other => other,
    }
}

fn set_computed_custom_prop(style: &mut ComputedStyle, prop: &str, value: String) {
    style.computed_colors.get_or_insert_with(Default::default).insert(prop.to_owned(), value);
}

fn apply_final_keyframe_direct(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    stops: &[super::keyframes::KeyframeStop],
    props: Option<&CustomPropScope>,
) {
    for decl in stops.iter().filter(|s| s.offset >= 1.0 - f32::EPSILON).flat_map(|s| &s.declarations) {
        let resolved = if decl.has_var {
            super::custom_props::resolve_var_references(&decl.value, props)
        } else {
            Some(decl.value.to_string())
        };
        let Some(val) = resolved else { continue };
        if decl.property.starts_with("--") {
            set_computed_custom_prop(style, &decl.property, val);
        } else {
            apply_cascaded_declaration(style, flags, &decl.property, &val);
        }
    }
}

fn compute_animation_progress(spec: &AnimationSpec, elapsed_ms: f64) -> Option<f32> {
    let duration_ms = f64::from(spec.duration_ms.max(0.0));
    let delay_ms = f64::from(spec.delay_ms);
    let iterations = match spec.iteration_count {
        AnimationIterationCount::Infinite => f64::INFINITY,
        AnimationIterationCount::Finite(n) => f64::from(n.max(0.0)),
    };
    let active_dur = duration_ms * iterations;
    if elapsed_ms < delay_ms {
        if !matches!(
            spec.fill_mode,
            AnimationFillMode::Backwards | AnimationFillMode::Both
        ) {
            return None;
        }
        let rev = matches!(
            spec.direction,
            AnimationDirection::Reverse | AnimationDirection::AlternateReverse
        );
        let directed = if rev { 1.0 } else { 0.0 };
        return Some(spec.timing_function.eval(directed));
    }
    if active_dur.is_finite() && elapsed_ms >= delay_ms + active_dur {
        if !spec.fills_forwards() {
            return None;
        }
        let (iter, raw) = if iterations == 0.0 {
            (0.0, 0.0)
        } else if iterations.fract() == 0.0 {
            ((iterations - 1.0).max(0.0), 1.0)
        } else {
            (iterations.floor(), iterations.fract())
        };
        let directed = apply_direction(raw, iter, spec.direction);
        return Some(spec.timing_function.eval(directed as f32));
    }
    let local = (elapsed_ms - delay_ms).max(0.0);
    let overall = if duration_ms <= 0.0 {
        1.0
    } else {
        local / duration_ms
    };
    let iter = overall.floor();
    let raw = (overall - iter).clamp(0.0, 1.0);
    let directed = apply_direction(raw, iter, spec.direction);
    Some(spec.timing_function.eval(directed as f32))
}

fn apply_direction(raw: f64, iter: f64, direction: AnimationDirection) -> f64 {
    let odd = (iter as i64).rem_euclid(2) == 1;
    let rev = match direction {
        AnimationDirection::Normal => false,
        AnimationDirection::Reverse => true,
        AnimationDirection::Alternate => odd,
        AnimationDirection::AlternateReverse => !odd,
    };
    if rev { 1.0 - raw } else { raw }
}

const FONT_LONGHANDS: &[&str] = &[
    "font-style", "font-weight", "font-variant", "font-stretch",
    "font-size", "line-height", "font-family",
];

fn collect_animated_props(stops: &[super::keyframes::KeyframeStop]) -> Vec<String> {
    let mut props = Vec::new();
    for decl in stops.iter().flat_map(|s| &s.declarations) {
        let p = decl.property.as_ref();
        if matches!(p, "animation-composition" | "animation-timing-function") {
            continue;
        }
        let items: &[&str] = if p == "font" { FONT_LONGHANDS } else { &[p] };
        for &item in items {
            if !props.iter().any(|existing: &String| existing == item) {
                props.push(item.to_owned());
            }
        }
    }
    props
}

fn build_prop_stops(
    base: &ComputedStyle,
    flags: InheritedFlags,
    stops: &[super::keyframes::KeyframeStop],
    prop: &str,
    custom_props: Option<&CustomPropScope>,
) -> Vec<(f32, String)> {
    let base_val = if prop.starts_with("--") {
        custom_props
            .and_then(|cp| cp.get(prop))
            .map(str::to_owned)
            .or_else(|| {
                base.computed_colors
                    .as_deref()
                    .and_then(|m| m.get(prop).cloned())
            })
            .unwrap_or_default()
    } else {
        extract_computed_prop(base, prop).unwrap_or_default()
    };
    let mut out = Vec::new();
    for stop in stops {
        let mut comp = KeyframeComposite::Replace;
        let mut found: Option<(&str, String)> = None;
        for decl in &stop.declarations {
            let dp = decl.property.as_ref();
            if dp == "animation-composition" {
                if let Some(c) = KeyframeComposite::parse(&decl.value) {
                    comp = c;
                }
            } else if dp == prop || (dp == "font" && FONT_LONGHANDS.contains(&prop)) {
                let raw = if decl.has_var {
                    super::custom_props::resolve_var_references(&decl.value, custom_props)
                } else {
                    Some(decl.value.to_string())
                };
                if let Some(v) = raw {
                    found = Some((if dp == "font" { "font" } else { prop }, v));
                }
            }
        }
        if let Some((src_prop, raw)) = found {
            let resolved = resolve_kf_value(base, flags, prop, src_prop, &raw);
            let composed = compose_css_value(prop, &base_val, &resolved, comp);
            out.push((stop.offset, composed));
        }
    }
    if out.is_empty() {
        return out;
    }
    if out.first().is_some_and(|s| s.0 > f32::EPSILON) {
        out.insert(0, (0.0, base_val.clone()));
    }
    if out.last().is_some_and(|s| s.0 < 1.0 - f32::EPSILON) {
        out.push((1.0, base_val));
    }
    out
}

fn resolve_kf_value(
    base: &ComputedStyle,
    flags: InheritedFlags,
    prop: &str,
    src_prop: &str,
    raw: &str,
) -> String {
    if prop.starts_with("--") {
        return raw.trim().to_owned();
    }
    let lower = raw.trim().to_ascii_lowercase();
    if (lower == "inherit" || (lower == "unset" && prop == "text-shadow"))
        && let Some(val) = CURRENT_PARENT_STYLE
            .with(|cell| cell.borrow().as_ref().and_then(|p| extract_computed_prop(p, prop)))
    {
        return val;
    }
    if matches!(lower.as_str(), "initial" | "unset")
        && let Some(init) = initial_kw_value(prop)
    {
        return init.to_owned();
    }
    if is_sizing_prop(prop)
        && matches!(
            lower.as_str(),
            "auto" | "none" | "min-content" | "max-content" | "fit-content" | "stretch"
        )
    {
        return lower;
    }
    if matches!(prop, "row-gap" | "column-gap") && lower == "normal" {
        return "normal".to_owned();
    }
    if preserves_raw_list_syntax(prop)
        && !matches!(
            lower.as_str(),
            "currentcolor" | "initial" | "inherit" | "unset"
        )
        && !lower.contains("currentcolor")
    {
        return raw.to_owned();
    }
    let mut tmp = base.clone();
    let mut f = flags;
    apply_cascaded_declaration(&mut tmp, &mut f, src_prop, raw);
    extract_computed_prop(&tmp, prop).unwrap_or_else(|| raw.to_owned())
}

fn initial_kw_value(prop: &str) -> Option<&'static str> {
    match prop {
        "row-gap" | "column-gap" => Some("normal"),
        "text-shadow" => Some("none"),
        "width" | "height" | "block-size" | "inline-size"
        | "min-width" | "min-height" | "min-block-size" | "min-inline-size" => Some("auto"),
        "max-width" | "max-height" | "max-block-size" | "max-inline-size" => Some("none"),
        "background-position-x" | "background-position-y" => Some("0%"),
        _ => None,
    }
}

fn is_sizing_prop(prop: &str) -> bool {
    matches!(
        prop,
        "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height"
            | "block-size" | "inline-size" | "min-block-size" | "min-inline-size"
            | "max-block-size" | "max-inline-size"
    )
}

fn preserves_raw_list_syntax(prop: &str) -> bool {
    matches!(
        prop,
        "transform" | "transform-origin" | "filter" | "backdrop-filter"
            | "box-shadow" | "text-shadow" | "background-position"
            | "background-position-x" | "background-position-y" | "object-position"
    )
}

fn eval_prop_stops(stops: &[(f32, String)], prop: &str, progress: f32, allow_keywords: bool) -> String {
    if stops.len() == 1 {
        return stops[0].1.clone();
    }
    let idx = if progress < stops[0].0 {
        0
    } else if progress > stops[stops.len() - 1].0 {
        stops.len() - 2
    } else {
        stops
            .windows(2)
            .position(|w| progress >= w[0].0 && progress <= w[1].0)
            .unwrap_or(stops.len() - 2)
    };
    let (a, b) = (&stops[idx], &stops[idx + 1]);
    let span = b.0 - a.0;
    let seg_t = if span.abs() < 1e-6 {
        1.0
    } else {
        (progress - a.0) / span
    };
    interpolate_css_value_with_options(prop, &a.1, &b.1, seg_t, allow_keywords)
}

/// Track previous computed style per element and interpolate changed properties
/// matching `style.transitions` at `elapsed = 0ms` (supporting negative `transition-delay`).
pub(super) fn apply_css_transitions(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &mut ComputedStyle,
    flags: InheritedFlags,
) {
    if in_full_cascade() || !slot.is_real_element() {
        return;
    }
    let key = (dom as *const SlabDom as usize, slot.slot_index);
    let prev = TRANSITION_CACHE.with(|c| {
        c.borrow().entries.get(&key)
            .filter(|e| e.generation == slot.generation)
            .map(|e| (e.style.clone(), e.custom_props.clone()))
    });
    let next = style.clone();
    let next_custom = extract_inline_custom_props(slot);
    if let Some((ref prev_style, ref prev_custom)) = prev && !next.transitions.is_empty() {
        apply_matching_transitions(prev_style, &next, prev_custom, &next_custom, style, flags);
    }
    store_prev_style(key, slot.generation, next, next_custom);
}

fn extract_inline_custom_props(slot: &NodeSlot) -> FxHashMap<String, String> {
    let mut map = FxHashMap::default();
    let Some(style_attr) = slot.attr("style") else { return map };
    for part in style_attr.split(';') {
        if let Some((k, v)) = part.trim().split_once(':') {
            let (key, val) = (k.trim(), v.trim());
            if key.starts_with("--") && !val.is_empty() {
                map.insert(key.to_owned(), val.to_owned());
            }
        }
    }
    map
}

fn store_prev_style(
    key: (usize, u32), generation: u32, style: ComputedStyle, custom_props: FxHashMap<String, String>,
) {
    TRANSITION_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if !cache.entries.contains_key(&key) {
            while cache.order.len() >= MAX_TRANSITION_ENTRIES {
                if let Some(old) = cache.order.pop_front() { cache.entries.remove(&old); }
            }
            cache.order.push_back(key);
        }
        cache.entries.insert(key, PrevStyleEntry { generation, style, custom_props });
    });
}

fn apply_matching_transitions(
    prev: &ComputedStyle, next: &ComputedStyle,
    prev_custom: &FxHashMap<String, String>, next_custom: &FxHashMap<String, String>,
    out: &mut ComputedStyle, mut flags: InheritedFlags,
) {
    for spec in &next.transitions {
        if spec.property.eq_ignore_ascii_case("none")
            || spec.duration_ms <= 0.0 || spec.duration_ms + spec.delay_ms <= 0.0
        {
            continue;
        }
        let eased = transition_initial_progress(spec);
        if spec.property.eq_ignore_ascii_case("all") {
            for &prop in TRANSITIONABLE_PROPS {
                apply_single_transition(prev, next, prev_custom, next_custom, out, &mut flags, spec, prop, eased);
            }
        } else {
            apply_single_transition(prev, next, prev_custom, next_custom, out, &mut flags, spec, spec.property.as_str(), eased);
        }
    }
}

fn transition_initial_progress(spec: &TransitionSpec) -> f32 {
    if spec.delay_ms > 0.0 { return spec.timing_function.eval(0.0); }
    spec.timing_function.eval(((-spec.delay_ms) / spec.duration_ms).clamp(0.0, 1.0))
}

#[allow(clippy::too_many_arguments)]
fn apply_single_transition(
    prev: &ComputedStyle, next: &ComputedStyle,
    prev_custom: &FxHashMap<String, String>, next_custom: &FxHashMap<String, String>,
    out: &mut ComputedStyle, flags: &mut InheritedFlags, spec: &TransitionSpec, prop: &str, eased: f32,
) {
    if prop.starts_with("--") {
        let (Some(from_val), Some(to_val)) = (prev_custom.get(prop), next_custom.get(prop)) else { return };
        if from_val != to_val {
            set_computed_custom_prop(out, prop, interpolate_css_value_with_options(prop, from_val, to_val, eased, next.interpolate_size_allow_keywords));
        }
        return;
    }
    if is_discrete_prop(prop) && spec.behavior == TransitionBehavior::Normal { return; }
    let (Some(from_val), Some(to_val)) = (extract_computed_prop(prev, prop), extract_computed_prop(next, prop)) else { return };
    if from_val == to_val { return; }
    if spec.behavior == TransitionBehavior::Normal && is_non_interpolable_keyword_transition(prop, &from_val, &to_val, next.interpolate_size_allow_keywords) {
        return;
    }
    let val = interpolate_css_value_with_options(prop, &from_val, &to_val, eased, next.interpolate_size_allow_keywords);
    if val.starts_with("calc-size(") {
        set_computed_custom_prop(out, logical_to_physical_sizing(out, prop), val);
    } else {
        apply_cascaded_declaration(out, flags, prop, &val);
    }
}

fn is_non_interpolable_keyword_transition(prop: &str, from_val: &str, to_val: &str, allow_kw: bool) -> bool {
    if matches!(prop, "row-gap" | "column-gap") && (from_val == "normal" || to_val == "normal") {
        return true;
    }
    if prop == "text-decoration-thickness"
        && (matches!(from_val, "auto" | "from-font") || matches!(to_val, "auto" | "from-font"))
    {
        return true;
    }
    let is_kw = |v: &str| {
        if allow_kw {
            v == "none"
        } else {
            matches!(v, "auto" | "none" | "min-content" | "max-content" | "fit-content" | "stretch")
        }
    };
    is_sizing_prop(prop) && (is_kw(from_val) || is_kw(to_val))
}

fn is_discrete_prop(prop: &str) -> bool {
    matches!(prop, "display" | "visibility" | "text-decoration-line" | "text-decoration-style")
}

/// Serialize a single `ComputedStyle` property to canonical CSS text for interpolation.
pub(super) fn extract_computed_prop(s: &ComputedStyle, prop: &str) -> Option<String> {
    let cur = s.color.unwrap_or(DEFAULT_COLOR);
    let out = match prop {
        "opacity" => fmt_num(s.opacity),
        "color" => format_color_css(cur),
        "background-color" => format_color_css(s.background.unwrap_or(Color { r: 0, g: 0, b: 0, a: 0 })),
        "width" => fmt_len(s.width),
        "height" => fmt_len(s.height),
        "min-width" => fmt_len(s.min_width),
        "min-height" => fmt_len(s.min_height),
        "max-width" => fmt_max_len(s.max_width),
        "max-height" => fmt_max_len(s.max_height),
        "top" => fmt_len(s.top),
        "right" => fmt_len(s.right),
        "bottom" => fmt_len(s.bottom),
        "left" => fmt_len(s.left),
        "margin-top" => fmt_px(s.margin.top),
        "margin-right" => fmt_px(s.margin.right),
        "margin-bottom" => fmt_px(s.margin.bottom),
        "margin-left" => fmt_px(s.margin.left),
        "padding-top" => fmt_px(s.padding.top),
        "padding-right" => fmt_px(s.padding.right),
        "padding-bottom" => fmt_px(s.padding.bottom),
        "padding-left" => fmt_px(s.padding.left),
        "padding-inline-start" | "padding-inline-end" | "padding-block-start" | "padding-block-end" => {
            fmt_px(logical_padding(s, prop))
        }
        "block-size" => fmt_len(if s.writing_mode.is_vertical() { s.width } else { s.height }),
        "inline-size" => fmt_len(if s.writing_mode.is_vertical() { s.height } else { s.width }),
        "min-block-size" => fmt_len(if s.writing_mode.is_vertical() { s.min_width } else { s.min_height }),
        "min-inline-size" => fmt_len(if s.writing_mode.is_vertical() { s.min_height } else { s.min_width }),
        "max-block-size" => fmt_max_len(if s.writing_mode.is_vertical() { s.max_width } else { s.max_height }),
        "max-inline-size" => fmt_max_len(if s.writing_mode.is_vertical() { s.max_height } else { s.max_width }),
        "row-gap" => if s.row_gap_is_normal { "normal".to_owned() } else { fmt_px(s.row_gap) },
        "column-gap" => if s.column_gap_is_normal { "normal".to_owned() } else { fmt_px(s.column_gap) },
        "border-top-width" => fmt_px(s.border_sides.top.width),
        "border-right-width" => fmt_px(s.border_sides.right.width),
        "border-bottom-width" => fmt_px(s.border_sides.bottom.width),
        "border-left-width" => fmt_px(s.border_sides.left.width),
        "border-top-color" => format_color_css(s.border_sides.top.color.unwrap_or(cur)),
        "border-right-color" => format_color_css(s.border_sides.right.color.unwrap_or(cur)),
        "border-bottom-color" => format_color_css(s.border_sides.bottom.color.unwrap_or(cur)),
        "border-left-color" => format_color_css(s.border_sides.left.color.unwrap_or(cur)),
        "border-top-left-radius" => format_corner_radius(s.border_radii.top_left),
        "border-top-right-radius" => format_corner_radius(s.border_radii.top_right),
        "border-bottom-right-radius" => format_corner_radius(s.border_radii.bottom_right),
        "border-bottom-left-radius" => format_corner_radius(s.border_radii.bottom_left),
        "outline-width" => fmt_px(s.outline.width),
        "outline-color" => format_color_css(s.outline.color.unwrap_or(cur)),
        "outline-offset" => fmt_px(s.outline.offset),
        "font-size" => fmt_px(s.font_size),
        "font-weight" => s.font_weight.to_string(),
        "font-stretch" => format!("{}%", fmt_num(s.font_stretch)),
        "font-style" => if s.font_italic { "italic" } else { "normal" }.to_owned(),
        "font-variant" => s.font_variant.as_str().to_owned(),
        "font-family" => s.font_family.clone().unwrap_or_default(),
        "line-height" => fmt_line_height(s.line_height, s.font_size),
        "letter-spacing" => fmt_px(s.letter_spacing),
        "word-spacing" => fmt_px(s.word_spacing),
        "text-indent" => fmt_len(s.text_indent),
        "text-decoration-line" => s.text_decoration.line.to_css_string(),
        "text-decoration-style" => s.text_decoration.style.as_str().to_owned(),
        "text-decoration-thickness" => s.text_decoration.thickness.map_or_else(|| "auto".to_owned(), fmt_px),
        "z-index" => s.z_index.map_or_else(|| "auto".to_owned(), |z| z.to_string()),
        "transform" => format_transform_ops(&s.transform_ops),
        "transform-origin" => format_transform_origin_css(s.transform_origin),
        "filter" => format_filter_with_current(&s.filters, Some(cur)),
        "backdrop-filter" => format_filter_with_current(&s.backdrop_filters, Some(cur)),
        "box-shadow" => format_box_shadows(&s.box_shadows),
        "text-shadow" => format_text_shadows(&s.text_shadows, cur),
        "background-position" => s.background_layers.first()
            .map_or_else(|| "0% 0%".to_owned(), |l| format_background_position(&[l.position])),
        "background-position-x" => extract_bg_pos_axis(s, true),
        "background-position-y" => extract_bg_pos_axis(s, false),
        "object-position" => format_object_position(s.object_position),
        "visibility" => if matches!(s.visibility, Visibility::Visible) { "visible" } else { "hidden" }.to_owned(),
        "display" => fmt_display(s.display).to_owned(),
        _ => return None,
    };
    Some(out)
}

fn fmt_num(v: f32) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-6 { 0.0 } else { v });
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" { "0" } else { t }.to_owned()
}

fn extract_bg_pos_axis(s: &ComputedStyle, is_x: bool) -> String {
    if s.background_layers.is_empty() {
        return "0%".to_owned();
    }
    s.background_layers
        .iter()
        .map(|l| fmt_len(if is_x { l.position.x } else { l.position.y }))
        .collect::<Vec<_>>()
        .join(", ")
}

fn logical_padding(s: &ComputedStyle, prop: &str) -> f32 {
    let vertical = s.writing_mode.is_vertical();
    let rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = if vertical { if s.writing_mode.is_block_rtl() { 1 } else { 3 } } else { 0 };
    let is = match (vertical, s.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2,
        (true, false) => 0,
        (false, true) => 1,
        (false, false) => 3,
    };
    let idx = match prop {
        "padding-block-start" => bs,
        "padding-block-end" => (bs + 2) % 4,
        "padding-inline-start" => is,
        _ => (is + 2) % 4,
    };
    [s.padding.top, s.padding.right, s.padding.bottom, s.padding.left][idx]
}

fn fmt_px(px: f32) -> String {
    format!("{}px", fmt_num(px))
}

fn fmt_max_len(len: Length) -> String {
    match len {
        Length::Auto => "none".to_owned(),
        other => fmt_len(other),
    }
}

fn fmt_len(len: Length) -> String {
    match len {
        Length::Px(px) => fmt_px(px),
        Length::Percent(pct) => format!("{}%", fmt_num(pct)),
        Length::Vw(v) => format!("{}vw", fmt_num(v)),
        Length::Vh(v) => format!("{}vh", fmt_num(v)),
        Length::Vmin(v) => format!("{}vmin", fmt_num(v)),
        Length::Vmax(v) => format!("{}vmax", fmt_num(v)),
        Length::Calc { px: 0.0, pct } => format!("{}%", fmt_num(pct)),
        Length::Calc { px, pct: 0.0 } => fmt_px(px),
        Length::Calc { px, pct } => {
            let sign = if px >= 0.0 { "+" } else { "-" };
            format!("calc({}% {sign} {}px)", fmt_num(pct), fmt_num(px.abs()))
        }
        Length::Auto => "auto".to_owned(),
    }
}

fn fmt_line_height(lh: LineHeight, font_size: f32) -> String {
    match lh {
        LineHeight::Normal => "normal".to_owned(),
        LineHeight::Number(n) => fmt_px(n * font_size),
        LineHeight::Percent(p) => fmt_px(p / 100.0 * font_size),
        LineHeight::Px(px) => fmt_px(px),
    }
}

/// Accumulate two CSS filter lists component-wise using filter identity defaults.
///
/// Amounts are kept unclamped so subsequent interpolation clamps only the final value.
pub(super) fn try_accumulate_filter(base: &str, val: &str) -> Option<String> {
    use CssFilter as F;
    let (b, v) = (parse_filter_unclamped(base)?, parse_filter_unclamped(val)?);
    if b.is_empty() {
        return Some(format_filter(&v));
    }
    if v.is_empty() {
        return Some(format_filter(&b));
    }
    let max_len = b.len().max(v.len());
    let mut out = Vec::with_capacity(max_len);
    for i in 0..max_len {
        let (x, y) = match (b.get(i), v.get(i)) {
            (Some(x), Some(y)) => (x.clone(), y.clone()),
            (Some(x), None) => (x.clone(), filter_identity(x)),
            (None, Some(y)) => (filter_identity(y), y.clone()),
            (None, None) => continue,
        };
        out.push(match (x, y) {
            (F::Blur(a), F::Blur(b)) => F::Blur(a + b),
            (F::Brightness(a), F::Brightness(b)) => F::Brightness(a + b - 1.0),
            (F::Contrast(a), F::Contrast(b)) => F::Contrast(a + b - 1.0),
            (F::Opacity(a), F::Opacity(b)) => F::Opacity(a + b - 1.0),
            (F::Saturate(a), F::Saturate(b)) => F::Saturate(a + b - 1.0),
            (F::Grayscale(a), F::Grayscale(b)) => F::Grayscale(a + b),
            (F::Invert(a), F::Invert(b)) => F::Invert(a + b),
            (F::Sepia(a), F::Sepia(b)) => F::Sepia(a + b),
            (F::HueRotate(a), F::HueRotate(b)) => F::HueRotate(a + b),
            (F::DropShadow(a), F::DropShadow(b)) => F::DropShadow(DropShadowSpec {
                offset_x: a.offset_x + b.offset_x,
                offset_y: a.offset_y + b.offset_y,
                blur: (a.blur + b.blur).max(0.0),
                color: Color {
                    r: a.color.r.saturating_add(b.color.r),
                    g: a.color.g.saturating_add(b.color.g),
                    b: a.color.b.saturating_add(b.color.b),
                    a: a.color.a.saturating_add(b.color.a),
                },
            }),
            _ => return None,
        });
    }
    Some(format_filter(&out))
}

fn fmt_display(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::Flex => "flex",
        Display::Grid => "grid",
        Display::Table => "table",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::Contents => "contents",
        Display::FlowRoot => "flow-root",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::at_rules::MediaEnv;
    use crate::css::keyframes::parse_keyframes_from_stylesheet;
    use crate::css::keyframes_interp::interpolate_css_value;
    use crate::dom::parse_html_chunked;

    #[test]
    fn negative_delay_keyframes_interpolate_at_zero_elapsed() {
        let css = r#"
            @keyframes anim0 {
                from { background-color: rgb(0, 0, 0); }
                to { background-color: rgb(0, 200, 0); }
            }
        "#;
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut style = ComputedStyle::default();
        super::super::keyframes::apply_animation_declaration(&mut style, "animation-name", "anim0");
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-duration",
            "100s",
        );
        super::super::keyframes::apply_animation_declaration(&mut style, "animation-delay", "-50s");
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-timing-function",
            "linear",
        );
        apply_active_keyframes(&mut style, &kf, None, None, Viewport::default());
        assert_eq!(
            style.background,
            Some(Color {
                r: 0,
                g: 100,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn transition_with_negative_delay_interpolates_on_change() {
        let dom = parse_html_chunked(r#"<html><body><div id="t"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("t"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();

        let mut initial = ComputedStyle {
            opacity: 0.0,
            ..ComputedStyle::default()
        };
        apply_css_transitions(&dom, slot, &mut initial, flags);
        assert!((initial.opacity - 0.0).abs() < 1e-5);

        let mut changed = ComputedStyle {
            opacity: 1.0,
            transitions: vec![TransitionSpec {
                property: "opacity".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Linear,
                delay_ms: -50_000.0,
                behavior: TransitionBehavior::Normal,
            }],
            ..ComputedStyle::default()
        };
        apply_css_transitions(&dom, slot, &mut changed, flags);
        assert!((changed.opacity - 0.5).abs() < 1e-4);
    }

    #[test]
    fn accumulates_filters_and_interpolates_text_shadow() {
        assert_eq!(
            compose_css_value(
                "backdrop-filter",
                "blur(10px)",
                "blur(40px)",
                KeyframeComposite::Accumulate
            ),
            "blur(50px)"
        );
        assert_eq!(
            compose_css_value(
                "backdrop-filter",
                "brightness(0.25)",
                "brightness(0.5)",
                KeyframeComposite::Accumulate
            ),
            "brightness(-0.25)"
        );
        assert_eq!(
            compose_css_value(
                "backdrop-filter",
                "hue-rotate(45deg)",
                "hue-rotate(140deg)",
                KeyframeComposite::Accumulate
            ),
            "hue-rotate(185deg)"
        );
        assert_eq!(
            interpolate_css_value(
                "text-shadow",
                "rgb(0, 0, 0) 0px 0px 0px",
                "rgb(100, 200, 0) 20px 10px 4px",
                0.5
            ),
            "rgb(50, 100, 0) 10px 5px 2px"
        );
    }

    #[test]
    fn distinguishes_normal_gap_from_zero_px_and_resolves_inherit_keyframe() {
        let normal_style = ComputedStyle::default();
        assert_eq!(
            extract_computed_prop(&normal_style, "row-gap").as_deref(),
            Some("normal")
        );
        let zero_style = ComputedStyle {
            row_gap: 0.0,
            row_gap_is_normal: false,
            ..ComputedStyle::default()
        };
        assert_eq!(
            extract_computed_prop(&zero_style, "row-gap").as_deref(),
            Some("0px")
        );
        assert!(is_non_interpolable_keyword_transition("row-gap", "normal", "20px", false));
        assert!(!is_non_interpolable_keyword_transition("row-gap", "0px", "20px", false));

        let parent = ComputedStyle {
            height: Length::Px(200.0),
            ..ComputedStyle::default()
        };
        set_current_parent_style(Some(&parent));
        let base = ComputedStyle {
            height: Length::Px(10.0),
            ..ComputedStyle::default()
        };
        assert_eq!(
            resolve_kf_value(&base, InheritedFlags::default(), "height", "height", "inherit"),
            "200px"
        );
        set_current_parent_style(None);
    }

    #[test]
    fn sizing_initial_and_max_none_and_custom_angle_animation() {
        let style = ComputedStyle::default();
        assert_eq!(extract_computed_prop(&style, "max-width").as_deref(), Some("none"));
        assert_eq!(extract_computed_prop(&style, "max-block-size").as_deref(), Some("none"));
        assert_eq!(extract_computed_prop(&style, "max-inline-size").as_deref(), Some("none"));
        assert_eq!(initial_kw_value("min-width"), Some("auto"));
        assert_eq!(initial_kw_value("min-block-size"), Some("auto"));
        assert!(is_non_interpolable_keyword_transition("max-inline-size", "none", "100px", false));

        assert_eq!(
            interpolate_css_value(
                "--my-angle",
                "100deg",
                "calc(sign(20rem - 20px) * 180deg)",
                0.125
            ),
            "110deg"
        );
        assert_eq!(
            interpolate_css_value(
                "--my-angle",
                "calc(sign(20rem - 20px) * 100deg)",
                "calc(sign(20rem - 20px) * 180deg)",
                -1.0
            ),
            "20deg"
        );

        let css = r#"
            @keyframes ang {
                from { --my-angle: 100deg; }
                to { --my-angle: calc(sign(20rem - 20px) * 180deg); }
            }
        "#;
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut s = ComputedStyle::default();
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-name", "ang");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-duration", "100s");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-delay", "-50s");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-timing-function", "linear");
        apply_active_keyframes(&mut s, &kf, None, None, Viewport::default());
        assert_eq!(
            s.computed_colors.as_deref().and_then(|m| m.get("--my-angle")).map(String::as_str),
            Some("140deg")
        );
    }

    #[test]
    fn wave18_animation_start_calc_size_and_text_shadow() {
        // animation-name mutated with duration > 0, delay == 0, fill-mode: none applies at t=0.
        let kf = parse_keyframes_from_stylesheet(
            "@keyframes green { from, to { color: green; } }",
            &MediaEnv::default(),
        );
        let mut s = ComputedStyle {
            color: Some(Color { r: 255, g: 0, b: 0, a: 255 }),
            ..ComputedStyle::default()
        };
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-duration", "1s");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-name", "green");
        apply_active_keyframes(&mut s, &kf, None, None, Viewport::default());
        assert_eq!(s.color, Some(Color { r: 0, g: 128, b: 0, a: 255 }));

        // calc-size() from CSS animation on logical sizing stores under physical key.
        let kf2 = parse_keyframes_from_stylesheet(
            "@keyframes grow { from { max-block-size: 100px; } to { max-block-size: fit-content; } }",
            &MediaEnv::default(),
        );
        let mut s2 = ComputedStyle {
            interpolate_size_allow_keywords: true,
            ..ComputedStyle::default()
        };
        super::super::keyframes::apply_animation_declaration(&mut s2, "animation-name", "grow");
        super::super::keyframes::apply_animation_declaration(&mut s2, "animation-duration", "100s");
        super::super::keyframes::apply_animation_declaration(&mut s2, "animation-delay", "-30s");
        super::super::keyframes::apply_animation_declaration(&mut s2, "animation-timing-function", "linear");
        apply_active_keyframes(&mut s2, &kf2, None, None, Viewport::default());
        assert_eq!(
            s2.computed_colors.as_deref().and_then(|m| m.get("max-height")).map(String::as_str),
            Some("calc-size(fit-content, 70px + size * 0.3)")
        );

        // text-shadow: none to shadow at t=0 pads to transparent zero shadow.
        assert_eq!(
            interpolate_css_value("text-shadow", "none", "green 20px 20px 20px", 0.0),
            "rgba(0, 0, 0, 0) 0px 0px 0px"
        );
        // text-shadow: initial resolves to none and unset resolves to parent.
        let parent = ComputedStyle {
            text_shadows: vec![super::super::text_props::TextShadow {
                offset_x: 30.0, offset_y: 10.0, blur: 30.0,
                color: Some(Color { r: 255, g: 165, b: 0, a: 255 }),
            }],
            ..ComputedStyle::default()
        };
        set_current_parent_style(Some(&parent));
        assert_eq!(
            resolve_kf_value(&ComputedStyle::default(), InheritedFlags::default(), "text-shadow", "text-shadow", "unset"),
            "rgb(255, 165, 0) 30px 10px 30px"
        );
        assert_eq!(
            resolve_kf_value(&parent, InheritedFlags::default(), "text-shadow", "text-shadow", "initial"),
            "none"
        );
        set_current_parent_style(None);
    }
}
