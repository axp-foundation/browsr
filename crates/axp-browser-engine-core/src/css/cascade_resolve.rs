//! Per-element uncached style resolution, custom-property collection, and starting-style hooks.

use std::sync::Arc;

use crate::dom::{NodeSlot, SlabDom};

use super::at_rules::MediaEnv;
use super::at_rules_ext::ContainerSize;
use super::cascade::{CascadeContext, CascadeScratch, viewport_from_env};
use super::cascade_decl::{
    CascadeOrigins, apply_inherited_fallbacks, apply_with_vars, partition_inline_decls,
};
use super::cascade_pseudo::filter_reverted_rules;
use super::container_style::{LayerKey, apply_two_pass_layered_decls};
use super::custom_props::{CustomPropScope, collect_custom_props};
use super::parser::parse_declaration_list;
use super::presentational::apply_presentational_attributes;
use super::transition_pass::{
    KeyframeSource, StyleBefore, StyledBox, apply_animations, apply_css_transitions,
};
use super::types::{
    ComputedStyle, DeclFlags, Declaration, Display, InheritedFlags, Overflow, StyleRule,
};
use super::ua_defaults::{is_form_control, ua_default_style_in_dom};

fn init_element_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    nested_list: bool,
    parent_style: &ComputedStyle,
    cctx: &CascadeContext<'_>,
) -> (ComputedStyle, ComputedStyle, InheritedFlags, bool) {
    let (mut style, direction_set) =
        ua_default_style_in_dom(dom, tag, slot, parent_style, nested_list);
    if let Some(outline) = super::user_state::default_outline(dom, slot, cctx.state) {
        style.outline = outline;
    }
    super::ua_dialog::apply_dialog_defaults(dom, slot, tag, parent_style, cctx.env, &mut style);
    style.rare = super::rare_style::inherit_rare_from_parent(&parent_style.rare);
    let ua_style = style.clone();
    let is_control = is_form_control(tag);
    let mut flags = InheritedFlags {
        direction_set,
        color_set: style.color.is_some(),
        text_align_set: is_control || matches!(tag, "center" | "th" | "caption" | "table"),
        line_height_set: is_control,
        letter_spacing_set: is_control,
        word_spacing_set: is_control,
        text_transform_set: is_control,
        text_indent_set: is_control,
        font_size_set: (style.font_size - parent_style.font_size).abs() > f32::EPSILON,
        white_space_set: style.white_space != parent_style.white_space,
        ..InheritedFlags::default()
    };
    // Presentational HTML attributes apply at lowest author priority (override UA, yield to author CSS).
    apply_presentational_attributes(dom, slot, tag, &mut style, &mut flags);
    (style, ua_style, flags, direction_set)
}

fn collect_inline_decls(slot: &NodeSlot, scratch: &mut CascadeScratch) -> (Vec<Declaration>, bool) {
    let mut inline_decls = slot
        .attr("style")
        .map(parse_declaration_list)
        .unwrap_or_default();
    scratch.normal_inline_idx.clear();
    scratch.important_inline_idx.clear();
    let mut has_custom_inline = false;
    for (idx, decl) in inline_decls.iter_mut().enumerate() {
        decl.flags = decl.flags.with(DeclFlags::IS_INLINE);
        has_custom_inline |= decl.flags.has(DeclFlags::IS_CUSTOM);
        if decl.important {
            scratch.important_inline_idx.push(idx);
        } else {
            scratch.normal_inline_idx.push(idx);
        }
    }
    (inline_decls, has_custom_inline)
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
        &mut out, &mut flags, parent, ua_style, decls, props, containers, env, is_root, None,
    );
    apply_inherited_fallbacks(&mut out, flags, parent);
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_element_style_uncached(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    nested_list: bool,
    is_root: bool,
    parent_style: &ComputedStyle,
    parent_after: &ComputedStyle,
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    before: StyleBefore<'_>,
) -> (ComputedStyle, ComputedStyle, Option<Arc<CustomPropScope>>) {
    let (mut style, ua_style, mut flags, direction_set) =
        init_element_style(dom, slot, tag, nested_list, parent_style, cctx);
    let (has_starting, has_custom_sheet) =
        super::intern_match::partition_rule_decls(cctx.rules, scratch, false);
    let (inline_decls, has_custom_inline) = collect_inline_decls(slot, scratch);

    let own_props = resolve_element_custom_props(
        parent_props,
        cctx,
        &inline_decls,
        scratch,
        has_custom_sheet,
        has_custom_inline,
    );
    let effective_props_arc = own_props.as_ref().or(parent_props);
    let effective_props = effective_props_arc.map(Arc::as_ref);

    let (normal_inline, important_inline) = partition_inline_decls(&inline_decls);
    let ordered_decls =
        collect_ordered_decls(cctx.rules, scratch, &normal_inline, &important_inline);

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
        Some(&mut scratch.var_cache),
    );
    if is_root {
        scratch.root_line_height = Some(
            style
                .line_height
                .resolve_px(style.font_size, style.font_size * 1.2),
        );
    }

    apply_inherited_fallbacks(&mut style, flags, parent_style);
    let scrolls = |overflow| !matches!(overflow, Overflow::Visible | Overflow::Clip);
    if tag == "textarea" || scrolls(style.overflow_x) || scrolls(style.overflow_y) {
        // A box that scrolls on one axis scrolls on both, except on an axis with `clip`. A text
        // area always scrolls its text.
        for overflow in [&mut style.overflow_x, &mut style.overflow_y] {
            *overflow = match *overflow {
                Overflow::Visible => Overflow::Auto,
                Overflow::Clip if tag == "textarea" => Overflow::Hidden,
                other => other,
            };
        }
    }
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
        effective_props_arc,
        cctx,
        containers,
        scratch,
        is_root,
        before,
    );
    (style, after_change, own_props)
}

