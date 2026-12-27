//! Cascaded font, direction, shorthand, CSS-wide keyword, and rare declaration application.

use std::sync::Arc;

use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::text_shaping::TextDirection;

use super::at_rules_ext::ContainerSize;
use super::cascade_wide::apply_css_wide_keyword_with_id;
use super::custom_props::{CustomPropScope, resolve_var_references};
use super::expand::{WideKeyword, expand_shorthand, physical_name_for_mode, shorthand_longhands};
use super::keyframes::apply_animation_declaration;
use super::longhands::lookup_longhand_id;
use super::parser::{apply_declaration, apply_declaration_normalized};
use super::parser_props::{apply_font_shorthand, apply_wave1_declaration};
use super::presentation::{parse_css_direction, parse_font_family_list};
use super::rare_style::set_rare_by_id;
use super::shorthands::apply_shorthand_declaration;
use super::types::{
    ComputedStyle, CssWideKeyword, DeclFlags, Declaration, InheritedFlags, NO_LONGHAND,
};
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
            apply_all_shorthand_with_layer(
                style,
                origins.parent,
                origins.ua,
                origins.prev_layer,
                kw,
            );
            mark_all_inherited_flags(flags);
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
            mark_wide_keyword_flag(flags, property);
        }
        return;
    }
    if property.eq_ignore_ascii_case("all") {
        return;
    }
    apply_cascaded_declaration_normalized(style, flags, property, raw_value, normalized_value);
}

fn is_color4_property(property: &str) -> bool {
    matches!(
        property,
        "color"
            | "background-color"
            | "border-top-color"
            | "border-right-color"
            | "border-bottom-color"
            | "border-left-color"
            | "outline-color"
            | "text-decoration-color"
            | "caret-color"
            | "accent-color"
            | "column-rule-color"
    )
}

fn has_color4_syntax(normalized: &str) -> bool {
    normalized.contains("color(")
        || normalized.contains("lab(")
        || normalized.contains("oklab(")
        || normalized.contains("lch(")
        || normalized.contains("oklch(")
        || normalized.contains("hwb(")
        || normalized.contains("color-mix(")
        || normalized.contains(" from ")
        || normalized.contains("none")
        || normalized.contains("calc(")
}

fn record_computed_color(
    style: &mut ComputedStyle,
    flags: &InheritedFlags,
    property: &str,
    normalized_value: &str,
) {
    let fs = if flags.lengths.font_size.is_finite() && flags.lengths.font_size > 0.0 {
        f64::from(flags.lengths.font_size)
    } else {
        16.0
    };
    if property == "background-image" {
        if has_color4_syntax(normalized_value) {
            let ctx = super::color_spaces::ColorParseContext {
                current_color: style.color,
                is_dark: false,
            };
            if let Some(formatted) =
                super::gradient_canon::canonicalize_computed_gradient(normalized_value, ctx, fs)
            {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(property.to_owned(), formatted);
                return;
            }
        }
        if let Some(map) = &mut style.computed_colors {
            map.remove(property);
        }
        return;
    }
    if !is_color4_property(property) {
        return;
    }
    if has_color4_syntax(normalized_value) {
        let ctx = super::color_spaces::ColorParseContext {
            current_color: style.color,
            is_dark: false,
        };
        if let Some(formatted) =
            super::color_value::format_computed_color_with_font_size(normalized_value, ctx, fs)
        {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), formatted);
            return;
        }
    }
    if let Some(map) = &mut style.computed_colors {
        map.remove(property);
    }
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

