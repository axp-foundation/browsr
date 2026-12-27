//! Application of CSS-wide keywords (`initial`, `inherit`, `unset`, `revert`, `revert-layer`)
//! and the `all` shorthand per longhand property.

#![allow(dead_code)]

use crate::text_shaping::TextDirection;

use super::background_props::{
    BackgroundBox, BackgroundLayer, BackgroundPosition, BackgroundRepeat, BackgroundSize,
    BorderImageSpec,
};
use super::border_props::BorderSideKey;
use super::expand::{WideKeyword, canonical_name, physical_name_for_mode, shorthand_longhands};
use super::keyframes::AnimationSpec;
use super::parser_props::sync_legacy_border_fields;
use super::property_table::lookup_property;
use super::property_table_data::PropertyValueKind;
use super::types::{ComputedStyle, GridTracks, InheritedFlags};

const ALL_SIDES: [BorderSideKey; 4] = [
    BorderSideKey::Top,
    BorderSideKey::Right,
    BorderSideKey::Bottom,
    BorderSideKey::Left,
];

/// Apply a CSS-wide keyword to a single property (longhand or shorthand) on `style`.
///
/// Uses `ComputedStyle::default()` for `initial`, `parent` for `inherit`,
/// `ua` for `revert`, and picks `inherit` vs `initial` for `unset` from
/// `lookup_property(prop).map(|m| m.inherited)`.
///
/// Returns `true` when `prop` is handled.
pub(crate) fn apply_wide_keyword_longhand(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    ua: &ComputedStyle,
    prop: &str,
    kw: WideKeyword,
) -> bool {
    apply_wide_keyword_longhand_with_layer(style, parent, ua, None, prop, kw)
}

/// Apply a CSS-wide keyword to a single property with an optional previous cascade layer style.
///
/// When `kw` is [`WideKeyword::Revert`] and `prev_layer` is `Some(layer)`, values roll back to
/// `layer` (matching `revert-layer` semantics); otherwise they roll back to `ua`.
///
/// Returns `true` when `prop` is handled.
pub(crate) fn apply_wide_keyword_longhand_with_layer(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    ua: &ComputedStyle,
    prev_layer: Option<&ComputedStyle>,
    prop: &str,
    kw: WideKeyword,
) -> bool {
    let lower = prop.trim().to_ascii_lowercase();
    let canonical = canonical_name(&lower);
    if canonical == "all" {
        apply_all_shorthand_with_layer(style, parent, ua, prev_layer, kw);
        return true;
    }

    let initial = ComputedStyle::default();
    let effective = resolve_effective_keyword(canonical, kw);
    let src = match effective {
        WideKeyword::Initial | WideKeyword::Unset => &initial,
        WideKeyword::Inherit => parent,
        WideKeyword::Revert => prev_layer.unwrap_or(ua),
    };

    if let Some(longhands) = shorthand_longhands(canonical) {
        let mut any = false;
        for &longhand in longhands {
            any |=
                apply_wide_keyword_longhand_with_layer(style, parent, ua, prev_layer, longhand, kw);
        }
        return any;
    }

    let rtl = style.direction == Some(TextDirection::Rtl);
    let phys = physical_name_for_mode(canonical, style.writing_mode, rtl);
    if copy_longhand(style, src, phys) {
        return true;
    }
    lookup_property(phys).is_some_and(|meta| meta.kind == PropertyValueKind::Wave4)
}

/// Apply a CSS-wide keyword via the `all` shorthand.
///
/// Per CSS Cascade §3.1, `all` resets every CSS property except `direction` and `unicode-bidi`.
/// Non-CSS cached fields (`root_font_size`, `after_ends_with_space`) are also preserved.
pub(crate) fn apply_all_shorthand(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    ua: &ComputedStyle,
    kw: WideKeyword,
) {
    apply_all_shorthand_with_layer(style, parent, ua, None, kw);
}

/// Apply a CSS-wide keyword via the `all` shorthand with an optional previous cascade layer style.
///
/// Per CSS Cascade §3.1, `direction` and `unicode-bidi` are preserved.
pub(crate) fn apply_all_shorthand_with_layer(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    ua: &ComputedStyle,
    prev_layer: Option<&ComputedStyle>,
    kw: WideKeyword,
) {
    let saved_direction = style.direction;
    let saved_unicode_bidi = style.unicode_bidi;
    let saved_root_font_size = style.root_font_size;
    let saved_after_ws = style.after_ends_with_space;

    match kw {
        WideKeyword::Initial => *style = ComputedStyle::default(),
        WideKeyword::Inherit => *style = parent.clone(),
        WideKeyword::Revert => *style = prev_layer.unwrap_or(ua).clone(),
        WideKeyword::Unset => {
            *style = ComputedStyle::default();
            copy_all_inherited(style, parent);
        }
    }

    style.direction = saved_direction;
    style.unicode_bidi = saved_unicode_bidi;
    style.root_font_size = saved_root_font_size;
    style.after_ends_with_space = saved_after_ws;
}

