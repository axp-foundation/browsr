//! Timing options of an animation effect.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{AnimationDirection, EffectTiming, TimingFunction};
use crate::js::ecmar_rt::{
    alloc_object, get_prop, js_null, js_num, js_str, set_prop, string_of, type_error,
};

/// Options of `getTiming()` with the form that the script gave them.
#[derive(Clone, Debug)]
pub(super) struct TimingOptions {
    pub(super) timing: EffectTiming,
    pub(super) fill: String,
    pub(super) direction: String,
    pub(super) easing_text: String,
    pub(super) easing: TimingFunction,
    duration_is_auto: bool,
}

impl Default for TimingOptions {
    fn default() -> Self {
        Self {
            timing: EffectTiming {
                delay_ms: 0.0,
                end_delay_ms: 0.0,
                duration_ms: 0.0,
                iterations: 1.0,
                iteration_start: 0.0,
                direction: AnimationDirection::Normal,
                fills_backwards: false,
                fills_forwards: false,
            },
            fill: "auto".to_owned(),
            direction: "normal".to_owned(),
            easing_text: "linear".to_owned(),
            easing: TimingFunction::Linear,
            duration_is_auto: true,
        }
    }
}

/// Parse an easing function, or throw a `TypeError`.
pub(super) fn parse_easing(text: &str) -> EcmaResult<TimingFunction> {
    TimingFunction::parse(text)
        .ok_or_else(|| type_error(&format!("'{text}' is not a valid value for easing")))
}

/// Read a member of a dictionary. `undefined` counts as missing.
pub(super) fn member(vm: &mut Vm, dict: Handle, name: &str) -> EcmaResult<Option<JsValue>> {
    let value = get_prop(vm, dict, name)?;
    Ok((!value.is_undefined()).then_some(value))
}

impl TimingOptions {
    /// Read the second argument of `animate()` or `new KeyframeEffect()`.
    pub(super) fn from_value(vm: &mut Vm, options: JsValue) -> EcmaResult<Self> {
        let mut out = Self::default();
        if options.is_nullish() {
            return Ok(out);
        }
        match options.as_handle().filter(|_| !options.is_string()) {
            Some(dict) => out.update(vm, dict)?,
            None => out.set_duration(vm, options)?,
        }
        Ok(out)
    }

    fn set_duration(&mut self, vm: &mut Vm, value: JsValue) -> EcmaResult<()> {
        if value.is_string() {
            if string_of(vm, value) != "auto" {
                return Err(type_error("duration must be a number or 'auto'"));
            }
            self.duration_is_auto = true;
            self.timing.duration_ms = 0.0;
            return Ok(());
        }
        let ms = vm.to_number(value);
        if ms.is_nan() || ms < 0.0 {
            return Err(type_error("duration must be non-negative"));
        }
        self.duration_is_auto = false;
        self.timing.duration_ms = ms;
        Ok(())
    }

    /// Take the members that `dict` has. An error changes nothing.
    pub(super) fn update(&mut self, vm: &mut Vm, dict: Handle) -> EcmaResult<()> {
        let mut next = self.clone();
        if let Some(value) = member(vm, dict, "duration")? {
            next.set_duration(vm, value)?;
        }
        if let Some(value) = member(vm, dict, "delay")? {
            next.timing.delay_ms = finite(vm, value, "delay")?;
        }
        if let Some(value) = member(vm, dict, "endDelay")? {
            next.timing.end_delay_ms = finite(vm, value, "endDelay")?;
        }
        if let Some(value) = member(vm, dict, "iterationStart")? {
            let start = finite(vm, value, "iterationStart")?;
            if start < 0.0 {
                return Err(type_error("iterationStart must be non-negative"));
            }
            next.timing.iteration_start = start;
        }
        if let Some(value) = member(vm, dict, "iterations")? {
            let count = vm.to_number(value);
            if count.is_nan() || count < 0.0 {
                return Err(type_error("iterations must be non-negative"));
            }
            next.timing.iterations = count;
        }
        if let Some(value) = member(vm, dict, "fill")? {
            next.fill = string_of(vm, value);
            (next.timing.fills_backwards, next.timing.fills_forwards) = match next.fill.as_str() {
                "none" | "auto" => (false, false),
                "backwards" => (true, false),
                "forwards" => (false, true),
                "both" => (true, true),
                other => return Err(wrong_word(other, "FillMode")),
            };
        }
        if let Some(value) = member(vm, dict, "direction")? {
            next.direction = string_of(vm, value);
            next.timing.direction = AnimationDirection::parse(&next.direction)
                .ok_or_else(|| wrong_word(&next.direction, "PlaybackDirection"))?;
        }
        if let Some(value) = member(vm, dict, "easing")? {
            let text = string_of(vm, value);
            next.easing = parse_easing(&text)?;
            next.easing_text = next.easing.to_css_string();
        }
        *self = next;
        Ok(())
    }

