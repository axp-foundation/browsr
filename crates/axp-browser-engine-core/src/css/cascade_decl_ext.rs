//! Extended cascaded declaration helpers split out of `cascade_decl`.

use std::sync::Arc;

use crate::text_shaping::TextDirection;

use super::at_rules_ext::ContainerSize;
use super::cascade::VarResolveCache;
use super::cascade_decl::{
    CascadeOrigins, apply_cascaded_declaration_var, apply_cascaded_declaration_with_origins,
};
use super::color_value::{is_color4_property, is_inherited_color_property};
use super::custom_props::{CustomPropScope, resolve_var_references, resolve_var_template};
use super::expand::{WideKeyword, expand_shorthand, physical_name_for_mode, shorthand_longhands};
use super::types::{ComputedStyle, DeclFlags, Declaration, InheritedFlags, NO_LONGHAND};
use super::wide_keywords::{apply_all_shorthand_with_layer, mark_all_inherited_flags};

const MAX_VAR_CACHE_ENTRIES: usize = 4_096;

/// Resolve `decl`'s `var()` references using its pre-parsed template and pass-local cache.
pub(super) fn resolve_decl_var_cached(
    decl: &Declaration,
    props: Option<&CustomPropScope>,
    cache: Option<&mut VarResolveCache>,
) -> Option<Arc<str>> {
    let cacheable = !decl.flags.has(DeclFlags::IS_INLINE);
    let key = (
        decl as *const Declaration as usize,
        props.map_or(0, CustomPropScope::id),
    );
    if cacheable
        && let Some(c) = cache.as_deref()
        && let Some(hit) = c.get(&key)
    {
        return hit.clone();
    }
    let resolved = match decl.var_template.as_deref() {
        Some(tpl) => resolve_var_template(tpl, props),
        None => resolve_var_references(&decl.value, props),
    }
    .map(Arc::<str>::from);
    if cacheable && let Some(c) = cache {
        if c.len() >= MAX_VAR_CACHE_ENTRIES {
            c.clear();
        }
        c.insert(key, resolved.clone());
    }
    resolved
}

pub(super) fn apply_all_wide_keyword(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    origins: &CascadeOrigins<'_>,
    kw: WideKeyword,
) {
    apply_all_shorthand_with_layer(style, origins.parent, origins.ua, origins.prev_layer, kw);
    style.interpolate_size_allow_keywords = match kw {
        WideKeyword::Inherit | WideKeyword::Unset => origins.parent.interpolate_size_allow_keywords,
        WideKeyword::Revert => {
            origins
                .prev_layer
                .unwrap_or(origins.ua)
                .interpolate_size_allow_keywords
        }
        WideKeyword::Initial => false,
    };
    let src = match kw {
        WideKeyword::Inherit => Some(origins.parent),
        WideKeyword::Revert => Some(origins.prev_layer.unwrap_or(origins.ua)),
        WideKeyword::Initial | WideKeyword::Unset => None,
    };
    style.intrinsic_size_flags = src.map_or(0, |s| s.intrinsic_size_flags);
    style.content_visibility = src.map_or(super::types::ContentVisibility::Visible, |s| {
        s.content_visibility
    });
    style.contain_size = src.is_some_and(|s| s.contain_size);
    style.contain_intrinsic_width = src.map_or(super::types::ContainIntrinsicAxis::None, |s| {
        s.contain_intrinsic_width
    });
    style.contain_intrinsic_height = src.map_or(super::types::ContainIntrinsicAxis::None, |s| {
        s.contain_intrinsic_height
    });
    apply_gap_wide_keyword(style, origins, "gap", kw);
    mark_all_inherited_flags(flags);
    flags.interpolate_size_set = true;
}

