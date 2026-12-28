//! Relation-aware invalidation index for CSS `:has(...)` selectors.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

use super::intern::{
    CssAtom, CssInterner, ElementAtomCache, InternedCompound, InternedRelativeSelector,
};
use super::intern_match::{HasMatchCache, MAX_MATCH_STEPS, compound_matches_indexed};
use super::selector::Combinator;
use super::selector_match::{next_element_sibling, take_step};
use super::style_map::FxHashMap;
use super::types::InteractionState;

/// Ancestor/sibling direction from a mutated node to a potentially affected `:has(...)` anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HasRelationKind {
    /// `:has(.a)` or `:has(> .a .b)` — affects strict ancestors (and the dirty root itself).
    Descendant,
    /// `:has(> .a)` — affects only the immediate parent (and the dirty root itself).
    Child,
    /// `:has(+ .a)` — affects only the previous element sibling.
    NextSibling,
    /// `:has(~ .a)` — affects all previous element siblings.
    SubsequentSibling,
    /// `:has(+ .a .b)`, `:has(~ .a .b)`, or mixed sibling/descendant chains — affects previous
    /// element siblings of the dirty root and of its ancestors.
    SiblingDescendant,
}

/// Fast anchor-compound filter matching the element to which `:has(...)` is attached.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HasAnchorFilter {
    tag: Option<CssAtom>,
    id: Option<CssAtom>,
    first_class: Option<CssAtom>,
}

impl HasAnchorFilter {
    /// Build a filter from the compound selector carrying `:has(...)`.
    pub(super) fn from_compound(compound: &InternedCompound) -> Self {
        Self {
            tag: compound.tag,
            id: compound.id,
            first_class: compound.classes.first().copied(),
        }
    }

    #[inline]
    fn matches(self, tag: Option<CssAtom>, id: Option<CssAtom>, classes: &[CssAtom]) -> bool {
        if let Some(want) = self.tag
            && tag != Some(want)
        {
            return false;
        }
        if let Some(want) = self.id
            && id != Some(want)
        {
            return false;
        }
        if let Some(want) = self.first_class
            && !classes.contains(&want)
        {
            return false;
        }
        true
    }
}

/// Aggregated index of all `:has(...)` anchor relationships in a compiled stylesheet.
#[derive(Debug, Default)]
pub(super) struct HasInvalidationIndex {
    has_descendant: bool,
    has_child: bool,
    has_next_sibling: bool,
    has_subsequent_sibling: bool,
    has_sibling_descendant: bool,
    /// True when any `:has(...)` relative selector embeds a complex `:is`/`:where`/`:not`
    /// selector (e.g. from CSS nesting `.ancestor .child { .anchor:has(> &) {} }`).
    has_complex_nested: bool,
    /// Anchor filters grouped by relation direction for fast candidate checks.
    ancestor_anchors: Vec<HasAnchorFilter>,
    parent_anchors: Vec<HasAnchorFilter>,
    next_sibling_anchors: Vec<HasAnchorFilter>,
    prev_siblings_anchors: Vec<HasAnchorFilter>,
    ancestor_prev_siblings_anchors: Vec<HasAnchorFilter>,
}

/// Per-pass deduplication state for `:has(...)` invalidation walks so bulk mutations under the
/// same parent do not re-scan the same ancestor or previous-sibling chains repeatedly.
#[derive(Debug, Default)]
pub(super) struct HasInvalidationState {
    visited_ancestors: FxHashMap<u32, ()>,
    visited_prev: FxHashMap<u32, ()>,
    visited_ancestor_prev: FxHashMap<u32, ()>,
}

impl HasInvalidationIndex {
    /// Record a relative selector inside `:has(...)` attached to `anchor_compound`.
    pub(super) fn record(
        &mut self,
        anchor_compound: &InternedCompound,
        rel: &InternedRelativeSelector,
    ) {
        if selector_has_complex_nested(&rel.selector) {
            self.has_complex_nested = true;
        }
        let kind = classify_relative_selector(rel);
        let anchor = HasAnchorFilter::from_compound(anchor_compound);
        match kind {
            HasRelationKind::Descendant => {
                self.has_descendant = true;
                self.ancestor_anchors.push(anchor);
            }
            HasRelationKind::Child => {
                self.has_child = true;
                self.parent_anchors.push(anchor);
            }
            HasRelationKind::NextSibling => {
                self.has_next_sibling = true;
                self.next_sibling_anchors.push(anchor);
            }
            HasRelationKind::SubsequentSibling => {
                self.has_subsequent_sibling = true;
                self.prev_siblings_anchors.push(anchor);
            }
            HasRelationKind::SiblingDescendant => {
                self.has_sibling_descendant = true;
                self.ancestor_prev_siblings_anchors.push(anchor);
                self.prev_siblings_anchors.push(anchor);
            }
        }
    }

