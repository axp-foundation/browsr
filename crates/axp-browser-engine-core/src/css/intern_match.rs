//! Pre-interned CSS selector matcher comparing `CssAtom` (`u32`) IDs.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

use super::has_index::{is_shadow_boundary, matches_has_forward_indexed};
use super::intern::{
    CssAtom, CssInterner, ElementAtomCache, InternedCompound, InternedPseudoClass,
    InternedRelativeSelector, InternedSelector,
};
use super::selector::{Combinator, MAX_SELECTOR_DEPTH};
use super::selector_match::{
    attr_matches, has_parent_element_or_shadow_root, is_checked_element, is_disabled_form_control,
    is_form_control, is_link_element, is_same_or_ancestor, match_nth_pseudo, next_element_sibling,
    next_matching_type_sibling, prev_element_sibling, prev_matching_type_sibling, take_step,
};
use super::style_map::FxHashMap;
use super::types::InteractionState;

pub(super) const MAX_MATCH_STEPS: usize = 4_096;

/// Per-style-pass memoization cache mapping `(anchor_slot, has_id)` to `:has(...)` match result.
pub(super) type HasMatchCache = FxHashMap<(u32, u32), bool>;

/// Match a pre-interned [`InternedSelector`] against `slot_idx` using `u32` ID comparisons.
#[allow(clippy::too_many_arguments)]
pub(super) fn selector_matches_slot_indexed(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let mut remaining_steps = MAX_MATCH_STEPS;
    selector_matches_indexed_at_depth(
        dom,
        slot_idx,
        selector,
        interner,
        atom_cache,
        state,
        0,
        &mut remaining_steps,
        has_cache,
    )
}

