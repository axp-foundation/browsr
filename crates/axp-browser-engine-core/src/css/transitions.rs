//! Typed CSS transitions, easing timing functions, animation longhands, and CSSOM serializers.

#![allow(dead_code)]

use std::hash::{Hash, Hasher};

use super::flex_grid::split_top_level_whitespace;
pub use super::keyframes::AnimationFillMode;
use super::keyframes::{parse_time_ms, unquote_ident};
use super::keyframes_interp::{eval_cubic_bezier, eval_steps};
use super::values::split_top_level_commas;

macro_rules! kw_enum {
    ($(#[$doc:meta])* $vis:vis enum $name:ident {
        $($(#[$vdoc:meta])* $var:ident => $kw:literal),+ $(,)?
    }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
        $vis enum $name {
            #[default]
            $($(#[$vdoc])* $var,)+
        }
        impl $name {
            /// Parse a canonical CSS keyword (ASCII case-insensitive).
            #[must_use]
            pub fn parse(value: &str) -> Option<Self> {
                match value.trim().to_ascii_lowercase().as_str() {
                    $($kw => Some(Self::$var),)+
                    _ => None,
                }
            }
            /// Return the canonical CSS keyword.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$var => $kw,)+ }
            }
            /// Hash discriminant into `h`.
            pub fn hash_into<H: Hasher>(&self, h: &mut H) {
                (*self as u8).hash(h);
            }
            /// Compare using exact discriminant equality.
            #[must_use]
            pub const fn eq_bits(&self, other: &Self) -> bool {
                *self as u8 == *other as u8
            }
        }
    };
}

kw_enum!(/// Step discontinuity position for CSS `steps(count, position)` easing functions.
pub enum StepPosition {
    /// Legacy alias for `jump-end` (`end`, default).
    End => "end",
    /// Legacy alias for `jump-start` (`start`).
    Start => "start",
    /// Jump occurs at the start of the first interval (`jump-start`).
    JumpStart => "jump-start",
    /// Jump occurs at the end of the last interval (`jump-end`).
    JumpEnd => "jump-end",
    /// No jump at either endpoint (`jump-none`, requires `count >= 2`).
    JumpNone => "jump-none",
    /// Jump occurs at both endpoints (`jump-both`).
    JumpBoth => "jump-both",
});

kw_enum!(/// CSS `transition-behavior` keyword (CSS Transitions Level 2).
pub enum TransitionBehavior {
    /// Transitions are not started for discrete properties (`normal`).
    Normal => "normal",
    /// Transitions can start for discrete properties (`allow-discrete`).
    AllowDiscrete => "allow-discrete",
});

kw_enum!(/// CSS `animation-direction` keyword.
pub enum AnimationDirection {
    /// Play forwards on every iteration (`normal`).
    Normal => "normal",
    /// Play backwards on every iteration (`reverse`).
    Reverse => "reverse",
    /// Alternate forwards and backwards starting forwards (`alternate`).
    Alternate => "alternate",
    /// Alternate backwards and forwards starting backwards (`alternate-reverse`).
    AlternateReverse => "alternate-reverse",
});

kw_enum!(/// CSS `animation-play-state` keyword.
pub enum AnimationPlayState {
    /// Animation advances normally (`running`).
    Running => "running",
    /// Animation is paused at its current progress (`paused`).
    Paused => "paused",
});

/// CSS `<easing-function>` for transitions and animations.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum TimingFunction {
    /// `ease` (`cubic-bezier(0.25, 0.1, 0.25, 1)`).
    #[default]
    Ease,
    /// `linear`.
    Linear,
    /// `ease-in` (`cubic-bezier(0.42, 0, 1, 1)`).
    EaseIn,
    /// `ease-out` (`cubic-bezier(0, 0, 0.58, 1)`).
    EaseOut,
    /// `ease-in-out` (`cubic-bezier(0.42, 0, 0.58, 1)`).
    EaseInOut,
    /// `cubic-bezier(x1, y1, x2, y2)` with `x1, x2` in `0.0..=1.0`.
    CubicBezier(f32, f32, f32, f32),
    /// `steps(count, position)` with `count >= 1` (`>= 2` for `jump-none`).
    Steps(u32, StepPosition),
    /// `linear(stop, stop, ...)` with `(output, input)` pairs in input order.
    LinearStops(&'static [(f32, f32)]),
}

impl TimingFunction {
    /// Parse a single CSS `<easing-function>` value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "ease" => Some(Self::Ease),
            "linear" => Some(Self::Linear),
            "ease-in" => Some(Self::EaseIn),
            "ease-out" => Some(Self::EaseOut),
            "ease-in-out" => Some(Self::EaseInOut),
            "step-start" => Some(Self::Steps(1, StepPosition::Start)),
            "step-end" => Some(Self::Steps(1, StepPosition::End)),
            _ if lower.starts_with("cubic-bezier(") && lower.ends_with(')') => {
                parse_cubic_bezier(&lower[13..lower.len() - 1])
            }
            _ if lower.starts_with("steps(") && lower.ends_with(')') => {
                parse_steps(&lower[6..lower.len() - 1])
            }
            _ if lower.starts_with("linear(") && lower.ends_with(')') => {
                super::easing_linear::parse_linear_stops(&lower[7..lower.len() - 1])
                    .map(Self::LinearStops)
            }
            _ => None,
        }
    }

    /// Evaluate this easing function at progress `t`.
    #[must_use]
    pub fn eval(self, t: f32) -> f32 {
        match self {
            Self::Linear => t,
            Self::Ease => eval_cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            Self::EaseIn => eval_cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            Self::EaseOut => eval_cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            Self::EaseInOut => eval_cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            Self::CubicBezier(x1, y1, x2, y2) => eval_cubic_bezier(x1, y1, x2, y2, t),
            Self::Steps(n, pos) => {
                let (jump_start, jumps) = match pos {
                    StepPosition::JumpStart | StepPosition::Start => (true, n),
                    StepPosition::JumpEnd | StepPosition::End => (false, n),
                    StepPosition::JumpNone => (false, n.saturating_sub(1)),
                    StepPosition::JumpBoth => (true, n.saturating_add(1)),
                };
                eval_steps(n, jump_start, jumps, t)
            }
            Self::LinearStops(stops) => super::easing_linear::eval_linear_stops(stops, t),
        }
    }

    /// Serialize this easing function per CSS Easing Functions L1 §2.4.
    #[must_use]
    pub fn to_css_string(self) -> String {
        match self {
            Self::Ease => "ease".to_owned(),
            Self::Linear => "linear".to_owned(),
            Self::EaseIn => "ease-in".to_owned(),
            Self::EaseOut => "ease-out".to_owned(),
            Self::EaseInOut => "ease-in-out".to_owned(),
            Self::CubicBezier(x1, y1, x2, y2) => format!(
                "cubic-bezier({}, {}, {}, {})",
                format_bezier_num(x1),
                format_bezier_num(y1),
                format_bezier_num(x2),
                format_bezier_num(y2)
            ),
            Self::Steps(n, StepPosition::End | StepPosition::JumpEnd) => format!("steps({n})"),
            Self::Steps(n, pos) => format!("steps({n}, {})", pos.as_str()),
            Self::LinearStops(stops) => super::easing_linear::format_linear_stops(stops),
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match *self {
            Self::Ease => 0u8.hash(h),
            Self::Linear => 1u8.hash(h),
            Self::EaseIn => 2u8.hash(h),
            Self::EaseOut => 3u8.hash(h),
            Self::EaseInOut => 4u8.hash(h),
            Self::CubicBezier(a, b, c, d) => {
                (5u8, a.to_bits(), b.to_bits(), c.to_bits(), d.to_bits()).hash(h);
            }
            Self::Steps(n, pos) => {
                6u8.hash(h);
                n.hash(h);
                pos.hash_into(h);
            }
            Self::LinearStops(stops) => {
                7u8.hash(h);
                for (output, input) in stops {
                    (output.to_bits(), input.to_bits()).hash(h);
                }
            }
        }
    }

    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::LinearStops(a), Self::LinearStops(b)) => a == b,
            (Self::Ease, Self::Ease)
            | (Self::Linear, Self::Linear)
            | (Self::EaseIn, Self::EaseIn)
            | (Self::EaseOut, Self::EaseOut)
            | (Self::EaseInOut, Self::EaseInOut) => true,
            (Self::CubicBezier(a1, b1, c1, d1), Self::CubicBezier(a2, b2, c2, d2)) => {
                [a1, b1, c1, d1].map(f32::to_bits) == [a2, b2, c2, d2].map(f32::to_bits)
            }
            (Self::Steps(n1, p1), Self::Steps(n2, p2)) => n1 == n2 && p1.eq_bits(&p2),
            _ => false,
        }
    }
}

