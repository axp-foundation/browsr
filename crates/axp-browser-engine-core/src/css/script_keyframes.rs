//! Keyframes that a script gave an animation, in the form that the cascade uses.

use super::expand::{expand_shorthand, shorthand_longhands};
use super::keyframes::KeyframeStop;
use super::keyframes_interp::KeyframeComposite;
use super::parser::parse_declaration_list;
use super::transitions::TimingFunction;

/// One keyframe of a script animation.
#[derive(Clone, Debug)]
pub(crate) struct ScriptKeyframe {
    /// Position between 0 and 1.
    pub(crate) offset: f64,
    /// Easing up to the next keyframe.
    pub(crate) easing: TimingFunction,
    /// How the values combine with the style below.
    pub(crate) composite: KeyframeComposite,
    /// Property names and values as CSS text.
    pub(crate) styles: Vec<(String, String)>,
}

/// All keyframes of a script animation.
#[derive(Debug, Default)]
pub(crate) struct ScriptKeyframes {
    pub(super) stops: Vec<KeyframeStop>,
}

impl ScriptKeyframes {
    /// Prepare `frames`, which are in the order of their offsets.
    pub(crate) fn new(frames: &[ScriptKeyframe]) -> Self {
        let stops = frames
            .iter()
            .map(|frame| {
                let mut css = String::new();
                if frame.easing != TimingFunction::Linear {
                    let easing = frame.easing.to_css_string();
                    css.push_str(&format!("animation-timing-function:{easing};"));
                }
                let composition = match frame.composite {
                    KeyframeComposite::Replace => "",
                    KeyframeComposite::Add => "animation-composition:add;",
                    KeyframeComposite::Accumulate => "animation-composition:accumulate;",
                };
                css.push_str(composition);
                let mut declarations = parse_declaration_list(&css);
                for (prop, value) in ordered_longhands(&frame.styles) {
                    // Text after the value belongs to no property of the keyframe.
                    let parsed = parse_declaration_list(&format!("{prop}:{value}"));
                    declarations.extend(parsed.into_iter().take(1).filter(|d| !d.important));
                }
                KeyframeStop {
                    offset: frame.offset as f32,
                    declarations,
                }
            })
            .collect();
        Self { stops }
    }

    /// Return `true` when `later` sets every property that `self` sets.
    pub(crate) fn is_covered_by<'a>(&self, later: impl Iterator<Item = &'a Self>) -> bool {
        let mut left = self.property_names();
        for other in later {
            let set = other.property_names();
            left.retain(|name| !set.contains(name));
        }
        left.is_empty()
    }

    /// Return the names of the properties that the keyframes set.
    pub(crate) fn property_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for decl in self.stops.iter().flat_map(|s| &s.declarations) {
            let name = decl.property.as_ref();
            if !matches!(name, "animation-composition" | "animation-timing-function")
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        names
    }
}

/// Return the properties of a keyframe, the ones that win last.
///
/// A longhand wins over its shorthand, and a physical property over a logical one.
fn ordered_longhands(styles: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<((bool, bool, usize), String, String)> = Vec::new();
    for (prop, value) in styles {
        let longhands = (!value.to_ascii_lowercase().contains("var("))
            .then(|| expand_shorthand(prop, value.trim()))
            .flatten();
        let is_physical = !(prop.contains("inline") || prop.contains("block"));
        match longhands {
            Some(list) => {
                // Shorthands lose to longhands; physical wins over logical; fewer longhands wins ties.
                let rank = (false, is_physical, 100_usize.saturating_sub(list.len()));
                out.extend(list.into_iter().map(|(p, v)| (rank, p.to_owned(), v)));
            }
            None if shorthand_longhands(prop).is_some() => {
                out.push(((false, is_physical, 0), prop.clone(), value.clone()));
            }
            None => out.push(((true, is_physical, 0), prop.clone(), value.clone())),
        }
    }
    out.sort_by_key(|(rank, ..)| *rank);
    out.into_iter().map(|(_, p, v)| (p, v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longhands_and_physical_properties_win() {
        let styles = [
            ("margin-left", "1px"),
            ("margin", "2px"),
            ("margin-inline-start", "3px"),
        ]
        .map(|(p, v)| (p.to_owned(), v.to_owned()));
        let ordered = ordered_longhands(&styles);
        let last = |prop: &str| ordered.iter().rposition(|(p, _)| p == prop);
        assert_eq!(ordered.last().map(|(p, _)| p.as_str()), Some("margin-left"));
        assert!(last("margin-inline-start") > last("margin-right"));
    }
}
