//! Cascaded font, direction, and animation declaration application helpers.

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::text_shaping::TextDirection;

use super::at_rules_ext::ContainerSize;
use super::color_value::{is_color4_property, is_inherited_color_property, record_computed_color};
use super::custom_props::{CustomPropScope, resolve_var_references};
use super::expand::{WideKeyword, expand_shorthand, physical_name_for_mode, shorthand_longhands};
use super::keyframes::apply_animation_declaration;
use super::parser::{apply_declaration, apply_declaration_normalized};
use super::parser_props::{apply_font_shorthand, apply_wave1_declaration};
use super::presentation::{parse_css_direction, parse_font_family_list};
use super::types::{ComputedStyle, Declaration, InheritedFlags};
use super::ua_defaults::{
    parse_font_size, parse_font_stretch, parse_font_style, parse_font_weight,
};
use super::wide_keywords::{
    apply_all_shorthand_with_layer, apply_wide_keyword_longhand_with_layer,
    mark_all_inherited_flags, mark_wide_keyword_flag,
};

/// Authoritative ancestor and rollback styles used when resolving CSS-wide keywords.
pub(super) struct CascadeOrigins<'a> {
    /// Computed style of the parent element (`inherit` / inherited `unset`).
    pub(super) parent: &'a ComputedStyle,
    /// User-agent default style for this element (`revert`).
    pub(super) ua: &'a ComputedStyle,
    /// Optional previous cascade layer style (`revert-layer`).
    pub(super) prev_layer: Option<&'a ComputedStyle>,
}

fn apply_all_wide_keyword(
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

/// Apply a cascaded declaration, resolving CSS-wide keywords and the `all` shorthand.
pub(super) fn apply_cascaded_declaration_with_origins(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    origins: &CascadeOrigins<'_>,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) {
    if let Some(kw) = WideKeyword::parse(normalized_value) {
        if property.eq_ignore_ascii_case("all") {
            apply_all_wide_keyword(style, flags, origins, kw);
            return;
        }
        if property.eq_ignore_ascii_case("display")
            && matches!(kw, WideKeyword::Initial | WideKeyword::Unset)
        {
            style.display = super::types::Display::Inline;
            style.display_computed = Some("inline".into());
            return;
        }
        if property.eq_ignore_ascii_case("interpolate-size") {
            style.interpolate_size_allow_keywords = match kw {
                WideKeyword::Inherit | WideKeyword::Unset => {
                    origins.parent.interpolate_size_allow_keywords
                }
                WideKeyword::Revert => {
                    origins
                        .prev_layer
                        .unwrap_or(origins.ua)
                        .interpolate_size_allow_keywords
                }
                WideKeyword::Initial => false,
            };
            flags.interpolate_size_set = true;
            return;
        }
        if apply_wide_keyword_longhand_with_layer(
            style,
            origins.parent,
            origins.ua,
            origins.prev_layer,
            property,
            kw,
        ) {
            apply_gap_wide_keyword(style, origins, property, kw);
            apply_intrinsic_wide_keyword(style, origins, property, kw);
            mark_wide_keyword_flag(flags, property);
        }
        apply_computed_color_wide_keyword(style, origins, property, kw);
        if property.eq_ignore_ascii_case("caret-color") {
            flags.caret_color_set = true;
        }
        return;
    }
    if property.eq_ignore_ascii_case("all") {
        return;
    }
    if super::units::try_apply_font_relative_prop(
        style,
        flags,
        origins.parent.font_size,
        property,
        raw_value,
        normalized_value,
    ) {
        return;
    }
    apply_cascaded_declaration_normalized(style, flags, property, raw_value, normalized_value);
}

fn masking_initial_value(property: &str) -> Option<&'static str> {
    match property {
        "clip" => Some("auto"),
        "clip-rule" => Some("nonzero"),
        "mask-clip" => Some("border-box"),
        "mask-composite" => Some("add"),
        "mask-mode" => Some("match-source"),
        "mask-origin" => Some("border-box"),
        "mask-position" => Some("0% 0%"),
        "mask-size" => Some("auto"),
        "mask-type" => Some("luminance"),
        _ => None,
    }
}

