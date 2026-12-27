//! Strict declaration validation for Wave 1 CSS properties (`background-*`, `border-*`, `outline*`, text props).

use super::background_props_parse::{
    parse_background_box, parse_background_position, parse_background_position_axis,
    parse_background_repeat, parse_background_size, parse_border_image_outset,
    parse_border_image_repeat, parse_border_image_slice, parse_border_image_source,
    parse_border_image_width, parse_list_style_image, parse_mask_image, parse_object_fit,
    parse_object_position,
};
use super::border_format::{apply_border_property, apply_outline_property, parse_box_shadows_css};
use super::border_props::BorderSides;
use super::border_props::Outline;
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::text_props::{
    FontFeatureSetting, FontShorthand, FontVariant, LineHeight, TextAlign, TextDecoration,
    TextDecorationLine, TextDecorationStyle, TextShadow, VerticalAlign, parse_spacing,
    parse_text_indent,
};
use super::types::Color;
use super::units::LengthContext;

const BLACK: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Return `true` only when `raw` / `lower` is a syntactically valid value for Wave 1 `name`.
pub(super) fn validate_wave1_property(name: &str, raw: &str, lower: &str) -> bool {
    let ctx = LengthContext::default();
    if validate_gap1(name, raw, lower) {
        return true;
    }
    if validate_gap2(name, raw, lower, &ctx) {
        return true;
    }
    validate_gap5(name, lower, &ctx)
}

fn validate_gap1(name: &str, raw: &str, lower: &str) -> bool {
    match name {
        "background-size" => parse_background_size(lower).is_some(),
        "background-position" => parse_background_position(lower).is_some(),
        "background-position-x" | "background-position-y" => {
            parse_background_position_axis(lower).is_some()
        }
        "background-repeat" => parse_background_repeat(lower).is_some(),
        "background-origin" | "background-clip" => {
            parse_background_box(lower).is_some() || (name == "background-clip" && lower == "text")
        }
        "object-fit" => parse_object_fit(lower).is_some(),
        "object-position" => parse_object_position(lower).is_some(),
        "mask-image" | "mask" => {
            parse_mask_image(raw).is_some()
                || super::values::split_top_level_commas(raw)
                    .into_iter()
                    .all(super::property_table_wave4::is_valid_image_value)
        }
        "list-style-image" => parse_list_style_image(raw).is_some(),
        "border-image-source" => parse_border_image_source(raw).is_some(),
        "border-image-slice" => parse_border_image_slice(lower).is_some(),
        "border-image-width" => parse_border_image_width(lower).is_some(),
        "border-image-outset" => parse_border_image_outset(lower).is_some(),
        "border-image-repeat" => parse_border_image_repeat(lower).is_some(),
        "border-image" => {
            lower == "none"
                || split_top_level_whitespace(raw).into_iter().any(|tok| {
                    parse_border_image_source(tok).is_some()
                        || parse_border_image_repeat(tok).is_some()
                })
        }
        _ => false,
    }
}

fn validate_gap2(name: &str, raw: &str, lower: &str, ctx: &LengthContext) -> bool {
    match name {
        "line-height" => LineHeight::parse(lower, ctx).is_some(),
        "text-align" => TextAlign::parse(lower).is_some(),
        "letter-spacing" | "word-spacing" => parse_spacing(lower, ctx).is_some(),
        "text-indent" => parse_text_indent(lower, ctx).is_some(),
        "text-decoration" => TextDecoration::parse(lower, ctx, Some(BLACK)).is_some(),
        "text-decoration-line" => TextDecorationLine::parse(lower).is_some(),
        "text-decoration-style" => TextDecorationStyle::parse(lower).is_some(),
        "text-decoration-color" => parse_color_with_current(raw, Some(BLACK)).is_some(),
        "text-decoration-thickness" => TextDecoration::parse_thickness(lower, ctx).is_some(),
        "text-underline-offset" => TextDecoration::parse_underline_offset(lower, ctx).is_some(),
        "vertical-align" => VerticalAlign::parse(lower, ctx).is_some(),
        "text-shadow" => TextShadow::parse_list(lower, ctx, Some(BLACK)).is_some(),
        "font-variant" => FontVariant::parse(lower).is_some(),
        "font-feature-settings" => FontFeatureSetting::parse_list(raw).is_some(),
        "font" => {
            super::property_table_wave4::is_valid_system_font(lower)
                || FontShorthand::parse(raw, ctx, 400).is_some()
        }
        _ => false,
    }
}

