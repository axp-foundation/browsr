//! CSS selector matching engine over `SlabDom` with dynamic pseudo-class state.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

#[cfg(test)]
use super::selector::parse_selector_list_strict;
use super::selector::{
    AttrOp, AttrSelector, Combinator, CompoundSelector, MAX_SELECTOR_DEPTH, PseudoClass,
    RelativeSelector, Selector, SelectorList,
};
use super::selectors_ext::{
    is_empty_element, is_invalid, is_optional, is_read_only, is_read_write, is_required,
    is_root_element, is_valid, match_nth_child_of, matches_lang_ranges,
};
use super::types::InteractionState;

const MAX_MATCH_STEPS: usize = 4_096;

/// Return `true` if `slot_idx` matches any selector in `list`.
pub(crate) fn selector_list_matches(dom: &SlabDom, slot_idx: u32, list: &SelectorList) -> bool {
    selector_list_matches_with_scope(dom, slot_idx, list, None)
}

/// Return `true` if `slot_idx` matches any selector in `list` with `:scope` bound to `scope_slot`.
///
/// When `scope_slot` is `None`, `:scope` falls back to matching the document `:root` element.
pub(crate) fn selector_list_matches_with_scope(
    dom: &SlabDom,
    slot_idx: u32,
    list: &SelectorList,
    scope_slot: Option<u32>,
) -> bool {
    let state = dom.interaction_state();
    selector_list_matches_with_scope_and_state(dom, slot_idx, list, scope_slot, &state)
}

/// Return `true` if `slot_idx` matches any selector in `list` with `:scope` and `state`.
pub(crate) fn selector_list_matches_with_scope_and_state(
    dom: &SlabDom,
    slot_idx: u32,
    list: &SelectorList,
    scope_slot: Option<u32>,
    state: &InteractionState,
) -> bool {
    list.selectors.iter().any(|sel| {
        let mut remaining_steps = MAX_MATCH_STEPS;
        selector_matches_at_depth(dom, slot_idx, sel, state, scope_slot, 0, &mut remaining_steps)
    })
}

/// Return `true` if any selector in `list` references `:focus`, `:focus-visible`, or `:focus-within`.
pub(crate) fn selector_list_uses_focus(list: &SelectorList) -> bool {
    list.selectors.iter().any(selector_uses_focus)
}

fn selector_uses_focus(sel: &Selector) -> bool {
    compound_uses_focus(&sel.subject) || sel.links.iter().any(|(_, c)| compound_uses_focus(c))
}

fn compound_uses_focus(compound: &CompoundSelector) -> bool {
    compound.pseudos.iter().any(|p| match p {
        PseudoClass::Focus | PseudoClass::FocusVisible | PseudoClass::FocusWithin => true,
        PseudoClass::Is(s) | PseudoClass::Where(s) | PseudoClass::Not(s) => {
            s.iter().any(selector_uses_focus)
        }
        PseudoClass::Has(rels) => rels.iter().any(|r| selector_uses_focus(&r.selector)),
        _ => false,
    })
}

/// Parse `selector` and test whether `slot_idx` matches it.
#[cfg(test)]
pub(crate) use tests::matches_selector_str;

pub(super) fn take_step(remaining_steps: &mut usize) -> bool {
    if *remaining_steps == 0 {
        return false;
    }
    *remaining_steps -= 1;
    true
}

