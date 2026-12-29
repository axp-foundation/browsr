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
    super::anim_eval::set_current_parent_style(style.animation.is_some().then_some(parent_style));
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

    #[test]
    fn contains_cq_unit_and_decl_flags() {
        assert!(super::contains_cq_unit("10cqw"));
        assert!(super::contains_cq_unit("calc(5CQH + 1px)"));
        assert!(super::contains_cq_unit("2cqi"));
        assert!(super::contains_cq_unit("3cqb"));
        assert!(super::contains_cq_unit("4cqmin"));
        assert!(super::contains_cq_unit("5CQMAX"));
        assert!(!super::contains_cq_unit("10px"));
        assert!(!super::contains_cq_unit("cq"));
        assert!(!super::contains_cq_unit("cqx"));

        let cq_decl = super::build_declaration(
            Arc::from("filter"),
            Arc::from("blur(2cqw)"),
            Arc::from("blur(2cqw)"),
            false,
            false,
        );
        assert!(cq_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));
        assert!(!cq_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));

        let rev_decl = super::build_declaration(
            Arc::from("color"),
            Arc::from("revert-layer"),
            Arc::from("revert-layer"),
            false,
            false,
        );
        assert!(rev_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));
        assert!(!rev_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));

        let plain_decl = super::build_declaration(
            Arc::from("color"),
            Arc::from("red"),
            Arc::from("red"),
            false,
            false,
        );
        assert!(!plain_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));
        assert!(!plain_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));
    }

    #[test]
    fn revert_in_var_fallback_restores_ua_for_shorthand_and_longhand() {
        let parent = ComputedStyle::default();
        let ua = ComputedStyle {
            display: Display::Block,
            display_computed: Some("block".into()),
            margin: crate::css::types::BoxEdges {
                top: 8.0,
                right: 8.0,
                bottom: 8.0,
                left: 8.0,
            },
            ..ComputedStyle::default()
        };
        let origins = CascadeOrigins {
            parent: &parent,
            ua: &ua,
            prev_layer: None,
        };
        let mut style = ComputedStyle {
            display: Display::Grid,
            display_computed: Some("grid".into()),
            margin: crate::css::types::BoxEdges {
                top: -1.0,
                right: -1.0,
                bottom: -1.0,
                left: -1.0,
            },
            ..ComputedStyle::default()
        };
        let mut flags = InheritedFlags::default();

        let margin_decl = build_declaration(
            Arc::from("margin"),
            Arc::from("var(--unknown, revert)"),
            Arc::from("var(--unknown, revert)"),
            false,
            true,
        );
        apply_with_vars(&mut style, &mut flags, &origins, &margin_decl, None, None);
        assert_eq!(style.margin.top, 8.0);
        assert_eq!(style.margin.right, 8.0);
        assert_eq!(style.margin.bottom, 8.0);
        assert_eq!(style.margin.left, 8.0);

        let display_decl = build_declaration(
            Arc::from("display"),
            Arc::from("var(--unknown, revert)"),
            Arc::from("var(--unknown, revert)"),
            false,
            true,
        );
        apply_with_vars(&mut style, &mut flags, &origins, &display_decl, None, None);
        assert_eq!(style.display, Display::Block);
        assert_eq!(style.display_computed.as_deref(), Some("block"));
    }

    #[test]
    fn baseline_source_persists_valid_values_and_is_non_inherited() {
        use super::super::types::BaselineSource;
        let ua = ComputedStyle::default();
        let mut parent = ComputedStyle::default();
        let mut pflags = InheritedFlags::default();
        let origins = CascadeOrigins {
            parent: &ua,
            ua: &ua,
            prev_layer: None,
        };
        assert_eq!(parent.baseline_source(), BaselineSource::Auto);
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &origins,
            "baseline-source",
            "first",
            "first",
        );
        assert_eq!(parent.baseline_source(), BaselineSource::First);
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &origins,
            "baseline-source",
            "bogus",
            "bogus",
        );
        assert_eq!(parent.baseline_source(), BaselineSource::First);
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &origins,
            "baseline-source",
            "last",
            "last",
        );
        assert_eq!(parent.baseline_source(), BaselineSource::Last);

        let mut child = ComputedStyle::default();
        apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
        assert_eq!(child.baseline_source(), BaselineSource::Auto);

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
            "baseline-source",
            "inherit",
            "inherit",
        );
        assert_eq!(child.baseline_source(), BaselineSource::Last);
        apply_cascaded_declaration_with_origins(
            &mut child,
            &mut cflags,
            &corigins,
            "baseline-source",
            "unset",
            "unset",
        );
        assert_eq!(child.baseline_source(), BaselineSource::Auto);
    }
}