/// Mark the [`InheritedFlags`] bit matching `prop` so inherited fallback does not overwrite it.
pub(super) fn mark_wide_keyword_flag(flags: &mut InheritedFlags, prop: &str) {
    let lower = prop.trim().to_ascii_lowercase();
    match canonical_name(&lower) {
        "visibility" => flags.visibility_set = true,
        "pointer-events" => flags.pointer_events_set = true,
        "-webkit-text-security" => flags.text_security_set = true,
        "color" => flags.color_set = true,
        "caret-color" => flags.caret_color_set = true,
        "font-size" => flags.font_size_set = true,
        "white-space" => flags.white_space_set = true,
        "direction" => flags.direction_set = true,
        "writing-mode" => flags.writing_mode_set = true,
        "text-transform" => flags.text_transform_set = true,
        "cursor" => flags.cursor_set = true,
        "line-height" => flags.line_height_set = true,
        "text-align" => flags.text_align_set = true,
        "letter-spacing" => flags.letter_spacing_set = true,
        "word-spacing" => flags.word_spacing_set = true,
        "text-indent" => flags.text_indent_set = true,
        "text-shadow" => flags.text_shadows_set = true,
        "font-variant" => flags.font_variant_set = true,
        "font-feature-settings" => flags.font_feature_settings_set = true,
        "font" => {
            flags.font_size_set = true;
            flags.line_height_set = true;
            flags.font_variant_set = true;
        }
        "all" => mark_all_inherited_flags(flags),
        _ => {}
    }
}

/// Mark every [`InheritedFlags`] bit except `direction_set` (preserved by `all`).
pub(super) fn mark_all_inherited_flags(flags: &mut InheritedFlags) {
    flags.visibility_set = true;
    flags.pointer_events_set = true;
    flags.text_security_set = true;
    flags.color_set = true;
    flags.caret_color_set = true;
    flags.font_size_set = true;
    flags.white_space_set = true;
    flags.text_transform_set = true;
    flags.cursor_set = true;
    flags.line_height_set = true;
    flags.text_align_set = true;
    flags.letter_spacing_set = true;
    flags.word_spacing_set = true;
    flags.text_indent_set = true;
    flags.text_shadows_set = true;
    flags.font_variant_set = true;
    flags.font_feature_settings_set = true;
}

fn resolve_effective_keyword(canonical: &str, kw: WideKeyword) -> WideKeyword {
    if kw != WideKeyword::Unset {
        return kw;
    }
    if lookup_property(canonical).is_some_and(|meta| meta.inherited) {
        WideKeyword::Inherit
    } else {
        WideKeyword::Initial
    }
}

fn copy_all_inherited(dst: &mut ComputedStyle, src: &ComputedStyle) {
    dst.visibility = src.visibility;
    dst.pointer_events_none = src.pointer_events_none;
    dst.webkit_text_security = src.webkit_text_security;
    dst.color = src.color;
    dst.font_size = src.font_size;
    dst.font_family = src.font_family.clone();
    dst.font_weight = src.font_weight;
    dst.font_italic = src.font_italic;
    dst.font_stretch = src.font_stretch;
    dst.font_variant = src.font_variant;
    dst.font_feature_settings = src.font_feature_settings.clone();
    dst.line_height = src.line_height;
    dst.text_align = src.text_align;
    dst.letter_spacing = src.letter_spacing;
    dst.word_spacing = src.word_spacing;
    dst.text_indent = src.text_indent;
    dst.text_decoration.underline_offset = src.text_decoration.underline_offset;
    dst.text_shadows = src.text_shadows.clone();
    dst.white_space = src.white_space;
    dst.text_transform = src.text_transform;
    dst.cursor = src.cursor;
    dst.list_style_image = src.list_style_image.clone();
    dst.list_style_type = src.list_style_type.clone();
    dst.list_style_position = src.list_style_position;
    dst.quotes = src.quotes.clone();
}

fn copy_longhand(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    copy_box_prop(dst, src, prop)
        || copy_sizing_spacing_prop(dst, src, prop)
        || copy_background_effect_prop(dst, src, prop)
        || copy_border_prop(dst, src, prop)
        || copy_border_radius_prop(dst, src, prop)
        || copy_border_image_prop(dst, src, prop)
        || copy_outline_prop(dst, src, prop)
        || copy_text_prop(dst, src, prop)
        || copy_font_prop(dst, src, prop)
        || copy_flex_grid_prop(dst, src, prop)
        || copy_animation_container_prop(dst, src, prop)
}