/// Build a [`Declaration`] with pre-resolved longhand id, CSS-wide keyword, and dispatch flags.
pub(super) fn build_declaration(
    property: Arc<str>,
    value: Arc<str>,
    normalized_value: Arc<str>,
    important: bool,
    has_var: bool,
) -> Declaration {
    let prop = property.as_ref();
    let is_custom = prop.starts_with("--");
    let wide = if has_var || is_custom {
        CssWideKeyword::None
    } else {
        CssWideKeyword::parse(&normalized_value)
    };
    let mut bits = 0u8;
    let is_shorthand;
    let is_core_only;
    if is_custom {
        bits |= DeclFlags::IS_CUSTOM;
        is_shorthand = false;
        is_core_only = false;
    } else {
        is_shorthand = is_shorthand_property(prop);
        is_core_only = is_core_only_property(prop);
        if is_shorthand {
            bits |= DeclFlags::IS_SHORTHAND;
        }
        if is_core_only {
            bits |= DeclFlags::IS_CORE_ONLY;
        }
        if is_animation_property(prop) {
            bits |= DeclFlags::IS_ANIMATION;
        }
        if is_rare_raw_property(prop) {
            bits |= DeclFlags::RARE_USE_RAW;
        }
    }
    let need_longhand =
        !is_custom && !is_shorthand && (!is_core_only || has_var || wide != CssWideKeyword::None);
    let longhand_id = if need_longhand {
        lookup_longhand_id(prop).unwrap_or(NO_LONGHAND)
    } else {
        NO_LONGHAND
    };
    Declaration {
        property,
        value,
        normalized_value,
        important,
        has_var,
        wide,
        flags: DeclFlags::from_bits(bits),
        longhand_id,
    }
}

/// Apply a cascaded declaration with normalized ASCII-lowercase value.
pub(super) fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
) {
    let norm = raw_value.trim().to_ascii_lowercase();
    apply_cascaded_declaration_normalized(style, flags, property, raw_value, &norm);
}

