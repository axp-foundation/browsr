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
    hit_depth: &mut bool,
) -> Option<(u32, u32, u32)> {
    if depth >= MAX_SELECTOR_DEPTH {
        *hit_depth = true;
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

pub(super) fn parse_simple_pseudo(
    name: &str,
    current: &mut CompoundSelector,
) -> Option<(u32, u32, u32)> {
    use super::pseudo_props::PseudoElementKind;
    if let Some(kind) = PseudoElementKind::parse_legacy_single_colon(name) {
        current.pseudo_element = Some(kind);
        return Some((0, 0, 1));
    }
    let pseudo = match name {
        "root" => PseudoClass::Root,
        "scope" => PseudoClass::Scope,
        "host" => PseudoClass::Host,
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "only-child" => PseudoClass::OnlyChild,
        "first-of-type" => PseudoClass::FirstOfType,
        "last-of-type" => PseudoClass::LastOfType,
        "only-of-type" => PseudoClass::OnlyOfType,
        "empty" => PseudoClass::Empty,
        "enabled" => PseudoClass::Enabled,
        "disabled" => PseudoClass::Disabled,
        "required" => PseudoClass::Required,
        "optional" => PseudoClass::Optional,
        "valid" => PseudoClass::Valid,
        "invalid" => PseudoClass::Invalid,
        "read-only" => PseudoClass::ReadOnly,
        "read-write" => PseudoClass::ReadWrite,
        "indeterminate" => PseudoClass::Indeterminate,
        "hover" => PseudoClass::Hover,
        "focus" => PseudoClass::Focus,
        "focus-visible" => PseudoClass::FocusVisible,
        "focus-within" => PseudoClass::FocusWithin,
        "active" => PseudoClass::Active,
        "checked" => PseudoClass::Checked,
        "default" => PseudoClass::Default,
        "in-range" => PseudoClass::InRange,
        "out-of-range" => PseudoClass::OutOfRange,
        "placeholder-shown" => PseudoClass::PlaceholderShown,
        "popover-open" => PseudoClass::PopoverOpen,
        "modal" => PseudoClass::Modal,
        "link" => PseudoClass::Link,
        "visited" => PseudoClass::Visited,
        "after" => {
            current.pseudo_element = Some(PseudoElementKind::After);
            return Some((0, 0, 1));
        }
        "before" | "first-line" | "first-letter" => {
            current.pseudo_element = PseudoElementKind::parse(name);
            return Some((0, 0, 1));
        }
        other if is_known_pseudo_class(other) => {
            current.never_match = true;
            return Some((0, 1, 0));
        }
        _ => return None,
    };
    current.pseudos.push(pseudo);
    Some((0, 1, 0))
}

pub(super) fn parse_functional_pseudo(
    name: &str,
    parser: &mut cssparser::Parser<'_>,
    current: &mut CompoundSelector,
    depth: usize,
    hit_depth: &mut bool,
) -> Option<(u32, u32, u32)> {
    use super::selectors_ext::{nth_specificity, parse_lang_ranges};
    let raw_inner = parser
        .parse_nested_block(|nested| {
            let start = nested.position();
            while nested.next().is_ok() {}
            Ok::<_, cssparser::ParseError<()>>(nested.slice_from(start).to_owned())
        })
        .ok()?;
    match name {
        "is" | "where" | "not" => {
            parse_selector_list_pseudo(name, &raw_inner, current, depth, hit_depth)
        }
        "has" => parse_has_pseudo(&raw_inner, current, depth, hit_depth),
        "nth-child" | "nth-last-child" => {
            let expr = super::selectors_ext::parse_nth_expr(&raw_inner)?;
            let spec = nth_specificity(&expr);
            let pseudo = if expr.of_selectors.is_some() {
                if name == "nth-child" {
                    PseudoClass::NthChildOf(expr)
                } else {
                    PseudoClass::NthLastChildOf(expr)
                }
            } else if name == "nth-child" {
                PseudoClass::NthChild(expr.an_plus_b.a, expr.an_plus_b.b)
            } else {
                PseudoClass::NthLastChild(expr.an_plus_b.a, expr.an_plus_b.b)
            };
            current.pseudos.push(pseudo);
            Some(spec)
        }
        "nth-of-type" | "nth-last-of-type" => {
            let (a, b) = parse_an_plus_b(&raw_inner)?;
            let pseudo = if name == "nth-of-type" {
                PseudoClass::NthOfType(a, b)
            } else {
                PseudoClass::NthLastOfType(a, b)
            };
            current.pseudos.push(pseudo);
            Some((0, 1, 0))
        }
        "lang" => {
            let ranges = parse_lang_ranges(&raw_inner)?;
            current.pseudos.push(PseudoClass::Lang(ranges));
            Some((0, 1, 0))
        }
        other if is_known_functional_pseudo_class(other) => {
            current.never_match = true;
            Some((0, 1, 0))
        }
        _ => None,
    }
}

pub(super) fn parse_selector_list_pseudo(
    name: &str,
    raw_inner: &str,
    current: &mut CompoundSelector,
    depth: usize,
    hit_depth: &mut bool,
) -> Option<(u32, u32, u32)> {
    use super::selector::{max_list_spec, parse_selector_with_pe_inner};
    if depth >= MAX_SELECTOR_DEPTH {
        *hit_depth = true;
        return None;
    }
    let forgiving = matches!(name, "is" | "where");
    let mut saw_part = false;
    let mut nested_sels = Vec::new();
    for raw in split_selector_list(raw_inner) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        saw_part = true;
        let mut branch_depth = false;
        if let Some(sel) = parse_selector_with_pe_inner(part, depth + 1, false, &mut branch_depth) {
            nested_sels.push(sel);
        } else if branch_depth {
            *hit_depth = true;
            return None;
        } else if !forgiving {
            return None;
        }
    }
    if !saw_part || (!forgiving && nested_sels.is_empty()) {
        return None;
    }
    let spec = if name == "where" {
        (0, 0, 0)
    } else {
        max_list_spec(&nested_sels)
    };
    let pseudo = match name {
        "is" => PseudoClass::Is(nested_sels),
        "where" => PseudoClass::Where(nested_sels),
        _ => PseudoClass::Not(nested_sels),
    };
    current.pseudos.push(pseudo);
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

pub(super) fn parse_scroll_button_pseudo(
    parser: &mut cssparser::Parser<'_>,
    last_pe: &mut Option<ParsedPseudoElem>,
) -> bool {
    use cssparser::{ParseError, Token};
    if !check_pseudo_elem_transition(*last_pe, ParsedPseudoElem::Other) {
        return false;
    }
    let valid = parser
        .parse_nested_block(|nested| {
            nested.skip_whitespace();
            let ok = match nested.next() {
                Ok(Token::Delim('*')) => true,
                Ok(Token::Ident(id)) => matches!(
                    id.to_ascii_lowercase().as_str(),
                    "up" | "down"
                        | "left"
                        | "right"
                        | "block-start"
                        | "block-end"
                        | "inline-start"
                        | "inline-end"
                ),
                _ => false,
            };
            nested.skip_whitespace();
            Ok::<_, ParseError<()>>(ok && nested.is_exhausted())
        })
        .unwrap_or(false);
    if valid {
        *last_pe = Some(ParsedPseudoElem::Other);
    }
    valid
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

fn is_known_pseudo_class(name: &str) -> bool {
    matches!(
        name,
        "link"
            | "visited"
            | "any-link"
            | "local-link"
            | "target"
            | "target-within"
            | "focus-visible"
            | "focus-within"
            | "valid"
            | "invalid"
            | "user-valid"
            | "user-invalid"
            | "required"
            | "optional"
            | "read-only"
            | "read-write"
            | "in-range"
            | "out-of-range"
            | "default"
            | "autofill"
            | "defined"
            | "host"
            | "open"
            | "closed"
            | "fullscreen"
            | "picture-in-picture"
            | "playing"
            | "paused"
            | "seeking"
            | "buffering"
            | "stalled"
            | "muted"
            | "volume-locked"
            | "blank"
            | "current"
            | "past"
            | "future"
            | "heading"
    )
}

fn is_known_functional_pseudo_class(name: &str) -> bool {
    matches!(
        name,
        "dir" | "state" | "host" | "host-context" | "nth-col" | "nth-last-col" | "heading"
    )
}

/// Whether `index` is a member of `an+b`.
pub(super) fn matches_an_plus_b(index: i32, a: i32, b: i32) -> bool {
    if a == 0 {
        return index == b;
    }
    let diff = index.saturating_sub(b);
    if diff == 0 {
        return true;
    }
    (diff % a == 0) && ((diff > 0) == (a > 0))
}
