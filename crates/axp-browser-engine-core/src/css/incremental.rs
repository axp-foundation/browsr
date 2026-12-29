//! Incremental subtree CSS restyle reusing cached [`StyleMap`] entries and rule indices.

use std::cell::RefCell;
use std::sync::Arc;

use crate::dom::{NO_NODE, NodeKind, ShadowMode, SlabDom};
use crate::dom_style_dirty::ChildListDirty;

use super::at_rules::MediaEnv;
use super::at_rules_ext::ContainerSize;
use super::cascade::{
    CascadeContext, CascadeScratch, compute_container_size, compute_styles_with_state_and_extra,
    resolve_element_style, resolve_element_style_with_after_change, shadow_root_style,
    text_child_style,
};
use super::cascade_pseudo::{apply_pseudo_updates, refresh_slot_pseudos};
use super::custom_props::CustomPropScope;
use super::has_index::HasInvalidationState;
use super::incremental_siblings::{expand_child_list_siblings, expand_self_dirty_siblings};
use super::rule_index::{CompiledRuleSet, get_or_compile_ruleset};
use super::selector::{SelectorList, parse_selector_list_strict, selector_list_matches};
use super::single_style::build_ancestor_chain;
use super::style_damage::box_tree_properties_unchanged;
use super::style_map::{FxHashMap, StyleMap, style_eq_bits};
use super::transition_pass::StyleBefore;
use super::types::{ComputedStyle, Display, InteractionState};

/// Incrementally restyle only `dirty_roots` and their descendants in `styles`, reusing
/// existing [`ComputedStyle`] entries for all unaffected elements.
///
/// Falls back to a full restyle when `full_restyle` is set, `styles` is empty, a stylesheet
/// uses `:has(...)`, or a dirty root affects `:root`/`html`/`<style>`/`<link>`.
///
/// Returns `true` if a full restyle was performed, or `false` if only dirty subtrees ran.
pub fn recompute_styles_incremental(
    dom: &SlabDom,
    styles: &mut StyleMap,
    dirty_roots: &[u32],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
) -> bool {
    recompute_styles_incremental_with_extra(
        dom,
        styles,
        dirty_roots,
        full_restyle,
        env,
        cosmetic_selectors,
        state,
        &[],
    )
}

/// Incrementally restyle only `dirty_roots` and their descendants in `styles`, also
/// incorporating `extra_css` stylesheets (such as adopted stylesheets).
#[allow(clippy::too_many_arguments)]
pub(crate) fn recompute_styles_incremental_with_extra(
    dom: &SlabDom,
    styles: &mut StyleMap,
    dirty_roots: &[u32],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
) -> bool {
    recompute_styles_incremental_inner(
        dom,
        styles,
        dirty_roots,
        &[],
        full_restyle,
        env,
        cosmetic_selectors,
        state,
        extra_css,
        None,
        &mut false,
        &mut 0,
        None,
    )
}

/// Outcome of an incremental style recomputation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct IncrementalRestyleOutcome {
    /// `true` when a full document restyle ran instead of an incremental walk.
    pub(crate) full_restyle: bool,
    /// `true` when any updated slot gained/lost a style entry or changed a box-tree property.
    pub(crate) box_tree_changed: bool,
    /// Number of element styles resolved during the incremental walk (`0` on full restyle).
    pub restyled_elements: u32,
}

/// Incrementally restyle `self_dirty_roots` and `child_list_dirty_roots`, skipping untouched
/// siblings of `child_list_dirty_roots` when no sibling/structural selector feature applies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recompute_styles_incremental_with_damage_split(
    dom: &SlabDom,
    styles: &mut StyleMap,
    self_dirty_roots: &[u32],
    child_list_dirty_roots: &[u32],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
    damage_slots: &mut Vec<u32>,
) -> IncrementalRestyleOutcome {
    let unknown_child_list: Vec<(u32, ChildListDirty)> = child_list_dirty_roots
        .iter()
        .map(|&slot| {
            let mut info = ChildListDirty::default();
            info.record_unknown();
            (slot, info)
        })
        .collect();
    recompute_styles_incremental_with_damage_detailed(
        dom,
        styles,
        self_dirty_roots,
        &unknown_child_list,
        full_restyle,
        env,
        cosmetic_selectors,
        state,
        extra_css,
        damage_slots,
        None,
    )
}

/// Incrementally restyle `self_dirty_roots` and detailed `child_list_dirty_roots`.
///
/// `before` holds the old styles when `styles` is empty.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recompute_styles_incremental_with_damage_detailed(
    dom: &SlabDom,
    styles: &mut StyleMap,
    self_dirty_roots: &[u32],
    child_list_dirty_roots: &[(u32, ChildListDirty)],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
    damage_slots: &mut Vec<u32>,
    before: Option<&StyleMap>,
) -> IncrementalRestyleOutcome {
    let mut box_tree_changed = false;
    let mut restyled_elements = 0u32;
    let did_full = recompute_styles_incremental_inner(
        dom,
        styles,
        self_dirty_roots,
        child_list_dirty_roots,
        full_restyle,
        env,
        cosmetic_selectors,
        state,
        extra_css,
        Some(damage_slots),
        &mut box_tree_changed,
        &mut restyled_elements,
        before,
    );
    IncrementalRestyleOutcome {
        full_restyle: did_full,
        box_tree_changed,
        restyled_elements,
    }
}

