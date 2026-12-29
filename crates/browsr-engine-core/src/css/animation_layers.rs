//! Lists of CSS animations: the second and later items of the `animation-*` properties.

use std::hash::{Hash, Hasher};

use super::keyframes::{AnimationFillMode, AnimationSpec};
use super::transitions::{
    AnimationDirection, AnimationIterationCount, AnimationPlayState, TimingFunction,
    format_animation_direction_list, format_animation_fill_mode_list,
    format_animation_iteration_count_list, format_animation_name_list,
    format_animation_play_state_list, format_time_list_ms, format_timing_function_list,
};

/// Items after the first one of each `animation-*` property.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimationLists {
    pub(super) names: Vec<Option<String>>,
    pub(super) durations_ms: Vec<f32>,
    pub(super) delays_ms: Vec<f32>,
    pub(super) fill_modes: Vec<AnimationFillMode>,
    pub(super) timing_functions: Vec<TimingFunction>,
    pub(super) iteration_counts: Vec<AnimationIterationCount>,
    pub(super) directions: Vec<AnimationDirection>,
    pub(super) play_states: Vec<AnimationPlayState>,
}

impl AnimationLists {
    /// Hash the lists bit-exactly into `h`.
    pub(super) fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.names.hash(h);
        for ms in self.durations_ms.iter().chain(&self.delays_ms) {
            ms.to_bits().hash(h);
        }
        self.fill_modes.iter().for_each(|v| v.hash_into(h));
        self.timing_functions.iter().for_each(|v| v.hash_into(h));
        self.iteration_counts.iter().for_each(|v| v.hash_into(h));
        self.directions.iter().for_each(|v| v.hash_into(h));
        self.play_states.iter().for_each(|v| v.hash_into(h));
    }
}

/// Return item `index` of a list that starts with `first` and repeats.
fn item<T: Clone>(first: &T, rest: &[T], index: usize) -> T {
    match index % (rest.len() + 1) {
        0 => first.clone(),
        at => rest.get(at - 1).unwrap_or(first).clone(),
    }
}

impl AnimationSpec {
    /// Take the value of the longhand `prop` from `source`.
    pub(super) fn copy_longhand(&mut self, source: &Self, prop: &str) {
        match prop {
            "animation-name" => {
                self.name = source.name.clone();
                self.more.names = source.more.names.clone();
            }
            "animation-duration" => {
                self.duration_ms = source.duration_ms;
                self.more.durations_ms = source.more.durations_ms.clone();
            }
            "animation-delay" => {
                self.delay_ms = source.delay_ms;
                self.more.delays_ms = source.more.delays_ms.clone();
            }
            "animation-fill-mode" => {
                self.fill_mode = source.fill_mode;
                self.more.fill_modes = source.more.fill_modes.clone();
            }
            "animation-timing-function" => {
                self.timing_function = source.timing_function;
                self.more.timing_functions = source.more.timing_functions.clone();
            }
            "animation-iteration-count" => {
                self.iteration_count = source.iteration_count;
                self.more.iteration_counts = source.more.iteration_counts.clone();
            }
            "animation-direction" => {
                self.direction = source.direction;
                self.more.directions = source.more.directions.clone();
            }
            "animation-play-state" => {
                self.play_state = source.play_state;
                self.more.play_states = source.more.play_states.clone();
            }
            _ => {}
        }
    }

    /// Return each animation of the element. Later ones win.
    #[must_use]
    pub fn layers(&self) -> Vec<Self> {
        let more = &self.more;
        (0..=more.names.len())
            .map(|i| Self {
                name: item(&self.name, &more.names, i),
                duration_ms: item(&self.duration_ms, &more.durations_ms, i),
                delay_ms: item(&self.delay_ms, &more.delays_ms, i),
                fill_mode: item(&self.fill_mode, &more.fill_modes, i),
                timing_function: item(&self.timing_function, &more.timing_functions, i),
                iteration_count: item(&self.iteration_count, &more.iteration_counts, i),
                direction: item(&self.direction, &more.directions, i),
                play_state: item(&self.play_state, &more.play_states, i),
                more: AnimationLists::default(),
            })
            .collect()
    }

    /// Return the animation list whose items are `layers`.
    pub(super) fn from_layers(layers: Vec<Self>) -> Option<Self> {
        let mut layers = layers.into_iter();
        let mut first = layers.next()?;
        for layer in layers {
            first.more.names.push(layer.name);
            first.more.durations_ms.push(layer.duration_ms);
            first.more.delays_ms.push(layer.delay_ms);
            first.more.fill_modes.push(layer.fill_mode);
            first.more.timing_functions.push(layer.timing_function);
            first.more.iteration_counts.push(layer.iteration_count);
            first.more.directions.push(layer.direction);
            first.more.play_states.push(layer.play_state);
        }
        Some(first)
    }

