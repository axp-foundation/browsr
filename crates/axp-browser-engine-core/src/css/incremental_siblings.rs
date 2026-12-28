//! Targeted sibling and structural invalidation helpers for incremental CSS restyle.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::dom_style_dirty::ChildListDirty;

use super::intern::{CssInterner, RuleInvalidationFlags, SiblingTargetFilter};
use super::selector_match::{next_element_sibling, prev_element_sibling};
use super::style_map::FxHashMap;

/// Mark any following/preceding real-element siblings affected by mutating `raw_root` itself.
pub(super) fn expand_self_dirty_siblings(
    dom: &SlabDom,
    raw_root: u32,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    let force = flags.has_descendant_after_sibling;
    if flags.has_adj_sibling
        && let Some(sib) = next_element_sibling(dom, raw_root)
    {
        mark_if_match(
            dom,
            sib,
            &flags.adj_targets,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if flags.has_gen_sibling || flags.has_nth_of_selector {
        let mut cur = next_element_sibling(dom, raw_root);
        while let Some(sib) = cur {
            if let Some(slot) = dom.get(sib) {
                let matched = (flags.has_gen_sibling
                    && flags.gen_targets.matches_slot(slot, interner))
                    || (flags.has_nth_of_selector
                        && flags.pos_targets.matches_slot(slot, interner));
                if matched {
                    insert_root(sib, force, root_set, direct_dirty);
                }
            }
            cur = next_element_sibling(dom, sib);
        }
    }
    if flags.has_nth_of_selector && flags.has_nth_last_structural {
        let mut cur = prev_element_sibling(dom, raw_root);
        while let Some(sib) = cur {
            mark_if_match(
                dom,
                sib,
                &flags.nth_last_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
            cur = prev_element_sibling(dom, sib);
        }
    }
}

/// Mark real-element children of `parent` affected by the summarized child-list mutation `info`.
pub(super) fn expand_child_list_siblings(
    dom: &SlabDom,
    parent: &NodeSlot,
    info: ChildListDirty,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    if matches!(parent.kind, NodeKind::Document) || !flags.affects_siblings() {
        return;
    }
    let force = flags.has_descendant_after_sibling;
    let children = &parent.children;

    if info.tail_changed {
        expand_tail_changes(
            dom,
            parent,
            info,
            flags,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if info.has_middle_change {
        expand_middle_changes(
            dom,
            children,
            info,
            flags,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_tail_changes(
    dom: &SlabDom,
    parent: &NodeSlot,
    info: ChildListDirty,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    force: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    let children = &parent.children;
    if flags.has_last_child {
        if info.prev_last_element != NO_NODE
            && dom
                .get(info.prev_last_element)
                .is_some_and(|s| s.parent == parent.slot_index && s.is_real_element())
        {
            mark_if_match(
                dom,
                info.prev_last_element,
                &flags.last_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
        }
        if let Some(&last_el) = children
            .iter()
            .rev()
            .find(|&&c| dom.get(c).is_some_and(NodeSlot::is_real_element))
        {
            mark_if_match(
                dom,
                last_el,
                &flags.last_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
        }
    }
    if flags.has_nth_last_structural {
        let limit = if info.has_middle_change {
            children.len()
        } else {
            info.min_index.min(children.len())
        };
        for &c in &children[..limit] {
            mark_if_match(
                dom,
                c,
                &flags.nth_last_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_middle_changes(
    dom: &SlabDom,
    children: &[u32],
    info: ChildListDirty,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    force: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    let start = info.min_index.min(children.len());
    if flags.has_adj_sibling {
        expand_middle_adj(
            dom,
            children,
            start,
            info.middle_changes,
            flags,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if flags.has_gen_sibling || flags.has_pos_structural {
        expand_middle_gen_pos(
            dom,
            children,
            start,
            flags,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if flags.has_first_structural
        && !children[..start]
            .iter()
            .any(|&c| dom.get(c).is_some_and(NodeSlot::is_real_element))
        && let Some(&first_el) = children[start..]
            .iter()
            .find(|&&c| dom.get(c).is_some_and(NodeSlot::is_real_element))
    {
        mark_if_match(
            dom,
            first_el,
            &flags.pos_targets,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if flags.has_last_child
        && !children[start..]
            .iter()
            .any(|&c| dom.get(c).is_some_and(NodeSlot::is_real_element))
        && let Some(&last_el) = children[..start]
            .iter()
            .rev()
            .find(|&&c| dom.get(c).is_some_and(NodeSlot::is_real_element))
    {
        mark_if_match(
            dom,
            last_el,
            &flags.last_targets,
            interner,
            force,
            root_set,
            direct_dirty,
        );
    }
    if flags.has_nth_last_structural && !info.tail_changed {
        for &c in &children[..start] {
            mark_if_match(
                dom,
                c,
                &flags.nth_last_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_middle_adj(
    dom: &SlabDom,
    children: &[u32],
    start: usize,
    middle_changes: u8,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    force: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    if middle_changes == 1 {
        let mut checked = 0u8;
        for &c in &children[start..] {
            if !dom.get(c).is_some_and(NodeSlot::is_real_element) {
                continue;
            }
            mark_if_match(
                dom,
                c,
                &flags.adj_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
            checked = checked.saturating_add(1);
            if !direct_dirty.contains_key(&c) || checked >= 2 {
                break;
            }
        }
    } else {
        for &c in &children[start..] {
            mark_if_match(
                dom,
                c,
                &flags.adj_targets,
                interner,
                force,
                root_set,
                direct_dirty,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_middle_gen_pos(
    dom: &SlabDom,
    children: &[u32],
    start: usize,
    flags: &RuleInvalidationFlags,
    interner: &CssInterner,
    force: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    for &c in &children[start..] {
        if let Some(slot) = dom.get(c)
            && slot.is_real_element()
        {
            let matched = (flags.has_gen_sibling && flags.gen_targets.matches_slot(slot, interner))
                || (flags.has_pos_structural && flags.pos_targets.matches_slot(slot, interner));
            if matched {
                insert_root(c, force, root_set, direct_dirty);
            }
        }
    }
}

#[inline]
fn mark_if_match(
    dom: &SlabDom,
    slot_idx: u32,
    filter: &SiblingTargetFilter,
    interner: &CssInterner,
    force_descend: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    if let Some(slot) = dom.get(slot_idx)
        && slot.is_real_element()
        && filter.matches_slot(slot, interner)
    {
        insert_root(slot_idx, force_descend, root_set, direct_dirty);
    }
}

#[inline]
fn insert_root(
    slot_idx: u32,
    force_descend: bool,
    root_set: &mut FxHashMap<u32, ()>,
    direct_dirty: &mut FxHashMap<u32, ()>,
) {
    root_set.insert(slot_idx, ());
    if force_descend {
        direct_dirty.insert(slot_idx, ());
    }
}