    /// Return the result of `getTiming()`, or the common part of `getComputedTiming()`.
    pub(super) fn to_object(&self, vm: &mut Vm, computed: bool) -> EcmaResult<Handle> {
        let out = alloc_object(vm)?;
        let duration = if self.duration_is_auto && !computed {
            js_str(vm, "auto")?
        } else {
            js_num(self.timing.duration_ms)
        };
        set_prop(vm, out, "delay", js_num(self.timing.delay_ms))?;
        set_prop(vm, out, "endDelay", js_num(self.timing.end_delay_ms))?;
        let fill = if computed && self.fill == "auto" {
            "none"
        } else {
            &self.fill
        };
        let fill = js_str(vm, fill)?;
        set_prop(vm, out, "fill", fill)?;
        set_prop(
            vm,
            out,
            "iterationStart",
            js_num(self.timing.iteration_start),
        )?;
        set_prop(vm, out, "iterations", js_num(self.timing.iterations))?;
        set_prop(vm, out, "duration", duration)?;
        let direction = js_str(vm, &self.direction)?;
        set_prop(vm, out, "direction", direction)?;
        let easing = js_str(vm, &self.easing_text)?;
        set_prop(vm, out, "easing", easing)?;
        Ok(out)
    }

    /// Return the result of `getComputedTiming()` at the animation time `current`.
    pub(super) fn to_computed_object(
        &self,
        vm: &mut Vm,
        current: Option<f64>,
        backwards: bool,
    ) -> EcmaResult<Handle> {
        let out = self.to_object(vm, true)?;
        let timing = &self.timing;
        let active = if timing.duration_ms == 0.0 || timing.iterations == 0.0 {
            0.0
        } else {
            timing.duration_ms * timing.iterations
        };
        let progress = current.and_then(|t| self.progress_at(t, backwards));
        let iteration = current.filter(|_| progress.is_some()).map(|t| {
            timing
                .iterations_done(t)
                .min((timing.iterations - 1.0).max(0.0))
        });
        let number = |value: Option<f64>| value.map_or_else(js_null, js_num);
        set_prop(vm, out, "endTime", js_num(timing.end_ms()))?;
        set_prop(vm, out, "activeDuration", js_num(active))?;
        set_prop(vm, out, "localTime", number(current))?;
        set_prop(vm, out, "progress", number(progress))?;
        set_prop(vm, out, "currentIteration", number(iteration))?;
        Ok(out)
    }

    /// Return the position between the keyframes at `time_ms`, or `None` without an effect.
    pub(super) fn progress_at(&self, time_ms: f64, backwards: bool) -> Option<f64> {
        let progress = self.timing.progress_at(time_ms, backwards)?;
        Some(match self.easing {
            TimingFunction::Linear => progress,
            easing => f64::from(easing.eval(progress as f32)),
        })
    }
}

fn finite(vm: &mut Vm, value: JsValue, name: &str) -> EcmaResult<f64> {
    let number = vm.to_number(value);
    if number.is_finite() {
        Ok(number)
    } else {
        Err(type_error(&format!("{name} must be a finite number")))
    }
}

pub(super) fn wrong_word(word: &str, kind: &str) -> ecmar::EcmaError {
    type_error(&format!(
        "'{word}' is not a valid enum value of type {kind}"
    ))
}
