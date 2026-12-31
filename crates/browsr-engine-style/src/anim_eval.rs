//! CSS `@keyframes` active progress evaluation and CSS transition interpolation tracking.

use super::anim_eval_props::{
    extract_computed_prop, initial_kw_value, is_sizing_prop, logical_to_physical_prop,
};
pub(super) use super::border_format::try_interp_text_shadow;
use super::cascade_decl::{CascadeOrigins, apply_cascaded_declaration, apply_with_vars};
use super::custom_props::CustomPropScope;
use super::effect_timing::EffectTiming;
use super::expand::WideKeyword;
use super::keyframes::{AnimationSpec, KeyframeStop};
use super::keyframes_interp::{
    KeyframeComposite, compose_css_value, interpolate_css_value_with_options,
};
use super::keyframes_interp_ext::{clip_path_is_discrete, filters_are_discrete};
use super::parser::parse_declaration_list;
use super::transition_pass::KeyframeSource;
use super::transitions::{AnimationPlayState, TimingFunction};
use super::types::{ComputedStyle, InheritedFlags};
use super::units::LengthContext;

use crate::geom::Viewport;
use std::cell::Cell;

thread_local! {
    static IN_FULL_CASCADE: Cell<bool> = const { Cell::new(false) };
    static READ_ONLY_TRANSITIONS: Cell<bool> = const { Cell::new(false) };
}

/// RAII guard preventing new transitions and changes of the kept styles
/// while still applying already-active transition overrides during read-only passes.
pub struct ReadOnlyTransitionsGuard(bool);

impl ReadOnlyTransitionsGuard {
    /// Enter read-only transition mode, suppressing writes to the animation record of the document.
    pub fn enter() -> Self {
        let prev = READ_ONLY_TRANSITIONS.with(|c| c.replace(true));
        Self(prev)
    }
}

impl Drop for ReadOnlyTransitionsGuard {
    fn drop(&mut self) {
        READ_ONLY_TRANSITIONS.with(|c| c.set(self.0));
    }
}

pub(super) fn read_only_transitions() -> bool {
    READ_ONLY_TRANSITIONS.with(Cell::get)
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

/// Give `style` the values of the `@keyframes` animation `spec` at `elapsed_ms`.
///
/// Without a time, a page is a still picture: an animation that keeps its last value shows it.
/// Returns `true` when the animation has an effect.
pub(super) fn apply_keyframe_layer(
    style: &mut ComputedStyle,
    spec: &AnimationSpec,
    source: KeyframeSource<'_>,
    elapsed_ms: Option<f64>,
    is_important: &dyn Fn(&str) -> bool,
) -> bool {
    let Some(stops) = spec
        .name
        .as_deref()
        .and_then(|name| source.keyframes.get(name))
        .filter(|stops| !stops.is_empty())
    else {
        return false;
    };
    let props = source.props;
    let mut flags = flags_for(style, source.viewport);
    if elapsed_ms.is_none() && spec.delay_ms >= 0.0 {
        if spec.fills_forwards() && spec.play_state != AnimationPlayState::Paused {
            apply_final_keyframe_direct(style, &mut flags, stops, props);
            return true;
        }
        if spec.delay_ms > 0.0 || spec.duration_ms <= 0.0 {
            return false;
        }
    }
    let elapsed = elapsed_ms.unwrap_or(0.0);
    let Some(progress) = EffectTiming::of_spec(spec).progress_at(elapsed, false) else {
        return false;
    };
    apply_stops(
        style,
        stops,
        progress,
        spec.timing_function,
        source,
        is_important,
    );
    true
}

/// Give `style` the values that `stops` have at `progress`.
///
/// `easing` is for the keyframes without their own easing.
pub(super) fn apply_stops(
    style: &mut ComputedStyle,
    stops: &[KeyframeStop],
    progress: f64,
    easing: TimingFunction,
    source: KeyframeSource<'_>,
    is_important: &dyn Fn(&str) -> bool,
) {
    let mut flags = flags_for(style, source.viewport);
    let base = style.clone();
    for prop in collect_animated_props(&base, stops) {
        if is_important(&prop) {
            continue;
        }
        let kf_stops = build_prop_stops(&base, flags, stops, &prop, source);
        if kf_stops.is_empty() {
            continue;
        }
        let val = eval_prop_stops(
            &kf_stops,
            &prop,
            progress as f32,
            easing,
            base.interpolate_size_allow_keywords,
        );
        store_anim_value(style, &mut flags, &prop, val);
    }
}

fn flags_for(style: &ComputedStyle, vp: Viewport) -> InheritedFlags {
    InheritedFlags {
        lengths: LengthContext {
            font_size: style.font_size,
            root_font_size: style.root_font_size,
            viewport_width: vp.width,
            viewport_height: vp.height,
        },
        ..InheritedFlags::default()
    }
}

fn store_anim_value(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    prop: &str,
    val: String,
) {
    if prop.starts_with("--") {
        set_computed_custom_prop(style, prop, val);
    } else if val.starts_with("calc-size(") {
        set_calc_size_prop(style, prop, val);
    } else {
        apply_anim_declaration(style, flags, prop, &val);
    }
}

fn logical_pair_sides(prop: &str) -> Option<(&'static str, &'static str)> {
    match prop {
        "padding-inline" => Some(("padding-inline-start", "padding-inline-end")),
        "padding-block" => Some(("padding-block-start", "padding-block-end")),
        "margin-inline" => Some(("margin-inline-start", "margin-inline-end")),
        "margin-block" => Some(("margin-block-start", "margin-block-end")),
        "inset-inline" => Some(("inset-inline-start", "inset-inline-end")),
        "inset-block" => Some(("inset-block-start", "inset-block-end")),
        _ => None,
    }
}

fn apply_anim_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    prop: &str,
    val: &str,
) {
    if let Some((start_p, end_p)) = logical_pair_sides(prop) {
        let mut parts = val.split_ascii_whitespace();
        let Some(first) = parts.next() else {
            return;
        };
        let second = parts.next().unwrap_or(first);
        let p0 = logical_to_physical_prop(style, start_p);
        let p1 = logical_to_physical_prop(style, end_p);
        apply_cascaded_declaration(style, flags, p0, first);
        apply_cascaded_declaration(style, flags, p1, second);
    } else {
        let phys = logical_to_physical_prop(style, prop);
        apply_cascaded_declaration(style, flags, phys, val);
    }
}

