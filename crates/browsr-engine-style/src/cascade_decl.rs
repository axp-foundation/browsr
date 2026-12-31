//! Cascaded font, direction, shorthand, CSS-wide keyword, and rare declaration application.

use std::sync::Arc;

use super::cascade_wide::apply_css_wide_keyword_with_id;
use super::color_value::record_computed_color;
use super::expand::WideKeyword;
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
use super::wide_keywords::{apply_wide_keyword_longhand_with_layer, mark_wide_keyword_flag};
use crate::dom::{NodeKind, NodeSlot, SlabDom};

/// Authoritative ancestor and rollback styles used when resolving CSS-wide keywords.
pub(super) struct CascadeOrigins<'a> {
    /// Computed style of the parent element (`inherit` / inherited `unset`).
    pub(super) parent: &'a ComputedStyle,
    /// User-agent default style for this element (`revert`).
    pub(super) ua: &'a ComputedStyle,
    /// Optional previous cascade layer style (`revert-layer`).
    pub(super) prev_layer: Option<&'a ComputedStyle>,
}

pub(super) use super::cascade_decl_ext::{
    apply_all_wide_keyword, apply_computed_color_wide_keyword, apply_container_declaration,
    apply_container_filters, apply_gap_declaration, apply_gap_wide_keyword,
    apply_intrinsic_wide_keyword, apply_with_vars, inherit_text_decor_props,
    partition_inline_decls, resolves_first,
};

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

/// Return `true` when `s` contains an ASCII container-query length unit (`cqw`, `cqh`, `cqi`,
/// `cqb`, `cqmin`, or `cqmax`) case-insensitively without allocating.
pub(super) fn contains_cq_unit(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 3 {
        return false;
    }
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i].eq_ignore_ascii_case(&b'c') && bytes[i + 1].eq_ignore_ascii_case(&b'q') {
            let tail = &bytes[i + 2..];
            let next = tail[0].to_ascii_lowercase();
            if matches!(next, b'w' | b'h' | b'i' | b'b') {
                return true;
            }
            if tail.len() >= 3
                && (tail[..3].eq_ignore_ascii_case(b"min")
                    || tail[..3].eq_ignore_ascii_case(b"max"))
            {
                return true;
            }
        }
        i += 1;
    }
    false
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
        if !has_var && normalized_value.eq_ignore_ascii_case("revert-layer") {
            bits |= DeclFlags::IS_REVERT_LAYER;
        }
        if !has_var && contains_cq_unit(&normalized_value) {
            bits |= DeclFlags::HAS_CQ_UNIT;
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
        var_template: None,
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
    if super::units_font::apply_wave_computed_prop(
        style,
        flags,
        property,
        raw_value,
        normalized_value,
    ) {
        return;
    }
    super::units_font::apply_masking_computed_prop(style, property, normalized_value);
    if (matches!(
        property,
        "text-align-last"
            | "perspective-origin"
            | "alignment-baseline"
            | "dominant-baseline"
            | "baseline-source"
            | "transform-box"
            | "caret-shape"
            | "appearance"
            | "resize"
            | "user-select"
            | "line-break"
            | "initial-letters"
            | "initial-letters-align"
            | "initial-letters-wrap"
            | "initial-sizing"
    ) && super::validate_property_value(property, normalized_value))
        || (property == "text-orientation"
            && matches!(normalized_value, "mixed" | "upright" | "sideways"))
    {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert(property.to_owned(), normalized_value.to_owned());
    } else if property == "text-combine-upright" {
        let lower = normalized_value.trim().to_ascii_lowercase();
        let canonical = if lower == "none" || lower == "all" {
            Some(lower)
        } else if lower == "digits" {
            Some("digits 2".to_owned())
        } else if let Some(rest) = lower
            .strip_prefix("digits")
            .filter(|r| r.starts_with(char::is_whitespace))
            && let Some(n) = super::units::parse_integer(rest.trim())
            && (2..=4).contains(&n)
        {
            Some(format!("digits {n}"))
        } else {
            None
        };
        if let Some(val) = canonical {
            style
                .computed_colors
                .get_or_insert_with(Box::default)
                .insert(property.to_owned(), val);
        }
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
        "grid-area" => {
            let _ = apply_shorthand_declaration(style, flags, property, normalized_value);
        }
        "container" | "container-name" | "container-type" => {
            apply_container_declaration(style, property, raw_value);
        }
        p if apply_wave1_declaration(style, flags, p, raw_value, normalized_value) => {}
        p if apply_animation_declaration(style, p, raw_value) => {}
        _ => return false,
    }
    true
}

pub(super) fn apply_cascaded_declaration_var(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    decl: &Declaration,
    value: &str,
    origins: &CascadeOrigins<'_>,
) {
    let property = decl.property.as_ref();
    let norm = value.trim().to_ascii_lowercase();
    if apply_css_wide_keyword_with_id(style, flags, origins, property, &norm, decl.longhand_id) {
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
    let _parent_font_size = origins.parent.font_size;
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
        "perspective-origin" | "baseline-source" => {
            if super::validate_property_value(property, &norm) {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert(property.to_owned(), norm);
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
        super::color_value::copy_computed_color_key(style, Some(parent_style), "text-indent", None);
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
    blockify_flex_grid_item(style, parent_style);
}

fn blockify_flex_grid_item(style: &mut ComputedStyle, parent_style: &ComputedStyle) {
    use super::types::Display;
    if !matches!(parent_style.display, Display::Flex | Display::Grid)
        || matches!(style.display, Display::None | Display::Contents)
    {
        return;
    }
    let raw = style
        .display_computed
        .as_deref()
        .unwrap_or(match style.display {
            Display::Block => "block",
            Display::Inline => "inline",
            Display::Flex => "flex",
            Display::Grid => "grid",
            Display::Table => "table",
            Display::TableRow => "table-row",
            Display::TableCell => "table-cell",
            Display::FlowRoot => "flow-root",
            Display::None => "none",
            Display::Contents => "contents",
        });
    let blockified = super::display_parse::blockify_display_value(raw);
    if blockified != raw {
        style.display_computed = Some(blockified.into());
        style.display = match blockified {
            "flex" => Display::Flex,
            "grid" => Display::Grid,
            "table" => Display::Table,
            "flow-root" => Display::FlowRoot,
            _ => Display::Block,
        };
    }
}

#[cfg(test)]
#[cfg(test)]
#[path = "cascade_decl_tests.rs"]
mod tests;
