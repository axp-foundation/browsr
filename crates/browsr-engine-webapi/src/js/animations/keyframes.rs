//! Keyframes in the forms that scripts give them.

use std::collections::BTreeMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::css::{KeyframeComposite, ScriptKeyframe, ScriptKeyframes, TimingFunction};
use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, get_prop, js_null, js_num, js_str, set_prop, string_of, type_error,
};

use super::timing::{parse_easing, wrong_word};

/// Keyframe with the values that `getKeyframes()` returns.
#[derive(Clone, Debug)]
pub(super) struct Keyframe {
    /// Offset that the script gave.
    offset: Option<f64>,
    computed_offset: f64,
    easing: TimingFunction,
    composite: Option<KeyframeComposite>,
    styles: Vec<(String, String)>,
}

impl Keyframe {
    fn new(offset: Option<f64>) -> Self {
        Self {
            offset,
            computed_offset: 0.0,
            easing: TimingFunction::Linear,
            composite: None,
            styles: Vec::new(),
        }
    }

    /// Make a keyframe from values that the style of the page has.
    pub(super) fn of_style(
        offset: f64,
        easing: TimingFunction,
        styles: Vec<(String, String)>,
    ) -> Self {
        Self {
            offset: Some(offset),
            computed_offset: offset,
            easing,
            composite: None,
            styles,
        }
    }
}

/// Return the keyframes in the form that the cascade uses.
pub(super) fn for_cascade(frames: &[Keyframe], composite: KeyframeComposite) -> ScriptKeyframes {
    let frames: Vec<ScriptKeyframe> = frames
        .iter()
        .map(|frame| ScriptKeyframe {
            offset: frame.computed_offset,
            easing: frame.easing,
            composite: frame.composite.unwrap_or(composite),
            styles: frame.styles.clone(),
        })
        .collect();
    ScriptKeyframes::new(&frames)
}

/// Read the first argument of `animate()`.
pub(super) fn parse_keyframes(vm: &mut Vm, value: JsValue) -> EcmaResult<Vec<Keyframe>> {
    if value.is_nullish() {
        return Ok(Vec::new());
    }
    let Some(object) = value.as_handle().filter(|_| !value.is_string()) else {
        return Err(type_error(
            "Keyframes must be an object, or null or undefined",
        ));
    };
    let items = vm.heap.array(object).map(|items| items.to_vec());
    let mut frames = match items {
        Some(items) => parse_frame_list(vm, &items)?,
        None => parse_columns(vm, object)?,
    };
    place_offsets(&mut frames)?;
    Ok(frames)
}

fn parse_frame_list(vm: &mut Vm, items: &[JsValue]) -> EcmaResult<Vec<Keyframe>> {
    let mut frames = Vec::with_capacity(items.len());
    for &item in items {
        let mut frame = Keyframe::new(None);
        if item.is_nullish() {
            frames.push(frame);
            continue;
        }
        let Some(object) = item.as_handle() else {
            return Err(type_error("Keyframes must be objects"));
        };
        for key in object_keys(vm, object) {
            let value = get_prop(vm, object, &key)?;
            if value.is_undefined() {
                continue;
            }
            match key.as_str() {
                "offset" => frame.offset = parse_offset(vm, value),
                "easing" => frame.easing = parse_easing(&string_of(vm, value))?,
                "composite" => frame.composite = parse_composite(&string_of(vm, value))?,
                _ => {
                    if let Some(name) = property_name(&key) {
                        frame.styles.push((name, string_of(vm, value)));
                    }
                }
            }
        }
        frames.push(frame);
    }
    Ok(frames)
}

/// Read `{ opacity: [0, 1], offset: [...] }`.
fn parse_columns(vm: &mut Vm, object: Handle) -> EcmaResult<Vec<Keyframe>> {
    let mut rows: BTreeMap<u64, Vec<(String, String)>> = BTreeMap::new();
    let (mut offsets, mut easings, mut composites) = (Vec::new(), Vec::new(), Vec::new());
    for key in object_keys(vm, object) {
        let value = get_prop(vm, object, &key)?;
        if value.is_undefined() {
            continue;
        }
        let items = list_of(vm, value);
        match key.as_str() {
            "offset" => {
                offsets = items.into_iter().map(|v| parse_offset(vm, v)).collect();
            }
            "easing" => {
                for item in items {
                    easings.push(parse_easing(&string_of(vm, item))?);
                }
            }
            "composite" => {
                for item in items {
                    composites.push(parse_composite(&string_of(vm, item))?);
                }
            }
            _ => {
                let Some(name) = property_name(&key) else {
                    continue;
                };
                let last = items.len().saturating_sub(1);
                for (i, item) in items.into_iter().enumerate() {
                    let at = if last == 0 {
                        1.0
                    } else {
                        i as f64 / last as f64
                    };
                    let text = string_of(vm, item);
                    // The bits of positive numbers have the order of the numbers.
                    rows.entry(at.to_bits())
                        .or_default()
                        .push((name.clone(), text));
                }
            }
        }
    }
    Ok(rows
        .into_values()
        .enumerate()
        .map(|(i, styles)| Keyframe {
            offset: offsets.get(i).copied().flatten(),
            computed_offset: 0.0,
            easing: *cycled(&easings, i).unwrap_or(&TimingFunction::Linear),
            composite: cycled(&composites, i).copied().flatten(),
            styles,
        })
        .collect())
}

fn cycled<T>(items: &[T], i: usize) -> Option<&T> {
    items.get(i.checked_rem(items.len())?)
}

fn list_of(vm: &Vm, value: JsValue) -> Vec<JsValue> {
    value
        .as_handle()
        .and_then(|h| vm.heap.array(h))
        .map_or_else(|| vec![value], |items| items.to_vec())
}