fn apply_masking_computed_prop(style: &mut ComputedStyle, property: &str, normalized_value: &str) {
    let valid = match property {
        "clip-rule" => matches!(normalized_value, "nonzero" | "evenodd"),
        "mask-type" => matches!(normalized_value, "luminance" | "alpha"),
        "mask-clip" | "mask-composite" | "mask-mode" | "mask-origin" | "mask-position"
        | "mask-size" => super::validate_property_value(property, normalized_value),
        _ => return,
    };
    if valid {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), normalized_value.to_owned());
    }
}

fn apply_computed_color_wide_keyword(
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
        "text-emphasis-color" => Some("currentcolor"),
        other => masking_initial_value(other),
    };
    let is_inherited_extra = text_decor_initial.is_some()
        && !matches!(
            property,
            "clip"
                | "mask-clip"
                | "mask-composite"
                | "mask-mode"
                | "mask-origin"
                | "mask-position"
                | "mask-size"
                | "mask-type"
                | "appearance"
                | "resize"
                | "user-select"
                | "transform-box"
        );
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

fn display_enum_from_canonical(norm: &str) -> super::types::Display {
    use super::types::Display;
    match norm {
        "none" => Display::None,
        "contents" => Display::Contents,
        "flow-root" | "flow-root list-item" => Display::FlowRoot,
        "flex" | "inline-flex" | "run-in flex" => Display::Flex,
        "grid" | "inline-grid" | "run-in grid" => Display::Grid,
        "table-row" => Display::TableRow,
        "table-cell" => Display::TableCell,
        "table" | "inline-table" | "run-in table" | "table-row-group" | "table-header-group"
        | "table-footer-group" | "table-column-group" | "table-column" | "table-caption" => {
            Display::Table
        }
        "inline"
        | "inline-block"
        | "inline list-item"
        | "inline flow-root list-item"
        | "run-in"
        | "run-in flow-root"
        | "run-in list-item"
        | "run-in flow-root list-item"
        | "ruby"
        | "ruby-base"
        | "ruby-text"
        | "ruby-base-container"
        | "ruby-text-container"
        | "run-in ruby" => Display::Inline,
        _ => Display::Block,
    }
}

pub(super) fn apply_cascaded_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) {
    record_computed_color(style, flags, property, normalized_value);
    apply_masking_computed_prop(style, property, normalized_value);
    if (matches!(
        property,
        "text-align-last"
            | "perspective-origin"
            | "dominant-baseline"
            | "transform-box"
            | "caret-shape"
            | "appearance"
            | "resize"
            | "user-select"
            | "line-break"
    ) && super::validate_property_value(property, normalized_value))
        || (property == "text-orientation"
            && matches!(normalized_value, "mixed" | "upright" | "sideways"))
    {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), normalized_value.to_owned());
    }
    if apply_cascaded_common(style, flags, property, raw_value, normalized_value) {
        return;
    }
    apply_declaration_normalized(style, flags, property, normalized_value);
    super::anim_eval_props::sync_transition_computed_prop(style, flags, property, normalized_value);
    if property == "column-rule-color" && super::color::is_system_color(normalized_value) {
        record_computed_color(style, flags, property, normalized_value);
    }
}

pub(super) fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
) {
    let norm_lower = value.trim().to_ascii_lowercase();
    if apply_cascaded_common(style, flags, property, value, &norm_lower) {
        super::anim_eval_props::sync_transition_computed_prop(style, flags, property, &norm_lower);
        return;
    }
    apply_declaration(style, flags, property, value);
    super::anim_eval_props::sync_transition_computed_prop(style, flags, property, &norm_lower);
}