pub(super) fn set_computed_custom_prop(style: &mut ComputedStyle, prop: &str, value: String) {
    style
        .computed_colors
        .get_or_insert_with(Default::default)
        .insert(prop.to_owned(), value);
}

pub(super) use super::anim_eval_props::set_calc_size_prop;

fn apply_final_keyframe_direct(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    stops: &[KeyframeStop],
    props: Option<&CustomPropScope>,
) {
    for decl in stops
        .iter()
        .filter(|s| s.offset >= 1.0 - f32::EPSILON)
        .flat_map(|s| &s.declarations)
    {
        let resolved = if decl.has_var {
            super::custom_props::resolve_var_references(&decl.value, props)
        } else {
            Some(decl.value.to_string())
        };
        let Some(val) = resolved else { continue };
        if decl.property.starts_with("--") {
            set_computed_custom_prop(style, &decl.property, val);
        } else {
            apply_anim_declaration(style, flags, &decl.property, &val);
        }
    }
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

fn collect_animated_props(base: &ComputedStyle, stops: &[KeyframeStop]) -> Vec<String> {
    let mut props = Vec::new();
    for decl in stops.iter().flat_map(|s| &s.declarations) {
        let p = decl.property.as_ref();
        if matches!(p, "animation-composition" | "animation-timing-function") {
            continue;
        }
        let items: &[&str] = if p == "font" { FONT_LONGHANDS } else { &[p] };
        for item in items
            .iter()
            .map(|item| logical_to_physical_prop(base, item))
        {
            if !props.iter().any(|existing: &String| existing == item) {
                props.push(item.to_owned());
            }
        }
    }
    props
}

/// Value of one property in a keyframe.
struct PropStop {
    offset: f32,
    value: String,
    /// Easing up to the next keyframe, when the keyframe has its own.
    easing: Option<TimingFunction>,
}

fn build_prop_stops(
    base: &ComputedStyle,
    flags: InheritedFlags,
    stops: &[KeyframeStop],
    prop: &str,
    source: KeyframeSource<'_>,
) -> Vec<PropStop> {
    let custom_props = source.props;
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
        let mut easing = None;
        let mut found: Option<(&str, String)> = None;
        for decl in &stop.declarations {
            let dp = decl.property.as_ref();
            if dp == "animation-composition" {
                if let Some(c) = KeyframeComposite::parse(&decl.value) {
                    comp = c;
                }
            } else if dp == "animation-timing-function" {
                easing = TimingFunction::parse(&decl.value);
            } else if logical_to_physical_prop(base, dp) == prop
                || (dp == "font" && FONT_LONGHANDS.contains(&prop))
            {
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
            let resolved = resolve_kf_value(base, flags, prop, src_prop, &raw, source);
            let composed = compose_css_value(prop, &base_val, &resolved, comp);
            out.push(PropStop {
                offset: stop.offset,
                value: composed,
                easing,
            });
        }
    }
    if out.is_empty() {
        return out;
    }
    let base_stop = |offset, value| PropStop {
        offset,
        value,
        easing: None,
    };
    if out.first().is_some_and(|s| s.offset > f32::EPSILON) {
        out.insert(0, base_stop(0.0, base_val.clone()));
    }
    if out.last().is_some_and(|s| s.offset < 1.0 - f32::EPSILON) {
        out.push(base_stop(1.0, base_val));
    }
    out
}

fn resolve_kf_value(
    base: &ComputedStyle,
    flags: InheritedFlags,
    prop: &str,
    src_prop: &str,
    raw: &str,
    source: KeyframeSource<'_>,
) -> String {
    if prop.starts_with("--") {
        return raw.trim().to_owned();
    }
    let lower = raw.trim().to_ascii_lowercase();
    if (lower == "inherit" || (lower == "unset" && prop == "text-shadow"))
        && let Some(val) = extract_computed_prop(source.parent, prop)
    {
        return val;
    }
    if matches!(lower.as_str(), "initial" | "unset") {
        if prop == "outline-color" {
            let cur = base.color.unwrap_or(super::anim_eval_props::DEFAULT_COLOR);
            return super::border_format::format_color_css(cur);
        }
        if prop == "background-color" {
            return "rgba(0, 0, 0, 0)".to_owned();
        }
        if prop == "background-position" {
            return "0% 0%".to_owned();
        }
        if let Some(init) = initial_kw_value(prop) {
            return init.to_owned();
        }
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
        && !(matches!(prop, "filter" | "backdrop-filter") && lower.contains("drop-shadow("))
    {
        return raw.to_owned();
    }
    let mut tmp = base.clone();
    let mut f = flags;
    if WideKeyword::parse(raw.trim()).is_some() {
        let origins = CascadeOrigins {
            parent: source.parent,
            ua: source.ua,
            prev_layer: None,
        };
        for decl in parse_declaration_list(&format!("{src_prop}:{raw}")) {
            apply_with_vars(&mut tmp, &mut f, &origins, &decl, source.props, None);
        }
    } else {
        apply_anim_declaration(&mut tmp, &mut f, src_prop, raw);
    }
    extract_computed_prop(&tmp, prop).unwrap_or_else(|| raw.to_owned())
}

fn preserves_raw_list_syntax(prop: &str) -> bool {
    matches!(
        prop,
        "transform"
            | "transform-origin"
            | "perspective-origin"
            | "filter"
            | "backdrop-filter"
            | "clip-path"
            | "box-shadow"
            | "text-shadow"
            | "background-position"
            | "background-position-x"
            | "background-position-y"
            | "object-position"
    )
}

fn eval_prop_stops(
    stops: &[PropStop],
    prop: &str,
    progress: f32,
    easing: TimingFunction,
    allow_keywords: bool,
) -> String {
    let segment = stops
        .windows(2)
        .rfind(|w| progress >= w[0].offset)
        .or_else(|| stops.windows(2).next());
    let Some([a, b]) = segment else {
        return stops.first().map(|s| s.value.clone()).unwrap_or_default();
    };
    let span = b.offset - a.offset;
    let part = if span.abs() < 1e-6 {
        1.0
    } else {
        a.easing
            .unwrap_or(easing)
            .eval((progress - a.offset) / span)
    };
    if let Some((start_p, end_p)) = logical_pair_sides(prop) {
        fn split_pair(raw: &str) -> (&str, &str) {
            let mut parts = raw.split_ascii_whitespace();
            let first = parts.next().unwrap_or("");
            let second = parts.next().unwrap_or(first);
            (first, second)
        }
        let (a0, a1) = split_pair(&a.value);
        let (b0, b1) = split_pair(&b.value);
        let s = interpolate_css_value_with_options(start_p, a0, b0, part, allow_keywords);
        let e = interpolate_css_value_with_options(end_p, a1, b1, part, allow_keywords);
        return format!("{s} {e}");
    }
    interpolate_css_value_with_options(prop, &a.value, &b.value, part, allow_keywords)
}

pub(super) fn compose_origin(prop: &str, base: &str, val: &str) -> Option<String> {
    if prop == "transform-origin" {
        return super::keyframes_interp_ext::compose_transform_origin(base, val);
    }
    if prop == "perspective-origin" {
        let p0 = super::background_props_parse::parse_object_position(base)?;
        let p1 = super::background_props_parse::parse_object_position(val)?;
        let (x, y) = (
            super::keyframes_interp_ext::add_lengths(p0.x, p1.x)?,
            super::keyframes_interp_ext::add_lengths(p0.y, p1.y)?,
        );
        return Some(format!(
            "{} {}",
            super::keyframes_interp_ext::fmt_length_clean(x),
            super::keyframes_interp_ext::fmt_length_clean(y)
        ));
    }
    None
}

pub(super) fn sync_perspective_origin_prop(style: &mut ComputedStyle, norm: &str) {
    if matches!(norm, "initial" | "unset") {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("perspective-origin".to_owned(), "50% 50%".to_owned());
        return;
    }
    let cleaned = if norm.contains("/**/") {
        std::borrow::Cow::Owned(norm.replace("/**/", " "))
    } else {
        std::borrow::Cow::Borrowed(norm)
    };
    if super::validate_property_value("perspective-origin", &cleaned) {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("perspective-origin".to_owned(), cleaned.into_owned());
    }
}

pub(super) fn sync_clip_path_prop(style: &mut ComputedStyle, norm: &str) {
    if matches!(norm, "none" | "initial" | "unset") {
        if let Some(map) = style.computed_colors.as_deref_mut() {
            map.remove("clip-path");
        }
        return;
    }
    let (shape, box_kw) = super::keyframes_interp_ext::split_clip_path_box(norm);
    let is_border_box = box_kw.is_some_and(|b| b.eq_ignore_ascii_case("border-box"));
    if (is_border_box || box_kw.is_none())
        && let Some(clip) = super::background_props_effects::parse_clip_path(shape)
    {
        if let Some(map) = style.computed_colors.as_deref_mut() {
            map.remove("clip-path");
        }
        style.has_clip_path = clip.is_active();
        style.clip_path = clip;
    }
}

pub(super) fn is_non_interpolable_keyword_transition(
    prop: &str,
    from_val: &str,
    to_val: &str,
    allow_kw: bool,
) -> bool {
    if prop == "clip-path" {
        return clip_path_is_discrete(from_val, to_val);
    }
    if matches!(prop, "filter" | "backdrop-filter") {
        return filters_are_discrete(from_val, to_val);
    }
    if prop == "column-count" && (from_val == "auto" || to_val == "auto") {
        return true;
    }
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
            matches!(
                v,
                "auto" | "none" | "min-content" | "max-content" | "fit-content" | "stretch"
            )
        }
    };
    is_sizing_prop(prop) && (is_kw(from_val) || is_kw(to_val))
}

pub(super) fn text_decor_zero_endpoint(
    prop: &str,
    from: &str,
    to: &str,
    t: f32,
) -> Option<&'static str> {
    if prop != "text-decoration-thickness" || (t != 0.0 && t != 1.0) {
        return None;
    }
    let ctx = LengthContext::default();
    let (l0, l1) = (
        super::units::parse_length_percentage(from, &ctx)?,
        super::units::parse_length_percentage(to, &ctx)?,
    );
    let is_pct = |l| {
        matches!(l, super::types::Length::Percent(_))
            || matches!(l, super::types::Length::Calc { pct, .. } if pct.abs() >= 1e-4)
    };
    let is_zero_len = |l| matches!(l, super::types::Length::Px(px) if px.abs() < 1e-6);
    let (chosen, other) = if t == 0.0 { (l0, l1) } else { (l1, l0) };
    (is_zero_len(chosen) && is_pct(other)).then_some("0%")
}

#[cfg(test)]
#[cfg(test)]
#[path = "anim_eval_tests.rs"]
mod tests;