    /// Return `true` when any `:has(...)` selector embeds a complex `:is`/`:where`/`:not`.
    #[inline]
    pub(super) fn has_complex_nested(&self) -> bool {
        self.has_complex_nested
    }

    /// Return `true` if no `:has(...)` rules exist in the stylesheet.
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        !(self.has_descendant
            || self.has_child
            || self.has_next_sibling
            || self.has_subsequent_sibling
            || self.has_sibling_descendant)
    }

    /// Expand `root_set` and `has_anchors` with any `:has(...)` anchor elements that could be
    /// affected by mutating `raw_root`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn invalidate_for_root(
        &self,
        dom: &SlabDom,
        raw_root: u32,
        interner: &CssInterner,
        root_set: &mut FxHashMap<u32, ()>,
        has_anchors: &mut FxHashMap<u32, ()>,
        state: &mut HasInvalidationState,
    ) {
        if self.is_empty() {
            return;
        }
        let Some(slot) = dom.get(raw_root) else {
            return;
        };

        if self.has_child || self.has_descendant {
            self.invalidate_ancestors(
                dom,
                slot,
                interner,
                root_set,
                has_anchors,
                &mut state.visited_ancestors,
            );
        }
        if self.has_next_sibling {
            self.invalidate_prev_sibling(dom, slot, interner, root_set, has_anchors);
        }
        if self.has_subsequent_sibling {
            self.invalidate_all_prev_siblings(
                dom,
                slot,
                &self.prev_siblings_anchors,
                interner,
                root_set,
                has_anchors,
                &mut state.visited_prev,
            );
        }
        if self.has_sibling_descendant {
            self.invalidate_ancestor_prev_siblings(
                dom,
                slot,
                interner,
                root_set,
                has_anchors,
                &mut state.visited_ancestor_prev,
            );
        }
    }

    fn invalidate_ancestors(
        &self,
        dom: &SlabDom,
        slot: &NodeSlot,
        interner: &CssInterner,
        root_set: &mut FxHashMap<u32, ()>,
        has_anchors: &mut FxHashMap<u32, ()>,
        visited_ancestors: &mut FxHashMap<u32, ()>,
    ) {
        // The dirty root itself may be the anchor when a child was removed from it.
        if slot.is_real_element()
            && (slot_matches_any(slot, &self.parent_anchors, interner)
                || slot_matches_any(slot, &self.ancestor_anchors, interner))
        {
            mark_anchor(slot.slot_index, root_set, has_anchors);
        }

        let mut cur = slot.parent;
        let mut depth = 0usize;
        while cur != NO_NODE && depth < 256 {
            if depth >= 1 && visited_ancestors.insert(cur, ()).is_some() {
                break;
            }
            let Some(anc) = dom.get(cur) else {
                break;
            };
            if matches!(anc.kind, NodeKind::Document) {
                break;
            }
            if anc.is_real_element() {
                let matched = (depth == 0
                    && self.has_child
                    && slot_matches_any(anc, &self.parent_anchors, interner))
                    || (self.has_descendant
                        && slot_matches_any(anc, &self.ancestor_anchors, interner));
                if matched {
                    mark_anchor(cur, root_set, has_anchors);
                }
            }
            cur = anc.parent;
            depth = depth.saturating_add(1);
        }
    }

    fn invalidate_prev_sibling(
        &self,
        dom: &SlabDom,
        slot: &NodeSlot,
        interner: &CssInterner,
        root_set: &mut FxHashMap<u32, ()>,
        has_anchors: &mut FxHashMap<u32, ()>,
    ) {
        if let Some(prev) = super::selector_match::prev_element_sibling(dom, slot.slot_index)
            && let Some(prev_slot) = dom.get(prev)
            && slot_matches_any(prev_slot, &self.next_sibling_anchors, interner)
        {
            mark_anchor(prev, root_set, has_anchors);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn invalidate_all_prev_siblings(
        &self,
        dom: &SlabDom,
        slot: &NodeSlot,
        anchors: &[HasAnchorFilter],
        interner: &CssInterner,
        root_set: &mut FxHashMap<u32, ()>,
        has_anchors: &mut FxHashMap<u32, ()>,
        visited_prev: &mut FxHashMap<u32, ()>,
    ) {
        let mut cur = super::selector_match::prev_element_sibling(dom, slot.slot_index);
        while let Some(sib_idx) = cur {
            if visited_prev.insert(sib_idx, ()).is_some() {
                break;
            }
            let Some(sib_slot) = dom.get(sib_idx) else {
                break;
            };
            if slot_matches_any(sib_slot, anchors, interner) {
                mark_anchor(sib_idx, root_set, has_anchors);
            }
            cur = super::selector_match::prev_element_sibling(dom, sib_idx);
        }
    }

    fn invalidate_ancestor_prev_siblings(
        &self,
        dom: &SlabDom,
        slot: &NodeSlot,
        interner: &CssInterner,
        root_set: &mut FxHashMap<u32, ()>,
        has_anchors: &mut FxHashMap<u32, ()>,
        visited_prev: &mut FxHashMap<u32, ()>,
    ) {
        let mut cur = slot.slot_index;
        let mut depth = 0usize;
        while cur != NO_NODE && depth < 256 {
            let Some(node) = dom.get(cur) else {
                break;
            };
            if matches!(node.kind, NodeKind::Document) {
                break;
            }
            self.invalidate_all_prev_siblings(
                dom,
                node,
                &self.ancestor_prev_siblings_anchors,
                interner,
                root_set,
                has_anchors,
                visited_prev,
            );
            cur = node.parent;
            depth = depth.saturating_add(1);
        }
    }
}

#[inline]
fn mark_anchor(
    slot_idx: u32,
    root_set: &mut FxHashMap<u32, ()>,
    has_anchors: &mut FxHashMap<u32, ()>,
) {
    root_set.insert(slot_idx, ());
    has_anchors.insert(slot_idx, ());
}

fn selector_has_complex_nested(sel: &super::intern::InternedSelector) -> bool {
    compound_has_complex_nested(&sel.subject)
        || sel
            .links
            .iter()
            .any(|(_, c)| compound_has_complex_nested(c))
}

fn compound_has_complex_nested(compound: &InternedCompound) -> bool {
    compound.pseudos.iter().any(|p| match p {
        super::intern::InternedPseudoClass::Is(list)
        | super::intern::InternedPseudoClass::Where(list)
        | super::intern::InternedPseudoClass::Not(list) => list
            .iter()
            .any(|s| !s.links.is_empty() || selector_has_complex_nested(s)),
        super::intern::InternedPseudoClass::Has { selectors, .. } => selectors
            .iter()
            .any(|r| selector_has_complex_nested(&r.selector)),
        _ => false,
    })
}

fn classify_relative_selector(rel: &InternedRelativeSelector) -> HasRelationKind {
    let has_sibling_link = rel
        .selector
        .links
        .iter()
        .any(|(c, _)| matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling));
    let has_any_link = !rel.selector.links.is_empty();
    match rel.leading_combinator {
        Combinator::Descendant => {
            if has_sibling_link {
                HasRelationKind::SiblingDescendant
            } else {
                HasRelationKind::Descendant
            }
        }
        Combinator::Child => {
            if has_sibling_link {
                HasRelationKind::SiblingDescendant
            } else if has_any_link {
                HasRelationKind::Descendant
            } else {
                HasRelationKind::Child
            }
        }
        Combinator::NextSibling => {
            if has_any_link {
                HasRelationKind::SiblingDescendant
            } else {
                HasRelationKind::NextSibling
            }
        }
        Combinator::SubsequentSibling => {
            if has_any_link {
                HasRelationKind::SiblingDescendant
            } else {
                HasRelationKind::SubsequentSibling
            }
        }
    }
}