fn apply_cascaded_common(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) -> bool {
    if style.apply_intrinsic_size_keyword(property, normalized_value) {
        return true;
    }
    match property {
        "display" => {
            if let Some(norm) = super::color_value::normalize_display_with_math(normalized_value) {
                style.display = display_enum_from_canonical(norm);
                style.display_computed = Some(norm.into());
            }
        }
        "font-size" => {
            if let Some(px) = parse_font_size(normalized_value, &flags.lengths) {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "font-family" => {
            if let Some(family) = parse_font_family_list(raw_value) {
                style.font_family = Some(family);
            }
        }
        "font-weight" => {
            if let Some(weight) = parse_font_weight(normalized_value) {
                style.font_weight = weight;
            }
        }
        "font-style" => {
            if let Some(italic) = parse_font_style(normalized_value) {
                style.font_italic = italic;
            }
        }
        "font-stretch" => {
            if let Some(stretch) = parse_font_stretch(normalized_value) {
                style.font_stretch = stretch;
            }
        }
        "direction" => {
            if let Some(dir) = parse_css_direction(normalized_value) {
                style.direction = Some(dir);
                flags.direction_set = true;
            }
        }
        "interpolate-size" => match normalized_value {
            "allow-keywords" => {
                style.interpolate_size_allow_keywords = true;
                flags.interpolate_size_set = true;
            }
            "numeric-only" => {
                style.interpolate_size_allow_keywords = false;
                flags.interpolate_size_set = true;
            }
            _ => {}
        },
        "row-gap" | "column-gap" => apply_gap_declaration(style, flags, property, normalized_value),
        "content-visibility"
        | "contain"
        | "contain-intrinsic-size"
        | "contain-intrinsic-width"
        | "contain-intrinsic-height"
        | "contain-intrinsic-inline-size"
        | "contain-intrinsic-block-size"
            if super::parser_edges::apply_contain_decl(
                style,
                flags,
                property,
                normalized_value,
            ) => {}
        "font" => apply_font_shorthand(style, flags, raw_value),
        "container" | "container-name" | "container-type" => {
            apply_container_declaration(style, property, raw_value);
        }
        p if apply_wave1_declaration(style, flags, p, raw_value, normalized_value) => {}
        p if apply_animation_declaration(style, p, raw_value) => {}
        _ => return false,
    }
    true
}

pub(super) fn has_list_ancestor(dom: &SlabDom, slot: &NodeSlot) -> bool {
    let mut cur = slot.parent;
    let mut hops = 0usize;
    while hops < 64 {
        let Some(ancestor) = dom.get(cur) else {
            return false;
        };
        if matches!(ancestor.kind, NodeKind::Document) {
            return false;
        }
        if let NodeKind::Element { ref tag } = ancestor.kind
            && matches!(tag.as_str(), "ul" | "ol" | "menu" | "dir")
        {
            return true;
        }
        if ancestor.parent == cur {
            return false;
        }
        cur = ancestor.parent;
        hops = hops.saturating_add(1);
    }
    false
}

pub(super) fn apply_inherited_fallbacks(
    style: &mut ComputedStyle,
    flags: InheritedFlags,
    parent_style: &ComputedStyle,
) {
    if !flags.visibility_set {
        style.visibility = parent_style.visibility;
    }
    if !flags.pointer_events_set {
        style.pointer_events_none = parent_style.pointer_events_none;
    }
    if !flags.text_security_set {
        style.webkit_text_security = parent_style.webkit_text_security;
    }
    if !flags.interpolate_size_set {
        style.interpolate_size_allow_keywords = parent_style.interpolate_size_allow_keywords;
    }
    if let Some(v) = parent_style.computed_colors.as_deref() {
        for (set, prop) in [
            (flags.color_set, "color"),
            (flags.color_scheme_set, "color-scheme"),
            (flags.caret_color_set, "caret-color"),
        ] {
            if !set && v.contains_key(prop) {
                super::color_value::copy_computed_color_key(style, Some(parent_style), prop, None);
            }
        }
    }
    if !flags.color_set {
        style.color = parent_style.color;
    }
    if !flags.font_size_set {
        style.font_size = parent_style.font_size;
    }
    if !flags.white_space_set {
        style.white_space = parent_style.white_space;
    }
    if !flags.direction_set {
        style.direction = parent_style.direction;
    }
    if !flags.writing_mode_set {
        style.writing_mode = parent_style.writing_mode;
    }
    if !flags.text_transform_set {
        style.text_transform = parent_style.text_transform;
    }
    if !flags.cursor_set {
        style.cursor = parent_style.cursor;
    }
    if !flags.line_height_set {
        style.line_height = parent_style.line_height;
    }
    if !flags.text_align_set {
        style.text_align = parent_style.text_align;
    }
    if !flags.letter_spacing_set {
        style.letter_spacing = parent_style.letter_spacing;
    }
    if !flags.word_spacing_set {
        style.word_spacing = parent_style.word_spacing;
    }
    if !flags.text_indent_set {
        style.text_indent = parent_style.text_indent;
    }
    if !flags.text_shadows_set {
        style.text_shadows = parent_style.text_shadows.clone();
    }
    if !flags.font_variant_set {
        style.font_variant = parent_style.font_variant;
    }
    if !flags.font_feature_settings_set {
        style.font_feature_settings = parent_style.font_feature_settings.clone();
    }
    inherit_text_decor_props(style, flags, parent_style);
    super::anim_eval::set_current_parent_style(style.animation.is_some().then_some(parent_style));
}

fn inherit_text_decor_props(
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
        "line-break",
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

fn apply_intrinsic_wide_keyword(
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

fn apply_gap_wide_keyword(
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

fn apply_gap_declaration(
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
) {
    for &decl in ordered_decls {
        let is_filter =
            decl.property.as_ref() == "filter" || decl.property.as_ref() == "backdrop-filter";
        if !is_filter && !is_color4_property(decl.property.as_ref()) {
            continue;
        }
        let resolved;
        let value = if decl.has_var {
            let Some(v) = resolve_var_references(&decl.value, props) else {
                continue;
            };
            resolved = v;
            resolved.as_str()
        } else {
            decl.value.as_ref()
        };
        let lower = value.to_ascii_lowercase();
        if !(lower.contains("cqw")
            || lower.contains("cqh")
            || lower.contains("cqi")
            || lower.contains("cqb")
            || lower.contains("cqmin")
            || lower.contains("cqmax"))
        {
            continue;
        }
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
        return;
    }
    let Some(value) = resolve_var_references(&decl.value, props) else {
        return;
    };
    if shorthand_longhands(&decl.property).is_none() {
        apply_cascaded_declaration(
            style,
            flags,
            physical_name_for_mode(&decl.property, wm, rtl),
            &value,
        );
        return;
    }
    let value = value.trim().to_ascii_lowercase();
    for (name, value) in expand_shorthand(&decl.property, &value).unwrap_or_default() {
        apply_cascaded_declaration(style, flags, physical_name_for_mode(name, wm, rtl), &value);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::types::{Color, Display, Visibility};
    use crate::text_shaping::TextDirection;

    const RED: Color = Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };

    #[test]
    fn wide_keyword_sets_inherited_flag_and_prevents_fallback_overwrite() {
        let parent = ComputedStyle {
            color: Some(RED),
            visibility: Visibility::Hidden,
            ..ComputedStyle::default()
        };
        let ua = ComputedStyle::default();
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        let mut style = ComputedStyle {
            color: Some(BLUE),
            visibility: Visibility::Visible,
            ..ComputedStyle::default()
        };
        let mut flags = InheritedFlags::default();

        apply_cascaded_declaration_with_origins(
            &mut style, &mut flags, &origins, "color", "initial", "initial",
        );
        apply_cascaded_declaration_with_origins(
            &mut style,
            &mut flags,
            &origins,
            "visibility",
            "inherit",
            "inherit",
        );
        apply_inherited_fallbacks(&mut style, flags, &parent);

        assert_eq!(style.color, None);
        assert_eq!(style.visibility, Visibility::Hidden);
    }

    #[test]
    fn all_shorthand_via_cascade_preserves_direction_and_sets_flags() {
        let parent = ComputedStyle {
            color: Some(RED),
            display: Display::Flex,
            direction: Some(TextDirection::Ltr),
            ..ComputedStyle::default()
        };
        let ua = ComputedStyle::default();
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        let mut style = ComputedStyle {
            color: Some(BLUE),
            display: Display::Grid,
            direction: Some(TextDirection::Rtl),
            ..ComputedStyle::default()
        };
        let mut flags = InheritedFlags::default();

        apply_cascaded_declaration_with_origins(
            &mut style, &mut flags, &origins, "all", "unset", "unset",
        );
        assert!(flags.color_set);
        assert!(!flags.direction_set);
        assert_eq!(style.color, Some(RED));
        assert_eq!(style.display, ComputedStyle::default().display);
        assert_eq!(style.direction, Some(TextDirection::Rtl));
    }

    #[test]
    fn caret_color_records_inherits_and_resets() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let root_origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &root_origins,
            "caret-color",
            "lime",
            "lime",
        );
        assert!(pflags.caret_color_set);
        assert_eq!(
            parent
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("caret-color"))
                .map(String::as_str),
            Some("rgb(0, 255, 0)")
        );

        let mut child = ComputedStyle::default();
        let mut cflags = InheritedFlags::default();
        apply_inherited_fallbacks(&mut child, cflags, &parent);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("caret-color"))
                .map(String::as_str),
            Some("rgb(0, 255, 0)")
        );

        let corigins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "caret-color",
            "initial",
            "initial",
        );
        assert!(cflags.caret_color_set);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("caret-color")),
            None
        );

        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "caret-color",
            "inherit",
            "inherit",
        );
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("caret-color"))
                .map(String::as_str),
            Some("rgb(0, 255, 0)")
        );
    }

    #[test]
    fn text_decor_properties_inherit_and_reset_on_initial() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let root_origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        for (prop, val) in [
            ("text-emphasis-color", "rgba(42, 53, 64, 0.75)"),
            ("text-emphasis-position", "under left"),
            ("text-emphasis-style", "triangle"),
            ("text-underline-position", "under"),
            ("text-decoration-skip-ink", "none"),
        ] {
            apply_cascaded_declaration_with_origins(
                &mut parent,
                &mut pflags,
                &root_origins,
                prop,
                val,
                val,
            );
        }

        let mut child = ComputedStyle::default();
        let mut cflags = InheritedFlags::default();
        apply_inherited_fallbacks(&mut child, cflags, &parent);
        let cmap = child.computed_colors.as_deref().expect("inherited map");
        assert_eq!(
            cmap.get("text-emphasis-color").map(String::as_str),
            Some("rgba(42, 53, 64, 0.75)")
        );
        assert_eq!(
            cmap.get("text-emphasis-position").map(String::as_str),
            Some("under left")
        );
        assert_eq!(
            cmap.get("text-emphasis-style").map(String::as_str),
            Some("triangle")
        );
        assert_eq!(
            cmap.get("text-underline-position").map(String::as_str),
            Some("under")
        );
        assert_eq!(
            cmap.get("text-decoration-skip-ink").map(String::as_str),
            Some("none")
        );

        let corigins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "text-emphasis-style",
            "initial",
            "initial",
        );
        apply_inherited_fallbacks(&mut child, cflags, &parent);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("text-emphasis-style"))
                .map(String::as_str),
            Some("none")
        );
    }

    #[test]
    fn text_align_last_inherits_and_perspective_origin_records() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &origins,
            "text-align-last",
            "justify",
            "justify",
        );
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &origins,
            "perspective-origin",
            "left 50%",
            "left 50%",
        );
        assert_eq!(
            parent
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("perspective-origin"))
                .map(String::as_str),
            Some("left 50%")
        );
        let mut child = ComputedStyle::default();
        apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("text-align-last"))
                .map(String::as_str),
            Some("justify")
        );
    }

    #[test]
    fn masking_properties_respect_inheritance() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        for (prop, val) in [
            ("clip-rule", "evenodd"),
            ("mask-clip", "no-clip"),
            ("mask-composite", "exclude"),
            ("mask-mode", "luminance"),
            ("mask-origin", "padding-box"),
            ("mask-position", "10px 20px"),
            ("mask-size", "10px 20px"),
            ("mask-type", "alpha"),
        ] {
            apply_cascaded_declaration_with_origins(
                &mut parent,
                &mut pflags,
                &origins,
                prop,
                val,
                val,
            );
            assert_eq!(
                parent
                    .computed_colors
                    .as_deref()
                    .and_then(|m| m.get(prop))
                    .map(String::as_str),
                Some(val),
                "{prop}"
            );
        }
        let mut child = ComputedStyle::default();
        apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("clip-rule"))
                .map(String::as_str),
            Some("evenodd")
        );
        for non_inherited in [
            "mask-clip",
            "mask-composite",
            "mask-mode",
            "mask-origin",
            "mask-position",
            "mask-size",
            "mask-type",
        ] {
            assert_eq!(
                child
                    .computed_colors
                    .as_deref()
                    .and_then(|m| m.get(non_inherited)),
                None,
                "{non_inherited} must not inherit"
            );
        }
    }

    #[test]
    fn font_relative_units_in_font_properties_use_parent_font_size() {
        let ua = ComputedStyle::default();
        let parent = ComputedStyle {
            font_size: 10.0,
            ..ComputedStyle::default()
        };
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        let mut target = ComputedStyle {
            font_size: 100.0,
            ..ComputedStyle::default()
        };
        let mut flags = InheritedFlags::default();
        flags.lengths.font_size = 100.0;

        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-feature-settings",
            "\"swsh\" calc(1em / 1px)",
            "\"swsh\" calc(1em / 1px)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-variation-settings",
            "\"xhgt\" calc(1em / 1px)",
            "\"xhgt\" calc(1em / 1px)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-size-adjust",
            "calc(1em / 1px)",
            "calc(1em / 1px)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-style",
            "oblique calc(1em / 1px * 1deg)",
            "oblique calc(1em / 1px * 1deg)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-weight",
            "calc(1em / 1px)",
            "calc(1em / 1px)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-width",
            "calc(1em / 1px * 1%)",
            "calc(1em / 1px * 1%)",
        );
        apply_cascaded_declaration_with_origins(
            &mut target,
            &mut flags,
            &origins,
            "font-size",
            "calc(1em / 1)",
            "calc(1em / 1)",
        );

        let cmap = target.computed_colors.as_deref().expect("computed_colors");
        assert_eq!(
            cmap.get("font-feature-settings").map(String::as_str),
            Some("\"swsh\" 10")
        );
        assert_eq!(
            cmap.get("font-variation-settings").map(String::as_str),
            Some("\"xhgt\" 10")
        );
        assert_eq!(cmap.get("font-size-adjust").map(String::as_str), Some("10"));
        assert_eq!(
            cmap.get("font-style").map(String::as_str),
            Some("oblique 10deg")
        );
        assert_eq!(cmap.get("font-width").map(String::as_str), Some("10%"));
        assert_eq!(target.font_weight, 10);
        assert_eq!(target.font_size, 10.0);
    }

    #[test]
    fn dominant_baseline_and_text_orientation_record_inherit_and_reset() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        for (prop, val) in [
            ("dominant-baseline", "central"),
            ("text-orientation", "upright"),
            ("text-orientation", "foo"),
        ] {
            apply_cascaded_declaration_with_origins(
                &mut parent,
                &mut pflags,
                &origins,
                prop,
                val,
                val,
            );
        }
        let pmap = parent.computed_colors.as_deref().expect("parent map");
        assert_eq!(
            pmap.get("dominant-baseline").map(String::as_str),
            Some("central")
        );
        assert_eq!(
            pmap.get("text-orientation").map(String::as_str),
            Some("upright")
        );

        let mut child = ComputedStyle::default();
        apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
        let cmap = child.computed_colors.as_deref().expect("child map");
        assert_eq!(
            cmap.get("dominant-baseline").map(String::as_str),
            Some("central")
        );
        assert_eq!(
            cmap.get("text-orientation").map(String::as_str),
            Some("upright")
        );

        let corigins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        let mut cflags = InheritedFlags::default();
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "text-orientation",
            "initial",
            "initial",
        );
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "dominant-baseline",
            "initial",
            "initial",
        );
        let cmap = child.computed_colors.as_deref().expect("child map");
        assert_eq!(
            cmap.get("text-orientation").map(String::as_str),
            Some("mixed")
        );
        assert_eq!(
            cmap.get("dominant-baseline").map(String::as_str),
            Some("auto")
        );
    }

    #[test]
    fn transform_box_and_css_ui_properties_record_and_inherit() {
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let ua = ComputedStyle::default();
        let porigins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        for (prop, val) in [
            ("transform-box", "fill-box"),
            ("appearance", "auto"),
            ("caret-shape", "bar"),
            ("caret-color", "rgba(42, 53, 64, 0.75)"),
            ("outline-color", "rgba(42, 53, 64, 0.75)"),
            ("resize", "vertical"),
            ("user-select", "none"),
        ] {
            apply_cascaded_declaration_with_origins(
                &mut parent,
                &mut pflags,
                &porigins,
                prop,
                val,
                val,
            );
        }
        let pmap = parent.computed_colors.as_deref().expect("parent map");
        assert_eq!(
            pmap.get("transform-box").map(String::as_str),
            Some("fill-box")
        );
        assert_eq!(pmap.get("appearance").map(String::as_str), Some("auto"));
        assert_eq!(pmap.get("caret-shape").map(String::as_str), Some("bar"));
        assert_eq!(
            pmap.get("caret-color").map(String::as_str),
            Some("rgba(42, 53, 64, 0.75)")
        );
        assert_eq!(
            pmap.get("outline-color").map(String::as_str),
            Some("rgba(42, 53, 64, 0.75)")
        );
        assert_eq!(pmap.get("resize").map(String::as_str), Some("vertical"));
        assert_eq!(pmap.get("user-select").map(String::as_str), Some("none"));

        let mut child = ComputedStyle::default();
        let cflags = InheritedFlags::default();
        apply_inherited_fallbacks(&mut child, cflags, &parent);
        let cmap = child.computed_colors.as_deref().expect("child map");
        assert_eq!(cmap.get("caret-shape").map(String::as_str), Some("bar"));
        assert_eq!(
            cmap.get("caret-color").map(String::as_str),
            Some("rgba(42, 53, 64, 0.75)")
        );
        assert_eq!(cmap.get("transform-box"), None);
        assert_eq!(cmap.get("appearance"), None);
        assert_eq!(cmap.get("outline-color"), None);
        assert_eq!(cmap.get("resize"), None);
        assert_eq!(cmap.get("user-select"), None);
    }

    #[test]
    fn display_initial_unset_and_math_values_compute_to_flow() {
        let parent = ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::default()
        };
        let ua = ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::default()
        };
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        for kw in ["initial", "unset"] {
            let mut s = ComputedStyle::default();
            let mut f = InheritedFlags::default();
            apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "display", kw, kw);
            assert_eq!(s.display, Display::Inline, "{kw}");
            assert_eq!(s.display_computed.as_deref(), Some("inline"), "{kw}");
        }
        for (val, exp_disp, exp_str) in [
            ("math", Display::Inline, "inline"),
            ("inline math", Display::Inline, "inline"),
            ("math inline", Display::Inline, "inline"),
            ("block math", Display::Block, "block"),
            ("math block", Display::Block, "block"),
        ] {
            let mut s = ComputedStyle::default();
            let mut f = InheritedFlags::default();
            apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "display", val, val);
            assert_eq!(s.display, exp_disp, "{val}");
            assert_eq!(s.display_computed.as_deref(), Some(exp_str), "{val}");
        }
    }

    #[test]
    fn border_color_inherit_and_column_rule_system_color_preserve_scheme() {
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let porigins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &porigins,
            "color-scheme",
            "light",
            "light",
        );
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &porigins,
            "border-color",
            "menu",
            "menu",
        );
        let mut child = ComputedStyle::default();
        let mut cflags = InheritedFlags::default();
        let corigins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "color-scheme",
            "dark",
            "dark",
        );
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "border-color",
            "inherit",
            "inherit",
        );
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "column-rule-color",
            "menu",
            "menu",
        );
        let cmap = child.computed_colors.as_deref().expect("child map");
        for prop in [
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ] {
            assert_eq!(
                cmap.get(prop).map(String::as_str),
                Some("rgb(255, 255, 255)"),
                "{prop}"
            );
        }
        assert_eq!(
            cmap.get("column-rule-color").map(String::as_str),
            Some("rgb(43, 43, 43)")
        );
    }

    #[test]
    fn gap_declaration_preserves_percentage_calc_and_resets() {
        let ua = ComputedStyle::default();
        let mut s = ComputedStyle::default();
        let mut f = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "15%", "15%");
        apply_cascaded_declaration_with_origins(
            &mut s,
            &mut f,
            &origins,
            "column-gap",
            "calc(5px + 10%)",
            "calc(5px + 10%)",
        );
        assert!(!s.row_gap_is_normal);
        assert!(!s.column_gap_is_normal);
        let cmap = s.computed_colors.as_deref().expect("gap computed_colors");
        assert_eq!(cmap.get("row-gap").map(String::as_str), Some("15%"));
        assert_eq!(
            cmap.get("column-gap").map(String::as_str),
            Some("calc(10% + 5px)")
        );
        // Invalid negative percentage leaves previous value intact.
        apply_cascaded_declaration_with_origins(
            &mut s, &mut f, &origins, "row-gap", "-10%", "-10%",
        );
        assert_eq!(
            s.computed_colors
                .as_deref()
                .and_then(|m| m.get("row-gap"))
                .map(String::as_str),
            Some("15%")
        );
        // Pixel override and normal clear the computed_colors entry.
        apply_cascaded_declaration_with_origins(
            &mut s, &mut f, &origins, "row-gap", "12px", "12px",
        );
        assert_eq!(s.row_gap, 12.0);
        assert_eq!(
            s.computed_colors.as_deref().and_then(|m| m.get("row-gap")),
            None
        );
        apply_cascaded_declaration_with_origins(
            &mut s,
            &mut f,
            &origins,
            "column-gap",
            "normal",
            "normal",
        );
        assert!(s.column_gap_is_normal);
        assert_eq!(
            s.computed_colors
                .as_deref()
                .and_then(|m| m.get("column-gap")),
            None
        );
        // Inherit and initial copy/clear percentage gaps.
        apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "10%", "10%");
        let mut child = ComputedStyle::default();
        let mut cflags = InheritedFlags::default();
        let corigins = CascadeOrigins {
            parent: &s,
            ua: &ua,
            prev_layer: None,
        };
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "row-gap",
            "inherit",
            "inherit",
        );
        assert!(!child.row_gap_is_normal);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("row-gap"))
                .map(String::as_str),
            Some("10%")
        );
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "row-gap",
            "initial",
            "initial",
        );
        assert!(child.row_gap_is_normal);
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get("row-gap")),
            None
        );
    }
}
