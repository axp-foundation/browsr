//! UA defaults, selector matching, specificity sorting, and inheritance cascade.

use std::cmp::Reverse;
use std::sync::Arc;

use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

use super::anim_eval::{
    FullCascadeGuard, apply_active_keyframes, apply_css_transitions_with_starting,
};
use super::at_rules::MediaEnv;
use super::at_rules_ext::{
    ContainerSize, eval_container_query_full, matching_scope_roots_with_distance,
    selector_uses_scope,
};
use super::bloom::AncestorBloomFilter;
use super::cascade_decl::{apply_inherited_fallbacks, has_list_ancestor, partition_inline_decls};
use super::cascade_pseudo::{apply_cosmetic_rules, filter_reverted_rules, insert_pseudo_boxes};
pub(super) use super::container_style::compute_container_size;
use super::container_style::{LayerKey, StyleQueryMetrics, apply_two_pass_layered_decls};
use super::custom_props::{CustomPropScope, collect_custom_props};
use super::intern::ElementAtomCache;
use super::intern_match::{HasMatchCache, selector_matches_slot_indexed};
use super::keyframes::{KeyframeMap, animation_elapsed_ms};
use super::parser::parse_declaration_list;
use super::presentational::apply_presentational_attributes;
use super::property_registry::PropertyRegistry;
use super::rule_index::{RuleScratch, RuleSet, get_or_compile_ruleset};
use super::style_map::{StyleInterner, StyleMap};
use super::types::{
    ComputedStyle, Declaration, Display, InheritedFlags, InteractionState, StyleRule,
};
use super::ua_defaults::ua_default_style_in_dom;
use crate::layout::Viewport;

pub(super) struct CascadeContext<'a> {
    pub(super) rules: &'a [StyleRule],
    pub(super) rule_set: &'a RuleSet,
    pub(super) properties: &'a PropertyRegistry,
    pub(super) keyframes: &'a KeyframeMap,
    pub(super) state: &'a InteractionState,
    pub(super) env: &'a MediaEnv,
}

#[derive(Default)]
pub(super) struct CascadeScratch {
    pub(super) rule_scratch: RuleScratch,
    pub(super) atom_cache: ElementAtomCache,
    has_cache: HasMatchCache,
    ancestor_bloom: AncestorBloomFilter,
    pub(super) matched_rules: Vec<(usize, usize)>,
    normal_sheet: Vec<(NormalSortKey, usize, usize)>,
    important_sheet: Vec<(ImportantSortKey, usize, usize)>,
    normal_inline_idx: Vec<usize>,
    important_inline_idx: Vec<usize>,
    root_line_height: Option<f32>,
}

/// Compute cascaded styles for every live node in `dom` using default media values.
#[must_use]
pub fn compute_styles(dom: &SlabDom) -> StyleMap {
    compute_styles_with_media(dom, &MediaEnv::default())
}

/// Compute cascaded styles for every live node in `dom` against `env`.
#[must_use]
pub fn compute_styles_with_media(dom: &SlabDom, env: &MediaEnv) -> StyleMap {
    compute_styles_with_cosmetic(dom, env, &[])
}

/// Compute cascaded styles for every live node in `dom` against `env`, parsing
/// `extra_css` stylesheets after in-document `<style>` elements without cloning `dom`.
#[cfg(test)]
#[must_use]
pub fn compute_styles_with_media_and_extra(
    dom: &SlabDom,
    env: &MediaEnv,
    extra_css: &[&str],
) -> StyleMap {
    compute_styles_with_state_and_extra(dom, env, &[], &InteractionState::default(), extra_css)
}

/// Compute cascaded styles for every live node in `dom` against `env`, applying
/// author-unmodifiable cosmetic hiding selectors (`display: none !important`).
#[must_use]
pub fn compute_styles_with_cosmetic(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
) -> StyleMap {
    compute_styles_with_state(dom, env, cosmetic_selectors, &InteractionState::default())
}

/// Compute cascaded styles for every live node in `dom` against `env`, cosmetic selectors,
/// and live `:hover`/`:focus`/`:active` `state`.
#[must_use]
pub fn compute_styles_with_state(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
) -> StyleMap {
    compute_styles_with_state_and_extra(dom, env, cosmetic_selectors, state, &[])
}

pub(super) fn compute_styles_with_state_and_extra(
    dom: &SlabDom,
    env: &MediaEnv,
    cosmetic_selectors: &[String],
    state: &InteractionState,
    extra_css: &[&str],
) -> StyleMap {
    let compiled = get_or_compile_ruleset(dom, env, extra_css);
    let keyframes = &compiled.keyframes;
    let cctx = CascadeContext {
        rules: &compiled.rules,
        rule_set: &compiled.rule_set,
        properties: &compiled.properties,
        keyframes,
        state,
        env,
    };
    let mut styles = StyleInterner::with_capacity(dom.len());
    let root_style = ComputedStyle::default();
    let mut containers: Vec<ContainerSize> = Vec::new();
    let mut scratch = CascadeScratch::default();
    scratch.rule_scratch.ensure_len(compiled.rules.len());
    scratch.ancestor_bloom.activate();
    let _full_cascade = FullCascadeGuard::enter();
    walk_cascade(
        dom,
        dom.document_slot(),
        &root_style,
        &root_style,
        None,
        &cctx,
        keyframes,
        &mut containers,
        &mut scratch,
        &mut styles,
        0,
    );

    if !cosmetic_selectors.is_empty() {
        apply_cosmetic_rules(dom, cosmetic_selectors, &mut styles);
    }
    styles.into_map()
}

