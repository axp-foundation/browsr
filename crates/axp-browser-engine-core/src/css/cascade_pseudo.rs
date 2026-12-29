//! Cosmetic rule application and pseudo-element box style resolution for the CSS cascade.

use crate::dom::{NodeSlot, SlabDom};

use super::at_rules_ext::ContainerSize;
use super::cascade::{
    CascadeContext, CascadeScratch, important_sort_key, normal_sort_key, text_child_style,
    viewport_from_env,
};
use super::cascade_decl::{apply_container_filters, apply_inherited_fallbacks, resolves_first};
use super::cascade_resolve::is_set_important;
use super::container_style::{LayerKey, apply_layered_decls};
use super::custom_props::CustomPropScope;
use super::pseudo_props::{ContentValue, PseudoElementKind};
use super::selector::{SelectorList, parse_selector_list_strict, selector_list_matches};
use super::style_map::{StyleInterner, StyleMap};
use super::transition_pass::{
    KeyframeSource, StyleBefore, StyledBox, apply_animations, apply_css_transitions,
};
use super::types::{ComputedStyle, Declaration, Display, InheritedFlags};
use super::units::LengthContext;

pub(super) fn apply_cosmetic_rules(
    dom: &SlabDom,
    cosmetic_selectors: &[String],
    styles: &mut StyleInterner,
) {
    let parsed: Vec<_> = cosmetic_selectors
        .iter()
        .filter_map(|raw| parse_selector_list_strict(raw).ok())
        .collect();
    if parsed.is_empty() {
        return;
    }
    apply_cosmetic_walk(dom, dom.document_slot(), &parsed, styles, 0);
}

fn apply_cosmetic_walk(
    dom: &SlabDom,
    slot_idx: u32,
    parsed: &[SelectorList],
    styles: &mut StyleInterner,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };
    if slot.is_real_element()
        && parsed
            .iter()
            .any(|list| selector_list_matches(dom, slot_idx, list))
        && let Some(existing) = styles.get(slot_idx)
    {
        if existing.display != Display::None {
            let mut hidden = existing.clone();
            hidden.display = Display::None;
            styles.insert(slot_idx, hidden);
        }
        return;
    }
    for &child in &slot.children {
        apply_cosmetic_walk(dom, child, parsed, styles, depth.saturating_add(1));
    }
}

/// Resolve `::before` and `::after` of `slot` and keep the ones that generate a box.
///
/// `old` holds the styles from before this pass.
#[allow(clippy::too_many_arguments)]
pub(super) fn insert_pseudo_boxes(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &mut ComputedStyle,
    owner_after: &ComputedStyle,
    props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    old: Option<&StyleMap>,
    out: &mut StyleInterner,
) {
    let slot_idx = slot.slot_index;
    let resolve = |kind, style: &ComputedStyle| {
        let old = old.map(|map| match kind {
            PseudoElementKind::Before => map.pseudo_before(slot_idx),
            _ => map.pseudo_after(slot_idx),
        });
        let before = old.map_or(StyleBefore::Unknown, StyleBefore::of);
        resolve_pseudo_style(
            dom,
            slot,
            kind,
            style,
            owner_after,
            props,
            cctx,
            containers,
            scratch,
            before,
        )
    };
    if let Some(before) = resolve(PseudoElementKind::Before, style).filter(is_active_pseudo_box) {
        out.insert_pseudo_before(slot_idx, before);
    }
    if let Some(after) = resolve(PseudoElementKind::After, style) {
        style.after_ends_with_space = after.content.ends_with_collapsible_ws();
        if is_active_pseudo_box(&after) {
            out.insert_pseudo_after(slot_idx, after);
        }
    }
}

fn is_active_pseudo_box(style: &ComputedStyle) -> bool {
    !matches!(style.content, ContentValue::Normal | ContentValue::None)
        && style.display != Display::None
}

#[allow(clippy::too_many_arguments)]
fn resolve_pseudo_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    kind: PseudoElementKind,
    owner: &ComputedStyle,
    owner_after: &ComputedStyle,
    props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &CascadeScratch,
    before: StyleBefore<'_>,
) -> Option<ComputedStyle> {
    let (mut style, flags, has_starting) =
        resolve_pseudo_rules(kind, owner, props, cctx, containers, scratch, false)?;
    if owner.display != Display::None && is_active_pseudo_box(&style) {
        let starting = (has_starting && !style.transitions.is_empty()).then(|| {
            resolve_pseudo_rules(kind, owner_after, props, cctx, containers, scratch, true)
                .map(|(s, _, _)| s)
        });
        let styled = StyledBox {
            dom,
            slot,
            pseudo: Some(kind),
        };
        let starting = starting.flatten();
        apply_css_transitions(styled, &mut style, flags, starting.as_ref(), before);
        let source = KeyframeSource {
            keyframes: cctx.keyframes,
            props,
            viewport: viewport_from_env(cctx.env),
            parent: owner,
            ua: owner,
        };
        let is_important = |prop: &str| {
            let rules = scratch.matched_rules.iter();
            let rules = rules.filter_map(|&(r, _)| cctx.rules.get(r));
            let decls = rules
                .filter(|rule| rule.selector.pseudo_element == Some(kind))
                .flat_map(|rule| rule.declarations.iter());
            is_set_important(decls, prop)
        };
        apply_animations(styled, &mut style, source, &is_important);
    }
    Some(style)
}