pub(super) fn inherit_text_decor_props(
    style: &mut ComputedStyle,
    flags: InheritedFlags,
    parent_style: &ComputedStyle,
) {
    if !flags.list_style_position_set {
        style.list_style_position = parent_style.list_style_position;
    }
    if !flags.list_style_type_set {
        style.list_style_type = parent_style.list_style_type.clone();
    }
    for prop in [
        "clip-rule",
        "text-emphasis-color",
        "text-emphasis-position",
        "text-emphasis-style",
        "text-underline-position",
        "text-decoration-skip-ink",
        "text-align-last",
        "dominant-baseline",
        "caret-shape",
        "text-orientation",
        "text-combine-upright",
        "initial-letters-align",
        "initial-letters-wrap",
        "line-break",
        "color-interpolation-filters",
        "scrollbar-color",
    ] {
        let child_has = style
            .computed_colors
            .as_deref()
            .is_some_and(|m| m.contains_key(prop));
        if !child_has
            && let Some(parent_val) = parent_style
                .computed_colors
                .as_deref()
                .and_then(|m| m.get(prop))
        {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(prop.to_owned(), parent_val.clone());
        }
    }
}

pub(super) fn apply_intrinsic_wide_keyword(
    style: &mut ComputedStyle,
    origins: &CascadeOrigins<'_>,
    property: &str,
    kw: WideKeyword,
) {
    let Some((shift, _)) = ComputedStyle::intrinsic_size_slot(property) else {
        return;
    };
    let val = match kw {
        WideKeyword::Inherit => origins.parent.intrinsic_size_for(shift),
        WideKeyword::Revert => origins
            .prev_layer
            .unwrap_or(origins.ua)
            .intrinsic_size_for(shift),
        WideKeyword::Initial | WideKeyword::Unset => ComputedStyle::INTRINSIC_NONE,
    };
    style.set_intrinsic_size_for(shift, val);
}

pub(super) fn apply_gap_wide_keyword(
    style: &mut ComputedStyle,
    origins: &CascadeOrigins<'_>,
    property: &str,
    kw: WideKeyword,
) {
    let (r, c) = match property {
        "row-gap" => (true, false),
        "column-gap" => (false, true),
        "gap" => (true, true),
        _ => return,
    };
    let src = match kw {
        WideKeyword::Inherit => Some(origins.parent),
        WideKeyword::Revert => Some(origins.prev_layer.unwrap_or(origins.ua)),
        WideKeyword::Initial | WideKeyword::Unset => None,
    };
    if r {
        style.row_gap_is_normal = src.is_none_or(|s| s.row_gap_is_normal);
        super::color_value::copy_computed_color_key(style, src, "row-gap", None);
    }
    if c {
        style.column_gap_is_normal = src.is_none_or(|s| s.column_gap_is_normal);
        super::color_value::copy_computed_color_key(style, src, "column-gap", None);
    }
}

pub(super) fn apply_gap_declaration(
    style: &mut ComputedStyle,
    flags: &InheritedFlags,
    property: &str,
    normalized_value: &str,
) {
    let (target, is_normal) = if property == "row-gap" {
        (&mut style.row_gap, &mut style.row_gap_is_normal)
    } else {
        (&mut style.column_gap, &mut style.column_gap_is_normal)
    };
    let clear = |cc: &mut Option<Box<std::collections::BTreeMap<String, String>>>| {
        if let Some(m) = cc.as_deref_mut() {
            m.remove(property);
        }
    };
    if normalized_value == "normal" {
        (*target, *is_normal) = (0.0, true);
        return clear(&mut style.computed_colors);
    }
    if let Some(px) = super::units::parse_px_length(normalized_value, &flags.lengths)
        && px >= 0.0
    {
        (*target, *is_normal) = (px, false);
        return clear(&mut style.computed_colors);
    }
    let Some(len) = super::units::parse_length_percentage(normalized_value, &flags.lengths) else {
        return;
    };
    if matches!(len, super::types::Length::Percent(p) if p >= 0.0)
        || matches!(len, super::types::Length::Calc { .. })
    {
        (*target, *is_normal) = (0.0, false);
        let text = super::keyframes_interp_ext::fmt_length_clean(len);
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), text);
    }
}

