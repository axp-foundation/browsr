//! Expansion of shorthand, logical, and vendor-prefixed declarations into physical longhands.

use super::flex_grid::split_top_level_whitespace;
use super::values::split_top_level_commas;

/// Values shared by every CSS property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WideKeyword {
    /// Take the parent's computed value.
    Inherit,
    /// Take the property's initial value.
    Initial,
    /// Act as `inherit` for inherited properties and as `initial` for the rest.
    Unset,
    /// Roll back to the value from the browser default style.
    Revert,
}

impl WideKeyword {
    pub(super) fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        [
            ("inherit", Self::Inherit),
            ("initial", Self::Initial),
            ("unset", Self::Unset),
            ("revert", Self::Revert),
            ("revert-layer", Self::Revert),
        ]
        .into_iter()
        .find_map(|(name, keyword)| value.eq_ignore_ascii_case(name).then_some(keyword))
    }
}

/// Map a legacy or vendor-prefixed property name to its standard name.
pub(super) fn canonical_name(property: &str) -> &str {
    match property {
        "word-wrap" => "overflow-wrap",
        "grid-gap" => "gap",
        "grid-row-gap" => "row-gap",
        "grid-column-gap" => "column-gap",
        "-webkit-margin-start" | "-moz-margin-start" => "margin-inline-start",
        "-webkit-margin-end" | "-moz-margin-end" => "margin-inline-end",
        "-webkit-margin-before" => "margin-block-start",
        "-webkit-margin-after" => "margin-block-end",
        "-webkit-padding-start" | "-moz-padding-start" => "padding-inline-start",
        "-webkit-padding-end" | "-moz-padding-end" => "padding-inline-end",
        "-webkit-padding-before" => "padding-block-start",
        "-webkit-padding-after" => "padding-block-end",
        "-webkit-order" => "order",
        _ => property
            .strip_prefix("-webkit-")
            .filter(|name| is_webkit_alias(name))
            .unwrap_or(property),
    }
}

fn is_webkit_alias(name: &str) -> bool {
    name.starts_with("animation")
        || name.starts_with("flex")
        || matches!(
            name,
            "align-content"
                | "align-items"
                | "align-self"
                | "appearance"
                | "backface-visibility"
                | "background-clip"
                | "background-origin"
                | "background-size"
                | "border-radius"
                | "box-shadow"
                | "box-sizing"
                | "clip-path"
                | "filter"
                | "justify-content"
                | "mask"
                | "mask-image"
                | "mask-position"
                | "mask-repeat"
                | "mask-size"
                | "opacity"
                | "perspective"
                | "transform"
                | "transform-origin"
                | "transition"
                | "user-select"
        )
}

/// Map a flow-relative longhand to its physical name in horizontal writing mode.
pub(super) fn physical_name(property: &str, rtl: bool) -> &str {
    let inline = |ltr: &'static str, rtl_name: &'static str| if rtl { rtl_name } else { ltr };
    match property {
        "inline-size" => "width",
        "block-size" => "height",
        "min-inline-size" => "min-width",
        "min-block-size" => "min-height",
        "max-inline-size" => "max-width",
        "max-block-size" => "max-height",
        "inset-block-start" => "top",
        "inset-block-end" => "bottom",
        "inset-inline-start" => inline("left", "right"),
        "inset-inline-end" => inline("right", "left"),
        "margin-block-start" => "margin-top",
        "margin-block-end" => "margin-bottom",
        "margin-inline-start" => inline("margin-left", "margin-right"),
        "margin-inline-end" => inline("margin-right", "margin-left"),
        "padding-block-start" => "padding-top",
        "padding-block-end" => "padding-bottom",
        "padding-inline-start" => inline("padding-left", "padding-right"),
        "padding-inline-end" => inline("padding-right", "padding-left"),
        "border-start-start-radius" => inline("border-top-left-radius", "border-top-right-radius"),
        "border-start-end-radius" => inline("border-top-right-radius", "border-top-left-radius"),
        "border-end-start-radius" => {
            inline("border-bottom-left-radius", "border-bottom-right-radius")
        }
        "border-end-end-radius" => {
            inline("border-bottom-right-radius", "border-bottom-left-radius")
        }
        "overflow-inline" => "overflow-x",
        "overflow-block" => "overflow-y",
        _ => property,
    }
}