fn selector_matches_at_depth(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &Selector,
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH
        || selector.pseudo_element.is_some()
        || !take_step(remaining_steps)
    {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    compound_matches(
        dom,
        slot,
        &selector.subject,
        state,
        scope_slot,
        depth,
        remaining_steps,
    ) && match_links(
        dom,
        slot_idx,
        &selector.links,
        state,
        scope_slot,
        depth,
        remaining_steps,
    )
}

fn match_links(
    dom: &SlabDom,
    current_slot: u32,
    links: &[(Combinator, CompoundSelector)],
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if !take_step(remaining_steps) {
        return false;
    }
    let Some(((combinator, compound), rest)) = links.split_first() else {
        return true;
    };
    let step_fn = match combinator {
        Combinator::Descendant | Combinator::Child => parent_element_slot,
        Combinator::NextSibling | Combinator::SubsequentSibling => prev_element_sibling,
    };
    if matches!(combinator, Combinator::Child | Combinator::NextSibling) {
        let Some(adj_idx) = step_fn(dom, current_slot) else {
            return false;
        };
        return dom.get(adj_idx).is_some_and(|adj_slot| {
            compound_matches(
                dom,
                adj_slot,
                compound,
                state,
                scope_slot,
                depth,
                remaining_steps,
            ) && match_links(
                dom,
                adj_idx,
                rest,
                state,
                scope_slot,
                depth,
                remaining_steps,
            )
        });
    }
    let mut cur = step_fn(dom, current_slot);
    while let Some(cur_idx) = cur {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(cur_slot) = dom.get(cur_idx) else {
            return false;
        };
        if compound_matches(
            dom,
            cur_slot,
            compound,
            state,
            scope_slot,
            depth,
            remaining_steps,
        ) && match_links(
            dom,
            cur_idx,
            rest,
            state,
            scope_slot,
            depth,
            remaining_steps,
        ) {
            return true;
        }
        cur = step_fn(dom, cur_idx);
    }
    false
}

pub(super) fn parent_element_slot(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    parent.is_real_element().then_some(parent.slot_index)
}

pub(super) fn prev_element_sibling(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    if matches!(parent.kind, NodeKind::Document) {
        return None;
    }
    let mut cur = slot.prev_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if s.is_real_element() {
            return Some(cur);
        }
        cur = s.prev_sibling;
    }
    None
}

fn compound_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &CompoundSelector,
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if compound.never_match {
        return false;
    }
    let Some(tag) = slot.element_tag() else {
        return false;
    };
    if let Some(ref want_tag) = compound.tag
        && !tag.eq_ignore_ascii_case(want_tag)
    {
        return false;
    }
    if let Some(ref want_id) = compound.id
        && slot.attr("id") != Some(want_id.as_str())
    {
        return false;
    }
    if !compound.classes.is_empty() {
        let classes = slot.attr("class").unwrap_or_default();
        for want_cls in &compound.classes {
            if !classes.split_ascii_whitespace().any(|c| c == want_cls) {
                return false;
            }
        }
    }
    for attr in &compound.attrs {
        if !attr_matches(slot, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        if !pseudo_matches(dom, slot, pseudo, state, scope_slot, depth, remaining_steps) {
            return false;
        }
    }
    true
}