/// Evaluate a CSS cubic-bezier easing curve at input progress `x`.
#[must_use]
pub fn solve_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    eval_cubic_bezier(x1, y1, x2, y2, x)
}

/// Single entry from a CSS `transition` shorthand or aligned longhand list.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionSpec {
    /// Transitioned CSS property name, `all`, or `none`.
    pub property: String,
    /// Transition duration in milliseconds (`>= 0.0`).
    pub duration_ms: f32,
    /// Easing timing function applied to the transition.
    pub timing_function: TimingFunction,
    /// Transition start delay in milliseconds (may be negative).
    pub delay_ms: f32,
    /// Controls whether discrete properties participate in transitions.
    pub behavior: TransitionBehavior,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self {
            property: "all".to_owned(),
            duration_ms: 0.0,
            timing_function: TimingFunction::Ease,
            delay_ms: 0.0,
            behavior: TransitionBehavior::Normal,
        }
    }
}

impl TransitionSpec {
    /// Serialize this transition entry for CSSOM computed style output.
    #[must_use]
    pub fn to_css_string(&self) -> String {
        let base = format!(
            "{} {} {} {}",
            self.property,
            format_time_ms(self.duration_ms),
            self.timing_function.to_css_string(),
            format_time_ms(self.delay_ms)
        );
        if self.behavior == TransitionBehavior::AllowDiscrete {
            format!("{base} allow-discrete")
        } else {
            base
        }
    }