fn copy_box_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "display" => {
            dst.display = src.display;
            dst.display_computed = src.display_computed.clone();
        }
        "visibility" => dst.visibility = src.visibility,
        "opacity" => dst.opacity = src.opacity,
        "position" => dst.position = src.position,
        "z-index" => dst.z_index = src.z_index,
        "pointer-events" => dst.pointer_events_none = src.pointer_events_none,
        "overflow-x" => dst.overflow_x = src.overflow_x,
        "overflow-y" => dst.overflow_y = src.overflow_y,
        "text-overflow" => dst.text_overflow_ellipsis = src.text_overflow_ellipsis,
        "box-sizing" => dst.border_box_sizing = src.border_box_sizing,
        "isolation" => dst.isolation_isolate = src.isolation_isolate,
        "contain" => dst.contain_paint = src.contain_paint,
        "float" => dst.float = src.float,
        "clear" => dst.clear = src.clear,
        "writing-mode" => dst.writing_mode = src.writing_mode,
        "cursor" => dst.cursor = src.cursor,
        "direction" => dst.direction = src.direction,
        "unicode-bidi" => dst.unicode_bidi = src.unicode_bidi,
        "content" => dst.content = src.content.clone(),
        "counter-reset" => dst.counter_reset.clone_from(&src.counter_reset),
        "counter-increment" => dst.counter_increment.clone_from(&src.counter_increment),
        "counter-set" => dst.counter_set.clone_from(&src.counter_set),
        "list-style" => {
            dst.list_style_type = src.list_style_type.clone();
            dst.list_style_position = src.list_style_position;
            dst.list_style_image = src.list_style_image.clone();
        }
        "list-style-type" => dst.list_style_type = src.list_style_type.clone(),
        "list-style-position" => dst.list_style_position = src.list_style_position,
        "quotes" => dst.quotes = src.quotes.clone(),
        "transition"
        | "transition-property"
        | "transition-duration"
        | "transition-timing-function"
        | "transition-delay"
        | "transition-behavior" => dst.transitions.clone_from(&src.transitions),
        "mix-blend-mode" => dst.mix_blend_mode = src.mix_blend_mode,
        "transform-origin" => dst.transform_origin = src.transform_origin,
        "transform-style" => dst.transform_style = src.transform_style,
        "backface-visibility" => dst.backface_visibility = src.backface_visibility,
        "scroll-behavior" => dst.scroll_behavior = src.scroll_behavior,
        "overscroll-behavior" => dst.overscroll_behavior = src.overscroll_behavior,
        "overscroll-behavior-x" => dst.overscroll_behavior.x = src.overscroll_behavior.x,
        "overscroll-behavior-y" => dst.overscroll_behavior.y = src.overscroll_behavior.y,
        "table-layout" => dst.table_props.table_layout = src.table_props.table_layout,
        "border-collapse" => dst.table_props.border_collapse = src.table_props.border_collapse,
        "border-spacing" => dst.table_props.border_spacing = src.table_props.border_spacing,
        "caption-side" => dst.table_props.caption_side = src.table_props.caption_side,
        "empty-cells" => dst.table_props.empty_cells = src.table_props.empty_cells,
        "grid-auto-rows" => dst.grid_auto_rows.clone_from(&src.grid_auto_rows),
        "grid-auto-columns" => dst.grid_auto_columns.clone_from(&src.grid_auto_columns),
        "grid-auto-flow" => dst.grid_auto_flow = src.grid_auto_flow,
        "grid-template-areas" => dst.grid_template_areas.clone_from(&src.grid_template_areas),
        "column-count" | "column-width" | "columns" | "column-rule" | "column-rule-width"
        | "column-rule-style" | "column-rule-color" | "column-span" | "column-fill" => {
            dst.multicol.clone_from(&src.multicol);
        }
        _ => return false,
    }
    true
}