pub(super) fn attr_matches(slot: &NodeSlot, attr: &AttrSelector) -> bool {
    let Some(actual) = slot.attr(&attr.name) else {
        return false;
    };
    if matches!(attr.op, AttrOp::Exists) {
        return true;
    }
    let Some(ref expected) = attr.value else {
        return false;
    };
    let eq = |a: &str, b: &str| {
        if attr.case_insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match attr.op {
        AttrOp::Exists => true,
        AttrOp::Equals => eq(actual, expected),
        AttrOp::Includes => actual.split_ascii_whitespace().any(|tok| eq(tok, expected)),
        AttrOp::DashMatch => {
            eq(actual, expected)
                || (actual.len() > expected.len()
                    && actual.as_bytes().get(expected.len()) == Some(&b'-')
                    && actual
                        .get(..expected.len())
                        .is_some_and(|head| eq(head, expected)))
        }
        AttrOp::Prefix => {
            !expected.is_empty()
                && actual
                    .get(..expected.len())
                    .is_some_and(|head| eq(head, expected))
        }
        AttrOp::Suffix => {
            !expected.is_empty()
                && actual
                    .len()
                    .checked_sub(expected.len())
                    .and_then(|start| actual.get(start..))
                    .is_some_and(|tail| eq(tail, expected))
        }
        AttrOp::Substring => {
            if expected.is_empty() {
                return false;
            }
            if attr.case_insensitive {
                contains_ascii_case_insensitive(actual, expected)
            } else {
                actual.contains(expected.as_str())
            }
        }
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

pub(super) fn is_same_or_ancestor(dom: &SlabDom, target_slot: Option<u32>, candidate: u32) -> bool {
    let Some(mut cur) = target_slot else {
        return false;
    };
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        if cur == candidate {
            return true;
        }
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        cur = slot.parent;
        steps += 1;
    }
    false
}

fn pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &PseudoClass,
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    match pseudo {
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|sel| {
            selector_matches_at_depth(
                dom,
                slot.slot_index,
                sel,
                state,
                scope_slot,
                depth + 1,
                remaining_steps,
            )
        }),
        PseudoClass::Not(list) => !list.iter().any(|sel| {
            selector_matches_at_depth(
                dom,
                slot.slot_index,
                sel,
                state,
                scope_slot,
                depth + 1,
                remaining_steps,
            )
        }),
        PseudoClass::Has(rel_list) => rel_list.iter().any(|rel| {
            matches_has_relative(
                dom,
                slot.slot_index,
                rel,
                state,
                scope_slot,
                depth + 1,
                remaining_steps,
            )
        }),
        other => simple_pseudo_matches(dom, slot, other, state, scope_slot),
    }
}

fn simple_pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &PseudoClass,
    state: &InteractionState,
    scope_slot: Option<u32>,
) -> bool {
    match pseudo {
        PseudoClass::Root => is_root_element(dom, slot),
        PseudoClass::Scope => match scope_slot {
            Some(scope) => slot.slot_index == scope,
            None => {
                slot.is_real_element()
                    && slot.parent != NO_NODE
                    && dom
                        .get(slot.parent)
                        .is_some_and(|p| matches!(p.kind, NodeKind::Document))
            }
        },
        PseudoClass::FirstChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
        }
        PseudoClass::LastChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        PseudoClass::OnlyChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        PseudoClass::FirstOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
        }
        PseudoClass::LastOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_matching_type_sibling(dom, slot).is_none()
        }
        PseudoClass::OnlyOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
                && next_matching_type_sibling(dom, slot).is_none()
        }
        PseudoClass::Empty => is_empty_element(dom, slot),
        PseudoClass::NthChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, false),
        PseudoClass::NthLastChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, false),
        PseudoClass::NthChildOf(expr) => match_nth_child_of(dom, slot, expr, false, scope_slot),
        PseudoClass::NthLastChildOf(expr) => match_nth_child_of(dom, slot, expr, true, scope_slot),
        PseudoClass::NthOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, true),
        PseudoClass::NthLastOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, true),
        PseudoClass::Lang(ranges) => matches_lang_ranges(dom, slot, ranges),
        PseudoClass::Enabled => is_form_control(slot) && !is_disabled_form_control(dom, slot),
        PseudoClass::Disabled => is_form_control(slot) && is_disabled_form_control(dom, slot),
        PseudoClass::Required => is_required(slot),
        PseudoClass::Optional => is_optional(slot),
        PseudoClass::Valid => is_valid(dom, slot),
        PseudoClass::Invalid => is_invalid(dom, slot),
        PseudoClass::ReadOnly => is_read_only(dom, slot),
        PseudoClass::ReadWrite => is_read_write(dom, slot),
        PseudoClass::Indeterminate => {
            slot.tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("progress"))
                && slot.attr("value").is_none()
        }
        PseudoClass::Hover => is_same_or_ancestor(dom, state.hovered_slot, slot.slot_index),
        PseudoClass::Focus => state.focused_slot == Some(slot.slot_index),
        PseudoClass::FocusVisible => is_focus_visible(dom, slot, state),
        PseudoClass::FocusWithin => is_same_or_ancestor(dom, state.focused_slot, slot.slot_index),
        PseudoClass::Active => is_same_or_ancestor(dom, state.active_slot, slot.slot_index),
        PseudoClass::Checked => is_checked_element(slot),
        PseudoClass::Default => super::selectors_validity::is_default(slot),
        PseudoClass::InRange => super::selectors_validity::is_in_range(dom, slot),
        PseudoClass::OutOfRange => super::selectors_validity::is_out_of_range(dom, slot),
        PseudoClass::PlaceholderShown => super::selector::is_placeholder_shown(dom, slot),
        PseudoClass::PopoverOpen => slot.popover_open,
        PseudoClass::Modal => {
            dom.layer_kind(slot.slot_index) == Some(crate::dom_top_layer::LayerKind::Modal)
        }
        PseudoClass::Link => is_link_element(slot),
        PseudoClass::Visited | PseudoClass::Host => false,
        PseudoClass::Is(_) | PseudoClass::Where(_) | PseudoClass::Not(_) | PseudoClass::Has(_) => {
            false
        }
    }
}

