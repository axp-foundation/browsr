//! Active CSS transition tracking and scrubbing registry for `document.getAnimations()`.

use std::cell::RefCell;

use super::anim_eval::{
    is_non_interpolable_keyword_transition, set_calc_size_prop, set_computed_custom_prop,
};
use super::anim_eval_props::{extract_computed_prop, is_sizing_prop, logical_to_physical_prop};
use super::cascade_decl::apply_cascaded_declaration;
use super::keyframes_interp::interpolate_css_value_with_options;
use super::pseudo_props::PseudoElementKind;
use super::style_map::FxHashMap;
use super::transitions::{
    TimingFunction, TransitionBehavior, TransitionSpec, format_timing_function_list,
};
use super::types::{ComputedStyle, InheritedFlags};

const MAX_ACTIVE_TRANSITIONS: usize = 4096;

const TRANSITIONABLE_PROPS: &[&str] = &[
    "opacity",
    "color",
    "background-color",
    "background-position-x",
    "background-position-y",
    "background-position",
    "background-size",
    "background-image",
    "object-position",
    "object-view-box",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "block-size",
    "inline-size",
    "min-block-size",
    "min-inline-size",
    "max-block-size",
    "max-inline-size",
    "top",
    "right",
    "bottom",
    "left",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "margin-inline-start",
    "margin-inline-end",
    "margin-block-start",
    "margin-block-end",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "padding-inline-start",
    "padding-inline-end",
    "padding-block-start",
    "padding-block-end",
    "row-gap",
    "column-gap",
    "column-count",
    "column-width",
    "column-height",
    "column-rule-width",
    "column-rule-color",
    "border-collapse",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "outline-width",
    "outline-color",
    "outline-offset",
    "font-size",
    "font-weight",
    "font-stretch",
    "font-size-adjust",
    "font-style",
    "font-variant",
    "font-family",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-indent",
    "text-decoration-line",
    "text-decoration-style",
    "text-decoration-color",
    "text-decoration-thickness",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-underline-position",
    "alignment-baseline",
    "baseline-source",
    "dominant-baseline",
    "z-index",
    "transform",
    "transform-origin",
    "filter",
    "backdrop-filter",
    "clip-path",
    "color-interpolation-filters",
    "position",
    "box-shadow",
    "text-shadow",
    "visibility",
    "display",
    "overlay",
];

/// Target identity for a tracked CSS transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransitionTarget {
    pub(super) dom_ptr: usize,
    pub(super) slot_index: u32,
    pub(super) generation: u32,
    pub(super) pseudo: Option<PseudoElementKind>,
}

fn make_target(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    pseudo: Option<PseudoElementKind>,
) -> TransitionTarget {
    TransitionTarget {
        dom_ptr,
        slot_index,
        generation,
        pseudo,
    }
}

/// Snapshot of an active CSS transition exposed to `CSSTransition` JS wrappers.
#[derive(Clone, Debug)]
pub struct ActiveTransitionSnapshot {
    /// Raw pointer identity of the owning `SlabDom`.
    pub dom_ptr: usize,
    /// Slab index of the target element.
    pub slot_index: u32,
    /// Generation of the target element.
    pub generation: u32,
    /// Pseudo-element kind, or `None` for the element itself.
    pub pseudo: Option<PseudoElementKind>,
    /// Canonical kebab-case CSS property name.
    pub property: String,
    /// Duration in milliseconds.
    pub duration_ms: f64,
    /// Delay in milliseconds.
    pub delay_ms: f64,
    /// Current playback time in milliseconds.
    pub current_time_ms: f64,
    /// Formatted CSS easing function string.
    pub easing: String,
    /// Whether the transition has finished.
    pub finished: bool,
}

/// Result of scrubbing an active CSS transition to a new `currentTime`.
#[derive(Clone, Copy, Debug)]
pub struct TransitionScrubResult {
    /// True if this scrub transitioned the entry from running to finished.
    pub just_finished: bool,
    /// Elapsed transition time in seconds (for `TransitionEvent.elapsedTime`).
    pub elapsed_time_s: f64,
    /// Updated `playState` string.
    pub play_state: &'static str,
}

struct ActiveTransition {
    target: TransitionTarget,
    property: String,
    from_val: String,
    to_val: String,
    duration_ms: f64,
    delay_ms: f64,
    timing_function: TimingFunction,
    behavior: TransitionBehavior,
    current_time_ms: f64,
    allow_keywords: bool,
    scrubbed: bool,
    finished: bool,
}

impl ActiveTransition {
    fn end_time_ms(&self) -> f64 {
        self.delay_ms.max(0.0) + self.duration_ms.max(0.0)
    }

    fn progress_at(&self, time_ms: f64) -> f32 {
        let raw = if self.duration_ms <= 0.0 || time_ms >= self.delay_ms + self.duration_ms {
            1.0
        } else if time_ms < self.delay_ms {
            0.0
        } else {
            ((time_ms - self.delay_ms) / self.duration_ms).clamp(0.0, 1.0)
        };
        self.timing_function.eval(raw as f32)
    }

    fn to_snapshot(&self) -> ActiveTransitionSnapshot {
        ActiveTransitionSnapshot {
            dom_ptr: self.target.dom_ptr,
            slot_index: self.target.slot_index,
            generation: self.target.generation,
            pseudo: self.target.pseudo,
            property: self.property.clone(),
            duration_ms: self.duration_ms,
            delay_ms: self.delay_ms,
            current_time_ms: self.current_time_ms,
            easing: format_timing_function_list(&[self.timing_function]),
            finished: self.finished,
        }
    }