fn copy_sizing_spacing_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "width" => dst.width = src.width,
        "height" => dst.height = src.height,
        "min-width" => dst.min_width = src.min_width,
        "max-width" => dst.max_width = src.max_width,
        "min-height" => dst.min_height = src.min_height,
        "max-height" => dst.max_height = src.max_height,
        "aspect-ratio" => dst.aspect_ratio = src.aspect_ratio,
        "top" => dst.top = src.top,
        "right" => dst.right = src.right,
        "bottom" => dst.bottom = src.bottom,
        "left" => dst.left = src.left,
        "margin-top" => {
            dst.margin.top = src.margin.top;
            dst.margin_auto.top = src.margin_auto.top;
            dst.margin_lengths[0] = src.margin_lengths[0];
        }
        "margin-right" => {
            dst.margin.right = src.margin.right;
            dst.margin_auto.right = src.margin_auto.right;
            dst.margin_lengths[1] = src.margin_lengths[1];
        }
        "margin-bottom" => {
            dst.margin.bottom = src.margin.bottom;
            dst.margin_auto.bottom = src.margin_auto.bottom;
            dst.margin_lengths[2] = src.margin_lengths[2];
        }
        "margin-left" => {
            dst.margin.left = src.margin.left;
            dst.margin_auto.left = src.margin_auto.left;
            dst.margin_lengths[3] = src.margin_lengths[3];
        }
        "padding-top" => {
            dst.padding.top = src.padding.top;
            dst.padding_lengths[0] = src.padding_lengths[0];
        }
        "padding-right" => {
            dst.padding.right = src.padding.right;
            dst.padding_lengths[1] = src.padding_lengths[1];
        }
        "padding-bottom" => {
            dst.padding.bottom = src.padding.bottom;
            dst.padding_lengths[2] = src.padding_lengths[2];
        }
        "padding-left" => {
            dst.padding.left = src.padding.left;
            dst.padding_lengths[3] = src.padding_lengths[3];
        }
        _ => return false,
    }
    true
}

fn copy_background_effect_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "color" => dst.color = src.color,
        "background" => {
            dst.background = src.background;
            dst.background_gradient = src.background_gradient.clone();
            dst.background_layers = src.background_layers.clone();
        }
        "background-color" => dst.background = src.background,
        "background-image" => {
            dst.background_gradient = src.background_gradient.clone();
            if src.background_layers.is_empty() {
                dst.background_layers.clear();
            } else {
                let len = dst.background_layers.len().max(src.background_layers.len());
                dst.background_layers
                    .resize_with(len, BackgroundLayer::default);
                for (i, layer) in dst.background_layers.iter_mut().enumerate() {
                    layer.image = src
                        .background_layers
                        .get(i)
                        .map_or_else(Default::default, |l| l.image.clone());
                }
            }
        }
        "background-size" => copy_bg_layer_field(dst, src, |d, s| {
            d.size = s.map_or(BackgroundSize::Auto, |l| l.size);
        }),
        "background-position" => copy_bg_layer_field(dst, src, |d, s| {
            d.position = s.map_or_else(BackgroundPosition::default, |l| l.position);
        }),
        "background-position-x" => copy_bg_layer_field(dst, src, |d, s| {
            d.position.x = s.map_or_else(|| BackgroundPosition::default().x, |l| l.position.x);
        }),
        "background-position-y" => copy_bg_layer_field(dst, src, |d, s| {
            d.position.y = s.map_or_else(|| BackgroundPosition::default().y, |l| l.position.y);
        }),
        "background-repeat" => copy_bg_layer_field(dst, src, |d, s| {
            d.repeat = s.map_or_else(BackgroundRepeat::default, |l| l.repeat);
        }),
        "background-origin" => copy_bg_layer_field(dst, src, |d, s| {
            d.origin = s.map_or(BackgroundBox::PaddingBox, |l| l.origin);
        }),
        "background-clip" => copy_bg_layer_field(dst, src, |d, s| {
            d.clip = s.map_or(BackgroundBox::BorderBox, |l| l.clip);
        }),
        "object-fit" => dst.object_fit = src.object_fit,
        "object-position" => dst.object_position = src.object_position,
        "clip-path" => {
            dst.clip_path = src.clip_path.clone();
            dst.has_clip_path = src.has_clip_path;
        }
        "filter" => {
            dst.filters = src.filters.clone();
            dst.has_filter = src.has_filter;
        }
        "backdrop-filter" => {
            dst.backdrop_filters = src.backdrop_filters.clone();
        }
        "transform" => {
            dst.transform = src.transform;
            dst.has_transform = src.has_transform;
        }
        "mask" | "mask-image" => dst.mask_image = src.mask_image.clone(),
        "list-style-image" => dst.list_style_image = src.list_style_image.clone(),
        _ => return false,
    }
    true
}

fn copy_bg_layer_field(
    dst: &mut ComputedStyle,
    src: &ComputedStyle,
    f: impl Fn(&mut BackgroundLayer, Option<&BackgroundLayer>),
) {
    let target_len = dst.background_layers.len().max(src.background_layers.len());
    if target_len == 0 {
        return;
    }
    dst.background_layers
        .resize_with(target_len, BackgroundLayer::default);
    for (i, layer) in dst.background_layers.iter_mut().enumerate() {
        f(layer, src.background_layers.get(i));
    }
}