fn resolve_element_custom_props(
    parent_props: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    inline_decls: &[Declaration],
    scratch: &CascadeScratch,
    has_custom_sheet: bool,
    has_custom_inline: bool,
) -> Option<Arc<CustomPropScope>> {
    if !has_custom_sheet && !has_custom_inline && cctx.properties.is_empty() {
        return None;
    }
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
    effective_props_arc: Option<&Arc<CustomPropScope>>,
    cctx: &CascadeContext<'_>,
    containers: &[ContainerSize],
    scratch: &mut CascadeScratch,
    is_root: bool,
    before: StyleBefore<'_>,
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
        let _ = super::intern_match::partition_rule_decls(cctx.rules, scratch, true);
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
    let styled = StyledBox {
        dom,
        slot,
        pseudo: None,
    };
    apply_css_transitions(styled, style, flags, starting.as_ref(), before);
    let source = KeyframeSource {
        keyframes: cctx.keyframes,
        props: effective_props,
        viewport: viewport_from_env(cctx.env),
        parent: parent_style,
        ua: ua_style,
    };
    let is_important = |prop: &str| is_set_important(ordered_decls.iter().map(|(_, d)| *d), prop);
    if apply_animations(styled, style, source, &is_important) {
        resubstitute_animated_custom_props(
            style,
            flags,
            parent_style,
            ua_style,
            ordered_decls,
            effective_props_arc,
        );
    }
    after_change
}

/// Return `true` when an `!important` declaration of `decls` sets `prop`.
pub(super) fn is_set_important<'a>(
    mut decls: impl Iterator<Item = &'a Declaration>,
    prop: &str,
) -> bool {
    decls.any(|decl| {
        decl.important
            && prop
                .strip_prefix(decl.property.as_ref())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    })
}

fn resubstitute_animated_custom_props(
    style: &mut ComputedStyle,
    mut flags: InheritedFlags,
    parent_style: &ComputedStyle,
    ua_style: &ComputedStyle,
    ordered_decls: &[(LayerKey, &Declaration)],
    base_props: Option<&Arc<CustomPropScope>>,
) {
    let Some(map) = style.computed_colors.as_deref() else {
        return;
    };
    let mut delta = super::style_map::FxHashMap::<Arc<str>, Option<Arc<str>>>::default();
    for (k, v) in map.range("--".to_owned()..) {
        if !k.starts_with("--") {
            break;
        }
        if base_props.and_then(|p| p.get(k)) != Some(v.as_str()) {
            delta.insert(Arc::from(k.as_str()), Some(Arc::from(v.as_str())));
        }
    }
    if delta.is_empty() {
        return;
    }
    let anim_scope = CustomPropScope::new(base_props.cloned(), delta);
    let origins = CascadeOrigins {
        parent: parent_style,
        ua: ua_style,
        prev_layer: None,
    };
    let mut seen = super::style_map::FxHashMap::<&str, ()>::default();
    let mut winners = Vec::new();
    for &(_, decl) in ordered_decls.iter().rev() {
        if seen.insert(decl.property.as_ref(), ()).is_none() && decl.has_var {
            winners.push(decl);
        }
    }
    for decl in winners.into_iter().rev() {
        apply_with_vars(style, &mut flags, &origins, decl, Some(&anim_scope), None);
    }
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