    /// Hash this transition spec bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.property.hash(h);
        self.duration_ms.to_bits().hash(h);
        self.timing_function.hash_into(h);
        self.delay_ms.to_bits().hash(h);
        self.behavior.hash_into(h);
    }

    /// Compare two transition specs using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.property == other.property
            && self.duration_ms.to_bits() == other.duration_ms.to_bits()
            && self.timing_function.eq_bits(&other.timing_function)
            && self.delay_ms.to_bits() == other.delay_ms.to_bits()
            && self.behavior.eq_bits(&other.behavior)
    }
}

/// CSS `animation-iteration-count` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationIterationCount {
    /// Repeat a non-negative finite number of times.
    Finite(f32),
    /// Repeat indefinitely (`infinite`).
    Infinite,
}

impl Default for AnimationIterationCount {
    fn default() -> Self {
        Self::Finite(1.0)
    }
}

impl AnimationIterationCount {
    /// Parse a single CSS `animation-iteration-count` value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let t = value.trim();
        if t.eq_ignore_ascii_case("infinite") {
            return Some(Self::Infinite);
        }
        let n = t.parse::<f32>().ok()?;
        (n.is_finite() && n >= 0.0).then_some(Self::Finite(n))
    }

    /// Serialize this iteration count to CSS text.
    #[must_use]
    pub fn to_css_string(self) -> String {
        match self {
            Self::Infinite => "infinite".to_owned(),
            Self::Finite(n) => fmt_num(n),
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        match *self {
            Self::Infinite => 0u8.hash(h),
            Self::Finite(n) => (1u8, n.to_bits()).hash(h),
        }
    }

    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Infinite, Self::Infinite) => true,
            (Self::Finite(a), Self::Finite(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

/// Hash a slice of [`TransitionSpec`] values bit-exactly into `h`.
pub fn hash_transitions<H: Hasher>(specs: &[TransitionSpec], h: &mut H) {
    specs.len().hash(h);
    specs.iter().for_each(|s| s.hash_into(h));
}

/// Compare two [`TransitionSpec`] slices using float bit equality.
#[must_use]
pub fn transitions_eq_bits(a: &[TransitionSpec], b: &[TransitionSpec]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_bits(y))
}

/// Parse a CSS `transition` shorthand list.
#[must_use]
pub fn parse_transition_shorthand(raw: &str) -> Option<Vec<TransitionSpec>> {
    split_non_empty_commas(raw)?
        .into_iter()
        .map(parse_single_transition)
        .collect()
}

fn parse_single_transition(item: &str) -> Option<TransitionSpec> {
    let tokens = split_top_level_whitespace(item.trim());
    if tokens.is_empty() {
        return None;
    }
    let mut spec = TransitionSpec::default();
    let (mut time_count, mut saw_prop, mut saw_tf, mut saw_beh) = (0u8, false, false, false);
    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            match time_count {
                0 if ms >= 0.0 => spec.duration_ms = ms,
                1 => spec.delay_ms = ms,
                _ => return None,
            }
            time_count = time_count.saturating_add(1);
        } else if let Some(beh) = TransitionBehavior::parse(&lower) {
            if saw_beh {
                return None;
            }
            (spec.behavior, saw_beh) = (beh, true);
        } else if let Some(tf) = TimingFunction::parse(&lower) {
            if saw_tf {
                return None;
            }
            (spec.timing_function, saw_tf) = (tf, true);
        } else if !saw_prop && is_valid_transition_property(tok) {
            spec.property = if tok.starts_with("--") {
                tok.to_owned()
            } else {
                lower
            };
            saw_prop = true;
        } else {
            return None;
        }
    }
    Some(spec)
}