fn side_key(side: &str) -> BorderSideKey {
    match side {
        "right" => BorderSideKey::Right,
        "bottom" => BorderSideKey::Bottom,
        "left" => BorderSideKey::Left,
        _ => BorderSideKey::Top,
    }
}

fn copy_border_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "border" => dst.border_sides = src.border_sides,
        "border-width" => {
            for k in ALL_SIDES {
                dst.border_sides.side_mut(k).width = src.border_sides.side(k).width;
            }
        }
        "border-style" => {
            for k in ALL_SIDES {
                dst.border_sides.side_mut(k).style = src.border_sides.side(k).style;
            }
        }
        "border-color" => {
            for k in ALL_SIDES {
                dst.border_sides.side_mut(k).color = src.border_sides.side(k).color;
            }
        }
        _ => {
            let Some(rest) = prop.strip_prefix("border-") else {
                return false;
            };
            if matches!(rest, "top" | "right" | "bottom" | "left") {
                let k = side_key(rest);
                *dst.border_sides.side_mut(k) = src.border_sides.side(k);
            } else {
                let Some((side, sub)) = rest.split_once('-') else {
                    return false;
                };
                if !matches!(side, "top" | "right" | "bottom" | "left") {
                    return false;
                }
                let k = side_key(side);
                match sub {
                    "width" => {
                        dst.border_sides.side_mut(k).width = src.border_sides.side(k).width;
                    }
                    "style" => {
                        dst.border_sides.side_mut(k).style = src.border_sides.side(k).style;
                    }
                    "color" => {
                        dst.border_sides.side_mut(k).color = src.border_sides.side(k).color;
                    }
                    _ => return false,
                }
            }
        }
    }
    sync_legacy_border_fields(dst);
    true
}

fn copy_border_radius_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "border-radius" => dst.border_radii = src.border_radii,
        "border-top-left-radius" => dst.border_radii.top_left = src.border_radii.top_left,
        "border-top-right-radius" => dst.border_radii.top_right = src.border_radii.top_right,
        "border-bottom-right-radius" => {
            dst.border_radii.bottom_right = src.border_radii.bottom_right;
        }
        "border-bottom-left-radius" => {
            dst.border_radii.bottom_left = src.border_radii.bottom_left;
        }
        _ => return false,
    }
    dst.border_radius = dst.border_radii.top_left.rx;
    true
}

fn copy_border_image_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    if prop == "border-image" {
        dst.border_image = src.border_image.clone();
        return true;
    }
    if !matches!(
        prop,
        "border-image-source"
            | "border-image-slice"
            | "border-image-width"
            | "border-image-outset"
            | "border-image-repeat"
    ) {
        return false;
    }
    let def = BorderImageSpec::default();
    let s = src.border_image.as_deref().unwrap_or(&def);
    if src.border_image.is_none() && dst.border_image.is_none() {
        return true;
    }
    let d = dst
        .border_image
        .get_or_insert_with(|| Box::new(BorderImageSpec::default()));
    match prop {
        "border-image-source" => d.source = s.source.clone(),
        "border-image-slice" => {
            d.slice = s.slice;
            d.slice_pct = s.slice_pct;
            d.slice_fill = s.slice_fill;
        }
        "border-image-width" => d.width = s.width,
        "border-image-outset" => d.outset = s.outset,
        "border-image-repeat" => {
            d.repeat_x = s.repeat_x;
            d.repeat_y = s.repeat_y;
        }
        _ => return false,
    }
    if d.as_ref() == &def {
        dst.border_image = None;
    }
    true
}

fn copy_outline_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "outline" => dst.outline = src.outline,
        "outline-width" => dst.outline.width = src.outline.width,
        "outline-style" => dst.outline.style = src.outline.style,
        "outline-color" => dst.outline.color = src.outline.color,
        "outline-offset" => dst.outline.offset = src.outline.offset,
        "box-shadow" => {
            dst.box_shadows = src.box_shadows.clone();
            dst.box_shadow = dst.box_shadows.first().copied();
        }
        _ => return false,
    }
    true
}