#[allow(clippy::too_many_arguments)]
fn recompute_styles_incremental_inner(
    dom: &SlabDom,
    styles: &mut StyleMap,
    self_dirty_roots: &[u32],
    child_list_dirty_roots: &[(u32, ChildListDirty)],
    full_restyle: bool,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
    damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
    restyled_elements: &mut u32,
    before: Option<&StyleMap>,
) -> bool {
    if full_restyle || styles.is_empty() {
        let old = std::mem::take(styles);
        let before = before.or((!old.is_empty()).then_some(&old));
        *styles = compute_styles_with_state_and_extra(
            dom,
            env,
            cosmetic_selectors,
            state,
            extra_css,
            before,
        );
        return true;
    }
    if self_dirty_roots.is_empty() && child_list_dirty_roots.is_empty() {
        return false;
    }

    let compiled = get_or_compile_ruleset(dom, env, extra_css);
    let child_list_slots = child_list_dirty_roots.iter().map(|&(s, _)| s);
    if dirty_requires_full_restyle(dom, self_dirty_roots.iter().copied())
        || dirty_requires_full_restyle(dom, child_list_slots.clone())
    {
        let old = std::mem::take(styles);
        *styles = compute_styles_with_state_and_extra(
            dom,
            env,
            cosmetic_selectors,
            state,
            extra_css,
            Some(&old),
        );
        return true;
    }

    // An animation changes no attribute, so the rules of the elements around it stay the same.
    let mut direct_dirty: FxHashMap<u32, ()> = self_dirty_roots
        .iter()
        .filter(|&&r| !dom.is_only_animated(r))
        .map(|&r| (r, ()))
        .collect();
    let mut has_anchors: FxHashMap<u32, ()> = FxHashMap::default();
    let (effective_roots, root_set) = expand_dirty_roots(
        dom,
        self_dirty_roots,
        child_list_dirty_roots,
        &compiled,
        &mut direct_dirty,
        &mut has_anchors,
    );
    if effective_roots.is_empty() {
        return false;
    }
    // Collect ancestors from the full unpruned `root_set` so intermediate unchanged nodes
    // do not bail out before reaching a dirty descendant pruned under an ancestor root.
    let ancestor_seeds: Vec<u32> = root_set
        .keys()
        .copied()
        .chain(self_dirty_roots.iter().copied())
        .chain(child_list_slots)
        .chain(direct_dirty.keys().copied())
        .chain(has_anchors.keys().copied())
        .collect();
    let dirty_ancestors = collect_dirty_ancestors(dom, ancestor_seeds.iter().copied());

    let cosmetic_parsed: Vec<SelectorList> = cosmetic_selectors
        .iter()
        .filter_map(|raw| parse_selector_list_strict(raw).ok())
        .collect();

    let cctx = CascadeContext {
        rules: &compiled.rules,
        rule_set: &compiled.rule_set,
        properties: &compiled.properties,
        keyframes: &compiled.keyframes,
        state,
        env,
        before: None,
    };
    let mut scratch = CascadeScratch::default();
    scratch.rule_scratch.ensure_len(compiled.rules.len());
    let wctx = WalkCtx {
        dom,
        cctx: &cctx,
        no_child_bail: compiled.rule_set.has_index.has_complex_nested(),
        root_set: &root_set,
        direct_dirty: &direct_dirty,
        has_anchors: &has_anchors,
        dirty_ancestors: &dirty_ancestors,
        cosmetic_parsed: &cosmetic_parsed,
        pseudo_updates: RefCell::new(FxHashMap::default()),
    };
    walk_effective_roots(
        &wctx,
        &effective_roots,
        &compiled,
        &mut scratch,
        styles,
        damage_slots,
        box_tree_changed,
        restyled_elements,
    );
    false
}

#[allow(clippy::too_many_arguments)]
fn walk_effective_roots(
    wctx: &WalkCtx<'_>,
    effective_roots: &[u32],
    compiled: &CompiledRuleSet,
    scratch: &mut CascadeScratch,
    styles: &mut StyleMap,
    mut damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
    restyled_elements: &mut u32,
) {
    type AncestorCtx = (Option<Arc<CustomPropScope>>, Vec<ContainerSize>);
    let mut ancestor_cache: FxHashMap<Option<u32>, AncestorCtx> = FxHashMap::default();
    for &root_slot in effective_roots {
        if !wctx.dom.is_connected(root_slot) {
            continue;
        }
        let Some(slot) = wctx.dom.get(root_slot) else {
            continue;
        };
        let parent_slot = if slot.parent != NO_NODE {
            Some(slot.parent)
        } else if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Open)) {
            slot.shadow_host
        } else {
            None
        };
        let parent_style = parent_slot
            .and_then(|p| styles.get(&p))
            .cloned()
            .unwrap_or_default();
        let (parent_props, base_containers) =
            ancestor_cache.entry(parent_slot).or_insert_with(|| {
                resolve_ancestor_context(wctx.dom, parent_slot, compiled, wctx.cctx, scratch)
            });
        let mut containers = if base_containers.is_empty() {
            Vec::new()
        } else {
            base_containers.clone()
        };
        walk_subtree_incremental(
            wctx,
            root_slot,
            &parent_style,
            parent_props.as_ref(),
            &mut containers,
            scratch,
            styles,
            damage_slots.as_deref_mut(),
            box_tree_changed,
            restyled_elements,
            0,
            false,
        );
    }
    let updates = std::mem::take(&mut *wctx.pseudo_updates.borrow_mut());
    if !updates.is_empty() {
        apply_pseudo_updates(wctx.dom, styles, &updates);
    }
}