fn validate_gap5(name: &str, lower: &str, ctx: &LengthContext) -> bool {
    let mut sides = BorderSides::default();
    if apply_border_property(&mut sides, name, lower, Some(BLACK), ctx) {
        return true;
    }
    let mut outline = Outline::default();
    if apply_outline_property(&mut outline, name, lower, Some(BLACK), ctx) {
        return true;
    }
    if name == "box-shadow" {
        return parse_box_shadows_css(lower, Some(BLACK), ctx).is_some();
    }
    false
}

/// Return `true` when `raw` / `lower` is a syntactically valid value for Wave 2 `name`.
pub(super) fn validate_wave2_property(
    name: &str,
    raw: &str,
    lower: &str,
    ctx: &LengthContext,
) -> bool {
    use super::flex_grid::{GridAutoFlow, GridTemplateAreas, parse_grid_auto_tracks};
    use super::table_props::BorderSpacing;
    use super::transform_props::{
        BackfaceVisibility, MixBlendMode, OverscrollBehavior, OverscrollBehaviorPair,
        ScrollBehavior, TransformStyle, parse_transform_origin,
    };
    use super::units::parse_px_length;
    use super::writing_bidi::{
        ClearMode, ColumnFill, ColumnRule, ColumnSpan, MulticolSpec, UnicodeBidi, WritingMode,
    };
    match name {
        "all" => false,
        "backface-visibility" => BackfaceVisibility::parse(lower).is_some(),
        "border-collapse" => matches!(lower, "separate" | "collapse"),
        "border-spacing" => BorderSpacing::parse(lower, &|s| parse_px_length(s, ctx)).is_some(),
        "caption-side" => matches!(lower, "top" | "bottom"),
        "clear" => ClearMode::parse(lower).is_some(),
        "column-count" => MulticolSpec::parse_column_count(lower).is_some(),
        "column-fill" => ColumnFill::parse(lower).is_some(),
        "column-rule" => ColumnRule::parse(lower, Some(BLACK), ctx).is_some(),
        "column-rule-style" => super::border_props::BorderSideStyle::parse(lower).is_some(),
        "column-span" => ColumnSpan::parse(lower).is_some(),
        "columns" => MulticolSpec::parse_columns_shorthand(lower, ctx).is_some(),
        "empty-cells" => matches!(lower, "show" | "hide"),
        "grid-auto-columns" | "grid-auto-rows" => parse_grid_auto_tracks(lower, ctx).is_some(),
        "grid-auto-flow" => GridAutoFlow::parse(lower).is_some(),
        "grid-template-areas" => GridTemplateAreas::parse(raw).is_some(),
        "mix-blend-mode" => MixBlendMode::parse(lower).is_some(),
        "overscroll-behavior" => OverscrollBehaviorPair::parse(lower).is_some(),
        "overscroll-behavior-x" | "overscroll-behavior-y" => {
            OverscrollBehavior::parse(lower).is_some()
        }
        "scroll-behavior" => ScrollBehavior::parse(lower).is_some(),
        "table-layout" => matches!(lower, "auto" | "fixed"),
        "transform-origin" => parse_transform_origin(raw, ctx).is_some(),
        "transform-style" => TransformStyle::parse(lower).is_some(),
        "unicode-bidi" => UnicodeBidi::parse(lower).is_some(),
        "writing-mode" => WritingMode::parse(lower).is_some(),
        "counter-reset" => super::pseudo_props::CounterOp::parse_reset(raw).is_some(),
        "counter-increment" => super::pseudo_props::CounterOp::parse_increment(raw).is_some(),
        "counter-set" => super::pseudo_props::CounterOp::parse_set(raw).is_some(),
        "list-style" => super::pseudo_props::ParsedListStyle::parse(raw).is_some(),
        "list-style-type" => super::pseudo_props::ListStyleType::parse(raw).is_some(),
        "list-style-position" => super::pseudo_props::ListStylePosition::parse(lower).is_some(),
        "quotes" => super::pseudo_props::QuotesSpec::parse(raw).is_some(),
        "transition" => super::transitions::parse_transition_shorthand(raw).is_some(),
        "transition-property" => super::transitions::parse_transition_property(raw).is_some(),
        "transition-duration" => super::transitions::parse_transition_duration(raw).is_some(),
        "transition-timing-function" => {
            super::transitions::parse_transition_timing_function(raw).is_some()
        }
        "transition-delay" => super::transitions::parse_transition_delay(raw).is_some(),
        "transition-behavior" => super::transitions::parse_transition_behavior(raw).is_some(),
        "animation-timing-function" => {
            super::transitions::parse_animation_timing_function_list(raw).is_some()
        }
        "animation-iteration-count" => {
            super::transitions::parse_animation_iteration_count_list(raw).is_some()
        }
        "animation-direction" => super::transitions::parse_animation_direction_list(raw).is_some(),
        "animation-play-state" => {
            super::transitions::parse_animation_play_state_list(raw).is_some()
        }
        _ => false,
    }
}