    fn matches_prop(&self, target: TransitionTarget, prop: &str) -> bool {
        self.target == target && self.property == prop
    }
}

thread_local! {
    static ACTIVE_TRANSITIONS: RefCell<Vec<ActiveTransition>> = const { RefCell::new(Vec::new()) };
}

fn spec_matches_values(
    existing: &ActiveTransition,
    from_val: &str,
    to_val: &str,
    spec: &TransitionSpec,
) -> bool {
    existing.from_val == from_val
        && existing.to_val == to_val
        && (f64::from(spec.duration_ms.max(0.0)) - existing.duration_ms).abs() < 1e-6
        && (f64::from(spec.delay_ms) - existing.delay_ms).abs() < 1e-6
        && spec.timing_function.eq_bits(&existing.timing_function)
        && spec.behavior.eq_bits(&existing.behavior)
}

fn spec_covers_property(next: &ComputedStyle, spec_prop: &str, entry_prop: &str) -> bool {
    spec_prop.eq_ignore_ascii_case(entry_prop)
        || spec_prop.eq_ignore_ascii_case("all")
        || logical_to_physical_prop(next, spec_prop).eq_ignore_ascii_case(entry_prop)
        || (spec_prop.eq_ignore_ascii_case("padding") && entry_prop.starts_with("padding-"))
        || box_shorthand_sides(spec_prop)
            .iter()
            .any(|&s| logical_to_physical_prop(next, s).eq_ignore_ascii_case(entry_prop))
}

fn has_matching_spec(next: &ComputedStyle, entry: &ActiveTransition) -> bool {
    next.transitions.iter().any(|spec| {
        !spec.property.eq_ignore_ascii_case("none")
            && spec.duration_ms > 0.0
            && spec.duration_ms + spec.delay_ms > 0.0
            && spec_covers_property(next, &spec.property, &entry.property)
            && (f64::from(spec.duration_ms.max(0.0)) - entry.duration_ms).abs() < 1e-6
            && (f64::from(spec.delay_ms) - entry.delay_ms).abs() < 1e-6
            && spec.timing_function.eq_bits(&entry.timing_function)
            && spec.behavior.eq_bits(&entry.behavior)
    })
}

/// Record a newly started CSS transition if not already tracking the same transition.
///
/// Returns `Some(progress)` using the active transition's current time when an existing
/// active transition matches `(from_val, to_val, duration, delay, timing, behavior)`,
/// or `None` if a fresh transition was recorded.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_or_sample_transition(
    target: TransitionTarget,
    property: &str,
    from_val: &str,
    to_val: &str,
    spec: &TransitionSpec,
    allow_keywords: bool,
) -> Option<f32> {
    ACTIVE_TRANSITIONS.with(|cell| {
        let mut list = cell.borrow_mut();
        let existing_pos = list.iter().position(|e| e.matches_prop(target, property));
        if let Some(pos) = existing_pos {
            let ex = &list[pos];
            if spec_matches_values(ex, from_val, to_val, spec) {
                return Some(if ex.finished {
                    1.0
                } else {
                    ex.progress_at(ex.current_time_ms)
                });
            }
        }
        let entry = ActiveTransition {
            target,
            property: property.to_owned(),
            from_val: from_val.to_owned(),
            to_val: to_val.to_owned(),
            duration_ms: f64::from(spec.duration_ms.max(0.0)),
            delay_ms: f64::from(spec.delay_ms),
            timing_function: spec.timing_function,
            behavior: spec.behavior,
            current_time_ms: 0.0,
            allow_keywords,
            scrubbed: false,
            finished: false,
        };
        if let Some(pos) = existing_pos {
            list[pos] = entry;
        } else {
            if list.len() >= MAX_ACTIVE_TRANSITIONS {
                let rm = list.iter().position(|e| e.finished).unwrap_or(0);
                list.remove(rm);
            }
            list.push(entry);
        }
        None
    })
}

/// Remove non-scrubbed active transitions whose spec no longer matches `next`.
pub(super) fn prune_stale_transitions(target: TransitionTarget, next: &ComputedStyle) {
    ACTIVE_TRANSITIONS.with(|cell| {
        cell.borrow_mut()
            .retain(|e| e.target != target || e.scrubbed || has_matching_spec(next, e));
    });
}

/// Active transition override entry for applying during cascade.
pub(super) struct TransitionOverride {
    pub(super) property: String,
    pub(super) from_val: String,
    pub(super) to_val: String,
    pub(super) eased: f32,
    pub(super) allow_keywords: bool,
    pub(super) behavior: TransitionBehavior,
}

/// Return active (non-finished) transition overrides matching `next` for an element.
pub(super) fn matching_active_overrides(
    target: TransitionTarget,
    next: &ComputedStyle,
    next_custom: &FxHashMap<String, String>,
    next_sizing: &FxHashMap<String, String>,
) -> Vec<TransitionOverride> {
    ACTIVE_TRANSITIONS.with(|cell| {
        let list = cell.borrow();
        let mut out = Vec::new();
        for e in list.iter() {
            if e.target != target || e.finished {
                continue;
            }
            let current_target = if e.property.starts_with("--") {
                next_custom.get(&e.property).cloned()
            } else if is_sizing_prop(&e.property) {
                sizing_kw_override(next_sizing, next, &e.property)
                    .map(str::to_owned)
                    .or_else(|| extract_computed_prop(next, &e.property))
            } else {
                extract_computed_prop(next, &e.property)
            };
            if current_target.as_deref() == Some(e.to_val.as_str())
                && (e.scrubbed || has_matching_spec(next, e))
            {
                out.push(TransitionOverride {
                    property: e.property.clone(),
                    from_val: e.from_val.clone(),
                    to_val: e.to_val.clone(),
                    eased: e.progress_at(e.current_time_ms),
                    allow_keywords: e.allow_keywords,
                    behavior: e.behavior,
                });
            }
        }
        out
    })
}

