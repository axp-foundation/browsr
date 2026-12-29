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

use crate::layout::Viewport;
use std::cell::Cell;

thread_local! {
    static IN_FULL_CASCADE: Cell<bool> = const { Cell::new(false) };
    static READ_ONLY_TRANSITIONS: Cell<bool> = const { Cell::new(false) };
}

/// RAII guard preventing new transitions and changes of the kept styles
/// while still applying already-active transition overrides during read-only passes.
pub(crate) struct ReadOnlyTransitionsGuard(bool);

impl ReadOnlyTransitionsGuard {
    /// Enter read-only transition mode, suppressing writes to the animation record of the document.
    pub(crate) fn enter() -> Self {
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
mod tests {
    use super::super::anim_eval_css::is_discrete_prop;
    use super::super::anim_test_support::{apply_active_keyframes, set_style, with_source};
    use super::super::keyframes::KeyframeMap;
    use super::*;
    use crate::css::at_rules::MediaEnv;
    use crate::css::keyframes::parse_keyframes_from_stylesheet;
    use crate::css::transitions::{TransitionBehavior, TransitionSpec};
    use crate::css::types::{Color, Length};
    use crate::dom::parse_html_chunked;

    fn resolve_in(
        parent: &ComputedStyle,
        base: &ComputedStyle,
        flags: InheritedFlags,
        prop: &str,
        raw: &str,
    ) -> String {
        with_source(&KeyframeMap::default(), parent, |source| {
            resolve_kf_value(base, flags, prop, prop, raw, source)
        })
    }

    fn resolve(base: &ComputedStyle, flags: InheritedFlags, prop: &str, raw: &str) -> String {
        resolve_in(&ComputedStyle::default(), base, flags, prop, raw)
    }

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
        apply_active_keyframes(&mut style, &kf, None);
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
        set_style(&dom, slot, &mut initial, flags);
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
        set_style(&dom, slot, &mut changed, flags);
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
            interpolate_css_value_with_options(
                "text-shadow",
                "rgb(0, 0, 0) 0px 0px 0px",
                "rgb(100, 200, 0) 20px 10px 4px",
                0.5,
                false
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
        assert!(is_non_interpolable_keyword_transition(
            "row-gap", "normal", "20px", false
        ));
        assert!(!is_non_interpolable_keyword_transition(
            "row-gap", "0px", "20px", false
        ));

        let parent = ComputedStyle {
            height: Length::Px(200.0),
            ..ComputedStyle::default()
        };
        let base = ComputedStyle {
            height: Length::Px(10.0),
            ..ComputedStyle::default()
        };
        assert_eq!(
            resolve_in(
                &parent,
                &base,
                InheritedFlags::default(),
                "height",
                "inherit"
            ),
            "200px"
        );
    }

    #[test]
    fn sizing_initial_and_max_none_and_custom_angle_animation() {
        let style = ComputedStyle::default();
        assert_eq!(
            extract_computed_prop(&style, "max-width").as_deref(),
            Some("none")
        );
        assert_eq!(
            extract_computed_prop(&style, "max-block-size").as_deref(),
            Some("none")
        );
        assert_eq!(
            extract_computed_prop(&style, "max-inline-size").as_deref(),
            Some("none")
        );
        assert_eq!(initial_kw_value("min-width"), Some("auto"));
        assert_eq!(initial_kw_value("min-block-size"), Some("auto"));
        assert!(is_non_interpolable_keyword_transition(
            "max-inline-size",
            "none",
            "100px",
            false
        ));

        assert_eq!(
            interpolate_css_value_with_options(
                "--my-angle",
                "100deg",
                "calc(sign(20rem - 20px) * 180deg)",
                0.125,
                false
            ),
            "110deg"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "--my-angle",
                "calc(sign(20rem - 20px) * 100deg)",
                "calc(sign(20rem - 20px) * 180deg)",
                -1.0,
                false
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
        super::super::keyframes::apply_animation_declaration(
            &mut s,
            "animation-timing-function",
            "linear",
        );
        apply_active_keyframes(&mut s, &kf, None);
        assert_eq!(
            s.computed_colors
                .as_deref()
                .and_then(|m| m.get("--my-angle"))
                .map(String::as_str),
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
            color: Some(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            }),
            ..ComputedStyle::default()
        };
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-duration", "1s");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-name", "green");
        apply_active_keyframes(&mut s, &kf, None);
        assert_eq!(
            s.color,
            Some(Color {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            })
        );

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
        super::super::keyframes::apply_animation_declaration(
            &mut s2,
            "animation-timing-function",
            "linear",
        );
        apply_active_keyframes(&mut s2, &kf2, None);
        assert_eq!(
            s2.computed_colors
                .as_deref()
                .and_then(|m| m.get("max-height"))
                .map(String::as_str),
            Some("calc-size(fit-content, 70px + size * 0.3)")
        );

        // text-shadow: none to shadow at t=0 pads to transparent zero shadow.
        assert_eq!(
            interpolate_css_value_with_options(
                "text-shadow",
                "none",
                "green 20px 20px 20px",
                0.0,
                false
            ),
            "rgba(0, 0, 0, 0) 0px 0px 0px"
        );
        // text-shadow: initial resolves to none and unset resolves to parent.
        let parent = ComputedStyle {
            text_shadows: vec![super::super::text_props::TextShadow {
                offset_x: 30.0,
                offset_y: 10.0,
                blur: 30.0,
                color: Some(Color {
                    r: 255,
                    g: 165,
                    b: 0,
                    a: 255,
                }),
            }],
            ..ComputedStyle::default()
        };
        assert_eq!(
            resolve_in(
                &parent,
                &ComputedStyle::default(),
                InheritedFlags::default(),
                "text-shadow",
                "unset"
            ),
            "rgb(255, 165, 0) 30px 10px 30px"
        );
        assert_eq!(
            resolve(&parent, InheritedFlags::default(), "text-shadow", "initial"),
            "none"
        );
    }

    #[test]
    fn wave19_position_clip_path_and_filter_interpolation() {
        // position extraction and discrete transition gating.
        let pos_style = ComputedStyle {
            position: super::super::types::Position::Sticky,
            ..ComputedStyle::default()
        };
        assert_eq!(
            extract_computed_prop(&pos_style, "position").as_deref(),
            Some("sticky")
        );
        assert!(is_discrete_prop("position"));
        assert_eq!(initial_kw_value("position"), Some("static"));

        // clip-path geometry-box: different boxes flip discretely and omit border-box.
        assert_eq!(
            interpolate_css_value_with_options(
                "clip-path",
                "circle(10px) border-box",
                "circle(30px) content-box",
                0.4,
                false
            ),
            "circle(10px)"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "clip-path",
                "circle(10px) border-box",
                "circle(30px) content-box",
                0.5,
                false
            ),
            "circle(30px) content-box"
        );
        assert!(clip_path_is_discrete(
            "circle(10px) border-box",
            "circle(30px) content-box"
        ));
        // Same geometry-box interpolates circle() and shape() smoothly.
        assert_eq!(
            interpolate_css_value_with_options(
                "clip-path",
                "circle(10px) margin-box",
                "circle(30px) margin-box",
                0.4,
                false
            ),
            "circle(18px) margin-box"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "clip-path",
                "shape(from 0px 0px, line to 10px 10px) margin-box",
                "shape(from 10px 10px, line to 20px 20px) margin-box",
                0.5,
                false
            ),
            "shape(from 5px 5px, line to 15px 15px) margin-box"
        );
        assert!(!clip_path_is_discrete(
            "circle(10px) margin-box",
            "circle(30px) margin-box"
        ));