/// Return whether `slot` has the focus and shows it, as text fields always do.
pub(super) fn is_focus_visible(dom: &SlabDom, slot: &NodeSlot, state: &InteractionState) -> bool {
    state.focused_slot == Some(slot.slot_index)
        && (state.shows_focus || super::selectors_ext::takes_text(dom, slot))
}

pub(super) fn has_parent_element_or_shadow_root(dom: &SlabDom, slot: &NodeSlot) -> bool {
    if slot.parent == NO_NODE || !slot.is_real_element() {
        return false;
    }
    dom.get(slot.parent)
        .is_some_and(|p| p.is_real_element() || matches!(p.kind, NodeKind::ShadowRoot(_)))
}

pub(super) fn match_nth_pseudo(
    dom: &SlabDom,
    slot: &NodeSlot,
    a: i32,
    b: i32,
    from_end: bool,
    of_type: bool,
) -> bool {
    if a <= 0 && b <= 0 {
        return false;
    }
    let max_index = (a <= 0).then_some(b);
    let Some(idx) = sibling_element_index(dom, slot, max_index, from_end, of_type) else {
        return false;
    };
    matches_an_plus_b(idx, a, b)
}

pub(super) fn prev_matching_type_sibling(dom: &SlabDom, slot: &NodeSlot) -> Option<u32> {
    let tag = slot.tag()?;
    let mut cur = slot.prev_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)) {
            return Some(cur);
        }
        cur = s.prev_sibling;
    }
    None
}

pub(super) fn next_matching_type_sibling(dom: &SlabDom, slot: &NodeSlot) -> Option<u32> {
    let tag = slot.tag()?;
    let mut cur = slot.next_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)) {
            return Some(cur);
        }
        cur = s.next_sibling;
    }
    None
}

pub(super) fn is_link_element(slot: &NodeSlot) -> bool {
    slot.element_tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("a") || tag.eq_ignore_ascii_case("area"))
        && slot.attr("href").is_some()
}

pub(super) fn is_checked_element(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.element_tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("input") {
        let is_checkable = slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"));
        return is_checkable && slot.dirty_checked.unwrap_or_else(|| slot.is_checked());
    }
    if tag.eq_ignore_ascii_case("option") {
        return slot
            .dirty_selected
            .unwrap_or_else(|| slot.attr("selected").is_some());
    }
    false
}

pub(super) fn is_form_control(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.element_tag() else {
        return false;
    };
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"
    )
}

pub(super) fn is_disabled_form_control(dom: &SlabDom, slot: &NodeSlot) -> bool {
    if slot.attr("disabled").is_some() {
        return true;
    }
    let mut child_idx = slot.slot_index;
    let mut cur = (slot.parent != NO_NODE).then_some(slot.parent);
    let mut steps = 0usize;
    while let Some(parent_idx) = cur
        && steps < 256
    {
        let Some(parent) = dom.get(parent_idx) else {
            break;
        };
        if parent
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("fieldset"))
            && parent.attr("disabled").is_some()
        {
            let first_legend = parent.children.iter().copied().find(|&c| {
                dom.get(c)
                    .and_then(NodeSlot::tag)
                    .is_some_and(|t| t.eq_ignore_ascii_case("legend"))
            });
            if first_legend != Some(child_idx) {
                return true;
            }
        }
        child_idx = parent_idx;
        cur = (parent.parent != NO_NODE).then_some(parent.parent);
        steps += 1;
    }
    false
}