fn copy_text_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "line-height" => dst.line_height = src.line_height,
        "text-align" => dst.text_align = src.text_align,
        "letter-spacing" => dst.letter_spacing = src.letter_spacing,
        "word-spacing" => dst.word_spacing = src.word_spacing,
        "text-indent" => dst.text_indent = src.text_indent,
        "text-decoration" => {
            dst.text_decoration.line = src.text_decoration.line;
            dst.text_decoration.style = src.text_decoration.style;
            dst.text_decoration.color = src.text_decoration.color;
            dst.text_decoration.thickness = src.text_decoration.thickness;
            dst.text_decoration.thickness_from_font = src.text_decoration.thickness_from_font;
        }
        "text-decoration-line" => dst.text_decoration.line = src.text_decoration.line,
        "text-decoration-style" => dst.text_decoration.style = src.text_decoration.style,
        "text-decoration-color" => dst.text_decoration.color = src.text_decoration.color,
        "text-decoration-thickness" => {
            dst.text_decoration.thickness = src.text_decoration.thickness;
            dst.text_decoration.thickness_from_font = src.text_decoration.thickness_from_font;
        }
        "text-underline-offset" => {
            dst.text_decoration.underline_offset = src.text_decoration.underline_offset;
        }
        "vertical-align" => dst.vertical_align = src.vertical_align,
        "text-shadow" => dst.text_shadows = src.text_shadows.clone(),
        "white-space" => dst.white_space = src.white_space,
        "text-transform" => dst.text_transform = src.text_transform,
        "-webkit-text-security" => dst.webkit_text_security = src.webkit_text_security,
        _ => return false,
    }
    true
}

fn copy_font_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "font" => {
            dst.font_size = src.font_size;
            dst.font_family = src.font_family.clone();
            dst.font_weight = src.font_weight;
            dst.font_italic = src.font_italic;
            dst.font_stretch = src.font_stretch;
            dst.font_variant = src.font_variant;
            dst.line_height = src.line_height;
        }
        "font-size" => dst.font_size = src.font_size,
        "font-family" => dst.font_family = src.font_family.clone(),
        "font-weight" => dst.font_weight = src.font_weight,
        "font-style" => dst.font_italic = src.font_italic,
        "font-stretch" => dst.font_stretch = src.font_stretch,
        "font-variant" => dst.font_variant = src.font_variant,
        "font-feature-settings" => {
            dst.font_feature_settings = src.font_feature_settings.clone();
        }
        _ => return false,
    }
    true
}

fn copy_flex_grid_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "flex" => {
            dst.flex_grow = src.flex_grow;
            dst.flex_shrink = src.flex_shrink;
            dst.flex_basis = src.flex_basis;
        }
        "flex-direction" => dst.flex_direction = src.flex_direction,
        "flex-wrap" => dst.flex_wrap = src.flex_wrap,
        "flex-grow" => dst.flex_grow = src.flex_grow,
        "flex-shrink" => dst.flex_shrink = src.flex_shrink,
        "flex-basis" => dst.flex_basis = src.flex_basis,
        "order" => dst.order = src.order,
        "justify-content" => dst.justify_content = src.justify_content,
        "align-content" => dst.align_content = src.align_content,
        "align-items" => dst.align_items = src.align_items,
        "justify-items" => dst.justify_items = src.justify_items,
        "align-self" => dst.align_self = src.align_self,
        "justify-self" => dst.justify_self = src.justify_self,
        "row-gap" => dst.row_gap = src.row_gap,
        "column-gap" => dst.column_gap = src.column_gap,
        "grid-template-columns" => copy_grid_template(dst, src, true),
        "grid-template-rows" => copy_grid_template(dst, src, false),
        "grid-column-start" => {
            dst.grid_column.start = src.grid_column.start;
            super::grid_lines::GridNamedLineRefs::copy_slot(
                &mut dst.grid_named_lines,
                &src.grid_named_lines,
                0,
            );
        }
        "grid-column-end" => {
            dst.grid_column.end = src.grid_column.end;
            super::grid_lines::GridNamedLineRefs::copy_slot(
                &mut dst.grid_named_lines,
                &src.grid_named_lines,
                1,
            );
        }
        "grid-row-start" => {
            dst.grid_row.start = src.grid_row.start;
            super::grid_lines::GridNamedLineRefs::copy_slot(
                &mut dst.grid_named_lines,
                &src.grid_named_lines,
                2,
            );
        }
        "grid-row-end" => {
            dst.grid_row.end = src.grid_row.end;
            super::grid_lines::GridNamedLineRefs::copy_slot(
                &mut dst.grid_named_lines,
                &src.grid_named_lines,
                3,
            );
        }
        _ => return false,
    }
    true
}