        // backdrop-filter: url() to blur() is discrete for normal transitions.
        assert!(filters_are_discrete("url(\"#svgfilter\")", "blur(5px)"));
        assert!(!filters_are_discrete(
            "drop-shadow(0px 0px 0px currentcolor)",
            "drop-shadow(20px 10px green)"
        ));
    }

    #[test]
    fn full_cascade_does_not_overwrite_transition_cache() {
        let dom = parse_html_chunked(r#"<html><body><div id="fc"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("fc"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();

        let mut initial = ComputedStyle {
            opacity: 0.0,
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut initial, flags);

        let spec = TransitionSpec {
            property: "opacity".to_owned(),
            duration_ms: 100_000.0,
            timing_function: super::super::transitions::TimingFunction::Linear,
            delay_ms: -50_000.0,
            behavior: TransitionBehavior::Normal,
        };
        {
            let _guard = FullCascadeGuard::enter();
            let mut during_full = ComputedStyle {
                opacity: 1.0,
                transitions: vec![spec.clone()],
                ..ComputedStyle::default()
            };
            set_style(&dom, slot, &mut during_full, flags);
            // A full pass samples the transition too, but keeps the cached start value.
            assert!((during_full.opacity - 0.5).abs() < 1e-4);
        }

        let mut after_full = ComputedStyle {
            opacity: 1.0,
            transitions: vec![spec],
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut after_full, flags);
        assert!((after_full.opacity - 0.5).abs() < 1e-4);
    }

    #[test]
    fn outline_width_initial_unset_resolve_to_medium_and_text_decoration_color_extracts() {
        let base = ComputedStyle {
            outline: crate::css::Outline {
                width: 10.0,
                ..crate::css::Outline::default()
            },
            ..ComputedStyle::default()
        };
        let flags = InheritedFlags::default();
        assert_eq!(resolve(&base, flags, "outline-width", "initial"), "3px");
        assert_eq!(resolve(&base, flags, "outline-width", "unset"), "3px");
        assert_eq!(resolve(&base, flags, "border-top-width", "initial"), "3px");
        assert_eq!(resolve(&base, flags, "column-rule-width", "initial"), "3px");
        let mut deco_style = ComputedStyle::default();
        deco_style.text_decoration.color = Some(Color {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        });
        assert_eq!(
            extract_computed_prop(&deco_style, "text-decoration-color").as_deref(),
            Some("rgb(10, 20, 30)")
        );
    }

    #[test]
    fn multicol_font_size_adjust_object_view_box_and_bg_props_transition() {
        let mut style = ComputedStyle::default();
        let flags = InheritedFlags::default();
        for (prop, val, expect) in [
            ("column-rule-width", "10px", "10px"),
            ("column-width", "120px", "120px"),
            ("column-count", "3", "3"),
            (
                "column-rule-color",
                "rgba(255, 0, 0, 0.5)",
                "rgba(255, 0, 0, 0.5)",
            ),
            ("column-height", "80px", "80px"),
            ("font-size-adjust", "0.5", "0.5"),
            (
                "object-view-box",
                "inset(10% 10% 20% 20%)",
                "inset(10% 10% 20% 20%)",
            ),
            ("background-size", "contain", "contain"),
            ("background-image", "url(\"a.gif\")", "url(\"a.gif\")"),
        ] {
            let mut s = style.clone();
            let mut f = flags;
            apply_cascaded_declaration(&mut s, &mut f, prop, val);
            assert_eq!(
                extract_computed_prop(&s, prop).as_deref(),
                Some(expect),
                "{prop}"
            );
        }

        // Default extraction when unset.
        assert_eq!(
            extract_computed_prop(&style, "column-rule-width").as_deref(),
            Some("3px")
        );
        assert_eq!(
            extract_computed_prop(&style, "column-width").as_deref(),
            Some("auto")
        );
        assert_eq!(
            extract_computed_prop(&style, "column-count").as_deref(),
            Some("auto")
        );
        assert_eq!(
            extract_computed_prop(&style, "column-height").as_deref(),
            Some("auto")
        );
        assert_eq!(
            extract_computed_prop(&style, "font-size-adjust").as_deref(),
            Some("none")
        );
        assert_eq!(
            extract_computed_prop(&style, "object-view-box").as_deref(),
            Some("none")
        );
        assert_eq!(
            extract_computed_prop(&style, "background-size").as_deref(),
            Some("auto")
        );
        assert_eq!(
            extract_computed_prop(&style, "background-image").as_deref(),
            Some("none")
        );

        // Interpolate column-rule-width from default medium (3px) to 13px at 0.5 -> 8px.
        let mut f = flags;
        apply_cascaded_declaration(&mut style, &mut f, "column-rule-width", "13px");
        let mid =
            interpolate_css_value_with_options("column-rule-width", "3px", "13px", 0.5, false);
        assert_eq!(mid, "8px");
    }

    #[test]
    fn column_count_padding_and_background_image_interpolation_rules() {
        // column-count interpolates as integer >= 1 and treats auto as non-interpolable.
        assert_eq!(
            interpolate_css_value_with_options("column-count", "10", "1", -0.5, false),
            "15"
        );
        assert_eq!(
            interpolate_css_value_with_options("column-count", "10", "1", 0.3, false),
            "7"
        );
        assert_eq!(
            interpolate_css_value_with_options("column-count", "10", "1", 0.7, false),
            "4"
        );
        assert_eq!(
            interpolate_css_value_with_options("column-count", "10", "1", 1.5, false),
            "1"
        );
        assert!(is_non_interpolable_keyword_transition(
            "column-count",
            "auto",
            "20",
            false
        ));
        assert!(is_discrete_prop("background-image"));
        assert_eq!(initial_kw_value("background-image"), Some("none"));
        assert_eq!(initial_kw_value("padding"), Some("0px"));

        // column-count initial/unset resets computed value to auto.
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_cascaded_declaration(&mut style, &mut flags, "column-count", "10");
        assert_eq!(
            extract_computed_prop(&style, "column-count").as_deref(),
            Some("10")
        );
        apply_cascaded_declaration(&mut style, &mut flags, "column-count", "initial");
        assert_eq!(
            extract_computed_prop(&style, "column-count").as_deref(),
            Some("auto")
        );

        // padding shorthand interpolates all 4 sides and clamps negative values.
        assert_eq!(
            interpolate_css_value_with_options(
                "padding",
                "20px 40px 60px 80px",
                "30px 50px 70px 90px",
                -0.3,
                false
            ),
            "17px 37px 57px 77px"
        );
        assert_eq!(
            interpolate_css_value_with_options("padding", "0px", "10px", -0.3, false),
            "0px"
        );
        let base_pad = ComputedStyle {
            padding: super::super::types::BoxEdges {
                top: 10.0,
                right: 10.0,
                bottom: 10.0,
                left: 10.0,
            },
            ..ComputedStyle::default()
        };
        assert_eq!(resolve(&base_pad, flags, "padding", "initial"), "0px");
        assert_eq!(
            extract_computed_prop(&base_pad, "padding").as_deref(),
            Some("10px")
        );

        // transition-property: padding expands to 4 longhands.
        let dom = parse_html_chunked(r#"<html><body><div id="p"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("p"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let mut s0 = ComputedStyle::default();
        set_style(&dom, slot, &mut s0, flags);
        let mut s1 = ComputedStyle {
            padding: super::super::types::BoxEdges {
                top: 20.0,
                right: 40.0,
                bottom: 60.0,
                left: 80.0,
            },
            transitions: vec![TransitionSpec {
                property: "padding".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Linear,
                delay_ms: -50_000.0,
                behavior: TransitionBehavior::Normal,
            }],
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut s1, flags);
        assert_eq!(
            extract_computed_prop(&s1, "padding").as_deref(),
            Some("10px 20px 30px 40px")
        );
    }

    #[test]
    fn padding_inline_interpolation_and_transition_expansion() {
        assert_eq!(
            interpolate_css_value_with_options("padding-inline", "10px", "20px", 0.3, false),
            "13px"
        );
        assert_eq!(
            interpolate_css_value_with_options("padding-inline", "10px", "20px", -0.3, false),
            "7px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "padding-inline",
                "10px 20px",
                "30px 40px",
                0.5,
                false
            ),
            "20px 30px"
        );
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_anim_declaration(&mut style, &mut flags, "padding-inline", "15px");
        assert_eq!(style.padding.left, 15.0);
        assert_eq!(style.padding.right, 15.0);
        assert_eq!(
            extract_computed_prop(&style, "padding-inline").as_deref(),
            Some("15px")
        );

        let dom = parse_html_chunked(r#"<html><body><div id="pi"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("pi"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let mut p0 = ComputedStyle {
            padding: super::super::types::BoxEdges {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            },
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut p0, flags);
        let mut p1 = ComputedStyle {
            padding: super::super::types::BoxEdges {
                top: 0.0,
                right: 20.0,
                bottom: 0.0,
                left: 20.0,
            },
            transitions: vec![TransitionSpec {
                property: "padding-inline".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Linear,
                delay_ms: -30_000.0,
                behavior: TransitionBehavior::Normal,
            }],
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut p1, flags);
        assert_eq!(
            extract_computed_prop(&p1, "padding-inline").as_deref(),
            Some("13px")
        );
    }

    #[test]
    fn column_count_wide_keyword_clears_computed_colors() {
        use super::super::cascade_decl::{CascadeOrigins, apply_cascaded_declaration_with_origins};
        let ua = ComputedStyle::default();
        let parent = ComputedStyle::default();
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration(&mut style, &mut flags, "column-count", "10");
        assert_eq!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("column-count"))
                .map(String::as_str),
            Some("10")
        );
        apply_cascaded_declaration_with_origins(
            &mut style,
            &mut flags,
            &origins,
            "column-count",
            "initial",
            "initial",
        );
        assert!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("column-count"))
                .is_none()
        );
    }

    #[test]
    fn logical_keyframes_and_transitions_map_to_physical_edges() {
        let css = r#"
            @keyframes pi {
                from { padding-inline: 10px; }
                to { padding-inline: 20px; }
            }
        "#;
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut s = ComputedStyle::default();
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-name", "pi");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-duration", "100s");
        super::super::keyframes::apply_animation_declaration(&mut s, "animation-delay", "-30s");
        super::super::keyframes::apply_animation_declaration(
            &mut s,
            "animation-timing-function",
            "linear",
        );
        apply_active_keyframes(&mut s, &kf, None);
        assert_eq!(s.padding.left, 13.0);
        assert_eq!(s.padding.right, 13.0);

        let dom = parse_html_chunked(r#"<html><body><div id="lt"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|n| n.attr("id")) == Some("lt"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();
        let mut base = ComputedStyle {
            writing_mode: super::super::writing_bidi::WritingMode::VerticalRl,
            direction: Some(crate::text_shaping::TextDirection::Rtl),
            width: Length::Px(0.0),
            margin: super::super::types::BoxEdges::default(),
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut base, flags);
        let mut target = ComputedStyle {
            writing_mode: super::super::writing_bidi::WritingMode::VerticalRl,
            direction: Some(crate::text_shaping::TextDirection::Rtl),
            width: Length::Px(100.0),
            margin: super::super::types::BoxEdges {
                bottom: 100.0,
                ..super::super::types::BoxEdges::default()
            },
            transitions: vec![
                TransitionSpec {
                    property: "block-size".to_owned(),
                    duration_ms: 10_000.0,
                    timing_function: super::super::transitions::TimingFunction::Linear,
                    delay_ms: -5_000.0,
                    behavior: TransitionBehavior::Normal,
                },
                TransitionSpec {
                    property: "margin-inline-start".to_owned(),
                    duration_ms: 10_000.0,
                    timing_function: super::super::transitions::TimingFunction::Linear,
                    delay_ms: -5_000.0,
                    behavior: TransitionBehavior::Normal,
                },
            ],
            ..ComputedStyle::default()
        };
        let _guard = FullCascadeGuard::enter();
        set_style(&dom, slot, &mut target, flags);
        drop(_guard);
        assert_eq!(target.width, Length::Px(50.0));
        assert_eq!(target.margin.bottom, 50.0);
    }

    #[test]
    fn full_cascade_starts_pending_allow_discrete_height_transition() {
        let dom = parse_html_chunked(r#"<html><body><div id="hd"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|n| n.attr("id")) == Some("hd"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();
        let mut initial = ComputedStyle {
            height: Length::Auto,
            ..ComputedStyle::default()
        };
        set_style(&dom, slot, &mut initial, flags);
        let mut changed = ComputedStyle {
            height: Length::Px(20.0),
            transitions: vec![TransitionSpec {
                property: "height".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Steps(
                    1,
                    super::super::transitions::StepPosition::End,
                ),
                delay_ms: -50_000.0,
                behavior: TransitionBehavior::AllowDiscrete,
            }],
            ..ComputedStyle::default()
        };
        let _guard = FullCascadeGuard::enter();
        set_style(&dom, slot, &mut changed, flags);
        drop(_guard);
        assert_eq!(changed.height, Length::Auto);
    }

    #[test]
    fn outline_color_initial_and_unset_resolve_to_current_color() {
        let base = ComputedStyle {
            color: Some(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            }),
            outline: crate::css::Outline {
                color: Some(Color {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255,
                }),
                ..crate::css::Outline::default()
            },
            ..ComputedStyle::default()
        };
        let flags = InheritedFlags::default();
        assert_eq!(
            resolve(&base, flags, "outline-color", "initial"),
            "rgb(0, 0, 0)"
        );
        assert_eq!(
            resolve(&base, flags, "outline-color", "unset"),
            "rgb(0, 0, 0)"
        );
    }

    #[test]
    fn margin_composition_preserves_percent_and_auto_values() {
        let mut base = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_anim_declaration(&mut base, &mut flags, "margin-top", "10%");
        assert_eq!(
            extract_computed_prop(&base, "margin-top").as_deref(),
            Some("10%")
        );
        assert_eq!(resolve(&base, flags, "margin-top", "20%"), "20%");
        assert_eq!(resolve(&base, flags, "margin-top", "auto"), "auto");
        assert_eq!(
            compose_css_value("margin-top", "10%", "100px", KeyframeComposite::Add),
            "calc(10% + 100px)"
        );
        assert_eq!(
            compose_css_value("margin-top", "100px", "auto", KeyframeComposite::Add),
            "auto"
        );
    }

    #[test]
    fn padding_composition_preserves_percent_lengths() {
        let mut base = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_anim_declaration(&mut base, &mut flags, "padding-right", "10%");
        assert_eq!(
            extract_computed_prop(&base, "padding-right").as_deref(),
            Some("10%")
        );
        let from = compose_css_value("padding-right", "10%", "100px", KeyframeComposite::Add);
        let to = compose_css_value("padding-right", "10%", "20%", KeyframeComposite::Add);
        assert_eq!(from, "calc(10% + 100px)");
        assert_eq!(to, "30%");
        assert_eq!(
            interpolate_css_value_with_options("padding-right", &from, &to, 0.5, false),
            "calc(20% + 50px)"
        );
        assert_eq!(
            interpolate_css_value_with_options("padding-right", &from, &to, 1.5, false),
            "calc(40% - 50px)"
        );
    }

    #[test]
    fn wave33_bg_initial_unset_and_text_decor_from_font() {
        let mut base = ComputedStyle {
            background: Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            }),
            ..ComputedStyle::default()
        };
        let flags = InheritedFlags::default();
        assert_eq!(
            resolve(&base, flags, "background-color", "initial"),
            "rgba(0, 0, 0, 0)"
        );
        assert_eq!(
            resolve(&base, flags, "background-color", "unset"),
            "rgba(0, 0, 0, 0)"
        );
        assert_eq!(
            resolve(&base, flags, "background-position", "initial"),
            "0% 0%"
        );
        assert_eq!(
            resolve(&base, flags, "background-position", "unset"),
            "0% 0%"
        );
        base.text_decoration.thickness_from_font = true;
        assert_eq!(
            extract_computed_prop(&base, "text-decoration-thickness").as_deref(),
            Some("from-font")
        );
    }

    #[test]
    fn wave35_discrete_text_decor_and_thickness_zero_endpoint_and_drop_shadow() {
        for prop in [
            "text-emphasis-position",
            "text-emphasis-style",
            "text-underline-position",
        ] {
            assert!(is_discrete_prop(prop), "{prop} should be discrete");
        }
        assert_eq!(
            interpolate_css_value_with_options(
                "text-decoration-thickness",
                "100%",
                "0px",
                1.0,
                false
            ),
            "0%"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "text-decoration-thickness",
                "100%",
                "0em",
                1.0,
                false
            ),
            "0%"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "text-decoration-thickness",
                "16px",
                "0px",
                1.0,
                false
            ),
            "0px"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "text-decoration-thickness",
                "0px",
                "100%",
                0.0,
                false
            ),
            "0%"
        );
        let base = ComputedStyle {
            color: Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255,
            }),
            ..ComputedStyle::default()
        };
        assert_eq!(
            resolve(
                &base,
                InheritedFlags::default(),
                "filter",
                "drop-shadow(0px 0px)"
            ),
            "drop-shadow(rgb(0, 0, 255) 0px 0px 0px)"
        );
        assert_eq!(
            resolve(
                &base,
                InheritedFlags::default(),
                "backdrop-filter",
                "drop-shadow(0px 0px)"
            ),
            "drop-shadow(rgb(0, 0, 255) 0px 0px 0px)"
        );
    }

    #[test]
    fn perspective_origin_composes_interpolates_and_syncs() {
        assert_eq!(
            compose_css_value(
                "perspective-origin",
                "40px 60px",
                "60px 40px",
                KeyframeComposite::Add
            ),
            "100px 100px"
        );
        assert_eq!(
            compose_css_value(
                "perspective-origin",
                "top 20% left 40%",
                "right 80% bottom 40%",
                KeyframeComposite::Add
            ),
            "60% 80%"
        );
        assert_eq!(
            interpolate_css_value_with_options(
                "perspective-origin",
                "100px 100px",
                "200px 200px",
                -0.25,
                false
            ),
            "75px 75px"
        );
        let mut style = ComputedStyle::default();
        sync_perspective_origin_prop(&mut style, "0% 50%");
        assert_eq!(
            extract_computed_prop(&style, "perspective-origin").as_deref(),
            Some("0% 50%")
        );
        sync_perspective_origin_prop(&mut style, "initial");
        assert_eq!(
            extract_computed_prop(&style, "perspective-origin").as_deref(),
            Some("50% 50%")
        );
    }

    #[test]
    fn clip_path_geometry_box_syncs_border_box_without_shadowing_computed_colors() {
        let mut style = ComputedStyle::default();
        sync_clip_path_prop(&mut style, "circle(10px) border-box");
        assert!(style.has_clip_path);
        assert_eq!(
            extract_computed_prop(&style, "clip-path").as_deref(),
            Some("circle(10px at 50% 50%)")
        );
        assert!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("clip-path"))
                .is_none()
        );
        sync_clip_path_prop(&mut style, "circle(30px) content-box");
        assert!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("clip-path"))
                .is_none()
        );
        // Boxless circle() shape must update style.clip_path instead of leaving stale state.
        let mut stale = ComputedStyle::default();
        sync_clip_path_prop(&mut stale, "circle(10px at 50% 50%)");
        assert!(stale.has_clip_path);
        assert_eq!(
            extract_computed_prop(&stale, "clip-path").as_deref(),
            Some("circle(10px at 50% 50%)")
        );
        assert!(
            stale
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("clip-path"))
                .is_none()
        );
        // border-collapse is discrete with initial value "separate".
        assert!(is_discrete_prop("border-collapse"));
        assert_eq!(initial_kw_value("border-collapse"), Some("separate"));
        assert_eq!(
            extract_computed_prop(&stale, "border-collapse").as_deref(),
            Some("separate")
        );
        sync_clip_path_prop(
            &mut style,
            "shape(from 0px 0px, line to 10px 10px) margin-box",
        );
        assert!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("clip-path"))
                .is_none()
        );
    }

    #[test]
    fn keyframes_apply_per_keyframe_animation_composition() {
        let css = r#"
            @keyframes anim {
                from { animation-composition: add; filter: blur(10px); width: 100px; }
                50% { animation-composition: accumulate; filter: blur(15px); width: 228px; }
                to { animation-composition: replace; filter: blur(50px); width: 1337px; }
            }
        "#;
        let kf = super::super::keyframes::parse_keyframes_from_stylesheet(
            css,
            &super::super::at_rules::MediaEnv::default(),
        );
        let mut base = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        super::super::parser::apply_declaration(&mut base, &mut flags, "filter", "blur(5px)");
        super::super::parser::apply_declaration(&mut base, &mut flags, "width", "50px");
        super::super::keyframes::apply_animation_declaration(
            &mut base,
            "animation",
            "anim 1s linear forwards",
        );
        let cases = [
            (0.0, "blur(5px) blur(10px)", "150px"),
            (250.0, "blur(12.5px) blur(5px)", "214px"),
            (500.0, "blur(20px)", "278px"),
            (1000.0, "blur(50px)", "1337px"),
        ];
        for (ms, exp_filter, exp_width) in cases {
            let mut s = base.clone();
            apply_active_keyframes(&mut s, &kf, Some(ms));
            assert_eq!(
                extract_computed_prop(&s, "filter").as_deref(),
                Some(exp_filter),
                "filter at {ms}ms"
            );
            assert_eq!(
                extract_computed_prop(&s, "width").as_deref(),
                Some(exp_width),
                "width at {ms}ms"
            );
        }
    }

    #[test]
    fn dominant_baseline_animates_and_transitions_discretely() {
        assert!(is_discrete_prop("dominant-baseline"));
        assert_eq!(initial_kw_value("dominant-baseline"), Some("auto"));

        let css = r#"
            @keyframes db {
                from { dominant-baseline: initial; }
                to { dominant-baseline: middle; }
            }
        "#;
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut base = ComputedStyle::default();
        super::super::keyframes::apply_animation_declaration(
            &mut base,
            "animation",
            "db 1s linear forwards",
        );
        for (ms, expected) in [(300.0, "auto"), (500.0, "middle"), (1000.0, "middle")] {
            let mut s = base.clone();
            apply_active_keyframes(&mut s, &kf, Some(ms));
            assert_eq!(
                extract_computed_prop(&s, "dominant-baseline").as_deref(),
                Some(expected),
                "dominant-baseline at {ms}ms"
            );
        }

        let dom = parse_html_chunked(r#"<html><body><div id="db"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("db"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();
        let mut prev = ComputedStyle::default();
        set_style(&dom, slot, &mut prev, flags);

        let mut next = ComputedStyle {
            transitions: vec![TransitionSpec {
                property: "dominant-baseline".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Linear,
                delay_ms: -30_000.0,
                behavior: TransitionBehavior::AllowDiscrete,
            }],
            ..ComputedStyle::default()
        };
        next.computed_colors
            .get_or_insert_with(Box::default)
            .insert("dominant-baseline".to_owned(), "middle".to_owned());
        set_style(&dom, slot, &mut next, flags);
        assert_eq!(
            extract_computed_prop(&next, "dominant-baseline").as_deref(),
            Some("auto")
        );
    }

    #[test]
    fn transition_all_translate_rotate_override_survives_full_cascade_and_read_only_guard() {
        let dom = parse_html_chunked(
            r#"<html><body><span id="bar1"></span><span id="bar2"></span></body></html>"#,
        );
        let find_slot = |id: &str| {
            let idx = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("target slot");
            dom.get(idx).expect("slot")
        };
        let bar1 = find_slot("bar1");
        let bar2 = find_slot("bar2");
        let flags = InheritedFlags::default();
        let make_style = |transform: &str, with_transition: bool| {
            let mut s = ComputedStyle::default();
            let mut f = flags;
            apply_cascaded_declaration(&mut s, &mut f, "display", "block");
            apply_cascaded_declaration(&mut s, &mut f, "position", "absolute");
            apply_cascaded_declaration(&mut s, &mut f, "transform", transform);
            if with_transition {
                s.transitions.push(TransitionSpec {
                    property: "all".to_owned(),
                    duration_ms: 300.0,
                    timing_function: super::super::transitions::TimingFunction::Ease,
                    delay_ms: 0.0,
                    behavior: TransitionBehavior::Normal,
                });
            }
            s
        };

        // Initial unchecked state seeds TRANSITION_CACHE.
        let mut s1_init = make_style("translate(2px) rotate(35deg)", true);
        let mut s2_init = make_style("translate(10px) rotate(145deg)", true);
        set_style(&dom, bar1, &mut s1_init, flags);
        set_style(&dom, bar2, &mut s2_init, flags);

        // Incremental toggle to :checked starts t=0 transition back at unchecked matrix.
        let mut s1_inc = make_style("translate(2px) rotate(-35deg)", true);
        let mut s2_inc = make_style("translate(10px) rotate(215deg)", true);
        set_style(&dom, bar1, &mut s1_inc, flags);
        set_style(&dom, bar2, &mut s2_inc, flags);
        let s1_t0 = extract_computed_prop(&s1_inc, "transform").expect("bar1 t=0 transform");
        let s2_t0 = extract_computed_prop(&s2_inc, "transform").expect("bar2 t=0 transform");
        assert!(s1_t0.starts_with("matrix("), "expected matrix, got {s1_t0}");
        assert!(s2_t0.starts_with("matrix("), "expected matrix, got {s2_t0}");
        let expected_bar1 = super::super::transform_props::format_transform_matrix(
            &s1_init.transform_ops,
            0.0,
            0.0,
        );
        let expected_bar2 = super::super::transform_props::format_transform_matrix(
            &s2_init.transform_ops,
            0.0,
            0.0,
        );
        assert_eq!(s1_t0, expected_bar1);
        assert_eq!(s2_t0, expected_bar2);

        // Full cascade under ReadOnlyTransitionsGuard must match the t=0 override.
        {
            let _full = FullCascadeGuard::enter();
            let _ro = ReadOnlyTransitionsGuard::enter();
            let mut s1_fresh = make_style("translate(2px) rotate(-35deg)", true);
            let mut s2_fresh = make_style("translate(10px) rotate(215deg)", true);
            set_style(&dom, bar1, &mut s1_fresh, flags);
            set_style(&dom, bar2, &mut s2_fresh, flags);
            assert_eq!(
                extract_computed_prop(&s1_fresh, "transform").as_deref(),
                Some(s1_t0.as_str())
            );
            assert_eq!(
                extract_computed_prop(&s2_fresh, "transform").as_deref(),
                Some(s2_t0.as_str())
            );
        }
    }

    #[test]
    fn color_interpolation_filters_discrete_anim_and_transition() {
        assert!(is_discrete_prop("color-interpolation-filters"));
        let css = "@keyframes cif { from { color-interpolation-filters: initial; } to { color-interpolation-filters: auto; } }";
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        for (delay, expected) in [("-30s", "linearrgb"), ("-50s", "auto"), ("-70s", "auto")] {
            let mut style = ComputedStyle::default();
            super::super::keyframes::apply_animation_declaration(
                &mut style,
                "animation-name",
                "cif",
            );
            super::super::keyframes::apply_animation_declaration(
                &mut style,
                "animation-duration",
                "100s",
            );
            super::super::keyframes::apply_animation_declaration(
                &mut style,
                "animation-delay",
                delay,
            );
            super::super::keyframes::apply_animation_declaration(
                &mut style,
                "animation-timing-function",
                "linear",
            );
            apply_active_keyframes(&mut style, &kf, None);
            assert_eq!(
                extract_computed_prop(&style, "color-interpolation-filters").as_deref(),
                Some(expected),
                "delay={delay}"
            );
        }

        let dom = parse_html_chunked(r#"<html><body><div id="cif-el"></div></body></html>"#);
        let slot_idx = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("cif-el"))
            .expect("target slot");
        let slot = dom.get(slot_idx).expect("slot");
        let flags = InheritedFlags::default();
        let mut prev = ComputedStyle::default();
        set_style(&dom, slot, &mut prev, flags);
        let mut next = ComputedStyle {
            transitions: vec![TransitionSpec {
                property: "color-interpolation-filters".to_owned(),
                duration_ms: 100_000.0,
                timing_function: super::super::transitions::TimingFunction::Linear,
                delay_ms: -30_000.0,
                behavior: TransitionBehavior::AllowDiscrete,
            }],
            ..ComputedStyle::default()
        };
        next.computed_colors
            .get_or_insert_with(Box::default)
            .insert("color-interpolation-filters".to_owned(), "auto".to_owned());
        set_style(&dom, slot, &mut next, flags);
        assert_eq!(
            extract_computed_prop(&next, "color-interpolation-filters").as_deref(),
            Some("linearrgb")
        );
    }

    #[test]
    fn paused_animation_with_both_fill_holds_from_keyframe() {
        let css = "@keyframes valueanim { from { --value: blue; } to { --value: green; } }";
        let kf = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut style = ComputedStyle::default();
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-name",
            "valueanim",
        );
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-duration",
            "1s",
        );
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-play-state",
            "paused",
        );
        super::super::keyframes::apply_animation_declaration(
            &mut style,
            "animation-fill-mode",
            "both",
        );
        apply_active_keyframes(&mut style, &kf, None);
        assert_eq!(
            style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("--value"))
                .map(String::as_str),
            Some("blue")
        );
    }
}
