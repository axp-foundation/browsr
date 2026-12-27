//! Cascaded font, direction, shorthand, CSS-wide keyword, and rare declaration application.

use super::cascade_wide::apply_css_wide_keyword;
use super::keyframes::apply_animation_declaration;
use super::parser::{apply_declaration, apply_declaration_normalized};
use super::presentation::{parse_css_direction, parse_font_family_list};
use super::rare_style::set_rare_value;
use super::shorthands::apply_shorthand_declaration;
use super::types::{ComputedStyle, InheritedFlags};
use super::ua_defaults::{
    parse_font_size, parse_font_stretch, parse_font_style, parse_font_weight,
};

pub(super) fn apply_cascaded_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
    parent_style: &ComputedStyle,
) {
    if apply_css_wide_keyword(style, flags, property, normalized_value, parent_style) {
        return;
    }
    if apply_shorthand_declaration(style, flags, property, normalized_value) {
        return;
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
        p if apply_animation_declaration(style, p, raw_value) => {
            let _ = set_rare_value(&mut style.rare, p, raw_value, style.color);
        }
        _ => {
            record_extra_longhand(style, property, raw_value, normalized_value);
            apply_declaration_normalized(style, flags, property, normalized_value);
        }
    }
}

pub(super) fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
    parent_style: &ComputedStyle,
) {
    let norm = value.trim().to_ascii_lowercase();
    if apply_css_wide_keyword(style, flags, property, &norm, parent_style) {
        return;
    }
    if apply_shorthand_declaration(style, flags, property, &norm) {
        return;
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
        p if apply_animation_declaration(style, p, value) => {
            let _ = set_rare_value(&mut style.rare, p, value, style.color);
        }
        _ => {
            record_extra_longhand(style, property, value, &norm);
            apply_declaration(style, flags, property, value);
        }
    }
}

/// Store longhands that are not fully represented by dedicated core `ComputedStyle` fields.
fn record_extra_longhand(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    normalized_value: &str,
) {
    if is_core_only_property(property) {
        return;
    }
    let chosen = if matches!(
        property,
        "content"
            | "grid-template-areas"
            | "transform"
            | "filter"
            | "backdrop-filter"
            | "clip-path"
    ) {
        raw_value
    } else {
        normalized_value
    };
    let _ = set_rare_value(&mut style.rare, property, chosen, style.color);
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