fn viewport_from_env(env: &MediaEnv) -> Viewport {
    Viewport {
        width: env.viewport_width,
        height: env.viewport_height,
        scroll_x: 0.0,
        scroll_y: 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn walk_cascade(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    parent_after: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    keyframes: &KeyframeMap,
    containers: &mut Vec<ContainerSize>,
    scratch: &mut CascadeScratch,
    out: &mut StyleInterner,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };

    let (style, after_change, own_props) = match &slot.kind {
        NodeKind::Document => (ComputedStyle::default(), ComputedStyle::default(), None),
        NodeKind::ShadowRoot(_) => (
            shadow_root_style(parent_style),
            shadow_root_style(parent_after),
            None,
        ),
        NodeKind::Comment(_) | NodeKind::ProcessingInstruction { .. } => return,
        NodeKind::Element { tag } if tag.starts_with('#') => return,
        NodeKind::Text(_) | NodeKind::CDataSection(_) => {
            out.insert(slot_idx, text_child_style(parent_style));
            return;
        }
        NodeKind::Element { tag } => {
            let (mut s, ac, p) = resolve_element_style_with_after_change(
                dom,
                slot,
                tag,
                parent_style,
                parent_after,
                parent_props,
                cctx,
                containers,
                scratch,
            );
            let props = p.as_deref().or(parent_props.map(Arc::as_ref));
            apply_active_keyframes(
                &mut s,
                keyframes,
                props,
                animation_elapsed_ms(),
                viewport_from_env(cctx.env),
            );
            insert_pseudo_boxes(slot_idx, &mut s, props, cctx, containers, scratch, out);
            (s, ac, p)
        }
    };

    let open_shadow = slot.shadow_root.filter(|&sr_slot| {
        dom.get(sr_slot)
            .is_some_and(|sr| matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open)))
    });
    if slot.children.is_empty() && open_shadow.is_none() {
        out.insert(slot_idx, style);
        return;
    }

    let pushed_container = if style.container_type.is_some() {
        containers.insert(0, compute_container_size(&style, cctx.env, containers));
        true
    } else {
        false
    };

    let child_parent = style.clone();
    out.insert(slot_idx, style);
    let child_props = own_props.as_ref().or(parent_props);
    let next_depth = depth.saturating_add(1);

    let bloom_mark =
        if !cctx.rules.is_empty() && slot.is_real_element() && !slot.children.is_empty() {
            let (el_tag, el_id, el_classes) = scratch.atom_cache.get_cached_atoms(slot_idx);
            Some(scratch.ancestor_bloom.push_atoms(el_tag, el_id, el_classes))
        } else {
            None
        };
    for &child in &slot.children {
        walk_cascade(
            dom,
            child,
            &child_parent,
            &after_change,
            child_props,
            cctx,
            keyframes,
            containers,
            scratch,
            out,
            next_depth,
        );
    }
    if let Some(mark) = bloom_mark {
        scratch.ancestor_bloom.pop_to(mark);
    }
    if slot.is_real_element()
        && let Some(sr_slot) = open_shadow
    {
        walk_cascade(
            dom,
            sr_slot,
            &child_parent,
            &after_change,
            child_props,
            cctx,
            keyframes,
            containers,
            scratch,
            out,
            next_depth,
        );
    }

    if pushed_container {
        let _ = containers.remove(0);
    }
}

/// Style of a shadow root. It has no box of its own and passes on what its host inherits.
pub(super) fn shadow_root_style(host_style: &ComputedStyle) -> ComputedStyle {
    ComputedStyle {
        display: Display::Block,
        text_overflow_ellipsis: false,
        ..text_child_style(host_style)
    }
}

pub(super) fn text_child_style(parent_style: &ComputedStyle) -> ComputedStyle {
    ComputedStyle {
        display: Display::Inline,
        visibility: parent_style.visibility,
        pointer_events_none: parent_style.pointer_events_none,
        text_overflow_ellipsis: parent_style.text_overflow_ellipsis,
        webkit_text_security: parent_style.webkit_text_security,
        color: parent_style.color,
        font_size: parent_style.font_size,
        root_font_size: parent_style.root_font_size,
        font_family: parent_style.font_family.clone(),
        font_weight: parent_style.font_weight,
        font_italic: parent_style.font_italic,
        font_stretch: parent_style.font_stretch,
        white_space: parent_style.white_space,
        direction: parent_style.direction,
        writing_mode: parent_style.writing_mode,
        text_transform: parent_style.text_transform,
        cursor: parent_style.cursor,
        rare: super::rare_style::inherit_rare_from_parent(&parent_style.rare),
        line_height: parent_style.line_height,
        text_align: parent_style.text_align,
        letter_spacing: parent_style.letter_spacing,
        word_spacing: parent_style.word_spacing,
        text_indent: parent_style.text_indent,
        text_shadows: parent_style.text_shadows.clone(),
        font_variant: parent_style.font_variant,
        font_feature_settings: parent_style.font_feature_settings.clone(),
        ..ComputedStyle::default()
    }
}

pub(super) type NormalSortKey = (u8, usize, (u32, u32, u32), Reverse<usize>, usize);
pub(super) type ImportantSortKey = (u8, usize, (u32, u32, u32), Reverse<usize>, usize);

pub(super) fn normal_sort_key(rule: &StyleRule, scope_proximity: usize) -> NormalSortKey {
    match rule.layer_rank {
        Some(rank) => (
            0,
            rank,
            rule.selector.specificity,
            Reverse(scope_proximity),
            rule.order,
        ),
        None => (
            1,
            0,
            rule.selector.specificity,
            Reverse(scope_proximity),
            rule.order,
        ),
    }
}

