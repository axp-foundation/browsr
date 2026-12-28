//! Cosmetic rule application and pseudo-element box style resolution for the CSS cascade.

use crate::dom::SlabDom;

use super::at_rules_ext::ContainerSize;
use super::cascade::{
    CascadeContext, CascadeScratch, important_sort_key, normal_sort_key, text_child_style,
};
use super::cascade_decl::{apply_container_filters, apply_inherited_fallbacks, resolves_first};
use super::container_style::{LayerKey, apply_layered_decls};
use super::custom_props::CustomPropScope;
use super::pseudo_props::{ContentValue, PseudoElementKind};
use super::selector::{SelectorList, parse_selector_list_strict, selector_list_matches};
use super::style_map::StyleInterner;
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

/// Resolve `::before` and `::after` of `slot_idx` and keep the ones that generate a box.
pub(super) fn insert_pseudo_boxes(
    slot_idx: u32,
    style: &mut ComputedStyle,
    props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    out: &mut StyleInterner,
) {
    let resolve = |kind, style: &ComputedStyle| {
        resolve_pseudo_style(kind, style, props, cctx, containers, scratch)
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

fn resolve_pseudo_style(
    kind: PseudoElementKind,
    owner: &ComputedStyle,
    props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &CascadeScratch,
) -> Option<ComputedStyle> {
    let mut normal = Vec::new();
    let mut important = Vec::new();
    for &(rule_idx, scope_proximity) in &scratch.matched_rules {
        let Some(rule) = cctx.rules.get(rule_idx) else {
            continue;
        };
        if rule.selector.pseudo_element != Some(kind) || rule.is_starting_style {
            continue;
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
        |d| !resolves_first(d),
    );
    if let Some(container) = containers.first() {
        let decl_refs: Vec<&Declaration> = ordered.iter().map(|(_, d)| *d).collect();
        apply_container_filters(&mut style, &decl_refs, props, container);
    }
    apply_inherited_fallbacks(&mut style, flags, owner);
    Some(style)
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
}