fn resolve_pseudo_rules(
    kind: PseudoElementKind,
    owner: &ComputedStyle,
    props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &CascadeScratch,
    include_starting: bool,
) -> Option<(ComputedStyle, InheritedFlags, bool)> {
    let mut normal = Vec::new();
    let mut important = Vec::new();
    let mut has_starting = false;
    for &(rule_idx, scope_proximity) in &scratch.matched_rules {
        let Some(rule) = cctx.rules.get(rule_idx) else {
            continue;
        };
        if rule.selector.pseudo_element != Some(kind) {
            continue;
        }
        if rule.is_starting_style {
            has_starting = true;
            if !include_starting {
                continue;
            }
        }
        let n_key = normal_sort_key(rule, scope_proximity);
        let i_key = important_sort_key(rule, scope_proximity);
        for (decl_idx, decl) in rule.declarations.iter().enumerate() {
            if decl.important {
                important.push((i_key, rule_idx, decl_idx));
            } else {
                normal.push((n_key, rule_idx, decl_idx));
            }
        }
    }
    if normal.is_empty() && important.is_empty() {
        return None;
    }
    normal.sort_by_key(|(key, _, _)| *key);
    important.sort_by_key(|(key, _, _)| *key);
    let ordered: Vec<(LayerKey, &Declaration)> = normal
        .iter()
        .map(|&(k, r, d)| ((0, k.0, k.1), r, d))
        .chain(important.iter().map(|&(k, r, d)| ((1, k.0, k.1), r, d)))
        .filter_map(|(lk, r, d)| {
            cctx.rules
                .get(r)?
                .declarations
                .get(d)
                .map(|decl| (lk, decl))
        })
        .collect();
    let mut style = text_child_style(owner);
    let ua_style = style.clone();
    let mut flags = InheritedFlags {
        lengths: LengthContext {
            font_size: owner.font_size,
            root_font_size: owner.root_font_size,
            viewport_width: cctx.env.viewport_width,
            viewport_height: cctx.env.viewport_height,
        },
        ..InheritedFlags::default()
    };
    apply_layered_decls(
        &mut style,
        &mut flags,
        owner,
        &ua_style,
        &ordered,
        props,
        None,
        resolves_first,
    );
    flags.lengths.font_size = style.font_size;
    flags.lengths.root_font_size = style.root_font_size;
    if !flags.color_scheme_set {
        super::color_value::copy_computed_color_key(&mut style, Some(owner), "color-scheme", None);
    }
    apply_layered_decls(
        &mut style,
        &mut flags,
        owner,
        &ua_style,
        &ordered,
        props,
        None,
        |d| !resolves_first(d),
    );
    if let Some(container) = containers.first() {
        let decl_refs: Vec<&Declaration> = ordered.iter().map(|(_, d)| *d).collect();
        apply_container_filters(&mut style, &decl_refs, props, container, None);
    }
    apply_inherited_fallbacks(&mut style, flags, owner);
    Some((style, flags, has_starting))
}

