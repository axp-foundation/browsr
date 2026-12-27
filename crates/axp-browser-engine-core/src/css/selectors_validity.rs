//! Constraint-validation pseudo-class matching (`:valid`, `:invalid`) for `selectors_ext`.

use crate::dom::{NodeSlot, SlabDom};

use super::selectors_ext::{MAX_STEPS, control_value, is_candidate, take};

fn control_valid(dom: &SlabDom, slot: &NodeSlot) -> bool {
    let val = control_value(dom, slot);
    let ty = slot
        .attr("type")
        .map_or_else(|| "text".to_owned(), str::to_ascii_lowercase);
    if slot.attr("required").is_some()
        && ((ty == "checkbox" && slot.attr("checked").is_none())
            || (ty != "checkbox" && val.is_empty()))
    {
        return false;
    }
    if val.is_empty() {
        return true;
    }
    let (len, num) = (val.chars().count() as f64, |k| {
        slot.attr(k).and_then(|s| s.parse::<f64>().ok())
    });
    if num("minlength").is_some_and(|m| len < m) || num("maxlength").is_some_and(|m| len > m) {
        return false;
    }
    match ty.as_str() {
        "email" => {
            !val.contains(char::is_whitespace)
                && val
                    .split_once('@')
                    .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
        }
        "url" => url::Url::parse(val).is_ok(),
        "number" | "range" => val.parse::<f64>().ok().is_some_and(|n| {
            n.is_finite() && num("min").is_none_or(|m| n >= m) && num("max").is_none_or(|m| n <= m)
        }),
        _ => true,
    }
}

fn eval_validity(dom: &SlabDom, slot: &NodeSlot) -> Option<bool> {
    if is_candidate(dom, slot) {
        return Some(control_valid(dom, slot));
    }
    if !slot
        .element_tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("form") || t.eq_ignore_ascii_case("fieldset"))
    {
        return None;
    }
    let (mut stack, mut budget) = (
        slot.children.iter().rev().copied().collect::<Vec<_>>(),
        MAX_STEPS,
    );
    while let Some(cur) = stack.pop() {
        if !take(&mut budget) {
            return Some(true);
        }
        if let Some(n) = dom.get(cur) {
            if is_candidate(dom, n) && !control_valid(dom, n) {
                return Some(false);
            }
            stack.extend(n.children.iter().rev().copied());
        }
    }
    Some(true)
}

/// Match `:valid`.
#[must_use]
pub fn is_valid(dom: &SlabDom, slot: &NodeSlot) -> bool {
    eval_validity(dom, slot) == Some(true)
}

/// Match `:invalid`.
#[must_use]
pub fn is_invalid(dom: &SlabDom, slot: &NodeSlot) -> bool {
    eval_validity(dom, slot) == Some(false)
}

/// Match `:default` for checkbox/radio inputs with `checked` and `<option selected>`.
#[must_use]
pub fn is_default(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.element_tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("input") {
        let ty = slot.attr("type").map_or("text", str::trim);
        return (ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio"))
            && slot.attr("checked").is_some();
    }
    tag.eq_ignore_ascii_case("option") && slot.attr("selected").is_some()
}

fn eval_range(dom: &SlabDom, slot: &NodeSlot) -> Option<bool> {
    let tag = slot.element_tag()?;
    if !tag.eq_ignore_ascii_case("input") {
        return None;
    }
    let ty = slot.attr("type").map_or("text", str::trim);
    if !ty.eq_ignore_ascii_case("number") && !ty.eq_ignore_ascii_case("range") {
        return None;
    }
    let min = slot
        .attr("min")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite());
    let max = slot
        .attr("max")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite());
    if min.is_none() && max.is_none() {
        return None;
    }
    let val = control_value(dom, slot);
    if val.is_empty() {
        return Some(true);
    }
    let n = val.parse::<f64>().ok().filter(|v| v.is_finite())?;
    Some(min.is_none_or(|m| n >= m) && max.is_none_or(|m| n <= m))
}

/// Match `:in-range`.
#[must_use]
pub fn is_in_range(dom: &SlabDom, slot: &NodeSlot) -> bool {
    eval_range(dom, slot) == Some(true)
}

/// Match `:out-of-range`.
#[must_use]
pub fn is_out_of_range(dom: &SlabDom, slot: &NodeSlot) -> bool {
    eval_range(dom, slot) == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::NodeKind;

    #[test]
    fn default_and_range_pseudo_classes_match_html_rules() {
        let mut dom = SlabDom::new();
        let radio = dom.alloc_slot(
            NodeKind::Element {
                tag: "input".to_owned(),
            },
            vec![
                ("type".to_owned(), "radio".to_owned()),
                ("checked".to_owned(), String::new()),
            ],
        );
        let text_checked = dom.alloc_slot(
            NodeKind::Element {
                tag: "input".to_owned(),
            },
            vec![("checked".to_owned(), String::new())],
        );
        let num_in = dom.alloc_slot(
            NodeKind::Element {
                tag: "input".to_owned(),
            },
            vec![
                ("type".to_owned(), "number".to_owned()),
                ("min".to_owned(), "1".to_owned()),
                ("max".to_owned(), "10".to_owned()),
                ("value".to_owned(), "5".to_owned()),
            ],
        );
        let num_out = dom.alloc_slot(
            NodeKind::Element {
                tag: "input".to_owned(),
            },
            vec![
                ("type".to_owned(), "number".to_owned()),
                ("min".to_owned(), "1".to_owned()),
                ("max".to_owned(), "10".to_owned()),
                ("value".to_owned(), "12".to_owned()),
            ],
        );
        assert!(is_default(dom.get(radio).expect("radio")));
        assert!(!is_default(dom.get(text_checked).expect("text")));
        assert!(is_in_range(&dom, dom.get(num_in).expect("in")));
        assert!(!is_out_of_range(&dom, dom.get(num_in).expect("in")));
        assert!(is_out_of_range(&dom, dom.get(num_out).expect("out")));
        assert!(!is_in_range(&dom, dom.get(num_out).expect("out")));
    }
}