/// Parse a CSS `transition-property` list.
#[must_use]
pub fn parse_transition_property(raw: &str) -> Option<Vec<String>> {
    let items = split_non_empty_commas(raw)?;
    if items.len() > 1 && items.iter().any(|s| s.eq_ignore_ascii_case("none")) {
        return None;
    }
    items
        .into_iter()
        .map(|s| {
            is_valid_transition_property(s).then(|| {
                if s.starts_with("--") {
                    s.to_owned()
                } else {
                    s.to_ascii_lowercase()
                }
            })
        })
        .collect()
}

/// Parse a CSS `transition-duration` list in milliseconds (non-negative).
#[must_use]
pub fn parse_transition_duration(raw: &str) -> Option<Vec<f32>> {
    parse_time_list(raw, false)
}

/// Parse a CSS `transition-timing-function` list.
#[must_use]
pub fn parse_transition_timing_function(raw: &str) -> Option<Vec<TimingFunction>> {
    parse_list(raw, TimingFunction::parse)
}

/// Parse a CSS `transition-delay` list in milliseconds (negative allowed).
#[must_use]
pub fn parse_transition_delay(raw: &str) -> Option<Vec<f32>> {
    parse_time_list(raw, true)
}

/// Parse a CSS `transition-behavior` list.
#[must_use]
pub fn parse_transition_behavior(raw: &str) -> Option<Vec<TransitionBehavior>> {
    parse_list(raw, TransitionBehavior::parse)
}

/// Parse a CSS `animation-name` list (case-sensitive; `none` becomes `None`).
#[must_use]
pub fn parse_animation_name_list(raw: &str) -> Option<Vec<Option<String>>> {
    parse_list(raw, |item| {
        if item.eq_ignore_ascii_case("none") {
            return Some(None);
        }
        let u = unquote_ident(item);
        if u.is_empty() {
            None
        } else if u.eq_ignore_ascii_case("none") {
            Some(None)
        } else {
            Some(Some(u.to_owned()))
        }
    })
}

/// Parse a CSS `animation-duration` list in milliseconds (non-negative).
#[must_use]
pub fn parse_animation_duration_list(raw: &str) -> Option<Vec<f32>> {
    parse_time_list(raw, false)
}

/// Parse a CSS `animation-timing-function` list.
#[must_use]
pub fn parse_animation_timing_function_list(raw: &str) -> Option<Vec<TimingFunction>> {
    parse_list(raw, TimingFunction::parse)
}

/// Parse a CSS `animation-delay` list in milliseconds (negative allowed).
#[must_use]
pub fn parse_animation_delay_list(raw: &str) -> Option<Vec<f32>> {
    parse_time_list(raw, true)
}

/// Parse a CSS `animation-iteration-count` list.
#[must_use]
pub fn parse_animation_iteration_count_list(raw: &str) -> Option<Vec<AnimationIterationCount>> {
    parse_list(raw, AnimationIterationCount::parse)
}

/// Parse a CSS `animation-direction` list.
#[must_use]
pub fn parse_animation_direction_list(raw: &str) -> Option<Vec<AnimationDirection>> {
    parse_list(raw, AnimationDirection::parse)
}