/// Return whether an element or pseudo-element has any non-finished tracked CSS transition.
pub(super) fn has_active_transition(target: TransitionTarget) -> bool {
    ACTIVE_TRANSITIONS.with(|c| c.borrow().iter().any(|e| e.target == target && !e.finished))
}

/// Return all active (non-finished) CSS transitions for the given `SlabDom` pointer.
#[must_use]
pub fn active_transitions_for_dom(dom_ptr: usize) -> Vec<ActiveTransitionSnapshot> {
    ACTIVE_TRANSITIONS.with(|cell| {
        cell.borrow()
            .iter()
            .filter(|e| e.target.dom_ptr == dom_ptr && !e.finished)
            .map(ActiveTransition::to_snapshot)
            .collect()
    })
}

/// Return all active (non-finished) CSS transitions for a specific element slot.
#[must_use]
pub fn active_transitions_for_element(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
) -> Vec<ActiveTransitionSnapshot> {
    ACTIVE_TRANSITIONS.with(|cell| {
        cell.borrow()
            .iter()
            .filter(|e| {
                e.target.dom_ptr == dom_ptr
                    && e.target.slot_index == slot_index
                    && e.target.generation == generation
                    && !e.finished
            })
            .map(ActiveTransition::to_snapshot)
            .collect()
    })
}

/// Read the current playback time in milliseconds for a tracked CSS transition.
#[must_use]
pub fn get_active_transition_time(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    pseudo: Option<PseudoElementKind>,
    property: &str,
) -> Option<f64> {
    let target = make_target(dom_ptr, slot_index, generation, pseudo);
    ACTIVE_TRANSITIONS.with(|cell| {
        cell.borrow()
            .iter()
            .find(|e| e.matches_prop(target, property))
            .map(|e| e.current_time_ms)
    })
}

/// Scrub an active CSS transition's `currentTime` in milliseconds.
#[must_use]
pub fn set_active_transition_time(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    pseudo: Option<PseudoElementKind>,
    property: &str,
    time_ms: f64,
) -> Option<TransitionScrubResult> {
    let target = make_target(dom_ptr, slot_index, generation, pseudo);
    ACTIVE_TRANSITIONS.with(|cell| {
        let mut list = cell.borrow_mut();
        let entry = list.iter_mut().find(|e| e.matches_prop(target, property))?;
        entry.current_time_ms = time_ms;
        entry.scrubbed = true;
        let was_finished = entry.finished;
        entry.finished = time_ms >= entry.end_time_ms();
        let play_state = if entry.finished {
            "finished"
        } else {
            "running"
        };
        Some(TransitionScrubResult {
            just_finished: entry.finished && !was_finished,
            elapsed_time_s: entry.duration_ms / 1000.0,
            play_state,
        })
    })
}

/// Mark an active CSS transition as finished at its end time.
#[must_use]
pub fn finish_active_transition(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    pseudo: Option<PseudoElementKind>,
    property: &str,
) -> Option<TransitionScrubResult> {
    let target = make_target(dom_ptr, slot_index, generation, pseudo);
    let end_ms = ACTIVE_TRANSITIONS.with(|cell| {
        cell.borrow()
            .iter()
            .find(|e| e.matches_prop(target, property))
            .map(ActiveTransition::end_time_ms)
    })?;
    set_active_transition_time(dom_ptr, slot_index, generation, pseudo, property, end_ms)
}