fn matches_has_relative(
    dom: &SlabDom,
    anchor_slot: u32,
    rel: &RelativeSelector,
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH || !take_step(remaining_steps) {
        return false;
    }
    let Some(anchor) = dom.get(anchor_slot) else {
        return false;
    };
    match rel.leading_combinator {
        Combinator::Child => anchor.children.iter().any(|&child_idx| {
            dom.get(child_idx).is_some_and(|child| {
                !super::has_index::is_shadow_boundary(child) && child.is_real_element()
            }) && selector_matches_at_depth(
                dom,
                child_idx,
                &rel.selector,
                state,
                scope_slot,
                depth,
                remaining_steps,
            )
        }),
        Combinator::Descendant => has_descendant_match(
            dom,
            anchor_slot,
            &rel.selector,
            state,
            scope_slot,
            depth,
            remaining_steps,
        ),
        Combinator::NextSibling => next_element_sibling(dom, anchor_slot).is_some_and(|sib| {
            selector_matches_at_depth(
                dom,
                sib,
                &rel.selector,
                state,
                scope_slot,
                depth,
                remaining_steps,
            )
        }),
        Combinator::SubsequentSibling => {
            let mut cur = next_element_sibling(dom, anchor_slot);
            while let Some(sib) = cur {
                if !take_step(remaining_steps) {
                    return false;
                }
                if selector_matches_at_depth(
                    dom,
                    sib,
                    &rel.selector,
                    state,
                    scope_slot,
                    depth,
                    remaining_steps,
                ) {
                    return true;
                }
                cur = next_element_sibling(dom, sib);
            }
            false
        }
    }
}

fn has_descendant_match(
    dom: &SlabDom,
    parent_slot: u32,
    selector: &Selector,
    state: &InteractionState,
    scope_slot: Option<u32>,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    let Some(parent) = dom.get(parent_slot) else {
        return false;
    };
    let mut stack: Vec<u32> = parent.children.iter().rev().copied().collect();
    while let Some(cur) = stack.pop() {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(slot) = dom.get(cur) else {
            continue;
        };
        if super::has_index::is_shadow_boundary(slot) {
            continue;
        }
        if slot.is_real_element()
            && selector_matches_at_depth(
                dom,
                cur,
                selector,
                state,
                scope_slot,
                depth,
                remaining_steps,
            )
        {
            return true;
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    false
}

pub(super) fn next_element_sibling(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let mut cur = slot.next_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if s.is_real_element() {
            return Some(cur);
        }
        cur = s.next_sibling;
    }
    None
}

fn sibling_element_index(
    dom: &SlabDom,
    slot: &NodeSlot,
    max_index: Option<i32>,
    from_end: bool,
    of_type: bool,
) -> Option<i32> {
    if !has_parent_element_or_shadow_root(dom, slot) {
        return None;
    }
    let want_tag = of_type.then(|| slot.element_tag()).flatten();
    let mut index = 1i32;
    let mut cur = if from_end {
        slot.next_sibling
    } else {
        slot.prev_sibling
    };
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        let matches = match want_tag {
            Some(tag) => s.element_tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)),
            None => s.is_real_element(),
        };
        if matches {
            index = index.saturating_add(1);
            if let Some(limit) = max_index
                && index > limit
            {
                return None;
            }
        }
        cur = if from_end {
            s.next_sibling
        } else {
            s.prev_sibling
        };
    }
    Some(index)
}