/// Remove declarations from rules whose winning declaration for a property is `revert-rule`.
pub(super) fn filter_reverted_rules<'a>(
    ordered: &[(usize, LayerKey, &'a Declaration)],
) -> Vec<(LayerKey, &'a Declaration)> {
    if !ordered
        .iter()
        .any(|(_, _, decl)| decl.value.trim().eq_ignore_ascii_case("revert-rule"))
    {
        return ordered
            .iter()
            .map(|&(_, layer_key, decl)| (layer_key, decl))
            .collect();
    }
    let mut winning_per_rule_prop: super::style_map::FxHashMap<(usize, &str), bool> =
        super::style_map::FxHashMap::default();
    for &(group, _, decl) in ordered {
        let is_revert_rule = decl.value.trim().eq_ignore_ascii_case("revert-rule");
        winning_per_rule_prop.insert((group, decl.property.as_ref()), is_revert_rule);
    }
    ordered
        .iter()
        .filter_map(|&(group, layer_key, decl)| {
            (!winning_per_rule_prop
                .get(&(group, decl.property.as_ref()))
                .copied()
                .unwrap_or(false))
            .then_some((layer_key, decl))
        })
        .collect()
}

pub(super) type PseudoUpdateMap =
    super::style_map::FxHashMap<u32, (Option<ComputedStyle>, Option<ComputedStyle>)>;

#[allow(clippy::too_many_arguments)]
pub(super) fn refresh_slot_pseudos(
    dom: &crate::dom::SlabDom,
    cctx: &CascadeContext<'_>,
    pseudo_updates: &std::cell::RefCell<PseudoUpdateMap>,
    slot: &crate::dom::NodeSlot,
    style: &mut ComputedStyle,
    after_change: &ComputedStyle,
    props: Option<&CustomPropScope>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    out: &super::style_map::StyleMap,
    damage_slots: Option<&mut Vec<u32>>,
    box_tree_changed: &mut bool,
) {
    let slot_idx = slot.slot_index;
    if style.display == Display::None {
        super::transition_pass::mark_pseudo_styles_hidden(dom, slot);
    }
    let had = out.pseudo_before(slot_idx).is_some() || out.pseudo_after(slot_idx).is_some();
    let matched = scratch.matched_rules.iter().any(|&(r, _)| {
        cctx.rules
            .get(r)
            .is_some_and(|rule| rule.selector.pseudo_element.is_some())
    });
    if !had && !matched {
        return;
    }
    let mut tmp = StyleInterner::with_capacity(0);
    insert_pseudo_boxes(
        dom,
        slot,
        style,
        after_change,
        props,
        cctx,
        containers,
        scratch,
        Some(out),
        &mut tmp,
    );
    let tmp = tmp.into_map();
    let opt_eq = |a: Option<&ComputedStyle>, b: Option<&ComputedStyle>| match (a, b) {
        (Some(x), Some(y)) => super::style_eq::style_eq_bits(x, y),
        (None, None) => true,
        _ => false,
    };
    let (new_b, new_a) = (tmp.pseudo_before(slot_idx), tmp.pseudo_after(slot_idx));
    if !opt_eq(out.pseudo_before(slot_idx), new_b) || !opt_eq(out.pseudo_after(slot_idx), new_a) {
        *box_tree_changed = true;
        if let Some(dmg) = damage_slots {
            dmg.push(slot_idx);
        }
        pseudo_updates
            .borrow_mut()
            .insert(slot_idx, (new_b.cloned(), new_a.cloned()));
    }
}

pub(super) fn apply_pseudo_updates(
    dom: &crate::dom::SlabDom,
    styles: &mut super::style_map::StyleMap,
    updates: &PseudoUpdateMap,
) {
    let mut merged = StyleInterner::with_capacity(styles.len());
    for (slot, style) in styles.iter() {
        merged.insert(slot, style.clone());
    }
    for slot in 0..dom.len() as u32 {
        let (b, a) = match updates.get(&slot) {
            Some((b, a)) => (b.as_ref(), a.as_ref()),
            None => (styles.pseudo_before(slot), styles.pseudo_after(slot)),
        };
        if let Some(s) = b {
            merged.insert_pseudo_before(slot, s.clone());
        }
        if let Some(s) = a {
            merged.insert_pseudo_after(slot, s.clone());
        }
    }
    *styles = merged.into_map();
}

#[cfg(test)]
mod tests {
    use super::super::cascade::compute_styles;
    use super::super::types::Color;
    use crate::dom::parse_html_chunked;

    fn find_slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element with id={id}");
    }

    #[test]
    fn starting_style_rules_do_not_override_pseudo_element_base_style() {
        let html = r#"<!DOCTYPE html>
            <style>
              #target { display: none; }
              #target::before {
                content: " ";
                background-color: rgb(255, 255, 255);
              }
              @starting-style {
                #target::before {
                  background-color: rgb(255, 0, 0);
                }
              }
            </style>
            <div id="target"></div>
        "#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let slot = find_slot_by_id(&dom, "target");
        let before = styles.pseudo_before(slot).expect("before pseudo style");
        assert_eq!(
            before.background,
            Some(Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            })
        );
    }

    #[test]
    fn starting_style_transition_runs_on_pseudo_element_when_displayed() {
        let html = r#"<!DOCTYPE html>
            <style>
              #target::before {
                content: " ";
                background-color: rgb(255, 255, 255);
                transition: background-color 100s steps(2, start);
              }
              @starting-style {
                #target::before {
                  background-color: rgb(0, 0, 0);
                }
              }
            </style>
            <div id="target"></div>
        "#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let slot = find_slot_by_id(&dom, "target");
        let before = styles.pseudo_before(slot).expect("before pseudo style");
        let bg = before.background.expect("before background");
        assert!(
            bg.r > 0 && bg.r < 255,
            "expected interpolated gray from black to white, got {bg:?}"
        );
        let mut snaps = crate::css::running_animations(crate::css::animation_key(&dom));
        snaps.retain(|s| s.slot_index == slot);
        assert_eq!(snaps.len(), 1);
        assert_eq!(
            snaps[0].pseudo,
            Some(super::super::pseudo_props::PseudoElementKind::Before)
        );
    }
}