fn dirty_requires_full_restyle(dom: &SlabDom, dirty_roots: impl IntoIterator<Item = u32>) -> bool {
    let doc_slot = dom.document_slot();
    for root in dirty_roots {
        if root == doc_slot {
            return true;
        }
        let Some(slot) = dom.get(root) else {
            continue;
        };
        if slot.parent == doc_slot {
            return true;
        }
        if let Some(tag) = slot.tag()
            && (tag.eq_ignore_ascii_case("style")
                || tag.eq_ignore_ascii_case("link")
                || tag.eq_ignore_ascii_case("html"))
        {
            return true;
        }
        if slot.parent != NO_NODE
            && dom
                .get(slot.parent)
                .and_then(|p| p.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("style"))
        {
            return true;
        }
    }
    false
}

fn expand_dirty_roots(
    dom: &SlabDom,
    self_dirty_roots: &[u32],
    child_list_dirty_roots: &[(u32, ChildListDirty)],
    compiled: &CompiledRuleSet,
    direct_dirty: &mut FxHashMap<u32, ()>,
    has_anchors: &mut FxHashMap<u32, ()>,
) -> (Vec<u32>, FxHashMap<u32, ()>) {
    let mut root_set: FxHashMap<u32, ()> = FxHashMap::default();
    let mut has_state = HasInvalidationState::default();
    let flags = &compiled.rule_set.invalidation;
    let interner = &compiled.rule_set.interner;
    let has_index = &compiled.rule_set.has_index;

    for &raw_root in self_dirty_roots {
        if dom.get(raw_root).is_none() {
            continue;
        }
        root_set.insert(raw_root, ());
        if dom.is_only_animated(raw_root) {
            continue;
        }
        if !has_index.is_empty() {
            has_index.invalidate_for_root(
                dom,
                raw_root,
                interner,
                &mut root_set,
                has_anchors,
                &mut has_state,
            );
        }
        if flags.has_adj_sibling || flags.has_gen_sibling || flags.has_nth_of_selector {
            expand_self_dirty_siblings(dom, raw_root, flags, interner, &mut root_set, direct_dirty);
        }
    }

    for &(raw_root, info) in child_list_dirty_roots {
        let Some(parent) = dom.get(raw_root) else {
            continue;
        };
        if !has_index.is_empty() {
            has_index.invalidate_for_root(
                dom,
                raw_root,
                interner,
                &mut root_set,
                has_anchors,
                &mut has_state,
            );
        }
        if flags.has_empty_pseudo {
            root_set.insert(raw_root, ());
        }
        expand_child_list_siblings(
            dom,
            parent,
            info,
            flags,
            interner,
            &mut root_set,
            direct_dirty,
        );
    }

    let mut roots: Vec<u32> = Vec::with_capacity(root_set.len());
    for &candidate in root_set.keys() {
        if !has_dirty_ancestor(dom, candidate, &root_set) {
            roots.push(candidate);
        }
    }
    roots.sort_unstable();
    (roots, root_set)
}

fn collect_dirty_ancestors(
    dom: &SlabDom,
    dirty_roots: impl IntoIterator<Item = u32>,
) -> FxHashMap<u32, ()> {
    let mut ancestors: FxHashMap<u32, ()> = FxHashMap::default();
    for root in dirty_roots {
        let mut cur = dom.get(root).map_or(NO_NODE, |s| s.parent);
        let mut steps = 0usize;
        while cur != NO_NODE && steps < 256 {
            if ancestors.insert(cur, ()).is_some() {
                break;
            }
            cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
            steps = steps.saturating_add(1);
        }
    }
    ancestors
}

fn has_dirty_ancestor(dom: &SlabDom, slot_idx: u32, dirty_set: &FxHashMap<u32, ()>) -> bool {
    let Some(mut cur) = dom.get(slot_idx).map(|s| s.parent) else {
        return false;
    };
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        if dirty_set.contains_key(&cur) {
            return true;
        }
        cur = dom.get(cur).map_or(NO_NODE, |s| s.parent);
        steps = steps.saturating_add(1);
    }
    false
}

