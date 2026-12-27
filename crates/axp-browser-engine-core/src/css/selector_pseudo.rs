//! Pseudo-element transition checks, `:has()`, `an+b`, and `:placeholder-shown` helpers.

use super::selector::{
    Combinator, CompoundSelector, MAX_SELECTOR_DEPTH, PseudoClass, RelativeSelector,
    parse_selector, split_selector_list,
};

pub(super) fn has_non_printable(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x00..=0x08 | 0x0b | 0x0e..=0x1f | 0x7f))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParsedPseudoElem {
    Before,
    After,
    Marker,
    Placeholder,
    FileSelectorButton,
    Highlight,
    Part,
    Other,
}

impl ParsedPseudoElem {
    pub(super) fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "before" => Self::Before,
            "after" => Self::After,
            "marker" => Self::Marker,
            "placeholder" => Self::Placeholder,
            "file-selector-button" => Self::FileSelectorButton,
            "selection" | "target-text" | "spelling-error" | "grammar-error" => Self::Highlight,
            _ => Self::Other,
        }
    }
}

pub(super) fn check_pseudo_elem_transition(
    prev: Option<ParsedPseudoElem>,
    next: ParsedPseudoElem,
) -> bool {
    use ParsedPseudoElem as P;
    match prev {
        None => true,
        Some(P::Before | P::After) => next == P::Marker,
        Some(P::Part) => !matches!(next, P::Part | P::Other),
        Some(_) => false,
    }
}

pub(super) fn check_pseudo_class_after_pe(prev: Option<ParsedPseudoElem>, name: &str) -> bool {
    use ParsedPseudoElem as P;
    match prev {
        None | Some(P::Part | P::Other) => true,
        Some(P::FileSelectorButton) => matches!(
            name,
            "hover"
                | "focus"
                | "active"
                | "focus-visible"
                | "focus-within"
                | "disabled"
                | "enabled"
                | "is"
                | "where"
                | "not"
        ),
        Some(P::Before | P::After | P::Marker | P::Placeholder | P::Highlight) => false,
    }
}

pub(super) fn parse_has_pseudo(
    raw_inner: &str,
    current: &mut CompoundSelector,
    depth: usize,
) -> Option<(u32, u32, u32)> {
    if depth >= MAX_SELECTOR_DEPTH {
        return None;
    }
    let mut rel_sels = Vec::new();
    for raw in split_selector_list(raw_inner) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let (leading, body) = if let Some(rest) = part.strip_prefix('>') {
            (Combinator::Child, rest.trim())
        } else if let Some(rest) = part.strip_prefix('+') {
            (Combinator::NextSibling, rest.trim())
        } else if let Some(rest) = part.strip_prefix('~') {
            (Combinator::SubsequentSibling, rest.trim())
        } else {
            (Combinator::Descendant, part)
        };
        rel_sels.push(RelativeSelector {
            leading_combinator: leading,
            selector: parse_selector(body, depth + 1)?,
        });
    }
    if rel_sels.is_empty() {
        return None;
    }
    let spec = rel_sels
        .iter()
        .map(|r| r.selector.specificity)
        .max()
        .unwrap_or((0, 0, 0));
    current.pseudos.push(PseudoClass::Has(rel_sels));
    Some(spec)
}

pub(super) fn parse_an_plus_b(raw: &str) -> Option<(i32, i32)> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if s.is_empty() {
        return None;
    }
    if s == "odd" {
        return Some((2, 1));
    }
    if s == "even" {
        return Some((2, 0));
    }
    if let Some((a_part, b_part)) = s.split_once('n') {
        let a = match a_part {
            "" | "+" => 1,
            "-" => -1,
            num => num.parse::<i32>().ok()?,
        };
        let b = if b_part.is_empty() {
            0
        } else {
            b_part.parse::<i32>().ok()?
        };
        return Some((a, b));
    }
    Some((0, s.parse::<i32>().ok()?))
}

pub(super) fn is_placeholder_shown(dom: &crate::dom::SlabDom, slot: &crate::dom::NodeSlot) -> bool {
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