fn parse_offset(vm: &mut Vm, value: JsValue) -> Option<f64> {
    (!value.is_nullish()).then(|| vm.to_number(value))
}

fn parse_composite(text: &str) -> EcmaResult<Option<KeyframeComposite>> {
    match text {
        "auto" => Ok(None),
        "replace" | "add" | "accumulate" => Ok(KeyframeComposite::parse(text)),
        _ => Err(wrong_word(text, "CompositeOperationOrAuto")),
    }
}

/// Return the CSS name of a member of a keyframe, or `None` for one that cannot animate.
fn property_name(key: &str) -> Option<String> {
    let name = match key {
        "cssOffset" => "offset".to_owned(),
        "cssFloat" => "float".to_owned(),
        _ if key.starts_with("--") => key.to_owned(),
        _ if key.contains('-') => return None,
        _ => camel_to_kebab(key).into_owned(),
    };
    let is_fixed = matches!(
        name.as_str(),
        "writing-mode" | "direction" | "computed-offset"
    ) || name == "animation"
        || name.starts_with("animation-")
        || name == "transition"
        || name.starts_with("transition-");
    (!is_fixed).then_some(name)
}

fn object_keys(vm: &Vm, object: Handle) -> Vec<String> {
    vm.heap
        .obj(object)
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

/// Check the offsets, and give each keyframe without one a place between its neighbors.
fn place_offsets(frames: &mut [Keyframe]) -> EcmaResult<()> {
    let mut last = 0.0;
    for offset in frames.iter().filter_map(|f| f.offset) {
        if !(0.0..=1.0).contains(&offset) {
            return Err(type_error("Offsets must be null or in the range [0,1]."));
        }
        if offset < last {
            return Err(type_error("Offsets must be monotonically non-decreasing."));
        }
        last = offset;
    }
    let count = frames.len();
    let mut placed: Vec<Option<f64>> = frames.iter().map(|f| f.offset).collect();
    if let Some(end) = placed.last_mut() {
        end.get_or_insert(1.0);
    }
    if count > 1 {
        placed[0].get_or_insert(0.0);
    }
    let mut from = 0;
    for i in 0..count {
        let Some(to_offset) = placed[i] else { continue };
        let from_offset = placed[from].unwrap_or(0.0);
        for (k, offset) in placed.iter_mut().enumerate().take(i).skip(from + 1) {
            let part = (k - from) as f64 / (i - from) as f64;
            *offset = Some(from_offset + (to_offset - from_offset) * part);
        }
        from = i;
    }
    for (frame, offset) in frames.iter_mut().zip(placed) {
        frame.computed_offset = offset.unwrap_or(0.0);
    }
    Ok(())
}

/// Return the result of `KeyframeEffect.getKeyframes()`.
pub(super) fn to_array(vm: &mut Vm, frames: &[Keyframe]) -> EcmaResult<JsValue> {
    let mut out = Vec::with_capacity(frames.len());
    for frame in frames {
        let object = alloc_object(vm)?;
        let offset = frame.offset.map_or_else(js_null, js_num);
        set_prop(vm, object, "offset", offset)?;
        set_prop(vm, object, "computedOffset", js_num(frame.computed_offset))?;
        let easing = js_str(vm, &frame.easing.to_css_string())?;
        set_prop(vm, object, "easing", easing)?;
        let composite = js_str(vm, frame.composite.map_or("auto", composite_name))?;
        set_prop(vm, object, "composite", composite)?;
        for (name, value) in &frame.styles {
            let value = js_str(vm, value)?;
            set_prop(vm, object, &member_name(name), value)?;
        }
        out.push(JsValue::from_handle(object));
    }
    Ok(JsValue::from_handle(alloc_array(vm, out)?))
}

pub(super) const fn composite_name(composite: KeyframeComposite) -> &'static str {
    match composite {
        KeyframeComposite::Replace => "replace",
        KeyframeComposite::Add => "add",
        KeyframeComposite::Accumulate => "accumulate",
    }
}

/// Return the name that a CSS property has in a keyframe object.
fn member_name(prop: &str) -> String {
    match prop {
        "offset" => return "cssOffset".to_owned(),
        "float" => return "cssFloat".to_owned(),
        _ if prop.starts_with("--") => return prop.to_owned(),
        _ => {}
    }
    let mut out = String::with_capacity(prop.len());
    for (i, part) in prop.split('-').enumerate() {
        let mut chars = part.chars();
        match chars.next().filter(|_| i > 0) {
            Some(first) => {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
            None => out.push_str(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_without_an_offset_lie_between_their_neighbors() {
        let mut frames: Vec<Keyframe> = [None, None, Some(0.8), None, None]
            .map(Keyframe::new)
            .to_vec();
        place_offsets(&mut frames).expect("valid");
        let offsets: Vec<f64> = frames.iter().map(|f| f.computed_offset).collect();
        assert_eq!(offsets, [0.0, 0.4, 0.8, 0.9, 1.0]);
        let mut one = [Keyframe::new(None)];
        place_offsets(&mut one).expect("valid");
        assert_eq!(one[0].computed_offset, 1.0);
        for wrong in [
            [Some(0.5), Some(0.2)],
            [Some(-0.1), None],
            [None, Some(1.1)],
        ] {
            assert!(place_offsets(&mut wrong.map(Keyframe::new)).is_err());
        }
    }

    #[test]
    fn member_names_follow_the_keyframe_form() {
        for (css, member) in [
            ("background-color", "backgroundColor"),
            ("offset", "cssOffset"),
            ("--my-prop", "--my-prop"),
        ] {
            assert_eq!(member_name(css), member);
            assert_eq!(property_name(member).as_deref(), Some(css));
        }
        assert_eq!(property_name("animationName"), None);
    }
}