fn slot_matches_any(slot: &NodeSlot, filters: &[HasAnchorFilter], interner: &CssInterner) -> bool {
    if filters.is_empty() {
        return false;
    }
    let tag = slot.tag().and_then(|t| interner.get_lower_ascii(t));
    let id = slot.attr("id").and_then(|v| interner.get(v));
    let mut class_buf: Vec<CssAtom> = Vec::new();
    if filters.iter().any(|f| f.first_class.is_some())
        && let Some(cls_attr) = slot.attr("class")
    {
        for tok in cls_attr.split_ascii_whitespace() {
            if let Some(atom) = interner.get(tok) {
                class_buf.push(atom);
            }
        }
    }
    filters.iter().any(|f| f.matches(tag, id, &class_buf))
}

/// Evaluate a multi-compound `:has(...)` relative selector left-to-right from `anchor_slot`.
///
/// Required when `leading_combinator` is `Child`, `NextSibling`, or `SubsequentSibling` and
/// `rel.selector.links` is non-empty (e.g. `:has(~ .wrap .deep)`, `:has(> .a > .b)`), because
/// right-to-left matching would otherwise anchor the subject rather than the leftmost compound.
#[allow(clippy::too_many_arguments)]
pub(super) fn matches_has_forward_indexed(
    dom: &SlabDom,
    anchor_slot: u32,
    rel: &InternedRelativeSelector,
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let links = &rel.selector.links;
    let mut steps: Vec<(Combinator, &InternedCompound)> = Vec::with_capacity(links.len() + 1);
    let mut cur_comb = rel.leading_combinator;
    for (next_comb, compound) in links.iter().rev() {
        steps.push((cur_comb, compound));
        cur_comb = *next_comb;
    }
    steps.push((cur_comb, &rel.selector.subject));
    let mut remaining_steps = MAX_MATCH_STEPS;
    match_forward_step(
        dom,
        anchor_slot,
        &steps,
        interner,
        atom_cache,
        state,
        depth,
        &mut remaining_steps,
        has_cache,
    )
}

