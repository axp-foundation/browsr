//! CSS stylesheet parser, selector matcher, and style cascade over `SlabDom`.

mod alignment;
mod anim_eval;
mod anim_eval_css;
mod anim_eval_filter;
mod anim_eval_props;
mod anim_eval_transitions;
mod anim_store;
#[cfg(test)]
mod anim_test_support;
mod animation_layers;
mod at_rules;
mod at_rules_ext;
mod background_props;
mod background_props_effects;
mod background_props_fmt;
mod background_props_parse;
mod bloom;
mod border_format;
mod border_props;
mod calc_expr;
mod calc_size;
mod cascade;
mod cascade_decl;
mod cascade_decl_ext;
mod cascade_pseudo;
mod cascade_resolve;
mod cascade_wide;
mod color;
mod color_convert;
mod color_spaces;
mod color_value;
mod color_value_calc;
mod color_value_parse;
mod container_style;
mod counters;
mod custom_props;
mod damage;
mod declaration_split;
mod display_parse;
mod easing_linear;
mod effect_timing;
mod expand;
mod filter_canon;
mod flex_grid;
mod gradient_canon;
mod grid_areas;
mod grid_lines;
mod grid_track_kind;
mod has_index;
mod image_set;
mod imports;
mod incremental;
mod incremental_siblings;
mod intern;
mod intern_match;
mod keyframes;
mod keyframes_interp;
mod keyframes_interp_ext;
mod keyframes_interp_matrix;
mod list_style_symbols;
mod longhands;
mod mask_shorthand;
mod nesting;
pub(crate) use nesting::{canonicalize_nested_selector, is_valid_nested_style_selector};
pub(crate) use user_state::{FOCUS_RING_COLOR, needs_full_restyle};
mod parser;
mod parser_edges;
mod parser_props;
mod presentation;
mod presentational;
mod property_registry;
mod property_table;
mod property_table_data;
mod property_table_wave1;
mod property_table_wave4;
mod property_table_wave5;
mod pseudo_cascade;
mod pseudo_props;
mod rare_style;
mod rule_index;
mod scroll_bar_style;
mod selector;
mod selector_match;
mod selector_pseudo;
mod selectors_ext;
mod selectors_validity;
mod shorthand_expand;
mod shorthands;
mod single_style;
mod style_damage;
mod style_eq;
pub(crate) use style_eq::style_eq_bits;
mod running_key;
mod running_keyframes;
mod running_transitions;
mod script_keyframes;
mod style_map;
mod style_share;
mod table_props;
mod text_props;
mod token_serialize;
mod transform_props;
mod transform_translate;
mod transition_pass;
mod transitions;
mod types;
mod types_values;
mod ua_defaults;
mod ua_dialog;
mod units;
mod units_font;
mod user_state;
mod values;
mod values_ext;
mod wide_keywords;
mod writing_bidi;