fn matches_an_plus_b(index: i32, a: i32, b: i32) -> bool {
    if a == 0 {
        return index == b;
    }
    let diff = index.saturating_sub(b);
    if diff == 0 {
        return true;
    }
    (diff % a == 0) && ((diff > 0) == (a > 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    pub(crate) fn matches_selector_str(
        dom: &SlabDom,
        slot_idx: u32,
        selector: &str,
    ) -> Result<bool, ()> {
        let list = parse_selector_list_strict(selector)?;
        Ok(selector_list_matches(dom, slot_idx, &list))
    }

    #[test]
    fn checked_pseudo_matches_only_checkable_inputs_and_selected_options() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <input id="cb_on" type="checkbox" checked/>
                <input id="cb_off" type="checkbox"/>
                <input id="rd_on" type="RADIO" checked/>
                <input id="txt" type="text" checked/>
                <select><option id="op_on" selected>A</option><option id="op_off">B</option></select>
            </body></html>"#,
        );
        let check = |id: &str| {
            let slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("element present")
                .slot_index;
            matches_selector_str(&dom, slot, ":checked").expect("parse :checked")
        };
        assert!(check("cb_on"));
        assert!(!check("cb_off"));
        assert!(check("rd_on"));
        assert!(!check("txt"));
        assert!(check("op_on"));
        assert!(!check("op_off"));
    }

    #[test]
    fn scope_pseudo_matches_scoping_root_and_direct_children() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <div id="region">
                    <div id="direct" data-region-item="a"></div>
                    <div id="wrap"><div id="nested" data-region-item="b"></div></div>
                </div>
            </body></html>"#,
        );
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("element present")
                .slot_index
        };
        let region = slot_of("region");
        let direct = slot_of("direct");
        let nested = slot_of("nested");
        let html = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")))
            .expect("html root")
            .slot_index;

        let scope_only = parse_selector_list_strict(":scope").expect("parse :scope");
        assert!(selector_list_matches_with_scope(
            &dom,
            region,
            &scope_only,
            Some(region)
        ));
        assert!(!selector_list_matches_with_scope(
            &dom,
            direct,
            &scope_only,
            Some(region)
        ));
        assert!(selector_list_matches_with_scope(
            &dom,
            html,
            &scope_only,
            None
        ));

        let direct_item = parse_selector_list_strict(":scope > [data-region-item]")
            .expect("parse :scope > [data-region-item]");
        assert!(selector_list_matches_with_scope(
            &dom,
            direct,
            &direct_item,
            Some(region)
        ));
        assert!(!selector_list_matches_with_scope(
            &dom,
            nested,
            &direct_item,
            Some(region)
        ));
    }

    #[test]
    fn placeholder_shown_matches_empty_text_inputs_and_textareas() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <input id="empty_q" placeholder="Where is this?" />
                <input id="filled_q" placeholder="Where is this?" value="KL" />
                <input id="no_ph" type="text" />
                <input id="empty_ph" placeholder="" />
                <input id="hidden_ph" type="hidden" placeholder="ignored" />
                <input id="cb_ph" type="checkbox" placeholder="ignored" />
                <textarea id="ta_empty" placeholder="Notes"></textarea>
                <textarea id="ta_filled" placeholder="Notes">hello</textarea>
                <div class="search_form">
                    <input id="osm_input" type="text" placeholder="Search" />
                    <span class="input-group-text"><span id="osm_label" class="describe_location">Where is this?</span></span>
                </div>
            </body></html>"#,
        );
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("element present")
                .slot_index
        };
        assert_eq!(
            matches_selector_str(&dom, slot_of("empty_q"), ":placeholder-shown"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("filled_q"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("no_ph"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("empty_ph"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("hidden_ph"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("cb_ph"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("ta_empty"), ":placeholder-shown"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_of("ta_filled"), ":placeholder-shown"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(
                &dom,
                slot_of("osm_label"),
                ".search_form input:not(:placeholder-shown)+.input-group-text .describe_location"
            ),
            Ok(false)
        );
    }

    #[test]
    fn focus_visible_and_focus_within_match_focused_and_ancestors() {
        let dom = parse_html_chunked(
            r#"<div id="outer"><div id="mid"><input id="field" type="email"></div></div><div id="other"></div>"#,
        );
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index
        };
        let outer = slot_of("outer");
        let mid = slot_of("mid");
        let field = slot_of("field");
        let other = slot_of("other");
        let state = InteractionState {
            focused_slot: Some(field),
            ..InteractionState::default()
        };
        let check = |slot: u32, sel: &str| {
            let parsed = parse_selector_list_strict(sel).expect("parse selector");
            let uninterned_hit = parsed.selectors.iter().any(|p| {
                let mut steps = MAX_MATCH_STEPS;
                selector_matches_at_depth(&dom, slot, p, &state, None, 0, &mut steps)
            });
            let mut interner = super::super::intern::CssInterner::default();
            let mut flags = super::super::intern::RuleInvalidationFlags::default();
            let mut next_has_id = 0;
            let mut has_index = super::super::has_index::HasInvalidationIndex::default();
            let mut atom_cache = super::super::intern::ElementAtomCache::default();
            let interned_hit = parsed.selectors.iter().any(|p| {
                let compiled = super::super::intern::compile_selector(
                    p,
                    &mut interner,
                    &mut flags,
                    &mut next_has_id,
                    &mut has_index,
                );
                super::super::intern_match::selector_matches_slot_indexed(
                    &dom,
                    slot,
                    &compiled,
                    &interner,
                    &mut atom_cache,
                    &state,
                    None,
                )
            });
            assert_eq!(uninterned_hit, interned_hit, "mismatch for {sel}");
            uninterned_hit
        };
        assert!(check(field, ":focus-visible"));
        assert!(!check(mid, ":focus-visible"));
        assert!(check(field, ":focus-within"));
        assert!(check(mid, ":focus-within"));
        assert!(check(outer, ":focus-within"));
        assert!(!check(other, ":focus-within"));
    }

    #[test]
    fn selector_list_uses_focus_detects_direct_and_nested_focus_pseudos() {
        for sel in [
            ":focus",
            ":focus-visible",
            ":focus-within",
            "div:focus-within > span",
            ":is(.a, :focus-within)",
            ":where(:focus)",
            ":not(:focus)",
            "div:has(:focus-within)",
        ] {
            let list = parse_selector_list_strict(sel).expect("parse selector");
            assert!(
                selector_list_uses_focus(&list),
                "expected focus detection for {sel}"
            );
        }
        for sel in [".foo", "div > span:hover", ":active", ":not(.bar)"] {
            let list = parse_selector_list_strict(sel).expect("parse selector");
            assert!(
                !selector_list_uses_focus(&list),
                "unexpected focus detection for {sel}"
            );
        }
    }

    #[test]
    fn selector_list_matches_with_scope_and_state_respects_focus() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <div id="outer"><input id="field"></div>
                <div id="other"></div>
            </body></html>"#,
        );
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .expect("slot")
                .slot_index
        };
        let outer = slot_of("outer");
        let field = slot_of("field");
        let other = slot_of("other");
        let state = InteractionState {
            focused_slot: Some(field),
            ..InteractionState::default()
        };
        let list = parse_selector_list_strict(":scope:focus-within").expect("parse");
        assert!(selector_list_matches_with_scope_and_state(
            &dom,
            outer,
            &list,
            Some(outer),
            &state
        ));
        assert!(selector_list_matches_with_scope_and_state(
            &dom,
            field,
            &list,
            Some(field),
            &state
        ));
        assert!(!selector_list_matches_with_scope_and_state(
            &dom,
            other,
            &list,
            Some(other),
            &state
        ));
        assert!(!selector_list_matches_with_scope_and_state(
            &dom,
            outer,
            &list,
            Some(outer),
            &InteractionState::default()
        ));
    }
}
