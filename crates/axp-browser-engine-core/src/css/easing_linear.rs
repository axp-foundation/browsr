//! `linear()` easing: a line through a list of points.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use super::values::split_top_level_commas;

/// Largest number of different `linear()` functions that the process keeps.
const MAX_KEPT_FUNCTIONS: usize = 4096;

/// Largest number of points in one function.
const MAX_STOPS: usize = 1024;

/// Points of a function as `(output, input)` pairs.
type Stops = [(f32, f32)];

/// Bits of the points, so that equal functions share one list.
type StopBits = Vec<(u32, u32)>;

static FUNCTIONS: LazyLock<Mutex<HashMap<StopBits, &'static Stops>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Return a list that lives as long as the process. A style can then copy its easing.
fn keep(stops: Vec<(f32, f32)>) -> Option<&'static Stops> {
    let bits: StopBits = stops
        .iter()
        .map(|s| (s.0.to_bits(), s.1.to_bits()))
        .collect();
    let mut functions = FUNCTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(list) = functions.get(&bits) {
        return Some(list);
    }
    if functions.len() >= MAX_KEPT_FUNCTIONS {
        return None;
    }
    let list: &'static Stops = Box::leak(stops.into_boxed_slice());
    functions.insert(bits, list);
    Some(list)
}

/// Parse the arguments of `linear()`.
pub(super) fn parse_linear_stops(args: &str) -> Option<&'static Stops> {
    let mut points: Vec<(f32, Option<f32>)> = Vec::new();
    for item in split_top_level_commas(args) {
        let mut output = None;
        let mut inputs = Vec::new();
        for token in item.split_ascii_whitespace() {
            if let Some(percent) = token.strip_suffix('%') {
                inputs.push(percent.parse::<f32>().ok()? / 100.0);
            } else if output.replace(token.parse::<f32>().ok()?).is_some() {
                return None;
            }
        }
        let output = output.filter(|n| n.is_finite())?;
        match inputs.as_slice() {
            [] => points.push((output, None)),
            [at] => points.push((output, Some(*at))),
            [from, to] => points.extend([(output, Some(*from)), (output, Some(*to))]),
            _ => return None,
        }
    }
    if points.len() < 2 || points.len() > MAX_STOPS {
        return None;
    }
    keep(place_points(points))
}

/// Give each point an input: the first is at 0, the last at 1, and the others lie between them.
fn place_points(mut points: Vec<(f32, Option<f32>)>) -> Vec<(f32, f32)> {
    let last = points.len() - 1;
    if last > 0 {
        points[last].1.get_or_insert(1.0);
    }
    points[0].1.get_or_insert(0.0);
    let mut largest = f32::NEG_INFINITY;
    for input in points.iter_mut().filter_map(|p| p.1.as_mut()) {
        largest = largest.max(*input);
        *input = largest;
    }
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for (i, &(output, input)) in points.iter().enumerate() {
        let at = input.unwrap_or_else(|| {
            let from = out.last().map_or(0.0, |p| p.1);
            let next = points[i..].iter().position(|p| p.1.is_some()).unwrap_or(1);
            let to = points.get(i + next).and_then(|p| p.1).unwrap_or(1.0);
            from + (to - from) / (next as f32 + 1.0)
        });
        out.push((output, at));
    }
    out
}

/// Return the output of the function at input `t`.
pub(super) fn eval_linear_stops(stops: &Stops, t: f32) -> f32 {
    let [first, .., _] = stops else {
        return stops.first().map_or(t, |p| p.0);
    };
    let after = stops.partition_point(|p| p.1 <= t);
    let from = if t < first.1 {
        0
    } else {
        after.saturating_sub(1)
    };
    let from = from.min(stops.len() - 2);
    let (a, b) = (stops[from], stops[from + 1]);
    let span = b.1 - a.1;
    if span <= 0.0 {
        return b.0;
    }
    a.0 + (b.0 - a.0) * (t - a.1) / span
}

/// Return the function as CSS text.
pub(super) fn format_linear_stops(stops: &Stops) -> String {
    let points: Vec<String> = stops
        .iter()
        .map(|(output, input)| format!("{output} {}%", input * 100.0))
        .collect();
    format!("linear({})", points.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_without_an_input_lie_between_their_neighbors() {
        let stops = parse_linear_stops("0, 0.25, 0.5 75%, 1").expect("valid");
        assert_eq!(stops, &[(0.0, 0.0), (0.25, 0.375), (0.5, 0.75), (1.0, 1.0)]);
        assert_eq!(
            format_linear_stops(stops),
            "linear(0 0%, 0.25 37.5%, 0.5 75%, 1 100%)"
        );
    }

    #[test]
    fn the_output_follows_the_line_between_points() {
        let stops = parse_linear_stops("0, 1 50%, 0.5 50% 75%, 2").expect("valid");
        for (input, output) in [
            (-0.5, -1.0),
            (0.25, 0.5),
            (0.6, 0.5),
            (0.875, 1.25),
            (1.0, 2.0),
        ] {
            let got = eval_linear_stops(stops, input);
            assert!((got - output).abs() < 1e-5, "{input}: {got}");
        }
    }

    #[test]
    fn wrong_arguments_are_not_valid() {
        for args in ["", "10%", "0 1", "0 1% 2% 3%", "a", "0,,1"] {
            assert!(parse_linear_stops(args).is_none(), "{args}");
        }
    }
}
