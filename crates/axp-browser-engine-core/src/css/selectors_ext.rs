//! W3C CSS Selectors 4 extensions: `An+B of S`, logical/relational pseudos, and form states.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

#[cfg(test)]
use super::selector::{Combinator, RelativeSelector, is_placeholder_shown};
use super::selector::{Selector, SelectorList, parse_selector_list_strict};
use super::selector_match::{
    has_parent_element_or_shadow_root, is_disabled_form_control, parent_element_slot,
    selector_list_matches_with_scope,
};
#[cfg(test)]
use super::selector_match::{
    is_checked_element, is_form_control, is_link_element, next_element_sibling,
    next_matching_type_sibling, prev_element_sibling, prev_matching_type_sibling,
};
#[cfg(test)]
use super::types::InteractionState;

const MAX_ANC: usize = 256;
pub(super) const MAX_STEPS: usize = 4_096;

/// Parsed `An+B` microsyntax for `:nth-*()` selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnPlusB {
    /// Multiplier `A` in `An+B`.
    pub a: i32,
    /// Offset `B` in `An+B`.
    pub b: i32,
}

impl AnPlusB {
    /// Return `true` when 1-based sibling index `index` matches `An+B`.
    #[must_use]
    pub fn matches(self, index: i32) -> bool {
        if index <= 0 {
            return false;
        }
        if self.a == 0 {
            return index == self.b;
        }
        let d = index.saturating_sub(self.b);
        d == 0 || ((d % self.a == 0) && ((d > 0) == (self.a > 0)))
    }

    /// Serialize this `An+B` expression according to CSS Syntax Level 3.
    #[must_use]
    pub fn to_css_string(self) -> String {
        if self.a == 0 {
            return self.b.to_string();
        }
        let a_part = match self.a {
            1 => "n".to_owned(),
            -1 => "-n".to_owned(),
            a => format!("{a}n"),
        };
        if self.b == 0 {
            a_part
        } else if self.b > 0 {
            format!("{a_part}+{}", self.b)
        } else {
            format!("{a_part}{}", self.b)
        }
    }
}

/// Parsed `:nth-child()` / `:nth-last-child()` argument with optional `of <selector-list>`.
#[derive(Debug, Clone)]
pub struct NthExpr {
    /// The `An+B` index expression.
    pub an_plus_b: AnPlusB,
    /// Optional `of <selector-list>` filter applied before counting siblings.
    pub(crate) of_selectors: Option<Vec<Selector>>,
}

/// Extended W3C Selectors 4 pseudo-class predicates.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) enum ExtPseudoClass {
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Not(Vec<Selector>),
    Has(Vec<RelativeSelector>),
    NthChildOf(NthExpr),
    NthLastChildOf(NthExpr),
    NthOfType(AnPlusB),
    NthLastOfType(AnPlusB),
    Empty,
    Root,
    OnlyChild,
    OnlyOfType,
    FirstOfType,
    LastOfType,
    Lang(Vec<String>),
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    Valid,
    Invalid,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Link,
    Visited,
}

/// Parse a CSS `An+B` microsyntax string according to CSS Syntax Level 3.
#[must_use]
pub fn parse_an_plus_b(raw: &str) -> Option<AnPlusB> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if t.eq_ignore_ascii_case("odd") {
        return Some(AnPlusB { a: 2, b: 1 });
    }
    if t.eq_ignore_ascii_case("even") {
        return Some(AnPlusB { a: 2, b: 0 });
    }
    let lower = t.to_ascii_lowercase();
    if let Some((ar, br)) = lower.split_once('n') {
        if ar.bytes().any(|b| b.is_ascii_whitespace()) {
            return None;
        }
        let a = match ar {
            "" | "+" => 1,
            "-" => -1,
            n => parse_signed_int_strict(n)?,
        };
        let b = parse_anb_offset(br)?;
        return Some(AnPlusB { a, b });
    }
    let b = parse_signed_int_strict(&lower)?;
    Some(AnPlusB { a: 0, b })
}

fn parse_signed_int_strict(s: &str) -> Option<i32> {
    let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i32>().ok()
}

fn parse_unsigned_int_strict(s: &str) -> Option<i32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i32>().ok()
}