/// Parse a CSS `animation-fill-mode` list.
#[must_use]
pub fn parse_animation_fill_mode_list(raw: &str) -> Option<Vec<AnimationFillMode>> {
    parse_list(raw, AnimationFillMode::parse)
}

/// Parse a CSS `animation-play-state` list.
#[must_use]
pub fn parse_animation_play_state_list(raw: &str) -> Option<Vec<AnimationPlayState>> {
    parse_list(raw, AnimationPlayState::parse)
}

/// Serialize a `transition` shorthand list for CSSOM output.
#[must_use]
pub fn format_transition_shorthand(specs: &[TransitionSpec]) -> String {
    join_fmt(specs, TransitionSpec::to_css_string)
}

/// Serialize a `transition-property` list for CSSOM output.
#[must_use]
pub fn format_transition_property(props: &[String]) -> String {
    props.join(", ")
}

/// Serialize a millisecond time list in CSS seconds (for example `0s, 0.3s, 1.5s`).
#[must_use]
pub fn format_time_list_ms(times_ms: &[f32]) -> String {
    join_fmt(times_ms, |t| format_time_ms(*t))
}

/// Serialize a `<easing-function>` list for CSSOM output.
#[must_use]
pub fn format_timing_function_list(fns: &[TimingFunction]) -> String {
    join_fmt(fns, |f| f.to_css_string())
}

/// Serialize a `transition-behavior` list for CSSOM output.
#[must_use]
pub fn format_transition_behavior_list(behaviors: &[TransitionBehavior]) -> String {
    join_fmt(behaviors, |b| b.as_str().to_owned())
}