pub(super) fn important_sort_key(rule: &StyleRule, scope_proximity: usize) -> ImportantSortKey {
    match rule.layer_rank {
        None => (
            0,
            0,
            rule.selector.specificity,
            Reverse(scope_proximity),
            rule.order,
        ),
        Some(rank) => (
            1,
            usize::MAX.saturating_sub(rank),
            rule.selector.specificity,
            Reverse(scope_proximity),
            rule.order,
        ),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn resolve_element_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent_style: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
) -> (ComputedStyle, Option<Arc<CustomPropScope>>) {
    let (s, _, p) = resolve_element_style_with_after_change(
        dom,
        slot,
        tag,
        parent_style,
        parent_style,
        parent_props,
        cctx,
        containers,
        scratch,
    );
    (s, p)
}

#[allow(clippy::too_many_arguments)]
fn resolve_with_parent(
    ua_style: &ComputedStyle,
    direction_set: bool,
    parent: &ComputedStyle,
    decls: &[(LayerKey, &Declaration)],
    props: Option<&CustomPropScope>,
    containers: &[ContainerSize],
    env: &MediaEnv,
    is_root: bool,
) -> ComputedStyle {
    let mut out = ua_style.clone();
    let mut flags = InheritedFlags {
        direction_set,
        font_size_set: (ua_style.font_size - parent.font_size).abs() > f32::EPSILON,
        white_space_set: ua_style.white_space != parent.white_space,
        ..InheritedFlags::default()
    };
    apply_two_pass_layered_decls(
        &mut out, &mut flags, parent, ua_style, decls, props, containers, env, is_root,
    );
    apply_inherited_fallbacks(&mut out, flags, parent);
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_element_style_with_after_change(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent_style: &ComputedStyle,
    parent_after: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
) -> (ComputedStyle, ComputedStyle, Option<Arc<CustomPropScope>>) {
    let nested_list = matches!(tag, "ul" | "ol" | "menu" | "dir") && has_list_ancestor(dom, slot);
    let (mut style, direction_set) =
        ua_default_style_in_dom(dom, tag, slot, parent_style, nested_list);
    if let Some(outline) = super::user_state::default_outline(dom, slot, cctx.state) {
        style.outline = outline;
    }
    super::ua_dialog::apply_dialog_defaults(dom, slot, tag, parent_style, cctx.env, &mut style);
    style.rare = super::rare_style::inherit_rare_from_parent(&parent_style.rare);
    let ua_style = style.clone();
    let mut flags = InheritedFlags {
        direction_set,
        color_set: style.color.is_some(),
        text_align_set: matches!(tag, "center" | "th" | "caption" | "table" | "button"),
        line_height_set: matches!(tag, "input" | "button" | "select"),
        font_size_set: (style.font_size - parent_style.font_size).abs() > f32::EPSILON,
        white_space_set: style.white_space != parent_style.white_space,
        ..InheritedFlags::default()
    };
    // Presentational HTML attributes apply at lowest author priority (override UA, yield to author CSS).
    apply_presentational_attributes(dom, slot, tag, &mut style, &mut flags);

    collect_matching_rules(
        dom,
        slot,
        tag,
        parent_style,
        parent_props.map(Arc::as_ref),
        cctx,
        containers,
        scratch,
    );
    let has_starting = partition_rule_decls(cctx.rules, scratch, false);

    let inline_decls = slot
        .attr("style")
        .map(parse_declaration_list)
        .unwrap_or_default();
    scratch.normal_inline_idx.clear();
    scratch.important_inline_idx.clear();
    for (idx, decl) in inline_decls.iter().enumerate() {
        if decl.important {
            scratch.important_inline_idx.push(idx);
        } else {
            scratch.normal_inline_idx.push(idx);
        }
    }

    let parent_map = parent_props.map(Arc::as_ref);
    let own_props = resolve_element_custom_props(parent_props, cctx, &inline_decls, scratch);
    let effective_props = own_props.as_deref().or(parent_map);

    let (normal_inline, important_inline) = partition_inline_decls(&inline_decls);
    let ordered_decls =
        collect_ordered_decls(cctx.rules, scratch, &normal_inline, &important_inline);

    let is_root = dom
        .get(slot.parent)
        .is_some_and(|parent| matches!(parent.kind, NodeKind::Document));
    // `font-size` resolves against the parent. Relative lengths then use its result, and
    // flow-relative names use `direction`.
    apply_two_pass_layered_decls(
        &mut style,
        &mut flags,
        parent_style,
        &ua_style,
        &ordered_decls,
        effective_props,
        containers,
        cctx.env,
        is_root,
    );
    if is_root {
        scratch.root_line_height = Some(
            style
                .line_height
                .resolve_px(style.font_size, style.font_size * 1.2),
        );
    }

    apply_inherited_fallbacks(&mut style, flags, parent_style);
    super::ua_dialog::lift_top_layer(dom, slot, &mut style);
    if style.display == Display::Inline && parent_style.text_overflow_ellipsis {
        style.text_overflow_ellipsis = true;
    }
    let after_change = apply_starting_and_animations(
        dom,
        slot,
        &mut style,
        flags,
        &ua_style,
        direction_set,
        parent_style,
        parent_after,
        has_starting,
        &ordered_decls,
        &normal_inline,
        &important_inline,
        effective_props,
        cctx,
        containers,
        scratch,
        is_root,
    );
    (style, after_change, own_props)
}

fn resolve_element_custom_props(
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    inline_decls: &[Declaration],
    scratch: &CascadeScratch,
) -> Option<Arc<CustomPropScope>> {
    collect_custom_props(
        parent_props,
        cctx.properties,
        scratch.normal_sheet.iter().filter_map(|(_, r, d)| {
            let rule = cctx.rules.get(*r)?;
            let decl = rule.declarations.get(*d)?;
            Some((decl, rule.layer_rank))
        }),
        scratch
            .normal_inline_idx
            .iter()
            .filter_map(|&i| inline_decls.get(i).map(|d| (d, None))),
        scratch.important_sheet.iter().filter_map(|(_, r, d)| {
            let rule = cctx.rules.get(*r)?;
            let decl = rule.declarations.get(*d)?;
            Some((decl, rule.layer_rank))
        }),
        scratch
            .important_inline_idx
            .iter()
            .filter_map(|&i| inline_decls.get(i).map(|d| (d, None))),
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_starting_and_animations(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &mut ComputedStyle,
    flags: InheritedFlags,
    ua_style: &ComputedStyle,
    direction_set: bool,
    parent_style: &ComputedStyle,
    parent_after: &ComputedStyle,
    has_starting: bool,
    ordered_decls: &[(LayerKey, &Declaration)],
    normal_inline: &[&Declaration],
    important_inline: &[&Declaration],
    effective_props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    is_root: bool,
) -> ComputedStyle {
    let want_starting =
        has_starting && style.display != Display::None && !style.transitions.is_empty();
    let after_change = if want_starting || parent_after.color != parent_style.color {
        resolve_with_parent(
            ua_style,
            direction_set,
            parent_after,
            ordered_decls,
            effective_props,
            containers,
            cctx.env,
            is_root,
        )
    } else {
        style.clone()
    };
    let starting = want_starting.then(|| {
        let _ = partition_rule_decls(cctx.rules, scratch, true);
        let start_decls =
            collect_ordered_decls(cctx.rules, scratch, normal_inline, important_inline);
        resolve_with_parent(
            ua_style,
            direction_set,
            parent_after,
            &start_decls,
            effective_props,
            containers,
            cctx.env,
            is_root,
        )
    });
    apply_css_transitions_with_starting(dom, slot, style, flags, starting.as_ref());
    if style.animation.as_deref().is_some_and(|a| a.name.is_some())
        && !super::anim_eval::in_full_cascade()
    {
        apply_active_keyframes(
            style,
            cctx.keyframes,
            effective_props,
            animation_elapsed_ms(),
            viewport_from_env(cctx.env),
        );
    }
    after_change
}

fn collect_ordered_decls<'a>(
    rules: &'a [StyleRule],
    scratch: &CascadeScratch,
    normal_inline: &[&'a Declaration],
    important_inline: &[&'a Declaration],
) -> Vec<(LayerKey, &'a Declaration)> {
    let sheet_decl =
        |rule: usize, decl: usize| rules.get(rule).and_then(|r| r.declarations.get(decl));
    const INLINE_NORMAL_GROUP: usize = usize::MAX - 1;
    const INLINE_IMPORTANT_GROUP: usize = usize::MAX;
    let raw_ordered: Vec<(usize, LayerKey, &'a Declaration)> = scratch
        .normal_sheet
        .iter()
        .filter_map(|&(k, r, d)| sheet_decl(r, d).map(|decl| (r, (0, k.0, k.1), decl)))
        .chain(
            normal_inline
                .iter()
                .map(|&d| (INLINE_NORMAL_GROUP, (0, 1, 0), d)),
        )
        .chain(
            scratch
                .important_sheet
                .iter()
                .filter_map(|&(k, r, d)| sheet_decl(r, d).map(|decl| (r, (1, k.0, k.1), decl))),
        )
        .chain(
            important_inline
                .iter()
                .map(|&d| (INLINE_IMPORTANT_GROUP, (1, 0, 0), d)),
        )
        .filter(|(_, _, decl)| !decl.property.starts_with("--"))
        .collect();
    filter_reverted_rules(&raw_ordered)
}

#[allow(clippy::too_many_arguments)]
fn collect_matching_rules(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent_style: &ComputedStyle,
    parent_props: Option<&CustomPropScope>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
) {
    scratch.matched_rules.clear();
    if cctx.rules.is_empty() {
        return;
    }
    let root_fs = parent_style.root_font_size;
    let fs = parent_style.font_size;
    let style_metrics = StyleQueryMetrics {
        font_size: fs,
        root_font_size: root_fs,
        line_height: parent_style.line_height.resolve_px(fs, fs * 1.2),
        root_line_height: scratch.root_line_height.unwrap_or(root_fs * 1.2),
    };
    let (el_tag, el_id, el_classes) =
        scratch
            .atom_cache
            .intern_slot(slot, tag, &cctx.rule_set.interner);
    let candidates = cctx.rule_set.collect_candidates_by_atoms(
        el_tag,
        el_id,
        el_classes,
        &mut scratch.rule_scratch,
    );
    let slot_idx = slot.slot_index;
    for &rule_idx in candidates {
        let Some(compiled_sel) = cctx.rule_set.compiled.get(rule_idx) else {
            continue;
        };
        if compiled_sel.subject.never_match {
            continue;
        }
        if let Some(bloom) = cctx.rule_set.ancestor_blooms.get(rule_idx)
            && !scratch.ancestor_bloom.might_contain(bloom)
        {
            continue;
        }
        let Some(rule) = cctx.rules.get(rule_idx) else {
            continue;
        };
        if let Some(ref cq) = rule.container_query
            && !eval_container_query_full(cq, containers, Some(style_metrics), parent_props)
        {
            continue;
        }
        let mut scope_proximity = usize::MAX;
        if let Some(ref scope) = rule.scope {
            let uses_scope = selector_uses_scope(&rule.selector);
            let roots = matching_scope_roots_with_distance(dom, slot_idx, scope, uses_scope);
            let Some(&(_, nearest_dist)) = roots.first() else {
                continue;
            };
            if uses_scope {
                let list = super::selector::SelectorList {
                    selectors: vec![(*rule.selector).clone()],
                };
                if let Some((_, dist)) = roots.into_iter().find(|&(root_slot, _)| {
                    super::selector_match::selector_list_matches_with_scope(
                        dom,
                        slot_idx,
                        &list,
                        Some(root_slot),
                    )
                }) {
                    scratch.matched_rules.push((rule_idx, dist));
                }
                continue;
            }
            scope_proximity = nearest_dist;
        }
        if selector_matches_slot_indexed(
            dom,
            slot_idx,
            compiled_sel,
            &cctx.rule_set.interner,
            &mut scratch.atom_cache,
            cctx.state,
            Some(&mut scratch.has_cache),
        ) {
            scratch.matched_rules.push((rule_idx, scope_proximity));
        }
    }
}

fn partition_rule_decls(
    rules: &[StyleRule],
    scratch: &mut CascadeScratch,
    include_starting: bool,
) -> bool {
    scratch.normal_sheet.clear();
    scratch.important_sheet.clear();
    let mut has_starting = false;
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
        let n_key = normal_sort_key(rule, scope_proximity);
        let i_key = important_sort_key(rule, scope_proximity);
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
    has_starting
}

#[cfg(test)]
mod tests {
    use super::super::types::Length;
    use crate::dom::parse_html_chunked;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element with id={id}");
    }

    fn first_text_child(dom: &SlabDom, parent_slot: u32) -> u32 {
        let slot = dom.get(parent_slot).expect("parent slot");
        for &child in &slot.children {
            if let Some(child_slot) = dom.get(child)
                && matches!(child_slot.kind, NodeKind::Text(_))
            {
                return child;
            }
        }
        panic!("missing text child under slot {parent_slot}");
    }

    fn style_at(styles: &StyleMap, slot: u32) -> &ComputedStyle {
        styles.get(&slot).expect("style for slot")
    }

    #[test]
    fn starting_style_cascades_and_triggers_transitions_from_after_change_parent() {
        let html = r#"<!DOCTYPE html>
            <style>
              .ct { transition: color 100s steps(2, start); }
              @starting-style { #t1 { color: red; } }
              #t1 { color: green; }
              @starting-style { div#t2 { color: lime; } }
              #t2 { color: green; }
              #t5 { color: green; }
              @starting-style { #t5 { color: black; } }
              #t5 > div { color: lime; }
              @starting-style { #t5 > div { color: inherit; } }
            </style>
            <div id="t1" class="ct"></div>
            <div id="t2" class="ct"></div>
            <div id="t5" class="ct"><div id="t5c" class="ct"></div></div>
        "#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let rgb = |r, g, b| Some(super::super::types::Color { r, g, b, a: 255 });
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "t1")).color,
            rgb(0, 128, 0)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "t2")).color,
            rgb(0, 192, 0)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "t5")).color,
            rgb(0, 64, 0)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "t5c")).color,
            rgb(0, 192, 0)
        );
    }

    #[test]
    fn stylesheet_and_inline_font_styles_cascade_and_inherit() {
        let html = r#"<!doctype html><html><head><style>
            .promo { font-family: 'Liberation Sans', sans-serif; font-weight: 700; font-style: italic; }
            .plain { font-weight: normal; font-style: normal; }
        </style></head><body>
            <div id="default">Plain</div>
            <div id="promo" class="promo"><span id="promo-child">Inherited</span></div>
            <div id="parent-inline" style="font-family: DejaVu Sans, serif; font-weight: bolder;">
                <span id="child-inline">From parent</span>
            </div>
            <strong id="ua-strong">Bold</strong>
            <em id="ua-em">Italic</em>
            <h2 id="ua-h2">Heading</h2>
            <cite id="ua-cite">Citation</cite>
            <strong id="override-strong" class="plain">Normal strong</strong>
            <em id="override-em" style="font-style: normal; font-weight: 600;">Normal em</em>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        let default_style = style_at(&styles, find_slot_by_id(&dom, "default"));
        assert_eq!(default_style.font_family, None);
        assert_eq!(default_style.font_weight, 400);
        assert!(!default_style.font_italic);

        let promo_child = find_slot_by_id(&dom, "promo-child");
        let promo_text = first_text_child(&dom, promo_child);
        for slot in [find_slot_by_id(&dom, "promo"), promo_child, promo_text] {
            let st = style_at(&styles, slot);
            assert_eq!(
                st.font_family.as_deref(),
                Some("Liberation Sans, sans-serif")
            );
            assert_eq!(st.font_weight, 700);
            assert!(st.font_italic);
        }

        let child_inline = style_at(&styles, find_slot_by_id(&dom, "child-inline"));
        assert_eq!(
            child_inline.font_family.as_deref(),
            Some("DejaVu Sans, serif")
        );
        assert_eq!(child_inline.font_weight, 700);
        assert!(!child_inline.font_italic);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-strong")).font_weight,
            700
        );
        assert!(!style_at(&styles, find_slot_by_id(&dom, "ua-strong")).font_italic);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-h2")).font_weight,
            700
        );
        assert!(style_at(&styles, find_slot_by_id(&dom, "ua-em")).font_italic);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ua-em")).font_weight,
            400
        );
        assert!(style_at(&styles, find_slot_by_id(&dom, "ua-cite")).font_italic);

        let override_strong = style_at(&styles, find_slot_by_id(&dom, "override-strong"));
        assert_eq!(override_strong.font_weight, 400);

        let override_em = style_at(&styles, find_slot_by_id(&dom, "override-em"));
        assert!(!override_em.font_italic);
        assert_eq!(override_em.font_weight, 600);
    }

    #[test]
    fn font_family_fallback_list_preserves_and_normalizes_candidates() {
        let html = r#"<!doctype html><html><head><style>
            #multi { font-family: "Missing Font", 'Liberation Sans', DejaVu Sans , sans-serif; }
            #single { font-family: 'Noto Sans'; }
        </style></head><body>
            <div id="multi">Multi</div>
            <div id="single">Single</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "multi"))
                .font_family
                .as_deref(),
            Some("Missing Font, Liberation Sans, DejaVu Sans, sans-serif")
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "single"))
                .font_family
                .as_deref(),
            Some("Noto Sans")
        );
    }

    #[test]
    fn custom_properties_inherit_and_resolve_var_in_cascade() {
        let html = r#"<!doctype html><html><head><style>
            #parent { --fg: #112233; --pad: 12px; }
            #child { color: var(--fg); padding-left: var(--pad); padding-right: var(--missing, 8px); }
            #bad { color: red; color: var(--missing); }
        </style></head><body>
            <div id="parent"><span id="child">ok</span></div>
            <div id="bad">keep</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        let child = style_at(&styles, find_slot_by_id(&dom, "child"));
        assert_eq!(
            child.color,
            Some(super::super::types::Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 255
            })
        );
        assert_eq!(child.padding.left, 12.0);
        assert_eq!(child.padding.right, 8.0);

        let bad = style_at(&styles, find_slot_by_id(&dom, "bad"));
        // Per CSS Custom Properties §3, an unresolved `var()` makes the winning
        // declaration invalid at computed-value time (`unset`), rather than falling
        // back to the earlier `color: red` declaration.
        assert_eq!(bad.color, None);
    }

    #[test]
    fn media_queries_and_layer_precedence() {
        let html = r#"<!doctype html><html><head><style>
            @layer base, theme;
            @layer theme { #a { color: green; } #b { color: blue !important; } }
            @layer base { #a { color: red; } #b { color: orange !important; } #c { color: navy; } }
            #c { color: teal; }
            #d { color: black; }
            @media (max-width: 600px) and (prefers-color-scheme: dark) {
                #d { color: white; }
            }
            @media print, (min-width: 900px) {
                #e { display: none; }
            }
        </style></head><body>
            <div id="a"></div>
            <div id="b"></div>
            <div id="c"></div>
            <div id="d"></div>
            <div id="e"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);

        let dark_env = MediaEnv {
            viewport_width: 500.0,
            viewport_height: 800.0,
            color_scheme: super::super::at_rules::ColorScheme::Dark,
        };
        let dark_styles = compute_styles_with_media(&dom, &dark_env);
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "a")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            })
        );
        // Earlier layer !important beats later layer !important.
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "b")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 165,
                b: 0,
                a: 255
            })
        );
        // Unlayered normal beats layered normal.
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "c")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 128,
                b: 128,
                a: 255
            })
        );
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "d")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            })
        );
        assert_eq!(
            style_at(&dark_styles, find_slot_by_id(&dom, "e")).display,
            Display::Block
        );

        let wide_styles = compute_styles(&dom);
        assert_eq!(
            style_at(&wide_styles, find_slot_by_id(&dom, "d")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            })
        );
        assert_eq!(
            style_at(&wide_styles, find_slot_by_id(&dom, "e")).display,
            Display::None
        );
    }

    #[test]
    fn nesting_supports_container_scope_and_property_work_end_to_end() {
        let html = r#"<!doctype html><html><head><style>
            @property --brand {
                syntax: "<color>";
                inherits: false;
                initial-value: #00aa00;
            }
            @supports (display: grid) {
                .card {
                    color: var(--brand);
                    & .title { font-weight: 700; }
                }
            }
            @supports (display: masonry) {
                .card { color: red; }
            }
            @scope (.scoped) to (.hole) {
                p { color: blue; }
            }
            #box { container-type: inline-size; container-name: panel; width: 500px; }
            @container panel (min-width: 400px) {
                #box-child { color: orange; }
            }
            @container panel (max-width: 300px) {
                #box-child { color: red; }
            }
        </style></head><body>
            <div id="card" class="card"><span id="title" class="title">T</span></div>
            <div class="scoped">
                <p id="in-scope">in</p>
                <div class="hole"><p id="in-hole">out</p></div>
            </div>
            <div id="box"><div id="box-child">c</div></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "card")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0xaa,
                b: 0,
                a: 255
            })
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "title")).font_weight,
            700
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "in-scope")).color,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "in-hole")).color,
            None
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "box-child")).color,
            Some(super::super::types::Color {
                r: 255,
                g: 165,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn prenormalized_declaration_handles_var_references() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>
                :root { --accent: #112233; --pad: ENV(unknown-inset, 12px); }
                #t { color: var(--accent); padding-top: var(--pad); display: FLEX; }
            </style></head><body><div id="t"></div></body></html>"#,
        );
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(
            s.color,
            Some(super::super::types::Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 255
            })
        );
        assert_eq!(s.padding.top, 12.0);
        assert_eq!(s.display, Display::Flex);
    }

    #[test]
    fn prenormalized_declaration_handles_inline_styles() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><body><div id="t" style="DISPLAY: GRID; OVERFLOW: HIDDEN; padding-left: env(unknown-inset, 8px);"></div></body></html>"#,
        );
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(s.display, Display::Grid);
        assert!(s.clips_overflow());
        assert_eq!(s.padding.left, 8.0);
    }

    #[test]
    fn prenormalized_declaration_handles_js_style_mutations() {
        let mut dom =
            crate::dom::parse_html_chunked(r#"<html><body><div id="t"></div></body></html>"#);
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                "var el = document.getElementById('t'); el.style.display = 'flex'; el.style.color = '#00ff00';",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("eval js style mutation");
        let styles = compute_styles(&dom);
        let s = style_at(&styles, find_slot_by_id(&dom, "t"));
        assert_eq!(s.display, Display::Flex);
        assert_eq!(
            s.color,
            Some(super::super::types::Color {
                r: 0,
                g: 255,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn prenormalized_declaration_handles_stylesheet_add_edit_remove() {
        let mut dom = crate::dom::parse_html_chunked(
            r#"<html><head></head><body><div id="t"></div></body></html>"#,
        );
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                "var s = document.createElement('style'); s.id = 'dyn'; s.textContent = '#t { display: flex; }'; document.head.appendChild(s);",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("add stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Flex
        );

        realm
            .eval_script(
                &mut dom,
                "document.getElementById('dyn').textContent = '#t { display: grid; }';",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("edit stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Grid
        );

        realm
            .eval_script(
                &mut dom,
                "document.getElementById('dyn').remove();",
                crate::js::JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("remove stylesheet");
        assert_eq!(
            style_at(&compute_styles(&dom), find_slot_by_id(&dom, "t")).display,
            Display::Block
        );
    }

    #[test]
    fn direction_css_and_html_dir_attribute_inherit_and_override() {
        use crate::text_shaping::TextDirection;

        let dom = parse_html_chunked(
            "<div id='outer' dir='rtl'>\
                <span id='inh'>hello</span>\
                <span id='ltr' dir='ltr'>world</span>\
                <span id='auto' dir='auto'>auto</span>\
                <span id='css' style='direction: ltr'>css</span>\
             </div>\
             <div id='css_rtl' style='direction: rtl'><span id='css_child'>مرحبا</span></div>",
        );
        let styles = compute_styles(&dom);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "outer")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "inh")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(
                &styles,
                first_text_child(&dom, find_slot_by_id(&dom, "inh"))
            )
            .direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "ltr")).direction,
            Some(TextDirection::Ltr)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "auto")).direction,
            None
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css")).direction,
            Some(TextDirection::Ltr)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css_rtl")).direction,
            Some(TextDirection::Rtl)
        );
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "css_child")).direction,
            Some(TextDirection::Rtl)
        );
    }

    #[test]
    fn relative_units_resolve_against_the_right_font_size() {
        let dom = parse_html_chunked(
            "<style>html{font-size:10px} #a{width:2em;padding-left:1em;font-size:2em;\
             margin-left:1rem;height:clamp(1rem,50vw,30rem)} #b{font-size:50%;width:3em;\
             top:5;left:7px;left:bogus}</style><div id=a><div id=b></div></div>",
        );
        let styles = compute_styles(&dom);
        let a = style_at(&styles, find_slot_by_id(&dom, "a"));
        assert_eq!(a.font_size, 20.0);
        assert_eq!(a.width, Length::Px(40.0));
        assert_eq!(a.padding.left, 20.0);
        assert_eq!(a.margin.left, 10.0);
        assert_eq!(a.height, Length::Px(300.0));
        let b = style_at(&styles, find_slot_by_id(&dom, "b"));
        assert_eq!(b.font_size, 10.0);
        assert_eq!(b.width, Length::Px(30.0));
        assert_eq!(b.top, Length::Auto, "a plain number is not a length");
        assert_eq!(
            b.left,
            Length::Px(7.0),
            "an invalid value keeps the earlier one"
        );
    }

    #[test]
    fn shadow_content_inherits_from_the_host() {
        let dom = parse_html_chunked(
            "<style>#h{color:rgb(1,2,3);font-size:30px}</style><div id=h>\
             <template shadowrootmode=open><p id=p>x</p></template></div>",
        );
        let styles = compute_styles(&dom);
        let p = style_at(&styles, find_slot_by_id(&dom, "p"));
        assert_eq!(p.font_size, 30.0);
        assert_eq!(p.color.map(|c| (c.r, c.g, c.b)), Some((1, 2, 3)));
    }

    #[test]
    fn keyframes_forwards_animation_updates_visibility_and_opacity() {
        let html = r#"<!doctype html><html><head><style>
            #banner {
                opacity: 0;
                visibility: hidden;
                animation: 1s linear forwards 0.5s _ngcontent-abc_fadeIn;
            }
            @keyframes _ngcontent-abc_fadeIn {
                100% {
                    opacity: 100%;
                    visibility: visible;
                }
            }
        </style></head><body><div id="banner"><span id="label">Cookie notice</span></div></body></html>"#;
        let dom = parse_html_chunked(html);

        crate::css::keyframes::set_animation_elapsed_ms(Some(400.0));
        let pre_delay = compute_styles(&dom);
        let banner_slot = find_slot_by_id(&dom, "banner");
        let label_slot = find_slot_by_id(&dom, "label");
        assert_eq!(
            style_at(&pre_delay, banner_slot).visibility,
            crate::css::Visibility::Hidden
        );
        assert!((style_at(&pre_delay, banner_slot).opacity - 0.0).abs() <= f32::EPSILON);

        crate::css::keyframes::set_animation_elapsed_ms(Some(1000.0));
        let mid = compute_styles(&dom);
        assert_eq!(
            style_at(&mid, banner_slot).visibility,
            crate::css::Visibility::Visible
        );
        assert!((style_at(&mid, banner_slot).opacity - 0.5).abs() <= 1e-4);

        crate::css::keyframes::set_animation_elapsed_ms(None);
        let settled = compute_styles(&dom);
        assert_eq!(
            style_at(&settled, banner_slot).visibility,
            crate::css::Visibility::Visible
        );
        assert!((style_at(&settled, banner_slot).opacity - 1.0).abs() <= f32::EPSILON);
        assert_eq!(
            style_at(&settled, label_slot).visibility,
            crate::css::Visibility::Visible
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn w25_scope_eval_and_nesting_repro() {
        let html = r#"<!doctype html><html><head><style>
            :where(main *) { background-color: black; }
        </style></head><body><main id="main">
            <style>@scope (.a) { .a { background-color: green; } }</style>
            <div id="t2a" class="a"><span id="t2s">not green</span></div>
        </main></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        assert_eq!(
            style_at(&styles, find_slot_by_id(&dom, "t2a")).background,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            }),
            "t2a must NOT match @scope (.a) {{ .a }}"
        );

        let html3 = r#"<!doctype html><html><head><style>
            :where(main *) { background-color: black; }
        </style></head><body><main id="main">
            <style>@scope (.a) { :scope { background-color: green; } }</style>
            <div id="t3a" class="a"><span id="t3s">not green</span></div>
        </main></body></html>"#;
        let dom3 = parse_html_chunked(html3);
        let styles3 = compute_styles(&dom3);
        assert_eq!(
            style_at(&styles3, find_slot_by_id(&dom3, "t3a")).background,
            Some(super::super::types::Color {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            }),
            "t3a must match :scope"
        );
        assert_eq!(
            style_at(&styles3, find_slot_by_id(&dom3, "t3s")).background,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            }),
            "t3s must NOT match :scope"
        );

        let html_n1 = r#"<!doctype html><html><body><main id="main">
            <style>
                @scope (.a) to (& > .b) { :scope { z-index: 1; } }
                @scope (.a) to (.b&) { :scope { z-index: 42; } }
            </style>
            <div id="na" class="a b"><div id="nb" class="b"><div id="below"></div></div></div>
        </main></body></html>"#;
        let dom_n1 = parse_html_chunked(html_n1);
        let styles_n1 = compute_styles(&dom_n1);
        assert_eq!(
            style_at(&styles_n1, find_slot_by_id(&dom_n1, "na")).z_index,
            Some(1)
        );
        assert_eq!(
            style_at(&styles_n1, find_slot_by_id(&dom_n1, "nb")).z_index,
            None
        );

        let html_s = r#"<!doctype html><html><head><style>
            :where(main *) { background-color: black; }
        </style></head><body><main id="main">
            <style>@scope (.a) { span { background-color: green; } }</style>
            <style>@scope (.a) { .a { background-color: green; } }</style>
            <div id="sa" class="a"><span id="ss">not green</span></div>
        </main></body></html>"#;
        let dom_s = parse_html_chunked(html_s);
        let styles_s = compute_styles(&dom_s);
        assert_eq!(
            style_at(&styles_s, find_slot_by_id(&dom_s, "sa")).background,
            Some(super::super::types::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255
            }),
            "sa with stacked scope styles"
        );

        let js_html = r#"<!doctype html><html><head><style>
            :where(main *) { background-color: black; }
        </style></head><body>
            <main id="main"></main>
            <div id="out"></div>
            <template id="t1">
                <style>@scope (.a) { span { background-color: green; } }</style>
                <div class="a"><span>green</span></div>
                <div class="b"><span>not green</span></div>
                <span>not green</span>
            </template>
            <template id="t2">
                <style>@scope (.a) { .a { background-color: green; } }</style>
                <div class="a"><span>not green</span></div>
            </template>
            <template id="t3">
                <style>@scope (.a) { :scope { background-color: green; } }</style>
                <div class="a"><span>not green</span></div>
            </template>
        </body></html>"#;
        let mut js_dom = parse_html_chunked(js_html);
        let mut realm = crate::js::FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut js_dom,
                r#"
                var main = document.getElementById('main');
                var results = [];
                main.append(document.getElementById('t2').content.cloneNode(true));
                results.push('t2_ONLY_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
                results.push('t2_ONLY_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
                main.replaceChildren();
                main.append(document.getElementById('t1').content.cloneNode(true));
                results.push('t1_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
                results.push('t1_bs=' + getComputedStyle(main.querySelector('.b > span')).backgroundColor);
                main.replaceChildren();
                main.append(document.getElementById('t2').content.cloneNode(true));
                results.push('t2_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
                results.push('t2_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
                main.replaceChildren();
                main.append(document.getElementById('t3').content.cloneNode(true));
                results.push('t3_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
                results.push('t3_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
                document.getElementById('out').textContent = results.join('|');
                "#,
                crate::js::JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval scope repro");
        let out = js_dom.text_content(find_slot_by_id(&js_dom, "out"));
        assert_eq!(
            out,
            "t2_ONLY_a=rgb(0, 0, 0)|t2_ONLY_as=rgb(0, 0, 0)|t1_as=rgb(0, 128, 0)|t1_bs=rgb(0, 0, 0)|t2_a=rgb(0, 0, 0)|t2_as=rgb(0, 0, 0)|t3_a=rgb(0, 128, 0)|t3_as=rgb(0, 0, 0)"
        );
    }

    #[test]
    fn revert_layer_restores_logical_shorthands_with_variables() {
        let html = r#"<style>
            @layer base, override;
            @layer base {
                .pb { --p: 10px; padding-block: var(--p); }
                .pb2 { --p1: 10px; --p2: 20px; padding-block: var(--p1) var(--p2); }
                .mi { --m: 5px; margin-inline: var(--m); }
            }
            @layer override {
                .pb, .pb2, .mi { padding-block: revert-layer; margin-inline: revert-layer; }
            }
        </style>
        <div id="pb" class="pb"></div>
        <div id="pb2" class="pb2"></div>
        <div id="mi" class="mi"></div>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let pb = styles.get(&find_slot_by_id(&dom, "pb")).expect("pb");
        assert_eq!(pb.padding.top, 10.0);
        assert_eq!(pb.padding.bottom, 10.0);
        let pb2 = styles.get(&find_slot_by_id(&dom, "pb2")).expect("pb2");
        assert_eq!(pb2.padding.top, 10.0);
        assert_eq!(pb2.padding.bottom, 20.0);
        let mi = styles.get(&find_slot_by_id(&dom, "mi")).expect("mi");
        assert_eq!(mi.margin.left, 5.0);
        assert_eq!(mi.margin.right, 5.0);
    }
}
