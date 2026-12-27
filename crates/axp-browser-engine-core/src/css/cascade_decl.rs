//! Cascaded font, direction, shorthand, CSS-wide keyword, and rare declaration application.

use std::sync::Arc;

use super::cascade_wide::{apply_css_wide_keyword_by_id, apply_css_wide_keyword_with_id};
use super::keyframes::apply_animation_declaration;
use super::longhands::lookup_longhand_id;
use super::parser::{apply_declaration, apply_declaration_normalized};
use super::presentation::{parse_css_direction, parse_font_family_list};
use super::rare_style::{set_rare_by_id, set_rare_from_arc};
use super::shorthands::apply_shorthand_declaration;
use super::types::{
    ComputedStyle, CssWideKeyword, DeclFlags, Declaration, InheritedFlags, NO_LONGHAND,
};
use super::ua_defaults::{
    parse_font_size, parse_font_stretch, parse_font_style, parse_font_weight,
};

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

pub(super) fn apply_cascaded_declaration_fast(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    decl: &Declaration,
    parent_style: &ComputedStyle,
) {
    let property = decl.property.as_ref();
    let raw_value = decl.value.as_ref();
    let normalized_value = decl.normalized_value.as_ref();
    if decl.wide != CssWideKeyword::None {
        apply_css_wide_keyword_by_id(
            style,
            flags,
            property,
            decl.wide,
            decl.longhand_id,
            parent_style,
        );
        return;
    }
    if decl.flags.has(DeclFlags::IS_SHORTHAND) {
        let _ = apply_shorthand_declaration(style, flags, property, normalized_value);
        return;
    }
    if decl.flags.has(DeclFlags::IS_ANIMATION)
        && apply_animation_declaration(style, property, raw_value)
    {
        if decl.longhand_id != NO_LONGHAND {
            set_rare_from_arc(&mut style.rare, decl.longhand_id, &decl.value, style.color);
        }
        return;
    }
    if !decl.flags.has(DeclFlags::IS_CORE_ONLY) && decl.longhand_id != NO_LONGHAND {
        let chosen = if decl.flags.has(DeclFlags::RARE_USE_RAW) {
            &decl.value
        } else {
            &decl.normalized_value
        };
        set_rare_from_arc(&mut style.rare, decl.longhand_id, chosen, style.color);
    }
    let parent_font_size = parent_style.font_size;
    match property {
        "font-size" => {
            if let Some(px) = parse_font_size(normalized_value, parent_font_size) {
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
    let parent_font_size = parent_style.font_size;
    match property {
        "font-size" => {
            if let Some(px) = parse_font_size(value, parent_font_size) {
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
