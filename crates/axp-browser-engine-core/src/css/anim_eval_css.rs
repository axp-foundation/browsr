//! Active CSS `@keyframes` animation tracking and scrubbing registry for `getAnimations()`.

use std::cell::{Cell, RefCell};

use super::keyframes::AnimationSpec;

struct ActiveCssAnim {
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    name: String,
    duration_ms: f64,
    delay_ms: f64,
    current_time_ms: f64,
    finished: bool,
}

/// Snapshot of an active CSS `@keyframes` animation exposed to `CSSAnimation` JS wrappers.
#[derive(Clone, Debug)]
pub struct ActiveCssAnimationSnapshot {
    /// Raw pointer identity of the owning `SlabDom`.
    pub dom_ptr: usize,
    /// Slab index of the target element.
    pub slot_index: u32,
    /// Generation of the target element.
    pub generation: u32,
    /// `@keyframes` animation name.
    pub name: String,
    /// Animation duration in milliseconds.
    pub duration_ms: f64,
    /// Animation delay in milliseconds.
    pub delay_ms: f64,
    /// Current playback time in milliseconds.
    pub current_time_ms: f64,
    /// Whether the animation has finished.
    pub finished: bool,
}

impl ActiveCssAnim {
    fn to_snapshot(&self) -> ActiveCssAnimationSnapshot {
        ActiveCssAnimationSnapshot {
            dom_ptr: self.dom_ptr,
            slot_index: self.slot_index,
            generation: self.generation,
            name: self.name.clone(),
            duration_ms: self.duration_ms,
            delay_ms: self.delay_ms,
            current_time_ms: self.current_time_ms,
            finished: self.finished,
        }
    }
}