/// Return `true` when `slot` is a shadow tree boundary that `:has()` must not cross.
#[inline]
pub(super) fn is_shadow_boundary(slot: &NodeSlot) -> bool {
    matches!(slot.kind, NodeKind::ShadowRoot(_))
        || (slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
            && slot.attr("shadowrootmode").is_some())
}

#[allow(clippy::too_many_arguments)]
fn match_forward_step(
    dom: &SlabDom,
    cur_slot: u32,
    steps: &[(Combinator, &InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let Some(&(comb, compound)) = steps.first() else {
        return true;
    };
    let rest = &steps[1..];
    match comb {
        Combinator::Child => {
            let Some(cur) = dom.get(cur_slot) else {
                return false;
            };
            for &child_idx in &cur.children {
                if !take_step(remaining_steps) {
                    return false;
                }
                if dom.get(child_idx).is_some_and(is_shadow_boundary) {
                    continue;
                }
                if match_forward_candidate(
                    dom,
                    child_idx,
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
            }
            false
        }
        Combinator::Descendant => match_forward_descendant(
            dom,
            cur_slot,
            compound,
            rest,
            interner,
            atom_cache,
            state,
            depth,
            remaining_steps,
            has_cache,
        ),
        Combinator::NextSibling => {
            let Some(sib_idx) = next_element_sibling(dom, cur_slot) else {
                return false;
            };
            match_forward_candidate(
                dom,
                sib_idx,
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
        Combinator::SubsequentSibling => {
            let mut sib = next_element_sibling(dom, cur_slot);
            while let Some(sib_idx) = sib {
                if !take_step(remaining_steps) {
                    return false;
                }
                if match_forward_candidate(
                    dom,
                    sib_idx,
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
                sib = next_element_sibling(dom, sib_idx);
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn match_forward_descendant(
    dom: &SlabDom,
    cur_slot: u32,
    compound: &InternedCompound,
    rest: &[(Combinator, &InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let Some(cur) = dom.get(cur_slot) else {
        return false;
    };
    let mut stack: Vec<u32> = cur.children.iter().rev().copied().collect();
    while let Some(desc_idx) = stack.pop() {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(desc) = dom.get(desc_idx) else {
            continue;
        };
        if is_shadow_boundary(desc) {
            continue;
        }
        if match_forward_candidate(
            dom,
            desc_idx,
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
        for &child in desc.children.iter().rev() {
            stack.push(child);
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn match_forward_candidate(
    dom: &SlabDom,
    cand_idx: u32,
    compound: &InternedCompound,
    rest: &[(Combinator, &InternedCompound)],
    interner: &CssInterner,
    atom_cache: &mut ElementAtomCache,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
    mut has_cache: Option<&mut HasMatchCache>,
) -> bool {
    let Some(cand) = dom.get(cand_idx) else {
        return false;
    };
    compound_matches_indexed(
        dom,
        cand,
        compound,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache.as_deref_mut(),
    ) && match_forward_step(
        dom,
        cand_idx,
        rest,
        interner,
        atom_cache,
        state,
        depth,
        remaining_steps,
        has_cache,
    )
}