#[allow(clippy::too_many_arguments)]
fn selector_matches_indexed_at_depth(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH
        || (depth > 0 && selector.pseudo_element.is_some())
        || !take_step(remaining_steps)
    {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    compound_matches_indexed(
        dom,
        slot,
        &selector.subject,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache.as_deref_mut(),
    ) && match_links_indexed(
        dom,
        slot_idx,
        &selector.links,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache,
    )
}

#[allow(clippy::too_many_arguments)]
fn match_links_indexed(
    dom: &SlabDom,
    current_slot: u32,
    links: &[(Combinator, InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    if !take_step(remaining_steps) {
        return false;
    }
    let Some(((combinator, compound), rest)) = links.split_first() else {
        return true;
    };
    let Some(cur_start) = dom.get(current_slot) else {
        return false;
    };
    match combinator {
        Combinator::Child => {
            let Some(adj_slot) = parent_real_element(dom, cur_start) else {
                return false;
            };
            match_step_and_rest(
                dom,
                adj_slot,
                compound,
                rest,
                interner,
                atom_cache,
                state,
                depth,
                remaining_steps,
                has_cache,
            )
        }
        Combinator::Descendant => {
            let mut cur = parent_real_element(dom, cur_start);
            while let Some(cur_slot) = cur {
                if !take_step(remaining_steps) {
                    return false;
                }
                if match_step_and_rest(
                    dom,
                    cur_slot,
                    compound,
                    rest,
                    interner,
                    atom_cache,
                    state,
                    depth,
                    remaining_steps,
                    has_cache.as_deref_mut(),
                ) {
                    return true;
                }
                cur = parent_real_element(dom, cur_slot);
            }
            false
        }
        Combinator::NextSibling => {
            let Some(adj_idx) = prev_element_sibling(dom, current_slot) else {
                return false;
            };
            dom.get(adj_idx).is_some_and(|adj_slot| {
                match_step_and_rest(
                    dom,
                    adj_slot,
                    compound,
                    rest,
                    interner,
                    atom_cache,
                    state,
                    depth,
                    remaining_steps,
                    has_cache,
                )
            })
        }
        Combinator::SubsequentSibling => {
            let mut cur = prev_element_sibling(dom, current_slot);
            while let Some(cur_idx) = cur {
                if !take_step(remaining_steps) {
                    return false;
                }
                let Some(cur_slot) = dom.get(cur_idx) else {
                    return false;
                };
                if match_step_and_rest(
                    dom,
                    cur_slot,
                    compound,
                    rest,
                    interner,
                    atom_cache,
                    state,
                    depth,
                    remaining_steps,
                    has_cache.as_deref_mut(),
                ) {
                    return true;
                }
                cur = prev_element_sibling(dom, cur_idx);
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn match_step_and_rest(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &InternedCompound,
    rest: &[(Combinator, InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    compound_matches_indexed(
        dom,
        slot,
        compound,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache.as_deref_mut(),
    ) && match_links_indexed(
        dom,
        slot.slot_index,
        rest,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache,
    )
}

#[inline]
fn parent_real_element<'a>(dom: &'a SlabDom, slot: &NodeSlot) -> Option<&'a NodeSlot> {
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    parent.is_real_element().then_some(parent)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compound_matches_indexed(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &InternedCompound,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    if !subject_atoms_match(slot, compound, interner, atom_cache) {
        return false;
    }
    for attr in &compound.attrs {
        if !attr_matches(slot, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        if !pseudo_matches_indexed(
            dom,
            slot,
            pseudo,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
            has_cache.as_deref_mut(),
        ) {
            return false;
        }
    }
    true
}

#[inline]
fn subject_atoms_match(
    slot: &NodeSlot,
    compound: &InternedCompound,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
) -> bool {
    if compound.never_match || !slot.is_real_element() {
        return false;
    }
    let need_atoms =
        compound.tag.is_some() || compound.id.is_some() || !compound.classes.is_empty();
    if need_atoms {
        let (el_tag, el_id, el_classes) = atom_cache.get_or_intern(slot, interner);
        if let Some(want_tag) = compound.tag
            && el_tag != Some(want_tag)
        {
            return false;
        }
        if let Some(want_id) = compound.id
            && el_id != Some(want_id)
        {
            return false;
        }
        for want_cls in &compound.classes {
            if !el_classes.contains(want_cls) {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn pseudo_matches_indexed(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &InternedPseudoClass,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    match pseudo {
        InternedPseudoClass::Is(list) | InternedPseudoClass::Where(list) => {
            list.iter().any(|sel| {
                selector_matches_indexed_at_depth(
                    dom,
                    slot.slot_index,
                    sel,
                    interner,
                    atom_cache,
                    state,
                    depth + 1,
                    remaining_steps,
                    has_cache.as_deref_mut(),
                )
            })
        }
        InternedPseudoClass::Not(list) => !list.iter().any(|sel| {
            selector_matches_indexed_at_depth(
                dom,
                slot.slot_index,
                sel,
                interner,
                atom_cache,
                state,
                depth + 1,
                remaining_steps,
                has_cache.as_deref_mut(),
            )
        }),
        InternedPseudoClass::Has { id, selectors } => {
            let key = (slot.slot_index, *id);
            if let Some(cache) = has_cache.as_deref()
                && let Some(&cached) = cache.get(&key)
            {
                return cached;
            }
            let matched = selectors.iter().any(|rel| {
                matches_has_indexed(
                    dom,
                    slot.slot_index,
                    rel,
                    interner,
                    atom_cache,
                    state,
                    depth + 1,
                    has_cache.as_deref_mut(),
                )
            });
            if let Some(cache) = has_cache {
                cache.insert(key, matched);
            }
            matched
        }
        other => simple_pseudo_matches(dom, slot, other, state),
    }
}

fn simple_pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &InternedPseudoClass,
    state: &InteractionState,
) -> bool {
    match pseudo {
        InternedPseudoClass::Root | InternedPseudoClass::Scope => {
            slot.is_real_element()
                && slot.parent != NO_NODE
                && dom
                    .get(slot.parent)
                    .is_some_and(|p| matches!(p.kind, NodeKind::Document))
        }
        InternedPseudoClass::FirstChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::LastChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::OnlyChild => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_element_sibling(dom, slot.slot_index).is_none()
                && next_element_sibling(dom, slot.slot_index).is_none()
        }
        InternedPseudoClass::FirstOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::LastOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && next_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::OnlyOfType => {
            has_parent_element_or_shadow_root(dom, slot)
                && prev_matching_type_sibling(dom, slot).is_none()
                && next_matching_type_sibling(dom, slot).is_none()
        }
        InternedPseudoClass::Empty => slot.children.iter().all(|&child_idx| {
            let Some(child) = dom.get(child_idx) else {
                return true;
            };
            match &child.kind {
                NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => true,
                NodeKind::Element { tag } if tag.starts_with('#') => true,
                NodeKind::Text(t) | NodeKind::CDataSection(t) => t.is_empty(),
                NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => false,
            }
        }),
        InternedPseudoClass::NthChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, false),
        InternedPseudoClass::NthLastChild(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, false),
        InternedPseudoClass::NthChildOf(expr) => {
            super::selectors_ext::match_nth_child_of(dom, slot, expr, false, None)
        }
        InternedPseudoClass::NthLastChildOf(expr) => {
            super::selectors_ext::match_nth_child_of(dom, slot, expr, true, None)
        }
        InternedPseudoClass::NthOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, false, true),
        InternedPseudoClass::NthLastOfType(a, b) => match_nth_pseudo(dom, slot, *a, *b, true, true),
        InternedPseudoClass::Lang(ranges) => {
            super::selectors_ext::matches_lang_ranges(dom, slot, ranges)
        }
        InternedPseudoClass::Enabled => {
            is_form_control(slot) && !is_disabled_form_control(dom, slot)
        }
        InternedPseudoClass::Disabled => {
            is_form_control(slot) && is_disabled_form_control(dom, slot)
        }
        InternedPseudoClass::Required => super::selectors_ext::is_required(slot),
        InternedPseudoClass::Optional => super::selectors_ext::is_optional(slot),
        InternedPseudoClass::Valid => super::selectors_ext::is_valid(dom, slot),
        InternedPseudoClass::Invalid => super::selectors_ext::is_invalid(dom, slot),
        InternedPseudoClass::ReadOnly => super::selectors_ext::is_read_only(dom, slot),
        InternedPseudoClass::ReadWrite => super::selectors_ext::is_read_write(dom, slot),
        InternedPseudoClass::Indeterminate => {
            slot.tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("progress"))
                && slot.attr("value").is_none()
        }
        InternedPseudoClass::Hover => is_same_or_ancestor(dom, state.hovered_slot, slot.slot_index),
        InternedPseudoClass::Focus => state.focused_slot == Some(slot.slot_index),
        InternedPseudoClass::FocusVisible => {
            super::selector_match::is_focus_visible(dom, slot, state)
        }
        InternedPseudoClass::FocusWithin => {
            is_same_or_ancestor(dom, state.focused_slot, slot.slot_index)
        }
        InternedPseudoClass::Active => is_same_or_ancestor(dom, state.active_slot, slot.slot_index),
        InternedPseudoClass::Checked => is_checked_element(slot),
        InternedPseudoClass::Default => super::selectors_validity::is_default(slot),
        InternedPseudoClass::InRange => super::selectors_validity::is_in_range(dom, slot),
        InternedPseudoClass::OutOfRange => super::selectors_validity::is_out_of_range(dom, slot),
        InternedPseudoClass::PlaceholderShown => super::selector::is_placeholder_shown(dom, slot),
        InternedPseudoClass::PopoverOpen => slot.popover_open,
        InternedPseudoClass::Modal => {
            dom.layer_kind(slot.slot_index) == Some(crate::dom_top_layer::LayerKind::Modal)
        }
        InternedPseudoClass::Link => is_link_element(slot),
        InternedPseudoClass::Visited | InternedPseudoClass::Host => false,
        InternedPseudoClass::Is(_)
        | InternedPseudoClass::Where(_)
        | InternedPseudoClass::Not(_)
        | InternedPseudoClass::Has { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn matches_has_indexed(
    dom: &SlabDom,
    anchor_slot: u32,
    rel: &InternedRelativeSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH {
        return false;
    }
    let Some(anchor) = dom.get(anchor_slot) else {
        return false;
    };
    if !rel.selector.links.is_empty() && !matches!(rel.leading_combinator, Combinator::Descendant) {
        return matches_has_forward_indexed(
            dom,
            anchor_slot,
            rel,
            interner,
            atom_cache,
            state,
            depth,
            has_cache,
        );
    }
    match rel.leading_combinator {
        Combinator::Child => anchor.children.iter().any(|&child_idx| {
            let Some(child) = dom.get(child_idx) else {
                return false;
            };
            if is_shadow_boundary(child) {
                return false;
            }
            if !subject_atoms_match(child, &rel.selector.subject, interner, atom_cache) {
                return false;
            }
            let mut cand_steps = MAX_MATCH_STEPS;
            selector_matches_indexed_at_depth(
                dom,
                child_idx,
                &rel.selector,
                interner,
                atom_cache,
                state,
                depth,
                &mut cand_steps,
                has_cache.as_deref_mut(),
            )
        }),
        Combinator::Descendant => has_descendant_indexed(
            dom,
            anchor_slot,
            &rel.selector,
            interner,
            atom_cache,
            state,
            depth,
            has_cache,
        ),
        Combinator::NextSibling => next_element_sibling(dom, anchor_slot).is_some_and(|sib| {
            let mut cand_steps = MAX_MATCH_STEPS;
            selector_matches_indexed_at_depth(
                dom,
                sib,
                &rel.selector,
                interner,
                atom_cache,
                state,
                depth,
                &mut cand_steps,
                has_cache,
            )
        }),
        Combinator::SubsequentSibling => {
            let mut node_budget = dom.slot_capacity().saturating_add(1);
            let mut cur = next_element_sibling(dom, anchor_slot);
            while let Some(sib) = cur {
                if node_budget == 0 {
                    return false;
                }
                node_budget -= 1;
                if let Some(sib_slot) = dom.get(sib)
                    && subject_atoms_match(sib_slot, &rel.selector.subject, interner, atom_cache)
                {
                    let mut cand_steps = MAX_MATCH_STEPS;
                    if selector_matches_indexed_at_depth(
                        dom,
                        sib,
                        &rel.selector,
                        interner,
                        atom_cache,
                        state,
                        depth,
                        &mut cand_steps,
                        has_cache.as_deref_mut(),
                    ) {
                        return true;
                    }
                }
                cur = next_element_sibling(dom, sib);
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn has_descendant_indexed(
    dom: &SlabDom,
    parent_slot: u32,
    selector: &InternedSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let Some(parent) = dom.get(parent_slot) else {
        return false;
    };
    let mut node_budget = dom.slot_capacity().saturating_add(1);
    let mut stack: Vec<u32> = parent.children.iter().rev().copied().collect();
    while let Some(cur) = stack.pop() {
        if node_budget == 0 {
            return false;
        }
        node_budget -= 1;
        let Some(slot) = dom.get(cur) else {
            continue;
        };
        if is_shadow_boundary(slot) {
            continue;
        }
        if subject_atoms_match(slot, &selector.subject, interner, atom_cache) {
            let mut cand_steps = MAX_MATCH_STEPS;
            if selector_matches_indexed_at_depth(
                dom,
                cur,
                selector,
                interner,
                atom_cache,
                state,
                depth,
                &mut cand_steps,
                has_cache.as_deref_mut(),
            ) {
                return true;
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    false
}

pub(super) fn is_descendant_of_slot(dom: &SlabDom, slot_idx: u32, ancestor: u32) -> bool {
    let mut cur = dom.get(slot_idx).map_or(NO_NODE, |s| s.parent);
    let mut steps = 0usize;
    while cur != NO_NODE && steps <= 256 {
        if cur == ancestor {
            return true;
        }
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
        steps += 1;
    }
    false
}

pub(super) fn selector_matches_shadow_host(
    slot: &NodeSlot,
    sel: &InternedSelector,
    el_tag: Option<CssAtom>,
    el_id: Option<CssAtom>,
    interner: &CssInterner,
) -> bool {
    let subj = &sel.subject;
    if !sel.links.is_empty() || subj.never_match {
        return false;
    }
    if !subj
        .pseudos
        .iter()
        .any(|p| matches!(p, InternedPseudoClass::Host))
    {
        return false;
    }
    if subj.tag.is_some_and(|t| el_tag != Some(t)) {
        return false;
    }
    if subj.id.is_some_and(|i| el_id != Some(i)) {
        return false;
    }
    if !subj.classes.is_empty() {
        let class_attr = slot.attr("class").unwrap_or("");
        if !subj.classes.iter().all(|c| {
            let Some(name) = interner.resolve(*c) else {
                return false;
            };
            class_attr.split_ascii_whitespace().any(|tok| tok == name)
        }) {
            return false;
        }
    }
    subj.attrs
        .iter()
        .all(|a| super::selector_match::attr_matches(slot, a))
}

pub(super) enum ShadowRuleAction {
    Proceed,
    Skip,
    MatchHost,
}

pub(super) fn check_shadow_rule_scope(
    dom: &SlabDom,
    slot: &NodeSlot,
    sr_slot: u32,
    sel: &InternedSelector,
    el_tag: Option<CssAtom>,
    el_id: Option<CssAtom>,
    interner: &CssInterner,
) -> ShadowRuleAction {
    let slot_idx = slot.slot_index;
    let is_host = dom
        .get(sr_slot)
        .is_some_and(|sr| sr.shadow_host == Some(slot_idx));
    if is_host {
        if selector_matches_shadow_host(slot, sel, el_tag, el_id, interner) {
            ShadowRuleAction::MatchHost
        } else {
            ShadowRuleAction::Skip
        }
    } else if is_descendant_of_slot(dom, slot_idx, sr_slot) {
        ShadowRuleAction::Proceed
    } else {
        ShadowRuleAction::Skip
    }
}

pub(super) fn partition_rule_decls(
    rules: &[super::types::StyleRule],
    scratch: &mut super::cascade::CascadeScratch,
    include_starting: bool,
) -> (bool, bool) {
    scratch.normal_sheet.clear();
    scratch.important_sheet.clear();
    let mut has_starting = false;
    let mut has_custom_sheet = false;
    for &(rule_idx, scope_proximity) in &scratch.matched_rules {
        let Some(rule) = rules.get(rule_idx) else {
            continue;
        };
        if rule.selector.pseudo_element.is_some() {
            continue;
        }
        if rule.is_starting_style {
            has_starting = true;
            if !include_starting {
                continue;
            }
        }
        has_custom_sheet |= rule.has_custom_decls;
        let n_key = super::cascade::normal_sort_key(rule, scope_proximity);
        let i_key = super::cascade::important_sort_key(rule, scope_proximity);
        for (decl_idx, decl) in rule.declarations.iter().enumerate() {
            if decl.important {
                scratch.important_sheet.push((i_key, rule_idx, decl_idx));
            } else {
                scratch.normal_sheet.push((n_key, rule_idx, decl_idx));
            }
        }
    }
    scratch.normal_sheet.sort_by_key(|(key, _, _)| *key);
    scratch.important_sheet.sort_by_key(|(key, _, _)| *key);
    (has_starting, has_custom_sheet)
}