pub(super) fn partition_inline_decls(
    inline_decls: &[Declaration],
) -> (Vec<&Declaration>, Vec<&Declaration>) {
    let mut normal = Vec::new();
    let mut important = Vec::new();
    for decl in inline_decls {
        if decl.important {
            important.push(decl);
        } else {
            normal.push(decl);
        }
    }
    (normal, important)
}

/// Properties that other declarations on the same element resolve against.
pub(super) fn resolves_first(decl: &Declaration) -> bool {
    matches!(
        &*decl.property,
        "font-size" | "font" | "direction" | "writing-mode" | "all" | "color-scheme"
    )
}

pub(super) fn apply_container_filters(
    style: &mut ComputedStyle,
    ordered_decls: &[&Declaration],
    props: Option<&CustomPropScope>,
    container: &ContainerSize,
    mut var_cache: Option<&mut VarResolveCache>,
) {
    for &decl in ordered_decls {
        let is_filter =
            decl.property.as_ref() == "filter" || decl.property.as_ref() == "backdrop-filter";
        if !is_filter && !is_color4_property(decl.property.as_ref()) {
            continue;
        }
        if !decl.has_var && !decl.flags.has(DeclFlags::HAS_CQ_UNIT) {
            continue;
        }
        let resolved;
        let value = if decl.has_var {
            let Some(v) = resolve_decl_var_cached(decl, props, var_cache.as_deref_mut()) else {
                continue;
            };
            if !super::cascade_decl::contains_cq_unit(&v) {
                continue;
            }
            resolved = v;
            resolved.as_ref()
        } else {
            decl.value.as_ref()
        };
        if !is_filter {
            super::color_value::apply_container_color(
                style,
                decl.property.as_ref(),
                value,
                f64::from(container.width),
                f64::from(container.height),
            );
            continue;
        }
        if let Some(filters) = super::background_props_effects::parse_filter_with_container(
            value,
            container.width,
            container.height,
        ) {
            if decl.property.as_ref() == "filter" {
                style.has_filter = !filters.is_empty();
                style.filters = filters;
            } else {
                style.backdrop_filters = filters;
            }
        }
    }
}

pub(super) fn apply_with_vars(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    origins: &CascadeOrigins<'_>,
    decl: &Declaration,
    props: Option<&CustomPropScope>,
    var_cache: Option<&mut VarResolveCache>,
) {
    let rtl = style.direction == Some(TextDirection::Rtl);
    let wm = style.writing_mode;
    if !decl.has_var {
        apply_cascaded_declaration_with_origins(
            style,
            flags,
            origins,
            physical_name_for_mode(&decl.property, wm, rtl),
            &decl.value,
            &decl.normalized_value,
        );
        if !decl.flags.has(DeclFlags::IS_CORE_ONLY)
            && !decl.flags.has(DeclFlags::IS_SHORTHAND)
            && decl.longhand_id != NO_LONGHAND
            && WideKeyword::parse(&decl.normalized_value).is_none()
        {
            let chosen = if decl.flags.has(DeclFlags::RARE_USE_RAW) {
                &decl.value
            } else {
                &decl.normalized_value
            };
            super::rare_style::set_rare_by_id(
                &mut style.rare,
                decl.longhand_id,
                chosen,
                style.color,
            );
        }
        return;
    }
    let Some(value) = resolve_decl_var_cached(decl, props, var_cache) else {
        if let Some(longhands) = shorthand_longhands(&decl.property) {
            for name in longhands {
                apply_cascaded_declaration_with_origins(
                    style,
                    flags,
                    origins,
                    physical_name_for_mode(name, wm, rtl),
                    "unset",
                    "unset",
                );
            }
        } else {
            apply_cascaded_declaration_with_origins(
                style,
                flags,
                origins,
                physical_name_for_mode(&decl.property, wm, rtl),
                "unset",
                "unset",
            );
        }
        return;
    };
    if shorthand_longhands(&decl.property).is_none() {
        apply_cascaded_declaration_var(style, flags, decl, &value, origins);
        return;
    }
    let value = value.trim().to_ascii_lowercase();
    for (name, value) in expand_shorthand(&decl.property, &value).unwrap_or_default() {
        apply_cascaded_declaration_with_origins(
            style,
            flags,
            origins,
            physical_name_for_mode(name, wm, rtl),
            &value,
            &value,
        );
    }
}