fn parse_anb_offset(br: &str) -> Option<i32> {
    if br.is_empty() {
        return Some(0);
    }
    // `<ndash-dimension> <signless-integer>`, `n- <signless-integer>`, or `-n- <signless-integer>`:
    // `br` begins immediately with `-` followed by whitespace or digits (no space before `-`).
    if let Some(after_dash) = br.strip_prefix('-') {
        let trimmed = after_dash.trim_start();
        // Rejects `5n- -5`, `5n- +5`.
        return parse_unsigned_int_strict(trimmed).map(|v| -v);
    }
    let trimmed = br.trim_start();
    if trimmed.is_empty() {
        return Some(0);
    }
    if let Some(after_plus) = trimmed.strip_prefix('+') {
        let rest = after_plus.trim_start();
        return parse_unsigned_int_strict(rest);
    }
    if let Some(after_minus) = trimmed.strip_prefix('-') {
        let rest = after_minus.trim_start();
        return parse_unsigned_int_strict(rest).map(|v| -v);
    }
    // Rejects `n 5` and `-n 5` (unsigned integer without `+` or `-`).
    None
}

/// Parse `An+B` optionally followed by `of <selector-list>`.
pub(crate) fn parse_nth_expr(raw: &str) -> Option<NthExpr> {
    let t = raw.trim();
    let bytes = t.as_bytes();
    let mut depth = 0usize;
    for i in 0..bytes.len().saturating_sub(3) {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b if depth == 0 && b.is_ascii_whitespace() => {
                let kw = i + bytes[i..].iter().position(|c| !c.is_ascii_whitespace())?;
                if t.get(kw..kw + 2)
                    .is_some_and(|w| w.eq_ignore_ascii_case("of"))
                    && bytes.get(kw + 2).is_some_and(u8::is_ascii_whitespace)
                {
                    return Some(NthExpr {
                        an_plus_b: parse_an_plus_b(t.get(..i)?)?,
                        of_selectors: Some(
                            parse_selector_list_strict(t.get(kw + 2..)?.trim())
                                .ok()?
                                .selectors,
                        ),
                    });
                }
            }
            _ => {}
        }
    }
    Some(NthExpr {
        an_plus_b: parse_an_plus_b(t)?,
        of_selectors: None,
    })
}

/// Compute CSS Selectors 4 specificity for `:nth-child()` / `:nth-last-child()`.
#[must_use]
pub(crate) fn nth_specificity(expr: &NthExpr) -> (u32, u32, u32) {
    let m = expr.of_selectors.as_deref().map_or((0, 0, 0), max_sel_spec);
    (m.0, m.1.saturating_add(1), m.2)
}

fn max_sel_spec(list: &[Selector]) -> (u32, u32, u32) {
    list.iter()
        .map(|s| s.specificity)
        .max()
        .unwrap_or((0, 0, 0))
}