fn copy_grid_template(dst: &mut ComputedStyle, src: &ComputedStyle, is_cols: bool) {
    let (tracks, tpl) = if is_cols {
        (
            src.grid_template_columns(),
            src.grid_tracks
                .as_deref()
                .and_then(|gt| gt.col_template.clone()),
        )
    } else {
        (
            src.grid_template_rows(),
            src.grid_tracks
                .as_deref()
                .and_then(|gt| gt.row_template.clone()),
        )
    };
    if tracks.is_empty() && tpl.is_none() {
        if let Some(ref mut gt) = dst.grid_tracks {
            if is_cols {
                gt.columns.clear();
                gt.col_template = None;
            } else {
                gt.rows.clear();
                gt.row_template = None;
            }
            if gt.columns.is_empty()
                && gt.rows.is_empty()
                && gt.col_template.is_none()
                && gt.row_template.is_none()
            {
                dst.grid_tracks = None;
            }
        }
        return;
    }
    let gt = dst
        .grid_tracks
        .get_or_insert_with(|| Box::new(GridTracks::default()));
    if is_cols {
        gt.columns = tracks.to_vec();
        gt.col_template = tpl;
    } else {
        gt.rows = tracks.to_vec();
        gt.row_template = tpl;
    }
}

fn copy_animation_container_prop(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) -> bool {
    match prop {
        "container" => {
            dst.container_type = src.container_type.clone();
            dst.container_name = src.container_name.clone();
        }
        "container-type" => dst.container_type = src.container_type.clone(),
        "container-name" => dst.container_name = src.container_name.clone(),
        "animation" => dst.animation = src.animation.clone(),
        "animation-name"
        | "animation-duration"
        | "animation-delay"
        | "animation-fill-mode"
        | "animation-timing-function"
        | "animation-iteration-count"
        | "animation-direction"
        | "animation-play-state" => {
            copy_animation_longhand(dst, src, prop);
        }
        _ => return false,
    }
    true
}