/// Cancel and remove a tracked CSS transition.
pub fn cancel_active_transition(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    pseudo: Option<PseudoElementKind>,
    property: &str,
) {
    let target = make_target(dom_ptr, slot_index, generation, pseudo);
    ACTIVE_TRANSITIONS.with(|c| c.borrow_mut().retain(|e| !e.matches_prop(target, property)));
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_matching_transitions(
    target: TransitionTarget,
    prev: &ComputedStyle,
    next: &ComputedStyle,
    prev_custom: &FxHashMap<String, String>,
    next_custom: &FxHashMap<String, String>,
    prev_sizing: &FxHashMap<String, String>,
    next_sizing: &FxHashMap<String, String>,
    out: &mut ComputedStyle,
    mut flags: InheritedFlags,
) {
    let mut seen_phys: Vec<String> = Vec::new();
    for spec in &next.transitions {
        if spec.property.eq_ignore_ascii_case("none")
            || spec.duration_ms <= 0.0
            || spec.duration_ms + spec.delay_ms <= 0.0
        {
            continue;
        }
        let eased = transition_initial_progress(spec);
        let mut run = |prop: &str| {
            let expanded = box_shorthand_sides(prop);
            let target_props: &[&str] = if expanded.is_empty() {
                std::slice::from_ref(&prop)
            } else {
                expanded
            };
            for &tp in target_props {
                let phys = if tp.starts_with("--") {
                    tp
                } else {
                    logical_to_physical_prop(next, tp)
                };
                if seen_phys.iter().any(|p| p == phys) {
                    continue;
                }
                if apply_single_transition(
                    target,
                    prev,
                    next,
                    prev_custom,
                    next_custom,
                    prev_sizing,
                    next_sizing,
                    out,
                    &mut flags,
                    spec,
                    tp,
                    eased,
                ) {
                    seen_phys.push(phys.to_owned());
                }
            }
        };
        if spec.property.eq_ignore_ascii_case("all") {
            let has_axis_only = |s: &ComputedStyle| {
                s.background_longhands.as_deref().is_some_and(|l| {
                    l.position.is_none() && (l.position_x.is_some() || l.position_y.is_some())
                })
            };
            let skip_bg_pos = has_axis_only(prev) || has_axis_only(next);
            for &prop in TRANSITIONABLE_PROPS {
                if prop != "background-position" || !skip_bg_pos {
                    run(prop);
                }
            }
        } else {
            run(spec.property.as_str());
        }
    }
}

fn transition_initial_progress(spec: &TransitionSpec) -> f32 {
    if spec.delay_ms > 0.0 {
        return spec.timing_function.eval(0.0);
    }
    spec.timing_function
        .eval(((-spec.delay_ms) / spec.duration_ms).clamp(0.0, 1.0))
}

fn interp_transition_val(p: &str, f: &str, t: &str, e: f32, ak: bool) -> String {
    (p == "object-view-box")
        .then(|| super::values::try_interp_object_view_box(f, t, e))
        .flatten()
        .unwrap_or_else(|| interpolate_css_value_with_options(p, f, t, e, ak))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_interpolated_transition(
    out: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    prop: &str,
    from_val: &str,
    to_val: &str,
    eased: f32,
    allow_kw: bool,
) {
    if prop.starts_with("--") {
        set_computed_custom_prop(
            out,
            prop,
            interpolate_css_value_with_options(prop, from_val, to_val, eased, allow_kw),
        );
        return;
    }
    let val = interp_transition_val(prop, from_val, to_val, eased, allow_kw);
    if val.starts_with("calc-size(") {
        set_calc_size_prop(out, prop, val);
    } else if is_sizing_prop(prop)
        && matches!(
            val.as_str(),
            "min-content" | "max-content" | "fit-content" | "stretch"
        )
    {
        if matches!(prop, "width" | "height" | "block-size" | "inline-size") {
            if allow_kw {
                set_calc_size_prop(out, prop, format!("calc-size({val}, size)"));
            } else {
                let phys = logical_to_physical_prop(out, prop);
                apply_cascaded_declaration(out, flags, phys, &val);
            }
        }
    } else {
        let phys = logical_to_physical_prop(out, prop);
        apply_cascaded_declaration(out, flags, phys, &val);
    }
}

/// Return the sides that the box shorthand `prop` sets, or nothing for another property.
fn box_shorthand_sides(prop: &str) -> &'static [&'static str] {
    match prop {
        "padding" => &[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ],
        "padding-inline" => &["padding-inline-start", "padding-inline-end"],
        "padding-block" => &["padding-block-start", "padding-block-end"],
        "margin-inline" => &["margin-inline-start", "margin-inline-end"],
        "margin-block" => &["margin-block-start", "margin-block-end"],
        _ => &[],
    }
}

/// Store the sampled `val` of `prop` in `out`.
fn store_transition_value(
    prev: &ComputedStyle,
    out: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    prop: &str,
    from_val: &str,
    val: String,
    allow_keywords: bool,
) {
    if val.starts_with("calc-size(") {
        set_calc_size_prop(out, prop, val);
    } else if is_sizing_prop(prop)
        && matches!(
            val.as_str(),
            "min-content" | "max-content" | "fit-content" | "stretch"
        )
    {
        if matches!(prop, "width" | "height" | "block-size" | "inline-size") && allow_keywords {
            set_calc_size_prop(out, prop, format!("calc-size({val}, size)"));
        } else if val == from_val
            && let Some(pl) = extract_computed_prop(prev, prop)
        {
            let phys = logical_to_physical_prop(out, prop);
            apply_cascaded_declaration(out, flags, phys, &pl);
        }
    } else {
        let phys = logical_to_physical_prop(out, prop);
        apply_cascaded_declaration(out, flags, phys, &val);
    }
}

fn retarget_from_active(
    target: TransitionTarget,
    phys: &str,
    from_val: &str,
    to_val: &str,
) -> Option<String> {
    ACTIVE_TRANSITIONS.with(|cell| {
        let list = cell.borrow();
        let e = list.iter().find(|e| e.matches_prop(target, phys))?;
        if e.finished || e.to_val != from_val || e.to_val == to_val {
            return None;
        }
        let p = e.progress_at(e.current_time_ms);
        Some(interpolate_css_value_with_options(
            phys,
            &e.from_val,
            &e.to_val,
            p,
            e.allow_keywords,
        ))
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_single_transition(
    target: TransitionTarget,
    prev: &ComputedStyle,
    next: &ComputedStyle,
    prev_custom: &FxHashMap<String, String>,
    next_custom: &FxHashMap<String, String>,
    prev_sizing: &FxHashMap<String, String>,
    next_sizing: &FxHashMap<String, String>,
    out: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    spec: &TransitionSpec,
    prop: &str,
    eased: f32,
) -> bool {
    if prop.starts_with("--") {
        if let (Some(f), Some(t)) = (prev_custom.get(prop), next_custom.get(prop))
            && f != t
        {
            let ak = next.interpolate_size_allow_keywords;
            let p = record_or_sample_transition(target, prop, f, t, spec, ak).unwrap_or(eased);
            apply_interpolated_transition(out, flags, prop, f, t, p, ak);
            return true;
        }
        return false;
    }
    if is_discrete_prop(prop) && spec.behavior == TransitionBehavior::Normal {
        return false;
    }
    let phys = logical_to_physical_prop(next, prop);
    let (Some(mut from_val), Some(mut to_val)) = (
        extract_computed_prop(prev, phys),
        extract_computed_prop(next, phys),
    ) else {
        return false;
    };
    if is_sizing_prop(prop) {
        if let Some(k) = sizing_kw_override(prev_sizing, prev, prop) {
            from_val = k.to_owned();
        }
        if let Some(k) = sizing_kw_override(next_sizing, next, prop) {
            to_val = k.to_owned();
        }
    }
    if from_val == to_val {
        return false;
    }
    let ak = next.interpolate_size_allow_keywords;
    if spec.behavior == TransitionBehavior::Normal
        && is_non_interpolable_keyword_transition(prop, &from_val, &to_val, ak)
    {
        return false;
    }
    if let Some(mid) = retarget_from_active(target, phys, &from_val, &to_val) {
        from_val = mid;
    }
    let p =
        record_or_sample_transition(target, phys, &from_val, &to_val, spec, ak).unwrap_or(eased);
    let val = interp_transition_val(phys, &from_val, &to_val, p, ak);
    store_transition_value(prev, out, flags, phys, &from_val, val, ak);
    true
}

fn sizing_kw_override<'a>(
    map: &'a FxHashMap<String, String>,
    style: &ComputedStyle,
    prop: &str,
) -> Option<&'a str> {
    let v = style.writing_mode.is_vertical();
    let alt = match (prop, v) {
        ("width", false) | ("height", true) => Some("inline-size"),
        ("height", false) | ("width", true) => Some("block-size"),
        ("min-width", false) | ("min-height", true) => Some("min-inline-size"),
        ("min-height", false) | ("min-width", true) => Some("min-block-size"),
        ("max-width", false) | ("max-height", true) => Some("max-inline-size"),
        ("max-height", false) | ("max-width", true) => Some("max-block-size"),
        _ => None,
    };
    let phys = super::anim_eval_props::logical_to_physical_sizing(style, prop);
    map.get(prop)
        .or_else(|| (phys != prop).then(|| map.get(phys)).flatten())
        .or_else(|| alt.and_then(|l| map.get(l)))
        .map(String::as_str)
        .or_else(|| super::anim_eval_css::stretch_size_override(style, prop))
}

pub(super) use super::anim_eval_css::is_discrete_prop;

#[cfg(test)]
mod tests {
    use super::super::anim_eval_css::stretch_size_override;
    use super::*;

    fn elem_target(dom_ptr: usize, slot_index: u32, generation: u32) -> TransitionTarget {
        make_target(dom_ptr, slot_index, generation, None)
    }

    #[test]
    fn replacing_delay_or_duration_resets_unscrubbed_transition() {
        let dom_ptr = 0xDEAD_BEEF_usize;
        let spec_a = TransitionSpec {
            property: "opacity".to_owned(),
            duration_ms: 100_000.0,
            timing_function: TimingFunction::Linear,
            delay_ms: -30_000.0,
            behavior: TransitionBehavior::Normal,
        };
        let spec_b = TransitionSpec {
            delay_ms: -60_000.0,
            ..spec_a.clone()
        };

        let t = elem_target(dom_ptr, 1, 1);
        assert_eq!(
            record_or_sample_transition(t, "opacity", "0", "1", &spec_a, false),
            None
        );
        assert_eq!(
            record_or_sample_transition(t, "opacity", "0", "1", &spec_a, false),
            Some(0.3)
        );
        // Same to_val with a different delay must start a fresh transition.
        assert_eq!(
            record_or_sample_transition(t, "opacity", "0", "1", &spec_b, false),
            None
        );
        assert_eq!(
            record_or_sample_transition(t, "opacity", "0", "1", &spec_b, false),
            Some(0.6)
        );

        let next_changed_spec = ComputedStyle {
            opacity: 1.0,
            transitions: vec![spec_a.clone()],
            ..ComputedStyle::default()
        };
        let empty = FxHashMap::default();
        assert!(matching_active_overrides(t, &next_changed_spec, &empty, &empty).is_empty());

        let next_matching = ComputedStyle {
            opacity: 1.0,
            transitions: vec![spec_b],
            ..ComputedStyle::default()
        };
        let ovs = matching_active_overrides(t, &next_matching, &empty, &empty);
        assert_eq!(ovs.len(), 1);
        assert!((ovs[0].eased - 0.6).abs() < 1e-4);

        // Scrubbing via JS overrides even if next.transitions no longer matches.
        let scrub = set_active_transition_time(dom_ptr, 1, 1, None, "opacity", 20_000.0);
        assert!(scrub.is_some());
        let scrubbed_ovs = matching_active_overrides(t, &next_changed_spec, &empty, &empty);
        assert_eq!(scrubbed_ovs.len(), 1);
        assert!((scrubbed_ovs[0].eased - 0.8).abs() < 1e-4);

        cancel_active_transition(dom_ptr, 1, 1, None, "opacity");
    }

    #[test]
    fn stretch_size_flag_overrides_transition_endpoint() {
        let stretched = ComputedStyle {
            min_width: super::super::types::Length::Percent(100.0),
            stretch_size_flags: 1u8 << 0,
            ..ComputedStyle::default()
        };
        assert_eq!(
            stretch_size_override(&stretched, "min-width"),
            Some("stretch")
        );
        assert_eq!(
            stretch_size_override(&stretched, "min-inline-size"),
            Some("stretch")
        );
        assert_eq!(stretch_size_override(&stretched, "max-width"), None);
        assert!(is_non_interpolable_keyword_transition(
            "min-width",
            "0px",
            "stretch",
            false
        ));
    }

    #[test]
    fn allow_keywords_preserves_intrinsic_sizing_at_zero_progress() {
        let mut out = ComputedStyle {
            width: super::super::types::Length::Px(100.0),
            interpolate_size_allow_keywords: true,
            ..ComputedStyle::default()
        };
        let mut flags = InheritedFlags::default();
        apply_interpolated_transition(
            &mut out,
            &mut flags,
            "inline-size",
            "max-content",
            "100px",
            0.0,
            true,
        );
        assert_eq!(
            out.computed_colors
                .as_deref()
                .and_then(|m| m.get("width"))
                .map(String::as_str),
            Some("calc-size(max-content, size)")
        );
    }

    #[test]
    fn interpolates_object_view_box_shapes() {
        assert_eq!(
            super::super::values::try_interp_object_view_box(
                "inset(10% 10% 20% 20%)",
                "inset(20% 20% 30% 30%)",
                0.5
            )
            .as_deref(),
            Some("inset(15% 15% 25% 25%)")
        );
        assert_eq!(
            super::super::values::try_interp_object_view_box(
                "rect(10px 20px 30px 40px)",
                "rect(20px 30px 40px 50px)",
                0.5
            )
            .as_deref(),
            Some("rect(15px 25px 35px 45px)")
        );
        assert_eq!(
            super::super::values::try_interp_object_view_box(
                "xywh(10px 20px 30px 40px)",
                "xywh(20px 30px 40px 50px)",
                0.5
            )
            .as_deref(),
            Some("xywh(15px 25px 35px 45px)")
        );
        assert_eq!(
            super::super::values::try_interp_object_view_box(
                "inset(10%)",
                "rect(10px 20px 30px 40px)",
                0.5
            ),
            None
        );
    }

    #[test]
    fn transitionable_props_order_and_text_decor_discrete_entries() {
        let pos_x = TRANSITIONABLE_PROPS
            .iter()
            .position(|&p| p == "background-position-x")
            .expect("background-position-x");
        let pos_y = TRANSITIONABLE_PROPS
            .iter()
            .position(|&p| p == "background-position-y")
            .expect("background-position-y");
        let pos = TRANSITIONABLE_PROPS
            .iter()
            .position(|&p| p == "background-position")
            .expect("background-position");
        assert!(pos > pos_x && pos > pos_y);
        for prop in [
            "text-emphasis-position",
            "text-emphasis-style",
            "text-underline-position",
        ] {
            assert!(
                TRANSITIONABLE_PROPS.contains(&prop),
                "{prop} missing from TRANSITIONABLE_PROPS"
            );
        }
    }

    #[test]
    fn transition_all_preserves_multilayer_background_position_y() {
        let mut prev = ComputedStyle::default();
        let mut next = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_cascaded_declaration(
            &mut prev,
            &mut flags,
            "background-position-y",
            "300px, 400px",
        );
        apply_cascaded_declaration(
            &mut next,
            &mut flags,
            "background-position-y",
            "500px, 600px, 700px",
        );
        next.transitions.push(TransitionSpec {
            property: "all".to_owned(),
            duration_ms: 1000.0,
            delay_ms: -500.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        });
        let mut out = next.clone();
        let empty = FxHashMap::default();
        apply_matching_transitions(
            elem_target(0xBEEF, 1, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out,
            InheritedFlags::default(),
        );
        let pos_y = out
            .background_longhands
            .as_deref()
            .and_then(|l| l.position_y.as_deref());
        assert_eq!(pos_y, Some("400px, 500px, 500px, 450px, 450px, 550px"));
    }

    #[test]
    fn transition_all_interpolates_background_position_shorthand() {
        let mut prev = ComputedStyle::default();
        let mut next = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_cascaded_declaration(
            &mut prev,
            &mut flags,
            "background-position",
            "center center",
        );
        apply_cascaded_declaration(
            &mut next,
            &mut flags,
            "background-position",
            "right 20px top 20px",
        );
        next.transitions.push(TransitionSpec {
            property: "all".to_owned(),
            duration_ms: 1000.0,
            delay_ms: -250.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        });
        let mut out = next.clone();
        let empty = FxHashMap::default();
        apply_matching_transitions(
            elem_target(0xBEEF, 2, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out,
            InheritedFlags::default(),
        );
        let pos = out
            .background_longhands
            .as_deref()
            .and_then(|l| l.position.as_deref());
        assert_eq!(pos, Some("calc(62.5% + -5px) calc(37.5% + 5px)"));
    }

    #[test]
    fn background_image_url_is_discrete_under_normal_transition_behavior() {
        let mut prev = ComputedStyle::default();
        let mut next = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_cascaded_declaration(
            &mut prev,
            &mut flags,
            "background-image",
            "url(\"support/one.gif\")",
        );
        apply_cascaded_declaration(
            &mut next,
            &mut flags,
            "background-image",
            "url(\"support/two.gif\")",
        );
        next.transitions.push(TransitionSpec {
            property: "all".to_owned(),
            duration_ms: 2000.0,
            delay_ms: 0.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        });
        let mut out = next.clone();
        let empty = FxHashMap::default();
        apply_matching_transitions(
            elem_target(0xC0DE, 3, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out,
            InheritedFlags::default(),
        );
        assert_eq!(
            extract_computed_prop(&out, "background-image").as_deref(),
            Some("url(\"support/two.gif\")")
        );
        assert!(!has_active_transition(elem_target(0xC0DE, 3, 1)));
    }

    #[test]
    fn logical_transition_updates_on_writing_mode_change() {
        use super::super::types::Length;
        use super::super::writing_bidi::WritingMode;
        let empty = FxHashMap::default();
        let make_spec = |prop: &str| TransitionSpec {
            property: prop.to_owned(),
            duration_ms: 10_000.0,
            delay_ms: -5_000.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        };

        // Case 1: increased interpolating properties on writing-mode change.
        let prev1 = ComputedStyle {
            width: Length::Px(0.0),
            height: Length::Px(200.0),
            ..ComputedStyle::default()
        };
        let next1 = ComputedStyle {
            writing_mode: WritingMode::VerticalRl,
            width: Length::Px(100.0),
            height: Length::Px(200.0),
            transitions: vec![make_spec("block-size"), make_spec("height")],
            ..ComputedStyle::default()
        };
        let mut out1 = next1.clone();
        apply_matching_transitions(
            elem_target(0xB001, 1, 1),
            &prev1,
            &next1,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out1,
            InheritedFlags::default(),
        );
        assert_eq!(
            extract_computed_prop(&out1, "width").as_deref(),
            Some("50px")
        );

        // Case 2: decreased interpolating properties retargets running width transition.
        let _ = record_or_sample_transition(
            elem_target(0xB002, 2, 1),
            "width",
            "100px",
            "500px",
            &make_spec("width"),
            false,
        );
        let prev2 = ComputedStyle {
            width: Length::Px(500.0),
            height: Length::Px(200.0),
            ..ComputedStyle::default()
        };
        let next2 = ComputedStyle {
            writing_mode: WritingMode::VerticalRl,
            width: Length::Px(200.0),
            height: Length::Px(100.0),
            transitions: vec![make_spec("width"), make_spec("block-size")],
            ..ComputedStyle::default()
        };
        let mut out2 = next2.clone();
        apply_matching_transitions(
            elem_target(0xB002, 2, 1),
            &prev2,
            &next2,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out2,
            InheritedFlags::default(),
        );
        assert_eq!(
            extract_computed_prop(&out2, "width").as_deref(),
            Some("250px")
        );
    }

    #[test]
    fn logical_transition_updates_on_direction_change() {
        use crate::text_shaping::TextDirection;
        let empty = FxHashMap::default();
        let spec = TransitionSpec {
            property: "margin-inline-start".to_owned(),
            duration_ms: 10_000.0,
            delay_ms: -5_000.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        };
        let mut prev = ComputedStyle::default();
        prev.margin.left = 100.0;
        let mut next = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            transitions: vec![spec],
            ..ComputedStyle::default()
        };
        next.margin.left = 200.0;
        next.margin.right = 100.0;
        let mut out = next.clone();
        apply_matching_transitions(
            elem_target(0xB003, 3, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out,
            InheritedFlags::default(),
        );
        assert_eq!(
            extract_computed_prop(&out, "margin-right").as_deref(),
            Some("50px")
        );
        assert_eq!(
            extract_computed_prop(&out, "margin-left").as_deref(),
            Some("200px")
        );
    }

    #[test]
    fn padding_inline_matches_physical_active_override() {
        let empty = FxHashMap::default();
        let spec = TransitionSpec {
            property: "padding-inline".to_owned(),
            duration_ms: 1_000.0,
            delay_ms: -300.0,
            timing_function: TimingFunction::Linear,
            behavior: TransitionBehavior::Normal,
        };
        let mut prev = ComputedStyle::default();
        prev.padding.left = 10.0;
        prev.padding.right = 10.0;
        let mut next = ComputedStyle {
            transitions: vec![spec],
            ..ComputedStyle::default()
        };
        next.padding.left = 20.0;
        next.padding.right = 20.0;
        let mut out = next.clone();
        apply_matching_transitions(
            elem_target(0xB004, 4, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &empty,
            &empty,
            &mut out,
            InheritedFlags::default(),
        );
        let overrides = matching_active_overrides(elem_target(0xB004, 4, 1), &next, &empty, &empty);
        assert_eq!(overrides.len(), 2);
        assert!(overrides.iter().any(|o| o.property == "padding-left"));
        assert!(overrides.iter().any(|o| o.property == "padding-right"));
    }

    #[test]
    fn transition_all_reads_logical_sizing_keywords() {
        use super::super::types::Length;
        let empty = FxHashMap::default();
        let mut prev_sizing = FxHashMap::default();
        prev_sizing.insert("inline-size".to_owned(), "max-content".to_owned());
        let mut next_sizing = FxHashMap::default();
        next_sizing.insert("min-block-size".to_owned(), "min-content".to_owned());
        let prev = ComputedStyle {
            min_height: Length::Px(200.0),
            ..ComputedStyle::default()
        };
        let next = ComputedStyle {
            interpolate_size_allow_keywords: true,
            transitions: vec![TransitionSpec {
                property: "all".to_owned(),
                duration_ms: 1_000.0,
                delay_ms: -500.0,
                timing_function: TimingFunction::Linear,
                behavior: TransitionBehavior::Normal,
            }],
            ..ComputedStyle::default()
        };
        let mut out = next.clone();
        apply_matching_transitions(
            elem_target(0xB005, 5, 1),
            &prev,
            &next,
            &empty,
            &empty,
            &prev_sizing,
            &next_sizing,
            &mut out,
            InheritedFlags::default(),
        );
        assert_eq!(
            sizing_kw_override(&prev_sizing, &prev, "width"),
            Some("max-content")
        );
        assert_eq!(
            sizing_kw_override(&next_sizing, &next, "min-height"),
            Some("min-content")
        );
        assert_eq!(
            out.computed_colors
                .as_deref()
                .and_then(|m| m.get("min-height"))
                .map(String::as_str),
            Some("calc-size(min-content, 100px + size * 0.5)")
        );
    }

    #[test]
    fn pseudo_element_transitions_do_not_collide_with_owner_element() {
        let dom_ptr = 0xCAFE_1234_usize;
        let spec = TransitionSpec {
            property: "background-color".to_owned(),
            duration_ms: 100_000.0,
            timing_function: TimingFunction::Linear,
            delay_ms: 0.0,
            behavior: TransitionBehavior::Normal,
        };
        let owner = elem_target(dom_ptr, 7, 1);
        let before = TransitionTarget {
            pseudo: Some(PseudoElementKind::Before),
            ..owner
        };
        let after = TransitionTarget {
            pseudo: Some(PseudoElementKind::After),
            ..owner
        };
        assert_eq!(
            record_or_sample_transition(
                owner,
                "background-color",
                "rgb(0, 0, 0)",
                "rgb(255, 255, 255)",
                &spec,
                false
            ),
            None
        );
        assert_eq!(
            record_or_sample_transition(
                before,
                "background-color",
                "rgb(0, 0, 0)",
                "rgb(255, 0, 0)",
                &spec,
                false
            ),
            None
        );
        assert_eq!(
            record_or_sample_transition(
                after,
                "background-color",
                "rgb(0, 0, 0)",
                "rgb(0, 0, 255)",
                &spec,
                false
            ),
            None
        );
        let snaps = active_transitions_for_element(dom_ptr, 7, 1);
        assert_eq!(snaps.len(), 3);
        assert!(snaps.iter().any(|s| s.pseudo.is_none()));
        assert!(
            snaps
                .iter()
                .any(|s| s.pseudo == Some(PseudoElementKind::Before))
        );
        assert!(
            snaps
                .iter()
                .any(|s| s.pseudo == Some(PseudoElementKind::After))
        );

        verify_pseudo_transition_controls(dom_ptr);
    }

    fn verify_pseudo_transition_controls(dom_ptr: usize) {
        let scrub = set_active_transition_time(
            dom_ptr,
            7,
            1,
            Some(PseudoElementKind::Before),
            "background-color",
            50_000.0,
        );
        assert!(scrub.is_some());
        assert_eq!(
            get_active_transition_time(
                dom_ptr,
                7,
                1,
                Some(PseudoElementKind::Before),
                "background-color",
            ),
            Some(50_000.0)
        );
        assert_eq!(
            get_active_transition_time(dom_ptr, 7, 1, None, "background-color"),
            Some(0.0)
        );
        let fin = finish_active_transition(
            dom_ptr,
            7,
            1,
            Some(PseudoElementKind::Before),
            "background-color",
        );
        assert!(fin.is_some_and(|r| r.just_finished));
        cancel_active_transition(
            dom_ptr,
            7,
            1,
            Some(PseudoElementKind::After),
            "background-color",
        );
        assert_eq!(
            get_active_transition_time(
                dom_ptr,
                7,
                1,
                Some(PseudoElementKind::After),
                "background-color",
            ),
            None
        );
        assert!(get_active_transition_time(dom_ptr, 7, 1, None, "background-color").is_some());
        cancel_active_transition(dom_ptr, 7, 1, None, "background-color");
        cancel_active_transition(
            dom_ptr,
            7,
            1,
            Some(PseudoElementKind::Before),
            "background-color",
        );
    }

    #[test]
    fn prune_stale_transitions_prevents_cross_transition_retarget() {
        let dom_ptr = 0xCAFE_BABE_usize;
        let t = elem_target(dom_ptr, 42, 1);
        let spec = TransitionSpec {
            property: "margin-inline-start".to_owned(),
            duration_ms: 10_000.0,
            timing_function: TimingFunction::Linear,
            delay_ms: -5_000.0,
            behavior: TransitionBehavior::Normal,
        };
        assert_eq!(
            record_or_sample_transition(t, "margin-left", "0px", "100px", &spec, false),
            None
        );

        let cleared = ComputedStyle::default();
        prune_stale_transitions(t, &cleared);
        assert_eq!(
            get_active_transition_time(dom_ptr, 42, 1, None, "margin-left"),
            None
        );
        assert_eq!(
            retarget_from_active(t, "margin-left", "100px", "200px"),
            None
        );

        // Scrubbed transitions survive spec removal.
        assert_eq!(
            record_or_sample_transition(t, "margin-left", "0px", "100px", &spec, false),
            None
        );
        assert!(set_active_transition_time(dom_ptr, 42, 1, None, "margin-left", 1_000.0).is_some());
        prune_stale_transitions(t, &cleared);
        assert!(get_active_transition_time(dom_ptr, 42, 1, None, "margin-left").is_some());
        cancel_active_transition(dom_ptr, 42, 1, None, "margin-left");
    }
}