/// Parse a comma-separated `:lang(...)` extended language range list.
#[must_use]
pub fn parse_lang_ranges(raw: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in split_commas(raw) {
        let t = part.trim();
        let u = t
            .strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .or_else(|| t.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
            .unwrap_or(t);
        if u.is_empty() {
            return None;
        }
        out.push(u.to_owned());
    }
    (!out.is_empty()).then_some(out)
}

fn split_commas(src: &str) -> Vec<&str> {
    let (mut out, mut start, mut d, mut q) = (Vec::new(), 0usize, 0usize, None);
    for (i, ch) in src.char_indices() {
        if let Some(qc) = q {
            if ch == qc {
                q = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => q = Some(ch),
            '(' | '[' => d += 1,
            ')' | ']' => d = d.saturating_sub(1),
            ',' if d == 0 => {
                out.push(&src[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&src[start..]);
    out
}

/// Parse a W3C Selectors 4 pseudo-class by lowercase `name` and optional parenthesized argument.
#[cfg(test)]
pub(crate) fn parse_ext_pseudo(name: &str, raw_args: Option<&str>) -> Option<ExtPseudoClass> {
    match (name, raw_args) {
        ("empty", None) => Some(ExtPseudoClass::Empty),
        ("root", None) => Some(ExtPseudoClass::Root),
        ("only-child", None) => Some(ExtPseudoClass::OnlyChild),
        ("only-of-type", None) => Some(ExtPseudoClass::OnlyOfType),
        ("first-of-type", None) => Some(ExtPseudoClass::FirstOfType),
        ("last-of-type", None) => Some(ExtPseudoClass::LastOfType),
        ("checked", None) => Some(ExtPseudoClass::Checked),
        ("disabled", None) => Some(ExtPseudoClass::Disabled),
        ("enabled", None) => Some(ExtPseudoClass::Enabled),
        ("required", None) => Some(ExtPseudoClass::Required),
        ("optional", None) => Some(ExtPseudoClass::Optional),
        ("valid", None) => Some(ExtPseudoClass::Valid),
        ("invalid", None) => Some(ExtPseudoClass::Invalid),
        ("read-only", None) => Some(ExtPseudoClass::ReadOnly),
        ("read-write", None) => Some(ExtPseudoClass::ReadWrite),
        ("placeholder-shown", None) => Some(ExtPseudoClass::PlaceholderShown),
        ("is", Some(r)) => Some(ExtPseudoClass::Is(parse_forgiving_selector_list(r))),
        ("where", Some(r)) => Some(ExtPseudoClass::Where(parse_forgiving_selector_list(r))),
        ("not", Some(r)) => Some(ExtPseudoClass::Not(
            parse_selector_list_strict(r).ok()?.selectors,
        )),
        ("has", Some(r)) => Some(ExtPseudoClass::Has(parse_relative_selector_list(r))),
        ("nth-child", Some(r)) => Some(ExtPseudoClass::NthChildOf(parse_nth_expr(r)?)),
        ("nth-last-child", Some(r)) => Some(ExtPseudoClass::NthLastChildOf(parse_nth_expr(r)?)),
        ("nth-of-type", Some(r)) => Some(ExtPseudoClass::NthOfType(parse_an_plus_b(r)?)),
        ("nth-last-of-type", Some(r)) => Some(ExtPseudoClass::NthLastOfType(parse_an_plus_b(r)?)),
        ("lang", Some(r)) => Some(ExtPseudoClass::Lang(parse_lang_ranges(r)?)),
        _ => None,
    }
}

/// Parse a forgiving selector list for `:is()` and `:where()`, skipping invalid branches.
#[cfg(test)]
pub(crate) fn parse_forgiving_selector_list(raw: &str) -> Vec<Selector> {
    split_commas(raw)
        .into_iter()
        .filter_map(|p| parse_selector_list_strict(p.trim()).ok())
        .flat_map(|l| l.selectors)
        .collect()
}

/// Parse a forgiving relative selector list for `:has()`.
#[cfg(test)]
pub(crate) fn parse_relative_selector_list(raw: &str) -> Vec<RelativeSelector> {
    let mut out = Vec::new();
    for t in split_commas(raw)
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (comb, body) = match t.as_bytes().first() {
            Some(b'>') => (Combinator::Child, t[1..].trim()),
            Some(b'+') => (Combinator::NextSibling, t[1..].trim()),
            Some(b'~') => (Combinator::SubsequentSibling, t[1..].trim()),
            _ => (Combinator::Descendant, t),
        };
        if let Ok(p) = parse_selector_list_strict(body) {
            out.extend(p.selectors.into_iter().map(|selector| RelativeSelector {
                leading_combinator: comb,
                selector,
            }));
        }
    }
    out
}

/// Compute CSS Selectors 4 specificity for an [`ExtPseudoClass`].
#[cfg(test)]
#[must_use]
pub(crate) fn ext_pseudo_specificity(pseudo: &ExtPseudoClass) -> (u32, u32, u32) {
    match pseudo {
        ExtPseudoClass::Where(_) => (0, 0, 0),
        ExtPseudoClass::Is(l) | ExtPseudoClass::Not(l) => max_sel_spec(l),
        ExtPseudoClass::Has(l) => l
            .iter()
            .map(|r| r.selector.specificity)
            .max()
            .unwrap_or((0, 0, 0)),
        ExtPseudoClass::NthChildOf(e) | ExtPseudoClass::NthLastChildOf(e) => nth_specificity(e),
        _ => (0, 1, 0),
    }
}

/// Evaluate an [`ExtPseudoClass`] against `slot` in `dom`.
#[cfg(test)]
#[must_use]
pub(crate) fn ext_pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &ExtPseudoClass,
    _state: &InteractionState,
    scope: Option<u32>,
) -> bool {
    let idx = slot.slot_index;
    let has_p = || has_parent_element_or_shadow_root(dom, slot);
    match pseudo {
        ExtPseudoClass::Is(l) | ExtPseudoClass::Where(l) => matches_is(dom, idx, l, scope),
        ExtPseudoClass::Not(l) => !matches_is(dom, idx, l, scope),
        ExtPseudoClass::Has(l) => matches_has(dom, idx, l, scope),
        ExtPseudoClass::NthChildOf(e) => match_nth_child_of(dom, slot, e, false, scope),
        ExtPseudoClass::NthLastChildOf(e) => match_nth_child_of(dom, slot, e, true, scope),
        ExtPseudoClass::NthOfType(a) => match_nth_of_type(dom, slot, *a, false),
        ExtPseudoClass::NthLastOfType(a) => match_nth_of_type(dom, slot, *a, true),
        ExtPseudoClass::Empty => is_empty_element(dom, slot),
        ExtPseudoClass::Root => is_root_element(dom, slot),
        ExtPseudoClass::OnlyChild => {
            has_p()
                && prev_element_sibling(dom, idx).is_none()
                && next_element_sibling(dom, idx).is_none()
        }
        ExtPseudoClass::OnlyOfType => {
            has_p()
                && prev_matching_type_sibling(dom, slot).is_none()
                && next_matching_type_sibling(dom, slot).is_none()
        }
        ExtPseudoClass::FirstOfType => has_p() && prev_matching_type_sibling(dom, slot).is_none(),
        ExtPseudoClass::LastOfType => has_p() && next_matching_type_sibling(dom, slot).is_none(),
        ExtPseudoClass::Lang(r) => matches_lang_ranges(dom, slot, r),
        ExtPseudoClass::Checked => is_checked_element(slot),
        ExtPseudoClass::Disabled => is_form_control(slot) && is_disabled_form_control(dom, slot),
        ExtPseudoClass::Enabled => is_form_control(slot) && !is_disabled_form_control(dom, slot),
        ExtPseudoClass::Required => is_required(slot),
        ExtPseudoClass::Optional => is_optional(slot),
        ExtPseudoClass::Valid => is_valid(dom, slot),
        ExtPseudoClass::Invalid => is_invalid(dom, slot),
        ExtPseudoClass::ReadOnly => is_read_only(dom, slot),
        ExtPseudoClass::ReadWrite => is_read_write(dom, slot),
        ExtPseudoClass::PlaceholderShown => is_placeholder_shown(dom, slot),
        ExtPseudoClass::Link => is_link_element(slot),
        ExtPseudoClass::Visited => false,
    }
}

/// Match `:is(...)` / `:where(...)` against `slot_idx`.
#[cfg(test)]
#[must_use]
pub(crate) fn matches_is(
    dom: &SlabDom,
    slot_idx: u32,
    sels: &[Selector],
    scope: Option<u32>,
) -> bool {
    selector_list_matches_with_scope(
        dom,
        slot_idx,
        &SelectorList {
            selectors: sels.to_vec(),
        },
        scope,
    )
}

/// Match `:has(<relative-selector-list>)` over descendants or subsequent siblings.
#[cfg(test)]
#[must_use]
pub(crate) fn matches_has(
    dom: &SlabDom,
    anchor: u32,
    rels: &[RelativeSelector],
    scope: Option<u32>,
) -> bool {
    let mut budget = MAX_STEPS;
    rels.iter()
        .any(|rel| match_one_has(dom, anchor, rel, scope, &mut budget))
}

#[cfg(test)]
fn match_one_has(
    dom: &SlabDom,
    anchor: u32,
    rel: &RelativeSelector,
    scope: Option<u32>,
    budget: &mut usize,
) -> bool {
    let Some(slot) = dom.get(anchor) else {
        return false;
    };
    let list = SelectorList {
        selectors: vec![rel.selector.clone()],
    };
    let hit = |c| selector_list_matches_with_scope(dom, c, &list, scope);
    let mut stack: Vec<u32> = match rel.leading_combinator {
        Combinator::Child => {
            return slot.children.iter().any(|&c| {
                take(budget) && dom.get(c).is_some_and(NodeSlot::is_real_element) && hit(c)
            });
        }
        Combinator::NextSibling => {
            return next_element_sibling(dom, anchor).is_some_and(|s| take(budget) && hit(s));
        }
        Combinator::Descendant => slot.children.iter().rev().copied().collect(),
        Combinator::SubsequentSibling => {
            let mut cur = next_element_sibling(dom, anchor);
            while let Some(s) = cur {
                if !take(budget) {
                    return false;
                }
                if hit(s) {
                    return true;
                }
                cur = next_element_sibling(dom, s);
            }
            return false;
        }
    };
    while let Some(c) = stack.pop() {
        if !take(budget) {
            return false;
        }
        if let Some(n) = dom.get(c) {
            if n.is_real_element() && hit(c) {
                return true;
            }
            stack.extend(n.children.iter().rev().copied());
        }
    }
    false
}

pub(super) fn take(budget: &mut usize) -> bool {
    (*budget > 0).then(|| *budget -= 1).is_some()
}

fn sibling_index(
    dom: &SlabDom,
    slot: &NodeSlot,
    from_end: bool,
    limit: Option<i32>,
    pred: impl Fn(&NodeSlot) -> bool,
) -> Option<i32> {
    let (mut idx, mut cur) = (
        1i32,
        if from_end {
            slot.next_sibling
        } else {
            slot.prev_sibling
        },
    );
    while cur != NO_NODE {
        let sib = dom.get(cur)?;
        if pred(sib) {
            idx = idx.saturating_add(1);
            if limit.is_some_and(|l| idx > l) {
                return None;
            }
        }
        cur = if from_end {
            sib.next_sibling
        } else {
            sib.prev_sibling
        };
    }
    Some(idx)
}

fn match_nth(
    dom: &SlabDom,
    slot: &NodeSlot,
    anb: AnPlusB,
    from_end: bool,
    pred: impl Fn(&NodeSlot) -> bool,
) -> bool {
    has_parent_element_or_shadow_root(dom, slot)
        && (anb.a > 0 || anb.b > 0)
        && sibling_index(dom, slot, from_end, (anb.a <= 0).then_some(anb.b), pred)
            .is_some_and(|i| anb.matches(i))
}

/// Match `:nth-child(An+B [of S])` or `:nth-last-child(An+B [of S])`.
#[must_use]
pub(crate) fn match_nth_child_of(
    dom: &SlabDom,
    slot: &NodeSlot,
    expr: &NthExpr,
    from_end: bool,
    scope: Option<u32>,
) -> bool {
    let filter = expr.of_selectors.as_ref().map(|s| SelectorList {
        selectors: s.clone(),
    });
    if filter
        .as_ref()
        .is_some_and(|f| !selector_list_matches_with_scope(dom, slot.slot_index, f, scope))
    {
        return false;
    }
    match_nth(dom, slot, expr.an_plus_b, from_end, |s| {
        s.is_real_element()
            && filter
                .as_ref()
                .is_none_or(|f| selector_list_matches_with_scope(dom, s.slot_index, f, scope))
    })
}

/// Match `:nth-of-type(An+B)` or `:nth-last-of-type(An+B)`.
#[cfg(test)]
#[must_use]
pub fn match_nth_of_type(dom: &SlabDom, slot: &NodeSlot, anb: AnPlusB, from_end: bool) -> bool {
    slot.element_tag().is_some_and(|tag| {
        match_nth(dom, slot, anb, from_end, |s| {
            s.element_tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
        })
    })
}

/// Match `:root`.
#[must_use]
pub fn is_root_element(dom: &SlabDom, slot: &NodeSlot) -> bool {
    slot.is_real_element()
        && slot.parent != NO_NODE
        && dom
            .get(slot.parent)
            .is_some_and(|p| matches!(p.kind, NodeKind::Document))
}

/// Match `:empty`.
#[must_use]
pub fn is_empty_element(dom: &SlabDom, slot: &NodeSlot) -> bool {
    slot.children
        .iter()
        .all(|&cid| match dom.get(cid).map(|c| &c.kind) {
            None | Some(NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. }) => true,
            Some(NodeKind::Element { tag }) if tag.starts_with('#') => true,
            Some(NodeKind::Text(t) | NodeKind::CDataSection(t)) => t.is_empty(),
            _ => false,
        })
}

/// Match `:lang(range1, range2, ...)` using BCP 47 extended language range filtering.
#[must_use]
pub fn matches_lang_ranges(dom: &SlabDom, slot: &NodeSlot, ranges: &[String]) -> bool {
    let mut cur = Some(slot.slot_index);
    for _ in 0..MAX_ANC {
        let Some(n) = cur.and_then(|i| dom.get(i)) else {
            break;
        };
        if let Some((_, v)) = n
            .attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("xml:lang"))
            .or_else(|| n.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case("lang")))
        {
            return !v.is_empty() && ranges.iter().any(|r| extended_lang_match(v, r));
        }
        cur = (n.parent != NO_NODE).then_some(n.parent);
    }
    false
}

fn extended_lang_match(lang: &str, range: &str) -> bool {
    if range.is_empty() {
        return false;
    }
    let (lp, rp): (Vec<_>, Vec<_>) = (lang.split('-').collect(), range.split('-').collect());
    let (mut li, mut ri) = (0usize, usize::from(rp[0] == "*"));
    if ri == 1 {
        let Some(&next) = rp.get(1) else { return true };
        li = lp
            .iter()
            .position(|s| s.eq_ignore_ascii_case(next))
            .unwrap_or(lp.len());
    }
    for r in &rp[ri..] {
        if *r != "*" {
            if !lp.get(li).is_some_and(|s| s.eq_ignore_ascii_case(r)) {
                return false;
            }
            li += 1;
        }
        ri += 1;
    }
    ri == rp.len()
}

fn is_tag(slot: &NodeSlot, tags: &[&str]) -> bool {
    slot.element_tag()
        .is_some_and(|t| tags.iter().any(|k| t.eq_ignore_ascii_case(k)))
}

fn input_type_in(slot: &NodeSlot, types: &[&str]) -> bool {
    slot.attr("type")
        .is_some_and(|t| types.iter().any(|k| t.eq_ignore_ascii_case(k)))
}

fn is_ctrl_except(slot: &NodeSlot, excluded: &[&str]) -> bool {
    is_tag(slot, &["select", "textarea"])
        || (is_tag(slot, &["input"]) && !input_type_in(slot, excluded))
}

fn supports_required(slot: &NodeSlot) -> bool {
    is_ctrl_except(
        slot,
        &[
            "hidden", "range", "color", "button", "submit", "reset", "image",
        ],
    )
}

/// Match `:required`.
#[must_use]
pub fn is_required(slot: &NodeSlot) -> bool {
    supports_required(slot) && slot.attr("required").is_some()
}

/// Match `:optional`.
#[must_use]
pub fn is_optional(slot: &NodeSlot) -> bool {
    supports_required(slot) && slot.attr("required").is_none()
}

/// Types of `<input>` without a text field.
const NON_TEXT: &[&str] = &[
    "hidden", "checkbox", "radio", "button", "submit", "reset", "file", "image", "range", "color",
];

fn is_text_control(slot: &NodeSlot) -> bool {
    is_tag(slot, &["textarea"]) || (is_tag(slot, &["input"]) && !input_type_in(slot, NON_TEXT))
}

/// Return whether the user types into `slot`: a text field, a read-only one too, or an editor.
pub(super) fn takes_text(dom: &SlabDom, slot: &NodeSlot) -> bool {
    is_text_control(slot) || is_read_write(dom, slot)
}

/// Match `:read-write`.
#[must_use]
pub fn is_read_write(dom: &SlabDom, slot: &NodeSlot) -> bool {
    if is_text_control(slot)
        && slot.attr("readonly").is_none()
        && !is_disabled_form_control(dom, slot)
    {
        return true;
    }
    let mut cur = Some(slot.slot_index);
    for _ in 0..MAX_ANC {
        let Some(idx) = cur else { break };
        if let Some(v) = dom.get(idx).and_then(|n| n.attr("contenteditable")) {
            return v.is_empty()
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("plaintext-only");
        }
        cur = parent_element_slot(dom, idx);
    }
    false
}

/// Match `:read-only`.
#[must_use]
pub fn is_read_only(dom: &SlabDom, slot: &NodeSlot) -> bool {
    slot.is_real_element() && !is_read_write(dom, slot)
}

pub(super) fn control_value<'a>(dom: &'a SlabDom, slot: &'a NodeSlot) -> &'a str {
    if let Some(v) = slot.value.as_deref().or_else(|| slot.attr("value")) {
        return v;
    }
    if is_tag(slot, &["textarea"]) {
        for &cid in &slot.children {
            if let Some(NodeKind::Text(t)) = dom.get(cid).map(|c| &c.kind)
                && !t.is_empty()
            {
                return t.as_str();
            }
        }
    }
    ""
}

pub(super) fn is_candidate(dom: &SlabDom, slot: &NodeSlot) -> bool {
    is_ctrl_except(slot, &["hidden", "button", "reset", "image"])
        && !is_disabled_form_control(dom, slot)
        && slot.attr("readonly").is_none()
}

pub(super) use super::selector_pseudo::{
    ParsedPseudoElem, check_pseudo_class_after_pe, check_pseudo_elem_transition, has_non_printable,
};
pub use super::selectors_validity::{is_invalid, is_valid};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("missing element id")
    }

    #[test]
    fn parses_an_plus_b_and_nth_of_clause() {
        assert_eq!(parse_an_plus_b("odd"), Some(AnPlusB { a: 2, b: 1 }));
        assert_eq!(parse_an_plus_b("even"), Some(AnPlusB { a: 2, b: 0 }));
        assert_eq!(parse_an_plus_b("2n+1"), Some(AnPlusB { a: 2, b: 1 }));
        assert_eq!(parse_an_plus_b("-n+3"), Some(AnPlusB { a: -1, b: 3 }));
        assert_eq!(parse_an_plus_b("3n"), Some(AnPlusB { a: 3, b: 0 }));
        assert_eq!(parse_an_plus_b("5"), Some(AnPlusB { a: 0, b: 5 }));
        assert_eq!(parse_an_plus_b("2n + 1"), Some(AnPlusB { a: 2, b: 1 }));
        assert_eq!(parse_an_plus_b("2 n"), None);
        assert_eq!(parse_an_plus_b("2n 1"), None);
        let expr = parse_nth_expr("2n+1 of .item").expect("parse nth of");
        assert_eq!(expr.an_plus_b, AnPlusB { a: 2, b: 1 });
        assert_eq!(nth_specificity(&expr), (0, 2, 0));
    }

    #[test]
    fn nth_child_of_filters_before_counting() {
        let html = r#"<div><span id="s0">x</span><div id="i1" class="item">1</div>
            <span id="s1">x</span><div id="i2" class="item">2</div>
            <div id="i3" class="item">3</div><div id="i4" class="item">4</div></div>"#;
        let dom = parse_html_chunked(html);
        let expr = parse_nth_expr("2n+1 of .item").expect("expr");
        let get = |id| dom.get(slot_by_id(&dom, id)).expect(id);
        assert!(match_nth_child_of(&dom, get("i1"), &expr, false, None));
        assert!(!match_nth_child_of(&dom, get("i2"), &expr, false, None));
        assert!(match_nth_child_of(&dom, get("i3"), &expr, false, None));
        assert!(!match_nth_child_of(&dom, get("s0"), &expr, false, None));
        let last = parse_nth_expr("1 of .item").expect("last");
        assert!(match_nth_child_of(&dom, get("i4"), &last, true, None));
    }

    #[test]
    fn is_where_not_has_and_specificity() {
        let html = r#"<div><article id="card"><p class="badge">n</p></article>
            <article id="plain"><p>o</p></article></div>"#;
        let dom = parse_html_chunked(html);
        let is_p = parse_ext_pseudo("is", Some("#card, .missing, div > > p")).expect("is");
        let where_p = parse_ext_pseudo("where", Some("#card, div > > p")).expect("where");
        let not_p = parse_ext_pseudo("not", Some("#plain")).expect("not");
        let has_p = parse_ext_pseudo("has", Some("> p.badge")).expect("has");
        let state = InteractionState::default();
        assert_eq!(ext_pseudo_specificity(&is_p), (1, 0, 0));
        assert_eq!(ext_pseudo_specificity(&where_p), (0, 0, 0));
        assert_eq!(ext_pseudo_specificity(&has_p), (0, 1, 1));
        let (card, plain) = (
            dom.get(slot_by_id(&dom, "card")).expect("c"),
            dom.get(slot_by_id(&dom, "plain")).expect("p"),
        );
        assert!(ext_pseudo_matches(&dom, card, &is_p, &state, None));
        assert!(!ext_pseudo_matches(&dom, plain, &is_p, &state, None));
        assert!(ext_pseudo_matches(&dom, card, &where_p, &state, None));
        assert!(ext_pseudo_matches(&dom, card, &not_p, &state, None));
        assert!(!ext_pseudo_matches(&dom, plain, &not_p, &state, None));
        assert!(ext_pseudo_matches(&dom, card, &has_p, &state, None));
        assert!(!ext_pseudo_matches(&dom, plain, &has_p, &state, None));
    }

    #[test]
    fn form_constraint_mutability_and_lang_pseudos() {
        let html = r#"<form id="f" lang="de-CH">
            <input id="req-empty" type="text" required />
            <input id="req-ok" type="email" required value="a@b.com" />
            <input id="bad-email" type="email" value="nope" />
            <input id="ro" type="text" readonly value="hi" />
            <input id="num-bad" type="number" min="5" value="2" />
            <div id="ce" contenteditable="true">edit</div>
            <div id="plain-div" lang="fr-FR">static</div>
        </form>"#;
        let dom = parse_html_chunked(html);
        let get = |id| dom.get(slot_by_id(&dom, id)).expect(id);
        assert!(is_required(get("req-empty")) && !is_optional(get("req-empty")));
        assert!(is_invalid(&dom, get("req-empty")) && is_valid(&dom, get("req-ok")));
        assert!(is_invalid(&dom, get("bad-email")) && is_invalid(&dom, get("num-bad")));
        assert!(is_read_only(&dom, get("ro")) && !is_read_write(&dom, get("ro")));
        assert!(is_read_write(&dom, get("ce")) && is_read_only(&dom, get("plain-div")));
        assert!(is_invalid(&dom, get("f")));
        let ranges = parse_lang_ranges("en, \"*-CH\"").expect("lang");
        assert!(matches_lang_ranges(&dom, get("req-ok"), &ranges));
        assert!(!matches_lang_ranges(&dom, get("plain-div"), &ranges));
    }

    #[test]
    fn link_and_visited_pseudo_classes_match_href_links_only() {
        let html = r##"<div>
            <a id="a-href" href="https://example.com">link</a>
            <a id="a-plain">anchor</a>
            <area id="area-href" href="#map" />
            <area id="area-plain" />
            <div id="div-href" href="https://example.com">not link</div>
        </div>"##;
        let dom = parse_html_chunked(html);
        let state = InteractionState::default();
        let get = |id| dom.get(slot_by_id(&dom, id)).expect(id);
        let link_sel = crate::css::selector::parse_selector_list("a:link");
        assert_eq!(link_sel.selectors.len(), 1);
        assert!(crate::css::selector_match::selector_list_matches(
            &dom,
            slot_by_id(&dom, "a-href"),
            &link_sel
        ));
        assert!(!crate::css::selector_match::selector_list_matches(
            &dom,
            slot_by_id(&dom, "a-plain"),
            &link_sel
        ));
        assert!(ext_pseudo_matches(
            &dom,
            get("a-href"),
            &ExtPseudoClass::Link,
            &state,
            None
        ));
        assert!(!ext_pseudo_matches(
            &dom,
            get("a-plain"),
            &ExtPseudoClass::Link,
            &state,
            None
        ));
        assert!(ext_pseudo_matches(
            &dom,
            get("area-href"),
            &ExtPseudoClass::Link,
            &state,
            None
        ));
        assert!(!ext_pseudo_matches(
            &dom,
            get("area-plain"),
            &ExtPseudoClass::Link,
            &state,
            None
        ));
        assert!(!ext_pseudo_matches(
            &dom,
            get("div-href"),
            &ExtPseudoClass::Link,
            &state,
            None
        ));
        assert!(!ext_pseudo_matches(
            &dom,
            get("a-href"),
            &ExtPseudoClass::Visited,
            &state,
            None
        ));
    }
}