/// Apply a cascaded declaration whose `normalized_value` is already trimmed and ASCII-lowercased.
pub(super) fn apply_cascaded_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) {
    record_computed_color(style, flags, property, normalized_value);
    match property {
        "display" => {
            if let Some(norm) = super::display_parse::normalize_display_value(normalized_value) {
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
        "font" => apply_font_shorthand(style, flags, raw_value),
        "grid-area" => {
            let _ = apply_shorthand_declaration(style, flags, property, normalized_value);
        }
        p if apply_wave1_declaration(style, flags, p, raw_value, normalized_value) => {}
        p if apply_animation_declaration(style, p, raw_value) => {}
        _ => apply_declaration_normalized(style, flags, property, normalized_value),
    }
}

pub(super) fn apply_cascaded_declaration_var(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    decl: &Declaration,
    value: &str,
    parent_style: &ComputedStyle,
) {
    let property = decl.property.as_ref();
    let norm = value.trim().to_ascii_lowercase();
    if apply_css_wide_keyword_with_id(
        style,
        flags,
        property,
        &norm,
        decl.longhand_id,
        parent_style,
    ) {
        return;
    }
    if decl.flags.has(DeclFlags::IS_SHORTHAND)
        && apply_shorthand_declaration(style, flags, property, &norm)
    {
        return;
    }
    if decl.flags.has(DeclFlags::IS_ANIMATION)
        && apply_animation_declaration(style, property, value)
    {
        if decl.longhand_id != NO_LONGHAND {
            set_rare_by_id(&mut style.rare, decl.longhand_id, value, style.color);
        }
        return;
    }
    if !decl.flags.has(DeclFlags::IS_CORE_ONLY) && decl.longhand_id != NO_LONGHAND {
        let chosen = if decl.flags.has(DeclFlags::RARE_USE_RAW) {
            value
        } else {
            &norm
        };
        set_rare_by_id(&mut style.rare, decl.longhand_id, chosen, style.color);
    }
    let _parent_font_size = parent_style.font_size;
    match property {
        "display" => {
            if let Some(norm) = super::display_parse::normalize_display_value(value) {
                style.display = display_enum_from_canonical(norm);
                style.display_computed = Some(norm.into());
            }
        }
        "font-size" => {
            if let Some(px) = parse_font_size(value, &flags.lengths) {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "font-family" => {
            if let Some(family) = parse_font_family_list(value) {
                style.font_family = Some(family);
            }
        }
        "font-weight" => {
            if let Some(weight) = parse_font_weight(value) {
                style.font_weight = weight;
            }
        }
        "font-style" => {
            if let Some(italic) = parse_font_style(value) {
                style.font_italic = italic;
            }
        }
        "font-stretch" => {
            if let Some(stretch) = parse_font_stretch(value) {
                style.font_stretch = stretch;
            }
        }
        "direction" => {
            if let Some(dir) = parse_css_direction(value) {
                style.direction = Some(dir);
                flags.direction_set = true;
            }
        }
        "font" => apply_font_shorthand(style, flags, value),
        p if apply_wave1_declaration(style, flags, p, value, &norm) => {}
        p if apply_animation_declaration(style, p, value) => {}
        _ => apply_declaration(style, flags, property, value),
    }
}

fn is_shorthand_property(property: &str) -> bool {
    matches!(
        property,
        "border-style"
            | "border-color"
            | "border-width"
            | "border"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "overflow"
            | "overscroll-behavior"
            | "inset"
            | "flex-flow"
            | "grid-area"
            | "place-items"
            | "place-content"
            | "place-self"
            | "outline"
            | "column-rule"
            | "text-decoration"
            | "transition"
            | "list-style"
            | "columns"
            | "font"
    )
}

fn is_animation_property(property: &str) -> bool {
    matches!(
        property,
        "animation"
            | "animation-name"
            | "animation-duration"
            | "animation-delay"
            | "animation-fill-mode"
    )
}

fn is_rare_raw_property(property: &str) -> bool {
    matches!(
        property,
        "content"
            | "grid-template-areas"
            | "transform"
            | "filter"
            | "backdrop-filter"
            | "clip-path"
    )
}

fn is_core_only_property(property: &str) -> bool {
    matches!(
        property,
        "display"
            | "visibility"
            | "opacity"
            | "position"
            | "z-index"
            | "pointer-events"
            | "text-overflow"
            | "width"
            | "height"
            | "min-width"
            | "max-width"
            | "min-height"
            | "max-height"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "background-color"
            | "color"
            | "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-right-radius"
            | "border-bottom-left-radius"
            | "font-size"
            | "font-family"
            | "font-weight"
            | "font-style"
            | "font-stretch"
            | "white-space"
            | "direction"
            | "float"
            | "text-transform"
            | "cursor"
            | "isolation"
            | "flex-direction"
            | "flex-wrap"
            | "justify-content"
            | "align-items"
            | "flex-grow"
            | "flex-shrink"
            | "flex-basis"
            | "row-gap"
            | "column-gap"
            | "grid-template-columns"
            | "grid-template-rows"
            | "margin"
            | "padding"
            | "border-radius"
            | "background"
            | "flex"
            | "gap"
            | "grid-column"
            | "grid-row"
            | "container"
            | "container-type"
            | "container-name"
            | "-webkit-text-security"
    )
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
    if !flags.color_set {
        style.color = parent_style.color;
        if let Some(parent_c4) = parent_style
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("color"))
        {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert("color".to_owned(), parent_c4.clone());
        }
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
        "font-size" | "font" | "direction" | "writing-mode" | "all"
    )
}

pub(super) fn apply_container_filters(
    style: &mut ComputedStyle,
    ordered_decls: &[&Declaration],
    props: Option<&CustomPropScope>,
    container: &ContainerSize,
) {
    for &decl in ordered_decls {
        if decl.property.as_ref() != "filter" && decl.property.as_ref() != "backdrop-filter" {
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
        apply_cascaded_declaration_var(style, flags, decl, &value, origins.parent);
        return;
    }
    let value = value.trim().to_ascii_lowercase();
    for (name, value) in expand_shorthand(&decl.property, &value).unwrap_or_default() {
        apply_cascaded_declaration(style, flags, physical_name_for_mode(name, wm, rtl), &value);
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
}