/// Apply `container`, `container-name`, or `container-type` preserving `<custom-ident>` case.
pub(super) fn apply_container_declaration(style: &mut ComputedStyle, property: &str, raw: &str) {
    let t = raw.trim();
    let opt = |v: &str, empty: &[&str]| {
        let s = v.trim();
        (!s.is_empty() && !empty.iter().any(|k| s.eq_ignore_ascii_case(k))).then(|| s.to_owned())
    };
    match property {
        "container-type" => {
            style.container_type = opt(&t.to_ascii_lowercase(), &["normal", "none"])
        }
        "container-name" => style.container_name = opt(t, &["none"]),
        "container" => {
            let (n, ty) = t.split_once('/').map_or((t, None), |(a, b)| (a, Some(b)));
            let norm = super::flex_grid::split_top_level_whitespace(n.trim()).join(" ");
            style.container_name = opt(&norm, &["none"]);
            style.container_type =
                ty.and_then(|b| opt(&b.trim().to_ascii_lowercase(), &["normal", "none"]));
        }
        _ => {}
    }
}

pub(super) fn apply_computed_color_wide_keyword(
    style: &mut ComputedStyle,
    origins: &CascadeOrigins<'_>,
    property: &str,
    kw: WideKeyword,
) {
    if property == "border-color" {
        for side in [
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ] {
            apply_computed_color_wide_keyword(style, origins, side, kw);
        }
        return;
    }
    let text_decor_initial = match property {
        "text-emphasis-position" => Some("over"),
        "text-emphasis-style" => Some("none"),
        "text-underline-position"
        | "text-decoration-skip-ink"
        | "text-align-last"
        | "dominant-baseline"
        | "caret-shape"
        | "user-select" => Some("auto"),
        "appearance" | "resize" => Some("none"),
        "transform-box" => Some("view-box"),
        "text-orientation" => Some("mixed"),
        "text-combine-upright" => Some("none"),
        "text-emphasis-color" => Some("currentcolor"),
        other => super::units_font::wave_computed_initial(other),
    };
    let is_inherited_extra = super::units_font::is_wave_computed_inherited(property)
        || (text_decor_initial.is_some()
            && !super::units_font::is_wave_computed_non_inherited(property));
    if !is_color4_property(property)
        && text_decor_initial.is_none()
        && !matches!(
            property,
            "box-shadow"
                | "text-shadow"
                | "column-count"
                | "column-width"
                | "column-height"
                | "column-rule-width"
                | "column-rule-color"
                | "font-size-adjust"
                | "font-style"
                | "font-variation-settings"
                | "font-width"
                | "object-view-box"
                | "perspective-origin"
        )
    {
        return;
    }
    let src = match kw {
        WideKeyword::Inherit => Some(origins.parent),
        WideKeyword::Revert => Some(origins.prev_layer.unwrap_or(origins.ua)),
        WideKeyword::Unset if is_inherited_extra || is_inherited_color_property(property) => {
            Some(origins.parent)
        }
        WideKeyword::Initial | WideKeyword::Unset => None,
    };
    let init = matches!(kw, WideKeyword::Initial)
        .then_some(text_decor_initial)
        .flatten();
    super::color_value::copy_computed_color_key(style, src, property, init);
}