/// Serialize an `animation-name` list for CSSOM output.
#[must_use]
pub fn format_animation_name_list(names: &[Option<String>]) -> String {
    names
        .iter()
        .map(|n| n.as_deref().unwrap_or("none"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Serialize an `animation-iteration-count` list for CSSOM output.
#[must_use]
pub fn format_animation_iteration_count_list(counts: &[AnimationIterationCount]) -> String {
    join_fmt(counts, |c| c.to_css_string())
}

/// Serialize an `animation-direction` list for CSSOM output.
#[must_use]
pub fn format_animation_direction_list(dirs: &[AnimationDirection]) -> String {
    join_fmt(dirs, |d| d.as_str().to_owned())
}

/// Serialize an `animation-fill-mode` list for CSSOM output.
#[must_use]
pub fn format_animation_fill_mode_list(modes: &[AnimationFillMode]) -> String {
    join_fmt(modes, |m| m.as_str().to_owned())
}

/// Serialize an `animation-play-state` list for CSSOM output.
#[must_use]
pub fn format_animation_play_state_list(states: &[AnimationPlayState]) -> String {
    join_fmt(states, |s| s.as_str().to_owned())
}

fn parse_list<T>(raw: &str, f: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    split_non_empty_commas(raw)?.into_iter().map(f).collect()
}

fn join_fmt<T>(items: &[T], f: impl Fn(&T) -> String) -> String {
    items.iter().map(f).collect::<Vec<_>>().join(", ")
}

fn parse_cubic_bezier(args_str: &str) -> Option<TimingFunction> {
    let args = split_top_level_commas(args_str);
    if args.len() != 4 {
        return None;
    }
    let nums: Vec<f32> = args
        .into_iter()
        .map(|s| s.parse::<f32>().ok().filter(|n| n.is_finite()))
        .collect::<Option<Vec<_>>>()?;
    let [x1, y1, x2, y2]: [f32; 4] = nums.try_into().ok()?;
    if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
        return None;
    }
    Some(TimingFunction::CubicBezier(x1, y1, x2, y2))
}

fn parse_steps(args_str: &str) -> Option<TimingFunction> {
    let args = split_top_level_commas(args_str);
    if args.is_empty() || args.len() > 2 {
        return None;
    }
    let count = args[0].parse::<u32>().ok().filter(|&n| n >= 1)?;
    let pos = match args.get(1) {
        Some(raw) => StepPosition::parse(raw)?,
        None => StepPosition::End,
    };
    if pos == StepPosition::JumpNone && count < 2 {
        return None;
    }
    Some(TimingFunction::Steps(count, pos))
}

fn parse_time_list(raw: &str, allow_negative: bool) -> Option<Vec<f32>> {
    parse_list(raw, |s| {
        parse_time_ms(s).filter(|&ms| allow_negative || ms >= 0.0)
    })
}

fn split_non_empty_commas(raw: &str) -> Option<Vec<&str>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts = split_top_level_commas(trimmed);
    parts.iter().all(|p| !p.is_empty()).then_some(parts)
}

fn is_valid_transition_property(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    ) {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '-' || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn format_time_ms(ms: f32) -> String {
    format!(
        "{}s",
        fmt_num(if ms.is_finite() { ms / 1000.0 } else { 0.0 })
    )
}

fn fmt_num(val: f32) -> String {
    if !val.is_finite() || val.abs() < 5e-7 {
        return "0".to_owned();
    }
    let s = format!("{val:.6}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t == "-0" || t.is_empty() {
        "0".to_owned()
    } else {
        t.to_owned()
    }
}

fn format_bezier_num(val: f32) -> String {
    if !val.is_finite() || val == 0.0 {
        return "0".to_owned();
    }
    format!("{val}")
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn hash_of<T>(item: &T, f: impl FnOnce(&T, &mut DefaultHasher)) -> u64 {
        let mut h = DefaultHasher::new();
        f(item, &mut h);
        h.finish()
    }

    #[test]
    fn cubic_bezier_solver_matches_chrome_curves() {
        assert!((TimingFunction::Ease.eval(0.0) - 0.0).abs() < 1e-6);
        assert!((TimingFunction::Ease.eval(0.5) - 0.8024).abs() < 1e-3);
        assert!((TimingFunction::Ease.eval(1.0) - 1.0).abs() < 1e-6);
        assert!((TimingFunction::Linear.eval(0.37) - 0.37).abs() < 1e-6);
        assert!((TimingFunction::EaseIn.eval(0.5) - 0.3154).abs() < 1e-3);
        assert!((TimingFunction::EaseOut.eval(0.5) - 0.6846).abs() < 1e-3);
        assert!((TimingFunction::EaseInOut.eval(0.5) - 0.5).abs() < 1e-3);

        let overshoot = TimingFunction::CubicBezier(0.34, 1.56, 0.64, 1.0);
        assert!(overshoot.eval(0.5) > 1.0);
        assert_eq!(TimingFunction::parse("cubic-bezier(1.2, 0, 0.5, 1)"), None);
        assert_eq!(TimingFunction::parse("cubic-bezier(0, 0, -0.1, 1)"), None);
        assert_eq!(TimingFunction::parse("cubic-bezier(0, 0, 1)"), None);
    }

    #[test]
    fn steps_easing_covers_all_positions() {
        let end = TimingFunction::Steps(4, StepPosition::JumpEnd);
        assert!((end.eval(0.0) - 0.0).abs() < 1e-6);
        assert!((end.eval(0.24) - 0.0).abs() < 1e-6);
        assert!((end.eval(0.25) - 0.25).abs() < 1e-6);
        assert!((end.eval(0.5) - 0.5).abs() < 1e-6);
        assert!((end.eval(0.75) - 0.75).abs() < 1e-6);
        assert!((end.eval(0.99) - 0.75).abs() < 1e-6);
        assert!((end.eval(1.0) - 1.0).abs() < 1e-6);

        let start = TimingFunction::Steps(4, StepPosition::JumpStart);
        assert!((start.eval(0.0) - 0.25).abs() < 1e-6);
        assert!((start.eval(0.75) - 1.0).abs() < 1e-6);

        let none = TimingFunction::Steps(4, StepPosition::JumpNone);
        assert!((none.eval(0.0) - 0.0).abs() < 1e-6);
        assert!((none.eval(0.25) - 1.0 / 3.0).abs() < 1e-5);
        assert!((none.eval(0.75) - 1.0).abs() < 1e-6);

        let both = TimingFunction::Steps(4, StepPosition::JumpBoth);
        assert!((both.eval(0.0) - 0.2).abs() < 1e-6);
        assert!((both.eval(0.5) - 0.6).abs() < 1e-6);
        assert!((both.eval(1.0) - 1.0).abs() < 1e-6);

        assert_eq!(TimingFunction::parse("steps(0, end)"), None);
        assert_eq!(TimingFunction::parse("steps(1, jump-none)"), None);
        assert_eq!(TimingFunction::parse("steps(2.5, start)"), None);
    }

    #[test]
    fn parses_and_serializes_transitions() {
        let parsed = parse_transition_shorthand(
            "opacity 300ms ease-in-out 100ms, transform 1s cubic-bezier(0.2, 0.8, 0.2, 1) -0.2s allow-discrete",
        )
        .expect("transition shorthand");
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            format_transition_shorthand(&parsed),
            "opacity 0.3s ease-in-out 0.1s, transform 1s cubic-bezier(0.2, 0.8, 0.2, 1) -0.2s allow-discrete"
        );
        assert_eq!(
            TimingFunction::Steps(4, StepPosition::JumpEnd).to_css_string(),
            "steps(4)"
        );
        assert_eq!(
            TimingFunction::Steps(4, StepPosition::JumpStart).to_css_string(),
            "steps(4, jump-start)"
        );
        let bz =
            TimingFunction::parse("cubic-bezier(0, 0.23333333333333334, 1, 1.8333333333333333)")
                .expect("high-precision bezier");
        let bz_css = bz.to_css_string();
        assert_eq!(TimingFunction::parse(&bz_css), Some(bz));
        assert_eq!(parse_transition_property("none, opacity"), None);
        assert_eq!(
            parse_transition_property("opacity, --my-var").expect("props"),
            vec!["opacity".to_owned(), "--my-var".to_owned()]
        );
        assert_eq!(parse_transition_duration("-1s"), None);
        assert_eq!(parse_transition_delay("-250ms"), Some(vec![-250.0]));
        assert_eq!(
            format_time_list_ms(&[0.0, 250.0, 1500.0]),
            "0s, 0.25s, 1.5s"
        );
        assert_eq!(
            parse_transition_behavior("normal, allow-discrete").expect("behavior"),
            vec![
                TransitionBehavior::Normal,
                TransitionBehavior::AllowDiscrete
            ]
        );
        assert_eq!(
            format_transition_behavior_list(&[
                TransitionBehavior::Normal,
                TransitionBehavior::AllowDiscrete
            ]),
            "normal, allow-discrete"
        );
    }

    #[test]
    fn parses_and_serializes_animation_longhands() {
        let names = parse_animation_name_list("FadeIn, none, \"SlideUp\"").expect("names");
        assert_eq!(format_animation_name_list(&names), "FadeIn, none, SlideUp");
        let counts = parse_animation_iteration_count_list("1, 2.5, infinite").expect("counts");
        assert_eq!(
            format_animation_iteration_count_list(&counts),
            "1, 2.5, infinite"
        );
        let dirs = parse_animation_direction_list("normal, reverse, alternate, alternate-reverse")
            .expect("dirs");
        assert_eq!(
            format_animation_direction_list(&dirs),
            "normal, reverse, alternate, alternate-reverse"
        );
        let fills =
            parse_animation_fill_mode_list("none, forwards, backwards, both").expect("fills");
        assert_eq!(
            format_animation_fill_mode_list(&fills),
            "none, forwards, backwards, both"
        );
        let states = parse_animation_play_state_list("running, paused").expect("states");
        assert_eq!(format_animation_play_state_list(&states), "running, paused");
        assert_eq!(parse_animation_iteration_count_list("-1"), None);
        assert_eq!(parse_animation_duration_list("-0.5s"), None);
        assert_eq!(parse_animation_delay_list("-0.5s"), Some(vec![-500.0]));
    }

    #[test]
    fn hash_into_and_eq_bits_distinguish_values() {
        let a = TransitionSpec {
            property: "opacity".to_owned(),
            duration_ms: 0.0,
            timing_function: TimingFunction::CubicBezier(0.25, 0.1, 0.25, 1.0),
            delay_ms: 0.0,
            behavior: TransitionBehavior::Normal,
        };
        let b = TransitionSpec {
            delay_ms: -0.0,
            ..a.clone()
        };
        assert!(!a.eq_bits(&b));
        assert_ne!(
            hash_of(&a, TransitionSpec::hash_into),
            hash_of(&b, TransitionSpec::hash_into)
        );
        assert!(a.eq_bits(&a));
        assert!(transitions_eq_bits(
            std::slice::from_ref(&a),
            std::slice::from_ref(&a),
        ));
    }
}