thread_local! {
    static PENDING_ANIM_ELAPSED_MS: Cell<Option<f64>> = const { Cell::new(None) };
    static ACTIVE_CSS_ANIMATIONS: RefCell<Vec<ActiveCssAnim>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn set_pending_anim_elapsed_ms(elapsed_ms: Option<f64>) {
    PENDING_ANIM_ELAPSED_MS.with(|c| c.set(elapsed_ms));
}

pub(super) fn take_pending_anim_elapsed_ms() -> Option<f64> {
    PENDING_ANIM_ELAPSED_MS.with(|c| c.take())
}

/// Register or return an existing active CSS animation snapshot for an element.
#[must_use]
pub fn sync_active_css_animation(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    spec: &AnimationSpec,
) -> Option<ActiveCssAnimationSnapshot> {
    let name = spec.name.as_deref()?;
    let (dur, delay) = (
        f64::from(spec.duration_ms.max(0.0)),
        f64::from(spec.delay_ms),
    );
    ACTIVE_CSS_ANIMATIONS.with(|cell| {
        let mut list = cell.borrow_mut();
        if let Some(e) = list.iter_mut().find(|e| {
            e.dom_ptr == dom_ptr
                && e.slot_index == slot_index
                && e.generation == generation
                && e.name == name
        }) {
            e.duration_ms = dur;
            e.delay_ms = delay;
            return Some(e.to_snapshot());
        }
        let entry = ActiveCssAnim {
            dom_ptr,
            slot_index,
            generation,
            name: name.to_owned(),
            duration_ms: dur,
            delay_ms: delay,
            current_time_ms: 0.0,
            finished: false,
        };
        let snap = entry.to_snapshot();
        list.push(entry);
        Some(snap)
    })
}

/// Return all tracked active CSS animations for `dom_ptr`.
#[must_use]
pub fn active_css_animations_for_dom(dom_ptr: usize) -> Vec<ActiveCssAnimationSnapshot> {
    ACTIVE_CSS_ANIMATIONS.with(|c| {
        c.borrow()
            .iter()
            .filter(|e| e.dom_ptr == dom_ptr && !e.finished)
            .map(ActiveCssAnim::to_snapshot)
            .collect()
    })
}

/// Update `currentTime` in milliseconds for a tracked CSS animation.
pub fn set_active_css_animation_time(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    name: &str,
    time_ms: f64,
) -> Option<f64> {
    ACTIVE_CSS_ANIMATIONS.with(|cell| {
        let mut list = cell.borrow_mut();
        let e = list.iter_mut().find(|e| {
            e.dom_ptr == dom_ptr
                && e.slot_index == slot_index
                && e.generation == generation
                && e.name == name
        })?;
        e.current_time_ms = time_ms;
        e.finished = time_ms >= e.delay_ms.max(0.0) + e.duration_ms;
        Some(e.current_time_ms)
    })
}

/// Read `currentTime` in milliseconds for a tracked CSS animation.
#[must_use]
pub fn get_active_css_animation_time(
    dom_ptr: usize,
    slot_index: u32,
    generation: u32,
    name: &str,
) -> Option<f64> {
    ACTIVE_CSS_ANIMATIONS.with(|cell| {
        cell.borrow()
            .iter()
            .find(|e| {
                e.dom_ptr == dom_ptr
                    && e.slot_index == slot_index
                    && e.generation == generation
                    && e.name == name
            })
            .map(|e| e.current_time_ms)
    })
}

/// Remove a tracked CSS animation.
pub fn cancel_active_css_animation(dom_ptr: usize, slot_index: u32, generation: u32, name: &str) {
    ACTIVE_CSS_ANIMATIONS.with(|cell| {
        cell.borrow_mut().retain(|e| {
            !(e.dom_ptr == dom_ptr
                && e.slot_index == slot_index
                && e.generation == generation
                && e.name == name)
        });
    });
}

/// Interpolate a 1..2-value logical padding shorthand (`padding-inline` / `padding-block`).
pub(super) fn try_interp_pair_padding(from: &str, to: &str, t: f32) -> Option<String> {
    use super::anim_eval_props::{fmt_len, parse_interp_length};
    use super::types::Length;
    let ctx = super::units::LengthContext::default();
    let parse_two = |raw: &str| {
        let parts: Vec<Length> = raw
            .split_ascii_whitespace()
            .map(|tok| parse_interp_length("padding", tok, &ctx))
            .collect::<Option<_>>()?;
        match parts.as_slice() {
            [a] => Some([*a, *a]),
            [a, b] => Some([*a, *b]),
            _ => None,
        }
    };
    let (a, b) = (parse_two(from)?, parse_two(to)?);
    let sides: [String; 2] = std::array::from_fn(|i| {
        let mid = match super::keyframes_interp::interpolate_length(a[i], b[i], t) {
            Length::Px(px) => Length::Px(px.max(0.0)),
            Length::Percent(pct) => Length::Percent(pct.max(0.0)),
            other => other,
        };
        fmt_len(mid)
    });
    let [s, e] = sides;
    Some(if s == e { s } else { format!("{s} {e}") })
}

/// Interpolate a 1..4-value `padding` shorthand list component-wise, clamping negative values.
pub(super) fn try_interp_padding_shorthand(from: &str, to: &str, t: f32) -> Option<String> {
    use super::anim_eval_props::{fmt_len, parse_interp_length};
    use super::types::Length;
    let ctx = super::units::LengthContext::default();
    let parse_four = |raw: &str| {
        let parts: Vec<Length> = raw
            .split_ascii_whitespace()
            .map(|tok| parse_interp_length("padding", tok, &ctx))
            .collect::<Option<_>>()?;
        match parts.as_slice() {
            [a] => Some([*a, *a, *a, *a]),
            [a, b] => Some([*a, *b, *a, *b]),
            [a, b, c] => Some([*a, *b, *c, *b]),
            [a, b, c, d] => Some([*a, *b, *c, *d]),
            _ => None,
        }
    };
    let (a, b) = (parse_four(from)?, parse_four(to)?);
    let sides: [String; 4] = std::array::from_fn(|i| {
        let mid = match super::keyframes_interp::interpolate_length(a[i], b[i], t) {
            Length::Px(px) => Length::Px(px.max(0.0)),
            Length::Percent(pct) => Length::Percent(pct.max(0.0)),
            other => other,
        };
        fmt_len(mid)
    });
    let [top, right, bottom, left] = sides;
    Some(if top == right && right == bottom && bottom == left {
        top
    } else if top == bottom && right == left {
        format!("{top} {right}")
    } else if right == left {
        format!("{top} {right} {bottom}")
    } else {
        format!("{top} {right} {bottom} {left}")
    })
}

pub(super) fn fmt_display(d: super::types::Display) -> &'static str {
    use super::types::Display;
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

pub(super) fn stretch_size_override(
    style: &super::types::ComputedStyle,
    prop: &str,
) -> Option<&'static str> {
    let bit = match super::anim_eval_props::logical_to_physical_sizing(style, prop) {
        "min-width" => 1u8 << 0,
        "max-width" => 1u8 << 1,
        "min-height" => 1u8 << 2,
        "max-height" => 1u8 << 3,
        _ => return None,
    };
    (style.stretch_size_flags & bit != 0).then_some("stretch")
}

pub(super) fn is_discrete_prop(prop: &str) -> bool {
    matches!(
        prop,
        "display"
            | "visibility"
            | "position"
            | "text-decoration-line"
            | "text-decoration-style"
            | "text-emphasis-position"
            | "text-emphasis-style"
            | "text-underline-position"
            | "background-image"
            | "border-collapse"
            | "alignment-baseline"
            | "baseline-source"
            | "dominant-baseline"
            | "color-interpolation-filters"
            | "overlay"
    )
}
