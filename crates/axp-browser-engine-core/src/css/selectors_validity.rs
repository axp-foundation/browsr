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

pub(super) fn is_placeholder_shown(dom: &SlabDom, slot: &NodeSlot) -> bool {
    let Some(tag) = slot.tag() else {
        return false;
    };
    if !slot.attr("placeholder").is_some_and(|p| !p.is_empty()) {
        return false;
    }
    if tag.eq_ignore_ascii_case("input") {
        let non_text = slot.attr("type").is_some_and(|t| {
            matches!(
                t.to_ascii_lowercase().as_str(),
                "hidden"
                    | "checkbox"
                    | "radio"
                    | "button"
                    | "submit"
                    | "reset"
                    | "file"
                    | "image"
                    | "range"
                    | "color"
            )
        });
        if non_text {
            return false;
        }
        return slot
            .value
            .as_deref()
            .or_else(|| slot.attr("value"))
            .is_none_or(str::is_empty);
    }
    if tag.eq_ignore_ascii_case("textarea") {
        if let Some(val) = slot.value.as_deref().or_else(|| slot.attr("value")) {
            return val.is_empty();
        }
        return slot.children.iter().all(|&cid| {
            dom.get(cid).is_none_or(|c| match &c.kind {
                crate::dom::NodeKind::Text(t) | crate::dom::NodeKind::CDataSection(t) => {
                    t.is_empty()
                }
                _ => true,
            })
        });
    }
    false
}