pub(crate) use crate::font_weight::{parse_font_weight_range, parse_single_font_weight};
pub(crate) use anim_eval::ReadOnlyTransitionsGuard;
pub(crate) use anim_store::{
    AnimationNews, AnimationNewsKind, EffectTarget, FrameTime, animation_key, animations_due_ms,
    block_animations, finish_transition_pass, follow_rendered_boxes, forget_animations,
    frame_time_ms, kept_document_styles, mark_first_transition_pass, needs_transition_pass,
    run_animation_frame, set_script_animations_due, set_script_effect,
};
pub(crate) use animation_layers::animation_property_texts;
pub use at_rules::{ColorScheme, MediaEnv};
pub use at_rules_ext::{
    ContainerQuery, ContainerSize, ImportRule, ScopeRule, eval_container_query,
    eval_supports_query, parse_container_prelude, parse_import_rule, parse_scope_prelude,
};
pub use background_props::{
    BackgroundBox, BackgroundImage, BackgroundLayer, BackgroundPosition, BackgroundRepeatMode,
    BackgroundSize, BorderImageRepeat, BorderImageSpec, ClipPath, ConicGradient, CssFilter,
    DropShadowSpec, MaskSpec, ObjectFit, ObjectPosition, RadialGradient, RadialShape, RadialSize,
};
pub use background_props_fmt::{
    format_background_box, format_background_position, format_background_repeat,
    format_background_size, format_border_image_repeat, format_clip_path,
    format_filter_with_current, format_mask_image, format_object_fit, format_object_position,
    format_single_background_image_with_scheme,
};
pub use background_props_parse::extract_css_url_refs;
pub(crate) use background_props_parse::parse_object_position;
pub use border_format::{
    format_border_radii, format_border_side, format_box_shadows, format_color_css,
    format_corner_radius, format_outline, format_outline_offset,
};
pub use border_props::{
    BorderRadii, BorderSide, BorderSideKey, BorderSideStyle, BorderSides, BoxShadow, CornerRadius,
    Outline, OutlineStyle,
};
pub use calc_expr::{CalcId, eval_calc, format_calc};
pub(crate) use calc_size::{calc_size_basis, canonicalize_calc_size, eval_calc_size};
pub(crate) use cascade::compute_styles_with_media_and_extra;
pub use cascade::{
    compute_styles, compute_styles_with_cosmetic, compute_styles_with_media,
    compute_styles_with_state,
};
pub(crate) use color::{canonicalize_inline_color, parse_color_with_current};
pub use color_spaces::{
    ColorInterpolationSpace, ColorParseContext, HueInterpolation, hwb_to_srgb_u8, lab_to_srgb_u8,
    lch_to_srgb_u8, mix_colors, oklab_to_srgb_u8, oklch_to_srgb_u8, parse_color_ext_with_context,
    srgb_to_hwb, srgb_to_lab, srgb_to_oklab,
};
pub use counters::{
    CounterScope, evaluate_content, evaluate_content_with_quotes, format_counter_value,
};
pub use custom_props::CustomPropScope;
pub(crate) use custom_props::contains_var_call;
pub use damage::{StyleDamage, compute_style_damage};
pub(crate) use declaration_split::split_declarations;
pub use display_parse::{blockify_display_str, normalize_display_value};
pub(crate) use effect_timing::EffectTiming;
pub(crate) use filter_canon::canonicalize_filter_value;
pub use flex_grid::format_grid_auto_tracks;
pub use gradient_canon::canonicalize_gradient;
#[cfg(test)]
pub(crate) use grid_lines::GridAutoRepeat as TestGridAutoRepeat;
pub(crate) use grid_lines::{ExpandedGridTracks, GridTrackTemplate, resolve_named_grid_placement};
pub(crate) use grid_track_kind::{GridBoundKeyword, GridTrackKind, kind_at};
pub use image_set::canonicalize_image_set;
pub(crate) use imports::{
    CssImportStore, collect_doc_import_hints, collect_nested_import_hints,
    insert_imported_stylesheet, set_style_base_url,
};
pub use incremental::recompute_styles_incremental;
pub(crate) use incremental::{
    IncrementalRestyleOutcome, recompute_styles_incremental_with_damage_detailed,
    recompute_styles_incremental_with_damage_split,
};
pub use keyframes::{AnimationFillMode, AnimationSpec};
pub use keyframes_interp::{
    KeyframeComposite, eval_cubic_bezier, eval_steps, eval_timing_function,
    interpolate_box_shadows, interpolate_color, interpolate_filters, interpolate_length,
    interpolate_length_with_viewport, interpolate_number, interpolate_transform_ops,
};
pub use longhands::{LONGHAND_PROPERTIES, LonghandDef};
pub use presentation::{Cursor, Float, TextTransform, WhiteSpace};
pub use property_registry::{
    PropertyRegistry, PropertySyntax, RegisteredProperty, validate_syntax_value,
};
pub(crate) use property_table::{
    all_properties, is_supported_property, is_valid_custom_property_name, lookup_property,
    validate_property_value,
};
pub(crate) use property_table_wave1::canonicalize_counter_ops;
pub(crate) use property_table_wave5::canonicalize_palette_mix;
pub use pseudo_cascade::{PseudoStyleMap, compute_pseudo_styles};
pub use pseudo_props::{
    ContentItem, ContentValue, CounterOp, ListStylePosition, ListStyleType, ParsedListStyle,
    PseudoElementKind, QuotesSpec, format_css_string, format_list_style,
};
pub use rare_style::{format_color, format_num, format_px};
pub use running_key::{
    RunningAnimation, RunningChange, RunningKind, RunningTime, running_animations,
    sync_still_animations,
};
pub(crate) use script_keyframes::{ScriptKeyframe, ScriptKeyframes};
pub(crate) use scroll_bar_style::{ScrollBarStyle, ScrollBarStyles};
pub(crate) use selector::{
    Selector, SelectorList, parse_selector_list_strict, selector_list_matches,
    selector_list_matches_with_scope, selector_list_matches_with_scope_and_state,
    selector_list_uses_focus,
};
pub use selectors_ext::{AnPlusB, NthExpr, parse_an_plus_b, parse_lang_ranges};
pub(crate) use shorthand_expand::{
    expand_animation_shorthand, expand_background_shorthand, expand_column_rule_shorthand,
    expand_flex_shorthand,
};
pub use single_style::{CompiledStylesheet, compute_single_element_style};
pub(crate) use style_damage::{damage_between, pseudo_styles_box_tree_unchanged};
pub use style_map::StyleMap;
pub use table_props::{BorderCollapse, CaptionSide, TableLayoutMode};
#[cfg(test)]
pub use text_props::TextDecorationLine;
pub use text_props::{
    FontFeatureSetting, LineHeight, TextAlign, TextDecoration, TextDecorationStyle, TextShadow,
    VerticalAlign, apply_text_transform, chrome_normal_line_height,
};
pub(crate) use transform_props::OverscrollBehavior;
pub use transform_props::{
    Isolation, MixBlendMode, TransformOp, TransformOrigin, TransformStyle, compose_affine,
    compose_matrix3d_with_origin, format_transform_matrix, format_transform_origin,
};
pub(crate) use transition_pass::PaintStylesGuard;
pub use transitions::{
    AnimationDirection, AnimationIterationCount, AnimationPlayState, StepPosition, TimingFunction,
    TransitionBehavior, TransitionSpec, format_time_list_ms, format_timing_function_list,
    format_transition_behavior_list, format_transition_property, format_transition_shorthand,
    solve_cubic_bezier,
};
pub use types::{
    AlignKeyword, Alignment, AspectRatio, BaselineSource, BoxEdges, Color, ComputedStyle,
    ContainIntrinsicAxis, Display, FlexDirection, FlexWrap, GradientStop, GridAutoRepeat,
    GridAutoRepeatKind, GridLine, GridPlacement, GridTrack, GridTrackBound, GridTracks,
    InteractionState, Length, LinearGradient, MAX_GRID_TRACKS, Overflow, Position, Transform2D,
    Visibility,
};
pub(crate) use units::canonicalize_calc_length;
pub use values_ext::{
    ImageSetCandidate, SafeAreaInsets, parse_image_set, resolve_env_references, resolve_image_set,
};
pub use writing_bidi::{ClearMode, ColumnFill, ColumnSpan, MulticolSpec, WritingMode};