    /// Return `true` when at least one animation has a name.
    pub(super) fn has_name(&self) -> bool {
        self.name.is_some() || self.more.names.iter().any(Option::is_some)
    }

    /// Return `true` when the first keyframe shows during the delay.
    #[must_use]
    pub const fn fills_backwards(&self) -> bool {
        matches!(
            self.fill_mode,
            AnimationFillMode::Backwards | AnimationFillMode::Both
        )
    }
}

fn with_first<T: Clone>(first: &T, rest: &[T]) -> Vec<T> {
    std::iter::once(first).chain(rest).cloned().collect()
}

/// Return the computed text of `animation` and of its longhands.
pub(crate) fn animation_property_texts(
    spec: Option<&AnimationSpec>,
) -> Vec<(&'static str, String)> {
    let initial = AnimationSpec::default();
    let spec = spec.unwrap_or(&initial);
    let layers: Vec<AnimationSpec> = spec.layers();
    let shorthand: Vec<String> = layers
        .iter()
        .map(|a| {
            format!(
                "{} {} {} {} {} {} {} {}",
                format_time_list_ms(&[a.duration_ms]),
                format_timing_function_list(&[a.timing_function]),
                format_time_list_ms(&[a.delay_ms]),
                format_animation_iteration_count_list(&[a.iteration_count]),
                format_animation_direction_list(&[a.direction]),
                format_animation_fill_mode_list(&[a.fill_mode]),
                format_animation_play_state_list(&[a.play_state]),
                format_animation_name_list(std::slice::from_ref(&a.name)),
            )
        })
        .collect();
    let more = &spec.more;
    let names = with_first(&spec.name, &more.names);
    let durations = with_first(&spec.duration_ms, &more.durations_ms);
    let delays = with_first(&spec.delay_ms, &more.delays_ms);
    let fills = with_first(&spec.fill_mode, &more.fill_modes);
    let easings = with_first(&spec.timing_function, &more.timing_functions);
    let counts = with_first(&spec.iteration_count, &more.iteration_counts);
    let directions = with_first(&spec.direction, &more.directions);
    let states = with_first(&spec.play_state, &more.play_states);
    vec![
        ("animation", shorthand.join(", ")),
        ("animation-name", format_animation_name_list(&names)),
        ("animation-duration", format_time_list_ms(&durations)),
        ("animation-delay", format_time_list_ms(&delays)),
        (
            "animation-fill-mode",
            format_animation_fill_mode_list(&fills),
        ),
        (
            "animation-timing-function",
            format_timing_function_list(&easings),
        ),
        (
            "animation-iteration-count",
            format_animation_iteration_count_list(&counts),
        ),
        (
            "animation-direction",
            format_animation_direction_list(&directions),
        ),
        (
            "animation-play-state",
            format_animation_play_state_list(&states),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::keyframes::apply_animation_declaration;
    use super::super::types::ComputedStyle;

    #[test]
    fn a_list_gives_each_animation_its_own_timing() {
        let mut style = ComputedStyle::default();
        for (prop, value) in [
            ("animation-name", "spin, fade, move"),
            ("animation-duration", "1s, 200ms"),
            ("animation-delay", "50ms"),
        ] {
            assert!(apply_animation_declaration(&mut style, prop, value));
        }
        let layers = style.animation.as_deref().expect("animation").layers();
        let seen: Vec<_> = layers
            .iter()
            .map(|l| (l.name.as_deref(), l.duration_ms, l.delay_ms))
            .collect();
        assert_eq!(
            seen,
            [
                (Some("spin"), 1000.0, 50.0),
                (Some("fade"), 200.0, 50.0),
                (Some("move"), 1000.0, 50.0),
            ]
        );
        let shorthand = "spin 1s linear infinite, fade 2s 3s both";
        assert!(apply_animation_declaration(
            &mut style,
            "animation",
            shorthand
        ));
        let layers = style.animation.as_deref().expect("animation").layers();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1].name.as_deref(), Some("fade"));
        assert_eq!(
            (layers[1].duration_ms, layers[1].delay_ms),
            (2000.0, 3000.0)
        );
        assert!(layers[1].fills_backwards() && !layers[0].fills_backwards());
    }
}