fn copy_animation_longhand(dst: &mut ComputedStyle, src: &ComputedStyle, prop: &str) {
    let def = AnimationSpec::default();
    let s = src.animation.as_deref().unwrap_or(&def);
    if src.animation.is_none() && dst.animation.is_none() {
        return;
    }
    let d = dst
        .animation
        .get_or_insert_with(|| Box::new(AnimationSpec::default()));
    match prop {
        "animation-name" => d.name = s.name.clone(),
        "animation-duration" => d.duration_ms = s.duration_ms,
        "animation-delay" => d.delay_ms = s.delay_ms,
        "animation-fill-mode" => d.fill_mode = s.fill_mode,
        "animation-timing-function" => d.timing_function = s.timing_function,
        "animation-iteration-count" => d.iteration_count = s.iteration_count,
        "animation-direction" => d.direction = s.direction,
        "animation-play-state" => d.play_state = s.play_state,
        _ => {}
    }
    if d.as_ref() == &def {
        dst.animation = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::border_props::BorderSide;
    use crate::css::property_table::PROPERTY_TABLE;
    use crate::css::types::{Color, Display, Visibility};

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
    fn every_property_table_entry_is_handled() {
        let parent = ComputedStyle::default();
        let ua = ComputedStyle::default();
        for meta in PROPERTY_TABLE {
            let mut style = ComputedStyle::default();
            assert!(
                apply_wide_keyword_longhand(
                    &mut style,
                    &parent,
                    &ua,
                    meta.name,
                    WideKeyword::Unset
                ),
                "unhandled property in PROPERTY_TABLE: {}",
                meta.name
            );
        }
    }

    #[test]
    fn color_initial_resets_to_default() {
        let parent = ComputedStyle {
            color: Some(RED),
            ..ComputedStyle::default()
        };
        let ua = ComputedStyle::default();
        let mut style = ComputedStyle {
            color: Some(BLUE),
            ..ComputedStyle::default()
        };
        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "color",
            WideKeyword::Initial,
        ));
        assert_eq!(style.color, ComputedStyle::default().color);
    }

    #[test]
    fn border_width_inherit_copies_all_sides_and_syncs_legacy() {
        let mut parent = ComputedStyle::default();
        parent.border_sides.top = BorderSide::solid(4.0, RED);
        parent.border_sides.right = BorderSide::solid(2.0, RED);
        parent.border_sides.bottom = BorderSide::solid(6.0, RED);
        parent.border_sides.left = BorderSide::solid(1.0, RED);
        sync_legacy_border_fields(&mut parent);

        let ua = ComputedStyle::default();
        let mut style = ComputedStyle::default();
        style.border_sides.top = BorderSide::solid(10.0, BLUE);
        style.border_sides.right = BorderSide::solid(1.0, BLUE);
        style.border_sides.bottom = BorderSide::solid(1.0, BLUE);
        style.border_sides.left = BorderSide::solid(1.0, BLUE);
        sync_legacy_border_fields(&mut style);

        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "border-width",
            WideKeyword::Inherit,
        ));
        assert_eq!(style.border_sides.top.width, 4.0);
        assert_eq!(style.border_sides.right.width, 2.0);
        assert_eq!(style.border_sides.bottom.width, 6.0);
        assert_eq!(style.border_sides.left.width, 1.0);
        // Style and color on `style` stay untouched when only `border-width` inherits.
        assert_eq!(style.border_sides.top.color, Some(BLUE));
        assert_eq!(style.border_width, 6.0);
    }

    #[test]
    fn display_unset_resets_to_initial_and_color_unset_inherits() {
        let parent = ComputedStyle {
            display: Display::Flex,
            color: Some(RED),
            ..ComputedStyle::default()
        };
        let ua = ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::default()
        };
        let mut style = ComputedStyle {
            display: Display::Grid,
            color: Some(BLUE),
            ..ComputedStyle::default()
        };
        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "display",
            WideKeyword::Unset,
        ));
        assert_eq!(style.display, ComputedStyle::default().display);

        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "color",
            WideKeyword::Unset,
        ));
        assert_eq!(style.color, Some(RED));
    }

    #[test]
    fn margin_top_revert_and_revert_layer() {
        let parent = ComputedStyle::default();
        let mut ua = ComputedStyle::default();
        ua.margin.top = 16.0;
        let mut prev_layer = ComputedStyle::default();
        prev_layer.margin.top = 24.0;
        let mut style = ComputedStyle::default();
        style.margin.top = 48.0;

        assert!(apply_wide_keyword_longhand_with_layer(
            &mut style,
            &parent,
            &ua,
            Some(&prev_layer),
            "margin-top",
            WideKeyword::Revert,
        ));
        assert_eq!(style.margin.top, 24.0);

        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "margin-top",
            WideKeyword::Revert,
        ));
        assert_eq!(style.margin.top, 16.0);
    }

    #[test]
    fn all_shorthand_preserves_direction_across_all_keywords() {
        let parent = ComputedStyle {
            direction: Some(TextDirection::Ltr),
            color: Some(RED),
            display: Display::Flex,
            font_size: 22.0,
            visibility: Visibility::Hidden,
            ..ComputedStyle::default()
        };
        let mut ua = ComputedStyle::default();
        ua.margin.top = 8.0;
        ua.direction = Some(TextDirection::Ltr);

        let mut s_init = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            color: Some(BLUE),
            display: Display::Grid,
            root_font_size: 20.0,
            ..ComputedStyle::default()
        };
        apply_all_shorthand(&mut s_init, &parent, &ua, WideKeyword::Initial);
        assert_eq!(s_init.direction, Some(TextDirection::Rtl));
        assert_eq!(s_init.root_font_size, 20.0);
        assert_eq!(s_init.color, None);
        assert_eq!(s_init.display, ComputedStyle::default().display);

        let mut s_inh = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            ..ComputedStyle::default()
        };
        apply_all_shorthand(&mut s_inh, &parent, &ua, WideKeyword::Inherit);
        assert_eq!(s_inh.direction, Some(TextDirection::Rtl));
        assert_eq!(s_inh.color, Some(RED));
        assert_eq!(s_inh.display, Display::Flex);
        assert_eq!(s_inh.font_size, 22.0);
        assert_eq!(s_inh.visibility, Visibility::Hidden);

        let mut s_unset = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            display: Display::Grid,
            ..ComputedStyle::default()
        };
        apply_all_shorthand(&mut s_unset, &parent, &ua, WideKeyword::Unset);
        assert_eq!(s_unset.direction, Some(TextDirection::Rtl));
        assert_eq!(s_unset.color, Some(RED));
        assert_eq!(s_unset.font_size, 22.0);
        assert_eq!(s_unset.visibility, Visibility::Hidden);
        assert_eq!(s_unset.display, ComputedStyle::default().display);

        let mut s_rev = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            ..ComputedStyle::default()
        };
        s_rev.margin.top = 99.0;
        apply_all_shorthand(&mut s_rev, &parent, &ua, WideKeyword::Revert);
        assert_eq!(s_rev.direction, Some(TextDirection::Rtl));
        assert_eq!(s_rev.margin.top, 8.0);
    }

    #[test]
    fn logical_property_respects_rtl_direction() {
        let mut style = ComputedStyle {
            direction: Some(TextDirection::Rtl),
            ..ComputedStyle::default()
        };
        style.margin.right = 30.0;
        style.margin.left = 10.0;
        let parent = ComputedStyle::default();
        let ua = ComputedStyle::default();
        assert!(apply_wide_keyword_longhand(
            &mut style,
            &parent,
            &ua,
            "margin-inline-start",
            WideKeyword::Initial,
        ));
        assert_eq!(style.margin.right, 0.0);
        assert_eq!(style.margin.left, 10.0);
    }
}