fn resolve_ancestor_context(
    dom: &SlabDom,
    parent_slot: Option<u32>,
    compiled: &CompiledRuleSet,
    cctx: &CascadeContext<'_>,
    scratch: &mut CascadeScratch,
) -> (Option<Arc<CustomPropScope>>, Vec<ContainerSize>) {
    if !compiled.has_custom_props && !compiled.has_container_queries {
        return (None, Vec::new());
    }
    let Some(target_parent) = parent_slot else {
        return (None, Vec::new());
    };
    let Some(chain) = build_ancestor_chain(dom, target_parent) else {
        return (None, Vec::new());
    };

    let _full_guard = super::anim_eval::FullCascadeGuard::enter();
    let _ro_guard = super::anim_eval::ReadOnlyTransitionsGuard::enter();
    let mut parent_style = ComputedStyle::default();
    let mut parent_props: Option<Arc<CustomPropScope>> = None;
    let mut containers: Vec<ContainerSize> = Vec::new();
    for &slot_idx in &chain {
        let Some(slot) = dom.get(slot_idx) else {
            break;
        };
        match &slot.kind {
            NodeKind::Element { tag } if tag.starts_with('#') => break,
            NodeKind::Element { tag } => {
                let (style, own_props) = resolve_element_style(
                    dom,
                    slot,
                    tag,
                    &parent_style,
                    parent_props.as_ref(),
                    cctx,
                    &containers,
                    scratch,
                );
                if style.container_type.is_some() {
                    containers.insert(0, compute_container_size(&style, cctx.env, &containers));
                }
                parent_style = style;
                if let Some(own) = own_props {
                    parent_props = Some(own);
                }
            }
            NodeKind::Document => parent_style = ComputedStyle::default(),
            NodeKind::ShadowRoot(_) => parent_style = shadow_root_style(&parent_style),
            NodeKind::Text(_)
            | NodeKind::CDataSection(_)
            | NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. } => break,
        }
    }
    (parent_props, containers)
}

type ResolvedWalkStyle = (ComputedStyle, Option<Arc<CustomPropScope>>);

#[allow(clippy::too_many_arguments)]
fn resolve_slot_style_for_walk(
    wctx: &WalkCtx<'_>,
    slot_idx: u32,
    slot: &crate::dom::NodeSlot,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    out: &mut StyleMap,
    damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
    restyled_elements: &mut u32,
) -> Option<ResolvedWalkStyle> {
    let (mut style, after_change, own_props) = match &slot.kind {
        NodeKind::Document => (ComputedStyle::default(), ComputedStyle::default(), None),
        NodeKind::ShadowRoot(_) => {
            let s = shadow_root_style(parent_style);
            (s.clone(), s, None)
        }
        NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => return None,
        NodeKind::Text(_) | NodeKind::CDataSection(_) => {
            let new_st = text_child_style(parent_style);
            let unchanged = out
                .get(&slot_idx)
                .is_some_and(|old| style_eq_bits(old, &new_st));
            commit_style_update(
                out,
                slot_idx,
                new_st,
                unchanged,
                damage_slots,
                box_tree_changed,
            );
            return None;
        }
        NodeKind::Element { tag } if tag.starts_with('#') => return None,
        NodeKind::Element { tag } => {
            *restyled_elements = restyled_elements.saturating_add(1);
            resolve_element_style_with_after_change(
                wctx.dom,
                slot,
                tag,
                parent_style,
                parent_style,
                parent_props,
                wctx.cctx,
                containers,
                scratch,
                StyleBefore::of(out.get(&slot_idx)),
            )
        }
    };

    if slot.is_real_element()
        && !wctx.cosmetic_parsed.is_empty()
        && wctx
            .cosmetic_parsed
            .iter()
            .any(|l| selector_list_matches(wctx.dom, slot_idx, l))
    {
        style.display = Display::None;
    }
    if slot.is_real_element() {
        let props = own_props.as_deref().or(parent_props.map(Arc::as_ref));
        refresh_slot_pseudos(
            wctx.dom,
            wctx.cctx,
            &wctx.pseudo_updates,
            slot,
            &mut style,
            &after_change,
            props,
            containers,
            scratch,
            out,
            damage_slots,
            box_tree_changed,
        );
    }
    Some((style, own_props))
}

type PseudoUpdateMap = FxHashMap<u32, (Option<ComputedStyle>, Option<ComputedStyle>)>;

struct WalkCtx<'a> {
    dom: &'a SlabDom,
    cctx: &'a CascadeContext<'a>,
    no_child_bail: bool,
    root_set: &'a FxHashMap<u32, ()>,
    direct_dirty: &'a FxHashMap<u32, ()>,
    has_anchors: &'a FxHashMap<u32, ()>,
    dirty_ancestors: &'a FxHashMap<u32, ()>,
    cosmetic_parsed: &'a [SelectorList],
    pseudo_updates: RefCell<PseudoUpdateMap>,
}