/// Longhands of a shorthand that this module expands, or `None` for any other property.
pub(super) fn shorthand_longhands(property: &str) -> Option<&'static [&'static str]> {
    Some(match property {
        "inset" => &["top", "right", "bottom", "left"],
        "inset-block" => &["inset-block-start", "inset-block-end"],
        "inset-inline" => &["inset-inline-start", "inset-inline-end"],
        "margin" => &["margin-top", "margin-right", "margin-bottom", "margin-left"],
        "margin-block" => &["margin-block-start", "margin-block-end"],
        "margin-inline" => &["margin-inline-start", "margin-inline-end"],
        "padding" => &[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ],
        "padding-block" => &["padding-block-start", "padding-block-end"],
        "padding-inline" => &["padding-inline-start", "padding-inline-end"],
        "overflow" => &["overflow-x", "overflow-y"],
        "gap" => &["row-gap", "column-gap"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "place-content" => &["align-content", "justify-content"],
        "place-items" => &["align-items", "justify-items"],
        "place-self" => &["align-self", "justify-self"],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "grid-area" => &[
            "grid-row-start",
            "grid-column-start",
            "grid-row-end",
            "grid-column-end",
        ],
        _ => return None,
    })
}

/// Expand a shorthand value into `(longhand, value)` pairs.
///
/// Return `None` when the value does not match the shorthand, so the declaration is invalid.
/// Call this only for a property that [`shorthand_longhands`] knows.
pub(super) fn expand_shorthand(property: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
    let names = shorthand_longhands(property)?;
    if WideKeyword::parse(value).is_some() {
        return Some(names.iter().map(|&name| (name, value.to_owned())).collect());
    }
    let values: Vec<String> = match property {
        "inset" | "margin" | "padding" => four_sides(&split_top_level_whitespace(value))?,
        "place-content" | "place-items" | "place-self" => alignment_pair(property, value)?,
        "flex-flow" => return expand_flex_flow(value),
        "grid-row" | "grid-column" | "grid-area" => grid_lines(value, names.len())?,
        _ => match split_top_level_whitespace(value).as_slice() {
            [both] => vec![(*both).to_owned(); 2],
            [first, second] => vec![(*first).to_owned(), (*second).to_owned()],
            _ => return None,
        },
    };
    Some(names.iter().copied().zip(values).collect())
}

fn four_sides(parts: &[&str]) -> Option<Vec<String>> {
    let sides = match *parts {
        [a] => [a, a, a, a],
        [v, h] => [v, h, v, h],
        [t, h, b] => [t, h, b, h],
        [t, r, b, l] => [t, r, b, l],
        _ => return None,
    };
    Some(sides.map(str::to_owned).to_vec())
}

/// Split `<align> <justify>?`, keeping `safe`, `unsafe`, `first`, and `last` with their keyword.
fn alignment_pair(property: &str, value: &str) -> Option<Vec<String>> {
    let mut groups: Vec<String> = Vec::new();
    let mut prefix: Option<&str> = None;
    for token in split_top_level_whitespace(value) {
        if matches!(token, "safe" | "unsafe" | "first" | "last" | "legacy") {
            if prefix.replace(token).is_some() {
                return None;
            }
            continue;
        }
        groups.push(match prefix.take() {
            Some(prefix) => format!("{prefix} {token}"),
            None => token.to_owned(),
        });
    }
    if prefix.is_some() {
        return None;
    }
    match groups.as_slice() {
        // `justify-content` has no baseline alignment, so it falls back to `start`.
        [one] if property == "place-content" && one.ends_with("baseline") => {
            Some(vec![one.clone(), "start".to_owned()])
        }
        [one] => Some(vec![one.clone(), one.clone()]),
        [_, _] => Some(groups),
        _ => None,
    }
}

fn expand_flex_flow(value: &str) -> Option<Vec<(&'static str, String)>> {
    let mut direction = None;
    let mut wrap = None;
    for token in split_top_level_whitespace(value) {
        let slot = match token {
            "row" | "row-reverse" | "column" | "column-reverse" => &mut direction,
            "nowrap" | "wrap" | "wrap-reverse" => &mut wrap,
            _ => return None,
        };
        if slot.replace(token).is_some() {
            return None;
        }
    }
    if direction.is_none() && wrap.is_none() {
        return None;
    }
    Some(vec![
        ("flex-direction", direction.unwrap_or("row").to_owned()),
        ("flex-wrap", wrap.unwrap_or("nowrap").to_owned()),
    ])
}

/// Split `<line> [/ <line>]*` and fill omitted lines as CSS Grid specifies.
fn grid_lines(value: &str, count: usize) -> Option<Vec<String>> {
    let given: Vec<&str> = value.split('/').map(str::trim).collect();
    if given.len() > count || given.iter().any(|line| line.is_empty()) {
        return None;
    }
    let mut lines: Vec<String> = given.iter().map(|line| (*line).to_owned()).collect();
    while lines.len() < count {
        // An omitted end line copies a custom identifier from its start line, else it is `auto`.
        let source = match lines.len() {
            1 => 0,
            n => n - 2,
        };
        let copied = lines.get(source).filter(|line| is_custom_ident(line));
        let next = copied.cloned().unwrap_or_else(|| "auto".to_owned());
        lines.push(next);
    }
    Some(lines)
}

fn is_custom_ident(line: &str) -> bool {
    line != "auto"
        && !line.contains(char::is_whitespace)
        && line != "span"
        && line
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '-')
        && line.parse::<i32>().is_err()
        && split_top_level_commas(line).len() == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(property: &str, value: &str) -> Option<Vec<(&'static str, String)>> {
        expand_shorthand(property, value)
    }

    fn values(property: &str, value: &str) -> Vec<String> {
        expand(property, value)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, v)| v)
            .collect()
    }

    #[test]
    fn side_shorthands_fill_missing_sides() {
        assert_eq!(values("inset", "0"), ["0", "0", "0", "0"]);
        assert_eq!(values("inset", "1px 2px 3px"), ["1px", "2px", "3px", "2px"]);
        assert_eq!(
            values("padding", "calc(1px + 2px) 4px"),
            ["calc(1px + 2px)", "4px", "calc(1px + 2px)", "4px"]
        );
        assert_eq!(values("margin-inline", "auto"), ["auto", "auto"]);
        assert_eq!(expand("margin", "1px 2px 3px 4px 5px"), None);
        assert_eq!(expand("gap", ""), None);
    }

    #[test]
    fn grid_area_fills_omitted_lines() {
        assert_eq!(values("grid-area", "1/1"), ["1", "1", "auto", "auto"]);
        assert_eq!(
            values("grid-area", "main"),
            ["main", "main", "main", "main"]
        );
        assert_eq!(values("grid-column", "1 / span 2"), ["1", "span 2"]);
        assert_eq!(values("grid-row", "2"), ["2", "auto"]);
        assert_eq!(expand("grid-row", "1 / 2 / 3"), None);
    }

    #[test]
    fn place_shorthands_keep_position_modifiers() {
        assert_eq!(values("place-self", "start center"), ["start", "center"]);
        assert_eq!(values("place-items", "center"), ["center", "center"]);
        assert_eq!(
            values("place-content", "safe center end"),
            ["safe center", "end"]
        );
        assert_eq!(
            values("place-content", "last baseline"),
            ["last baseline", "start"]
        );
        assert_eq!(expand("place-self", "safe"), None);
    }

    #[test]
    fn flex_flow_accepts_any_order_and_rejects_duplicates() {
        assert_eq!(values("flex-flow", "wrap column"), ["column", "wrap"]);
        assert_eq!(
            values("flex-flow", "row-reverse"),
            ["row-reverse", "nowrap"]
        );
        assert_eq!(expand("flex-flow", "row column"), None);
    }

    #[test]
    fn wide_keywords_reach_every_longhand() {
        assert_eq!(values("inset", "INHERIT"), ["INHERIT"; 4]);
        assert_eq!(WideKeyword::parse(" unset "), Some(WideKeyword::Unset));
        assert_eq!(WideKeyword::parse("unset 1px"), None);
    }

    #[test]
    fn names_map_through_prefixes_and_direction() {
        assert_eq!(canonical_name("-webkit-align-items"), "align-items");
        assert_eq!(canonical_name("-webkit-box-align"), "-webkit-box-align");
        assert_eq!(canonical_name("grid-gap"), "gap");
        assert_eq!(physical_name("padding-inline-start", false), "padding-left");
        assert_eq!(physical_name("padding-inline-start", true), "padding-right");
        assert_eq!(physical_name("inline-size", true), "width");
    }
}