#[allow(clippy::too_many_arguments)]
fn walk_subtree_incremental(
    wctx: &WalkCtx<'_>,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    containers: &mut Vec<ContainerSize>,
    scratch: &mut CascadeScratch,
    out: &mut StyleMap,
    mut damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
    restyled_elements: &mut u32,
    depth: usize,
    force_descend: bool,
) {
    let Some(slot) = (depth <= 256).then(|| wctx.dom.get(slot_idx)).flatten() else {
        return;
    };

    let (style, own_props) = resolve_slot_style_for_walk(
        wctx,
        slot_idx,
        slot,
        parent_style,
        parent_props,
        containers,
        scratch,
        out,
        damage_slots.as_deref_mut(),
        box_tree_changed,
        restyled_elements,
    )
    .map_or((None, None), |(s, p)| (Some(s), p));
    let Some(style) = style else { return };
    let unchanged = out
        .get(&slot_idx)
        .is_some_and(|old| style_eq_bits(old, &style));
    let open_shadow = open_shadow_slot(wctx.dom, slot);
    if slot.children.is_empty() && open_shadow.is_none() {
        commit_style_update(
            out,
            slot_idx,
            style,
            unchanged,
            damage_slots,
            box_tree_changed,
        );
        return;
    }
    let is_direct_dirty = wctx.direct_dirty.contains_key(&slot_idx);
    let is_has_anchor = wctx.has_anchors.contains_key(&slot_idx);
    let has_own_props = own_props.is_some();
    let bail = !force_descend
        && unchanged
        && !is_direct_dirty
        && !is_has_anchor
        && !wctx.no_child_bail
        && !has_own_props;
    if bail && !wctx.dirty_ancestors.contains_key(&slot_idx) {
        return;
    }
    let pushed = style.container_type.is_some();
    if pushed {
        containers.insert(0, compute_container_size(&style, wctx.cctx.env, containers));
    }
    let child_parent = style.clone();
    commit_style_update(
        out,
        slot_idx,
        style,
        unchanged,
        damage_slots.as_deref_mut(),
        box_tree_changed,
    );
    let child_props = own_props.as_ref().or(parent_props);
    let next_depth = depth.saturating_add(1);
    let child_force_descend = force_descend || is_direct_dirty || has_own_props;
    let sr = open_shadow.filter(|_| matches!(slot.kind, NodeKind::Element { .. }));
    for child in slot.children.iter().copied().chain(sr) {
        if !bail
            || wctx.direct_dirty.contains_key(&child)
            || wctx.has_anchors.contains_key(&child)
            || wctx.dirty_ancestors.contains_key(&child)
            || wctx.root_set.contains_key(&child)
        {
            walk_subtree_incremental(
                wctx,
                child,
                &child_parent,
                child_props,
                containers,
                scratch,
                out,
                damage_slots.as_deref_mut(),
                box_tree_changed,
                restyled_elements,
                next_depth,
                child_force_descend,
            );
        }
    }

    if pushed {
        let _ = containers.remove(0);
    }
}

fn open_shadow_slot(dom: &SlabDom, slot: &crate::dom::NodeSlot) -> Option<u32> {
    slot.shadow_root.filter(|&sr_slot| {
        dom.get(sr_slot)
            .is_some_and(|sr| matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open)))
    })
}

fn commit_style_update(
    out: &mut StyleMap,
    slot_idx: u32,
    style: ComputedStyle,
    style_unchanged: bool,
    damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
) {
    if style_unchanged {
        return;
    }
    let old_style = out.get(&slot_idx);
    if !*box_tree_changed {
        *box_tree_changed = match old_style {
            Some(old) => !box_tree_properties_unchanged(old, &style),
            None => true,
        };
    }
    if let Some(dmg) = damage_slots
        && old_style
            .is_none_or(|old| crate::layout::compute_style_damage(old, &style).needs_reposition())
    {
        dmg.push(slot_idx);
    }
    out.insert(slot_idx, style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::types::Color;
    use crate::dom::parse_html_chunked;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("slot with id")
            .slot_index
    }

    fn rgb(r: u8, g: u8, b: u8) -> Option<Color> {
        Some(Color { r, g, b, a: 255 })
    }

    #[test]
    fn incremental_restyle_updates_dirty_subtree_and_inherits_custom_props() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                #parent { --fg: #112233; color: var(--fg); }
                .hot { color: #aa0000; }
                .hot .leaf { padding-left: 12px; }
                #other { color: #00aa00; }
            </style></head><body>
                <div id="parent">
                    <div id="sub"><span id="leaf" class="leaf">L</span></div>
                </div>
                <div id="other">O</div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let sub = find_slot_by_id(&dom, "sub");
        let leaf = find_slot_by_id(&dom, "leaf");
        let other = find_slot_by_id(&dom, "other");
        let other_before = styles.get(&other).cloned();

        dom.get_mut(sub)
            .expect("sub")
            .set_attr("class", "hot".to_owned());
        let (full, roots) = dom.take_style_dirty();
        assert!(!full);
        assert_eq!(roots, vec![sub]);

        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(
            styles.get(&sub).and_then(|s| s.color),
            rgb(0xaa, 0x00, 0x00)
        );
        assert_eq!(
            styles.get(&leaf).and_then(|s| s.color),
            rgb(0xaa, 0x00, 0x00)
        );
        assert_eq!(styles.get(&leaf).map(|s| s.padding.left), Some(12.0));
        assert_eq!(styles.get(&other).cloned(), other_before);

        // Mutate inline style on leaf and verify incremental update.
        dom.get_mut(leaf)
            .expect("leaf")
            .set_attr("style", "padding-right: 9px".to_owned());
        let (full, roots) = dom.take_style_dirty();
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(styles.get(&leaf).map(|s| s.padding.right), Some(9.0));
    }

    #[test]
    fn incremental_restyle_updates_siblings_for_sibling_combinator() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                .on + .next { color: #ff0000; }
                .on ~ .later { padding-top: 6px; }
                #unrelated { color: #0000ff; }
            </style></head><body>
                <div id="list">
                    <div id="a">A</div>
                    <div id="b" class="next">B</div>
                    <div id="c" class="later">C</div>
                </div>
                <div id="unrelated">U</div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let a = find_slot_by_id(&dom, "a");
        let b = find_slot_by_id(&dom, "b");
        let c = find_slot_by_id(&dom, "c");
        let unrelated = find_slot_by_id(&dom, "unrelated");

        dom.get_mut(a)
            .expect("a")
            .set_attr("class", "on".to_owned());
        let (full, roots) = dom.take_style_dirty();
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(styles.get(&b).and_then(|s| s.color), rgb(0xff, 0x00, 0x00));
        assert_eq!(styles.get(&c).map(|s| s.padding.top), Some(6.0));
        assert_eq!(
            styles.get(&unrelated).and_then(|s| s.color),
            rgb(0x00, 0x00, 0xff)
        );
    }

    #[test]
    fn incremental_restyle_stays_incremental_past_128_dirty_roots_and_updates_descendants() {
        use std::fmt::Write as _;
        let mut html = String::from(
            r#"<!doctype html><html><head><style>
                .item { color: #111111; }
                .item.done { color: #888888; }
                .open > .panel { display: block; }
                .panel { display: none; }
            </style></head><body>"#,
        );
        html.push_str(r#"<div id="gate"><div id="panel" class="panel">P</div></div>"#);
        for i in 0..260 {
            let _ = write!(html, r#"<div id="i{i}" class="item">Item {i}</div>"#);
        }
        html.push_str("</body></html>");

        let mut dom = parse_html_chunked(&html);
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        for i in 0..220 {
            let slot = find_slot_by_id(&dom, &format!("i{i}"));
            dom.get_mut(slot)
                .expect("item")
                .set_attr("class", "item done".to_owned());
        }
        // Directly mutate gate whose own computed style does not change, only its child .panel.
        let gate = find_slot_by_id(&dom, "gate");
        let panel = find_slot_by_id(&dom, "panel");
        dom.get_mut(gate)
            .expect("gate")
            .set_attr("class", "open".to_owned());

        let (full, roots) = dom.take_style_dirty();
        assert!(!full, "221 dirty roots must not trigger full restyle");
        assert!(roots.len() >= 220);

        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(!did_full);
        assert_eq!(styles.get(&panel).map(|s| s.display), Some(Display::Block));
        let last_dirty = find_slot_by_id(&dom, "i219");
        let untouched = find_slot_by_id(&dom, "i259");
        assert_eq!(
            styles.get(&last_dirty).and_then(|s| s.color),
            rgb(0x88, 0x88, 0x88)
        );
        assert_eq!(
            styles.get(&untouched).and_then(|s| s.color),
            rgb(0x11, 0x11, 0x11)
        );
    }

    #[test]
    fn stylesheet_mutation_triggers_full_restyle() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style id="st">#x { color: #111111; }</style></head>
            <body><div id="x">X</div></body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let style_slot = find_slot_by_id(&dom, "st");
        let text_slot = dom.get(style_slot).expect("style").children[0];
        if let NodeKind::Text(ref mut css) = dom.get_mut(text_slot).expect("text").kind {
            *css = "#x { color: #990099; }".to_owned();
        }
        let (full, roots) = dom.take_style_dirty();
        assert!(full);
        let did_full =
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert!(did_full);
        let x = find_slot_by_id(&dom, "x");
        assert_eq!(styles.get(&x).and_then(|s| s.color), rgb(0x99, 0x00, 0x99));
    }

    #[test]
    fn incremental_restyle_handles_has_invalidation_all_combinators() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                section { color: #111111; }
                .card:has(.hit) { color: #ff0000; }
                .box:has(> .direct) { color: #00ff00; }
                .lead:has(+ .adj) { color: #0000ff; }
                .head:has(~ .later) { color: #aa00aa; }
                .outer:has(~ .wrap .deep) { color: #00aaaa; }
                .card:has(.hit) .label { padding-left: 8px; }
                #unrelated { color: #222222; }
            </style></head><body>
                <section id="card" class="card">
                    <div id="mid"><span id="d1"></span></div>
                    <span id="label" class="label">L</span>
                </section>
                <section id="box" class="box">
                    <div id="bwrap"><span id="bchild"></span></div>
                </section>
                <div id="sibs">
                    <section id="outer" class="outer"></section>
                    <section id="head" class="head"></section>
                    <section id="lead" class="lead"></section>
                    <span id="s1"></span>
                    <span id="s2"></span>
                    <div id="wrap" class="wrap"><span id="deep"></span></div>
                </div>
                <div id="unrelated">U</div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        fn mutate_and_restyle(
            dom: &mut SlabDom,
            styles: &mut StyleMap,
            env: &MediaEnv,
            state: &InteractionState,
            id: &str,
            class: &str,
        ) {
            let slot = find_slot_by_id(dom, id);
            dom.get_mut(slot)
                .expect("slot")
                .set_attr("class", class.to_owned());
            let (full, roots) = dom.take_style_dirty();
            assert!(!recompute_styles_incremental(
                dom,
                styles,
                &roots,
                full,
                env,
                &[],
                state
            ));
        }

        // Descendant `:has(.hit)` updates anchor and descendant `.label` incrementally.
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "d1", "hit");
        let card = find_slot_by_id(&dom, "card");
        let label = find_slot_by_id(&dom, "label");
        assert_eq!(
            styles.get(&card).and_then(|s| s.color),
            rgb(0xff, 0x00, 0x00)
        );
        assert_eq!(styles.get(&label).map(|s| s.padding.left), Some(8.0));

        // Child `:has(> .direct)` ignores grandchild, matches direct child.
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "bchild", "direct");
        let box_slot = find_slot_by_id(&dom, "box");
        assert_eq!(
            styles.get(&box_slot).and_then(|s| s.color),
            rgb(0x11, 0x11, 0x11)
        );
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "bwrap", "direct");
        assert_eq!(
            styles.get(&box_slot).and_then(|s| s.color),
            rgb(0x00, 0xff, 0x00)
        );

        // Next-sibling `:has(+ .adj)`.
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "s1", "adj");
        assert_eq!(
            styles
                .get(&find_slot_by_id(&dom, "lead"))
                .and_then(|s| s.color),
            rgb(0x00, 0x00, 0xff)
        );

        // Subsequent-sibling `:has(~ .later)`.
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "s2", "later");
        assert_eq!(
            styles
                .get(&find_slot_by_id(&dom, "head"))
                .and_then(|s| s.color),
            rgb(0xaa, 0x00, 0xaa)
        );

        // Combined `:has(~ .wrap .deep)`.
        mutate_and_restyle(&mut dom, &mut styles, &env, &state, "deep", "deep");
        assert_eq!(
            styles
                .get(&find_slot_by_id(&dom, "outer"))
                .and_then(|s| s.color),
            rgb(0x00, 0xaa, 0xaa)
        );
    }

    #[test]
    fn has_complexity_large_tree_is_fast_and_accurate() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                div, main { color: rgb(128, 128, 128); }
                main:has(span) .subject { color: rgb(255, 0, 0); }
                main:has(span + span) .subject { color: rgb(0, 128, 0); }
                main:has(span + final) .subject { color: rgb(0, 0, 255); }
                main:has(nonexistent + span) .subject { color: rgb(0, 0, 0); }
                main:has(span) span { color: rgb(0, 0, 0); }
                main:has(nonexistent) span { color: rgb(0, 0, 0); }
                main:has(div div span) .subject { color: rgb(128, 0, 128); }
            </style></head><body>
                <main><div id="container"><span></span></div><div id="subject" class="subject"></div></main>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let container = find_slot_by_id(&dom, "container");
        let subject = find_slot_by_id(&dom, "subject");

        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();
        assert_eq!(styles.get(&subject).and_then(|s| s.color), rgb(255, 0, 0));

        let start = std::time::Instant::now();
        for _ in 0..5000 {
            let sp = dom.alloc_slot(
                NodeKind::Element {
                    tag: "span".to_owned(),
                },
                Vec::new(),
            );
            dom.append_child(container, sp);
        }
        let (full, roots) = dom.take_style_dirty();
        recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
        assert_eq!(styles.get(&subject).and_then(|s| s.color), rgb(0, 128, 0));

        let final_el = dom.alloc_slot(
            NodeKind::Element {
                tag: "final".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(container, final_el);
        let (full, roots) = dom.take_style_dirty();
        assert!(!recompute_styles_incremental(
            &dom,
            &mut styles,
            &roots,
            full,
            &env,
            &[],
            &state
        ));
        assert_eq!(styles.get(&subject).and_then(|s| s.color), rgb(0, 0, 255));

        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "has-complexity test took {elapsed:?}, expected < 1s"
        );
    }

    #[test]
    fn has_with_nesting_parent_containing_complex_invalidates_anchor() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                .anchor { background-color: rgb(255, 255, 255); }
                .ancestor .child {
                    .anchor:has(> &) { background-color: rgb(173, 216, 230); }
                }
            </style></head><body>
                <div id="grand_parent2">
                    <div id="parent2">
                        <div id="anchor2" class="anchor">
                            <div class="child"></div>
                        </div>
                    </div>
                </div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let gp = find_slot_by_id(&dom, "grand_parent2");
        let p = find_slot_by_id(&dom, "parent2");
        let anchor = find_slot_by_id(&dom, "anchor2");
        let white = rgb(255, 255, 255);
        let lightblue = rgb(173, 216, 230);

        assert_eq!(styles.get(&anchor).and_then(|s| s.background), white);

        for target in [gp, p] {
            dom.get_mut(target)
                .expect("target")
                .set_attr("class", "ancestor".to_owned());
            let (full, roots) = dom.take_style_dirty();
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
            assert_eq!(styles.get(&anchor).and_then(|s| s.background), lightblue);

            dom.get_mut(target)
                .expect("target")
                .set_attr("class", String::new());
            let (full, roots) = dom.take_style_dirty();
            recompute_styles_incremental(&dom, &mut styles, &roots, full, &env, &[], &state);
            assert_eq!(styles.get(&anchor).and_then(|s| s.background), white);
        }
    }

    #[test]
    fn has_does_not_cross_shadow_tree_boundary() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                #target { color: rgb(0, 128, 0); background-color: rgb(0, 128, 0); }
                #outer:has(.x) #target { color: rgb(255, 0, 0); }
                #host:has(> * .x) + #target { background-color: rgb(255, 0, 0); }
            </style></head><body>
                <div id="outer">
                    <div id="host">
                        <template shadowrootmode="open">
                            <div><span class="x"></span></div>
                        </template>
                    </div>
                    <div id="target"></div>
                </div>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        let target = find_slot_by_id(&dom, "target");
        assert_eq!(styles.get(&target).and_then(|s| s.color), rgb(0, 128, 0));
        assert_eq!(
            styles.get(&target).and_then(|s| s.background),
            rgb(0, 128, 0)
        );
    }

    #[test]
    fn incremental_restyle_does_not_force_descend_for_unrelated_custom_props() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                :root { --global: #112233; }
                .row { color: #222222; }
                .row + .row { border-top-width: 1px; }
                .row span { color: inherit; }
            </style></head><body>
                <ul id="list">
                    <li id="r1" class="row"><div><span><b>A</b></span></div></li>
                    <li id="r2" class="row"><div><span><b>B</b></span></div></li>
                    <li id="r3" class="row"><div><span><b>C</b></span></div></li>
                </ul>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let list = find_slot_by_id(&dom, "list");
        let r4 = dom.alloc_slot(
            NodeKind::Element {
                tag: "li".to_owned(),
            },
            vec![("class".to_owned(), "row".to_owned())],
        );
        dom.append_child(list, r4);

        let (full, self_roots, child_list_roots) = dom.take_script_style_dirty_detailed();
        let mut damage = Vec::new();
        let outcome = recompute_styles_incremental_with_damage_detailed(
            &dom,
            &mut styles,
            &self_roots,
            &child_list_roots,
            full,
            &env,
            &[],
            &state,
            &[],
            &mut damage,
            None,
        );
        assert!(!outcome.full_restyle);
        // Appending r4 under `.row + .row` only restyles r4; r1..r3 are untouched.
        assert_eq!(outcome.restyled_elements, 1, "outcome={outcome:?}");
        assert_eq!(styles.get(&r4).and_then(|s| s.color), rgb(0x22, 0x22, 0x22));
    }

    #[test]
    fn incremental_restyle_updates_last_child_without_restyling_unchanged_descendants() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                li { color: #111111; }
                li:last-child { color: #cc0000; }
            </style></head><body>
                <ul id="list">
                    <li id="r1"><div><span>1</span></div></li>
                    <li id="r2"><div><span>2</span></div></li>
                    <li id="r3"><div><span>3</span></div></li>
                </ul>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let list = find_slot_by_id(&dom, "list");
        let r3 = find_slot_by_id(&dom, "r3");
        assert_eq!(styles.get(&r3).and_then(|s| s.color), rgb(0xcc, 0x00, 0x00));

        let r4 = dom.alloc_slot(
            NodeKind::Element {
                tag: "li".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(list, r4);

        let (full, self_roots, child_list_roots) = dom.take_script_style_dirty_detailed();
        let mut damage = Vec::new();
        let outcome = recompute_styles_incremental_with_damage_detailed(
            &dom,
            &mut styles,
            &self_roots,
            &child_list_roots,
            full,
            &env,
            &[],
            &state,
            &[],
            &mut damage,
            None,
        );
        assert!(!outcome.full_restyle);
        // r3 changed color so it descends into div/span (3); r4 is 1 => 4 total; r1 and r2 are skipped.
        assert_eq!(outcome.restyled_elements, 4, "outcome={outcome:?}");
        assert_eq!(styles.get(&r3).and_then(|s| s.color), rgb(0x11, 0x11, 0x11));
        assert_eq!(styles.get(&r4).and_then(|s| s.color), rgb(0xcc, 0x00, 0x00));
    }

    #[test]
    fn incremental_restyle_empty_pseudo_does_not_restyle_existing_children() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                ul:empty { background-color: #eeeeee; }
                li { color: #111111; }
            </style></head><body>
                <ul id="list">
                    <li id="r1"><div><span>1</span></div></li>
                    <li id="r2"><div><span>2</span></div></li>
                </ul>
            </body></html>"#,
        );
        let env = MediaEnv::default();
        let state = InteractionState::default();
        let mut styles = compute_styles_with_state_and_extra(&dom, &env, &[], &state, &[], None);
        dom.clear_style_dirty();

        let list = find_slot_by_id(&dom, "list");
        let r3 = dom.alloc_slot(
            NodeKind::Element {
                tag: "li".to_owned(),
            },
            Vec::new(),
        );
        dom.append_child(list, r3);

        let (full, self_roots, child_list_roots) = dom.take_script_style_dirty_detailed();
        let mut damage = Vec::new();
        let outcome = recompute_styles_incremental_with_damage_detailed(
            &dom,
            &mut styles,
            &self_roots,
            &child_list_roots,
            full,
            &env,
            &[],
            &state,
            &[],
            &mut damage,
            None,
        );
        assert!(!outcome.full_restyle);
        // Only #list (for :empty) and #r3 (new) are restyled; #r1 and #r2 are skipped completely.
        assert_eq!(outcome.restyled_elements, 2, "outcome={outcome:?}");
        assert_eq!(styles.get(&r3).and_then(|s| s.color), rgb(0x11, 0x11, 0x11));
    }
}
