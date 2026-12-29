//! CSSOM property serialization helpers for `window.getComputedStyle`.

use super::computed_style::ComputedStyleData;
use super::computed_style_logical::{
    is_dark_color_scheme, lookup_wave1_background_props, populate_logical_properties,
};
use crate::css::{
    AspectRatio, BackgroundImage, Color, ComputedStyle, CustomPropScope, Display, FlexDirection,
    FlexWrap, FontFeatureSetting, GridTrack, GridTrackBound, Length, Position, TextShadow,
    Visibility, all_properties, format_border_image_repeat, format_border_radii,
    format_border_side, format_box_shadows, format_corner_radius, format_filter_with_current,
    format_grid_auto_tracks, format_mask_image, format_object_fit, format_object_position,
    format_outline, format_outline_offset, format_single_background_image_with_scheme,
    format_transform_matrix, format_transform_origin,
};
use std::collections::HashMap;

const DEFAULT_COLOR: Color = Color { r: 0, g: 0, b: 0, a: 255 };

#[allow(clippy::too_many_lines)]
pub(super) fn serialize_computed_style(
    s: &ComputedStyle,
    resolved_width: String,
    resolved_height: String,
    custom_props: Option<&CustomPropScope>,
) -> ComputedStyleData {
    let mut props = HashMap::new();
    let mut ordered_keys = Vec::new();
    let mut push = |k: &str, v: String| {
        ordered_keys.push(k.to_owned());
        props.insert(k.to_owned(), v);
    };
    let (box_w, box_h) = transform_box_size(s, &resolved_width, &resolved_height);
    lookup_box_style_prop(s, resolved_width, resolved_height, &mut push);
    for (k, v) in [
        ("margin-top", s.margin.top),
        ("margin-right", s.margin.right),
        ("margin-bottom", s.margin.bottom),
        ("margin-left", s.margin.left),
        ("padding-top", s.padding.top),
        ("padding-right", s.padding.right),
        ("padding-bottom", s.padding.bottom),
        ("padding-left", s.padding.left),
    ] {
        push(k, format_px(v));
    }
    push(
        "padding",
        super::style_canon::format_four_sides_shortest(
            &format_px(s.padding.top),
            &format_px(s.padding.right),
            &format_px(s.padding.bottom),
            &format_px(s.padding.left),
        ),
    );
    push("row-gap", format_gap(s.row_gap, s.row_gap_is_normal));
    push("column-gap", format_gap(s.column_gap, s.column_gap_is_normal));
    push(
        "interpolate-size",
        if s.interpolate_size_allow_keywords {
            "allow-keywords"
        } else {
            "numeric-only"
        }
        .to_owned(),
    );
    lookup_wave1_border_and_outline_props(s, &mut push);
    lookup_wave1_background_and_effect_props(s, &mut push);
    lookup_wave1_text_props(s, &mut push);
    lookup_flex_grid_style_prop(s, &mut push);
    lookup_wave2_style_props(s, box_w, box_h, &mut push);
    lookup_wave3_style_props(s, &mut push);
    if let Some(custom) = custom_props {
        for (k, v) in custom.to_entries() {
            push(k, v.to_owned());
        }
    }
    drop(push);
    if let Some(c4) = s.computed_colors.as_deref() {
        for (k, v) in c4 {
            if !props.contains_key(k) {
                ordered_keys.push(k.clone());
            }
            props.insert(k.clone(), v.clone());
        }
    }
    finalize_color_and_emphasis_defaults(s, &mut props, &mut ordered_keys);
    super::computed_style_logical::resolve_perspective_origin_computed(
        &mut props,
        &mut ordered_keys,
        box_w,
        box_h,
    );
    for meta in all_properties() {
        if meta.is_shorthand || props.contains_key(meta.name) {
            continue;
        }
        ordered_keys.push(meta.name.to_owned());
        props.insert(meta.name.to_owned(), meta.initial_value.to_owned());
    }
    populate_logical_properties(s, &mut props, &mut ordered_keys);
    ComputedStyleData {
        props,
        ordered_keys,
    }
}

fn finalize_color_and_emphasis_defaults(
    s: &ComputedStyle,
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
) {
    let cur = format_color(s.color.unwrap_or(DEFAULT_COLOR));
    for key in ["caret-color", "text-emphasis-color"] {
        if !props.contains_key(key) {
            ordered_keys.push(key.to_owned());
            props.insert(key.to_owned(), cur.clone());
        }
    }
    if !props.contains_key("text-emphasis") {
        let emp_style = props
            .get("text-emphasis-style")
            .map_or("none", String::as_str);
        let emp_color = props
            .get("text-emphasis-color")
            .map_or(cur.as_str(), String::as_str);
        ordered_keys.push("text-emphasis".to_owned());
        props.insert("text-emphasis".to_owned(), format!("{emp_style} {emp_color}"));
    }
}

fn lookup_box_style_prop(
    s: &ComputedStyle,
    resolved_width: String,
    resolved_height: String,
    push: &mut impl FnMut(&str, String),
) {
    let raw_display = match s.display {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::Flex => "flex",
        Display::Grid => "grid",
        Display::Table => "table",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::Contents => "contents",
        Display::FlowRoot => "flow-root",
    };
    push(
        "display",
        crate::css::blockify_display_str(
            s.display_computed.as_deref().unwrap_or(raw_display),
            s.position,
            s.float,
        )
        .to_owned(),
    );
    push(
        "visibility",
        match s.visibility {
            Visibility::Hidden => "hidden",
            Visibility::Collapse => "collapse",
            Visibility::Visible => "visible",
        }
        .to_owned(),
    );
    push("opacity", format_num(s.opacity));
    push(
        "position",
        match s.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .to_owned(),
    );
    push(
        "z-index",
        s.z_index
            .map_or_else(|| "auto".to_owned(), |z| z.to_string()),
    );
    push(
        "color",
        s.color
            .map_or_else(|| "rgb(0, 0, 0)".to_owned(), format_color),
    );
    push(
        "background-color",
        s.background
            .map_or_else(|| "rgba(0, 0, 0, 0)".to_owned(), format_color),
    );
    push("width", resolved_width);
    push("height", resolved_height);
    push("min-width", format_length(s.min_width));
    push("min-height", format_length(s.min_height));
    push("max-width", format_max_length(s.max_width));
    push("max-height", format_max_length(s.max_height));
    push(
        "box-sizing",
        if s.border_box_sizing {
            "border-box"
        } else {
            "content-box"
        }
        .to_owned(),
    );
    push("top", format_length(s.top));
    push("right", format_length(s.right));
    push("bottom", format_length(s.bottom));
    push("left", format_length(s.left));
    push("font-size", format_px(s.font_size));
    push(
        "font-family",
        s.font_family
            .clone()
            .unwrap_or_else(|| "sans-serif".to_owned()),
    );
    push("font-weight", s.font_weight.to_string());
    push("font-stretch", format!("{}%", format_num(s.font_stretch)));
    push(
        "font-style",
        if s.font_italic { "italic" } else { "normal" }.to_owned(),
    );
    push("font-variant", s.font_variant.as_str().to_owned());
    push(
        "font-feature-settings",
        FontFeatureSetting::format_list(&s.font_feature_settings),
    );
    push("white-space", s.white_space.as_str().to_owned());
    push("float", s.float.as_str().to_owned());
    push("text-transform", s.text_transform.as_str().to_owned());
    push("cursor", s.cursor.as_str().to_owned());
}

fn lookup_wave1_border_and_outline_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    let cur = s.color.unwrap_or(DEFAULT_COLOR);
    let sides = &s.border_sides;
    let [tw, rw, bw, lw] = sides.used_widths();
    let max_w = [tw, rw, bw, lw].into_iter().fold(0.0_f32, f32::max);
    let use_legacy = max_w <= 0.0 && s.border_width > 0.0;
    push(
        "border-width",
        format_px(if use_legacy { s.border_width } else { max_w }),
    );
    push(
        "border-top-width",
        format_px(if use_legacy { s.border_width } else { tw }),
    );
    push(
        "border-right-width",
        format_px(if use_legacy { s.border_width } else { rw }),
    );
    push(
        "border-bottom-width",
        format_px(if use_legacy { s.border_width } else { bw }),
    );
    push(
        "border-left-width",
        format_px(if use_legacy { s.border_width } else { lw }),
    );
    push("border-top-style", sides.top.style.as_str().to_owned());
    push("border-right-style", sides.right.style.as_str().to_owned());
    push("border-bottom-style", sides.bottom.style.as_str().to_owned());
    push("border-left-style", sides.left.style.as_str().to_owned());
    push(
        "border-top-color",
        format_color(sides.top.color.unwrap_or(cur)),
    );
    push(
        "border-right-color",
        format_color(sides.right.color.unwrap_or(cur)),
    );
    push(
        "border-bottom-color",
        format_color(sides.bottom.color.unwrap_or(cur)),
    );
    push(
        "border-left-color",
        format_color(sides.left.color.unwrap_or(cur)),
    );
    push("border-top", format_border_side(sides.top, cur));
    push("border-right", format_border_side(sides.right, cur));
    push("border-bottom", format_border_side(sides.bottom, cur));
    push("border-left", format_border_side(sides.left, cur));
    if let Some(bc) = s.border_color {
        push("border-color", format_color(bc));
    }
    push("border-radius", format_border_radii(s.border_radii));
    push(
        "border-top-left-radius",
        format_corner_radius(s.border_radii.top_left),
    );
    push(
        "border-top-right-radius",
        format_corner_radius(s.border_radii.top_right),
    );
    push(
        "border-bottom-right-radius",
        format_corner_radius(s.border_radii.bottom_right),
    );
    push(
        "border-bottom-left-radius",
        format_corner_radius(s.border_radii.bottom_left),
    );
    push("outline", format_outline(s.outline, cur));
    let ow = s.outline.width;
    push(
        "outline-width",
        format_px(if ow <= 0.0 { 0.0 } else { ow.floor().max(1.0) }),
    );
    push("outline-style", s.outline.style.as_str().to_owned());
    push("outline-color", format_color(s.outline.color.unwrap_or(cur)));
    push("outline-offset", format_outline_offset(s.outline.offset));
    push("box-shadow", format_box_shadows(&s.box_shadows));
}

fn lookup_wave1_background_and_effect_props(
    s: &ComputedStyle,
    push: &mut impl FnMut(&str, String),
) {
    let is_dark = is_dark_color_scheme(s);
    lookup_wave1_background_props(s, is_dark, push);
    push("object-fit", format_object_fit(s.object_fit).to_owned());
    push("object-position", format_object_position(s.object_position));
    push(
        "clip-path",
        super::computed_style_serialize::format_clip_path_computed(&s.clip_path),
    );
    let cur = s.color.unwrap_or(DEFAULT_COLOR);
    push("filter", format_filter_with_current(&s.filters, Some(cur)));
    push(
        "backdrop-filter",
        format_filter_with_current(&s.backdrop_filters, Some(cur)),
    );
    push(
        "mask-image",
        s.mask_image
            .as_deref()
            .map_or_else(|| "none".to_owned(), format_mask_image),
    );
    let list_img = s
        .list_style_image
        .as_deref()
        .unwrap_or(&BackgroundImage::None);
    push(
        "list-style-image",
        format_single_background_image_with_scheme(list_img, is_dark),
    );
    if let Some(ref bi) = s.border_image {
        push(
            "border-image-source",
            format_single_background_image_with_scheme(&bi.source, is_dark),
        );
        push(
            "border-image-repeat",
            format_border_image_repeat(bi.repeat_x, bi.repeat_y),
        );
    } else {
        push("border-image-source", "none".to_owned());
        push("border-image-repeat", "stretch".to_owned());
    }
}

fn opt_spacing(v: f32) -> String {
    if v.abs() < 1e-4 {
        "normal".to_owned()
    } else {
        format_px(v)
    }
}

fn lookup_wave1_text_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    push(
        "line-height",
        s.line_height.to_computed_css_string(s.font_size),
    );
    push("text-align", s.text_align.as_str().to_owned());
    push("letter-spacing", opt_spacing(s.letter_spacing));
    push("word-spacing", opt_spacing(s.word_spacing));
    push("text-indent", format_length(s.text_indent));
    push("text-decoration", s.text_decoration.to_css_string());
    push(
        "text-decoration-line",
        s.text_decoration.line.to_css_string(),
    );
    push(
        "text-decoration-style",
        s.text_decoration.style.as_str().to_owned(),
    );
    push(
        "text-decoration-color",
        format_color(s.text_decoration.color.or(s.color).unwrap_or(DEFAULT_COLOR)),
    );
    push(
        "text-decoration-thickness",
        if s.text_decoration.thickness_from_font {
            "from-font".to_owned()
        } else {
            s.text_decoration
                .thickness
                .map_or_else(|| "auto".to_owned(), format_px)
        },
    );
    push(
        "text-underline-offset",
        s.text_decoration
            .underline_offset
            .map_or_else(|| "auto".to_owned(), format_px),
    );
    push("vertical-align", s.vertical_align.to_css_string());
    push("text-shadow", TextShadow::format_list(&s.text_shadows));
}

fn lookup_flex_grid_style_prop(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    let (overflow_x, overflow_y) = (s.overflow_x.as_str(), s.overflow_y.as_str());
    push("overflow-x", overflow_x.to_owned());
    push("overflow-y", overflow_y.to_owned());
    push(
        "overflow",
        if overflow_x == overflow_y {
            overflow_x.to_owned()
        } else {
            format!("{overflow_x} {overflow_y}")
        },
    );
    push(
        "pointer-events",
        if s.pointer_events_none {
            "none"
        } else {
            "auto"
        }
        .to_owned(),
    );
    push(
        "flex-direction",
        match s.flex_direction {
            FlexDirection::Row => "row",
            FlexDirection::Column => "column",
            FlexDirection::RowReverse => "row-reverse",
            FlexDirection::ColumnReverse => "column-reverse",
        }
        .to_owned(),
    );
    push(
        "flex-wrap",
        match s.flex_wrap {
            FlexWrap::NoWrap => "nowrap",
            FlexWrap::Wrap => "wrap",
            FlexWrap::WrapReverse => "wrap-reverse",
        }
        .to_owned(),
    );
    for (name, value) in [
        ("justify-content", s.justify_content),
        ("align-content", s.align_content),
        ("align-items", s.align_items),
        ("justify-items", s.justify_items),
        ("align-self", s.align_self),
        ("justify-self", s.justify_self),
    ] {
        push(name, value.to_css());
    }
    push("order", s.order.to_string());
    push("aspect-ratio", format_aspect_ratio(s.aspect_ratio));
    push(
        "gap",
        if s.row_gap_is_normal == s.column_gap_is_normal && s.row_gap == s.column_gap {
            format_gap(s.row_gap, s.row_gap_is_normal)
        } else {
            format!(
                "{} {}",
                format_gap(s.row_gap, s.row_gap_is_normal),
                format_gap(s.column_gap, s.column_gap_is_normal)
            )
        },
    );
    push("flex-grow", format_num(s.flex_grow));
    push("flex-shrink", format_num(s.flex_shrink));
    push(
        "grid-template-columns",
        format_grid_tracks(s.grid_template_columns()),
    );
    push(
        "grid-template-rows",
        format_grid_tracks(s.grid_template_rows()),
    );
}

fn lookup_wave2_style_props(
    s: &ComputedStyle,
    box_w: f64,
    box_h: f64,
    push: &mut impl FnMut(&str, String),
) {
    push("clear", s.clear.as_str().to_owned());
    push(
        "direction",
        if s.direction == Some(crate::text_shaping::TextDirection::Rtl) {
            "rtl"
        } else {
            "ltr"
        }
        .to_owned(),
    );
    push("writing-mode", s.writing_mode.as_str().to_owned());
    push("unicode-bidi", s.unicode_bidi.as_str().to_owned());
    push(
        "transform",
        format_transform_matrix(&s.transform_ops, box_w, box_h),
    );
    push(
        "transform-origin",
        format_transform_origin(s.transform_origin, box_w, box_h),
    );
    push("transform-style", s.transform_style.as_str().to_owned());
    push(
        "backface-visibility",
        s.backface_visibility.as_str().to_owned(),
    );
    push("mix-blend-mode", s.mix_blend_mode.as_str().to_owned());
    push("isolation", s.isolation.as_str().to_owned());
    push("scroll-behavior", s.scroll_behavior.as_str().to_owned());
    push("overscroll-behavior", s.overscroll_behavior.to_css_string());
    push("grid-auto-flow", s.grid_auto_flow.as_str().to_owned());
    push("grid-auto-rows", format_grid_auto_tracks(&s.grid_auto_rows));
    push(
        "grid-auto-columns",
        format_grid_auto_tracks(&s.grid_auto_columns),
    );
    push(
        "grid-template-areas",
        s.grid_template_areas
            .as_deref()
            .map_or_else(|| "none".to_owned(), |a| a.to_css()),
    );
    for prop in [
        "table-layout",
        "border-collapse",
        "border-spacing",
        "caption-side",
        "empty-cells",
    ] {
        if let Some(val) = s.table_props.serialize_property(prop) {
            push(prop, val);
        }
    }
}

fn lookup_wave3_style_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    lookup_gap10_style_props(s, push);
    lookup_gap11_style_props(s, push);
}

fn lookup_gap10_style_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    use crate::css::{CounterOp, format_list_style};
    push("content", s.content.to_css());
    push("counter-reset", CounterOp::format_list(&s.counter_reset));
    push(
        "counter-increment",
        CounterOp::format_list(&s.counter_increment),
    );
    push("counter-set", CounterOp::format_list(&s.counter_set));
    push("list-style-type", s.list_style_type.to_css());
    push(
        "list-style-position",
        s.list_style_position.as_str().to_owned(),
    );
    push(
        "list-style",
        format_list_style(
            &s.list_style_type,
            s.list_style_position,
            s.list_style_image
                .as_deref()
                .unwrap_or(&BackgroundImage::None),
        ),
    );
    push("quotes", s.quotes.to_css());
    let c_name = s.container_name.as_deref().unwrap_or("none");
    let c_type = s.container_type.as_deref().unwrap_or("normal");
    push("container-name", c_name.to_owned());
    push("container-type", c_type.to_owned());
    push(
        "container",
        if c_type == "normal" {
            c_name.to_owned()
        } else {
            format!("{c_name} / {c_type}")
        },
    );
}

fn lookup_gap11_style_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    use crate::css::{
        AnimationDirection, AnimationFillMode, AnimationIterationCount, AnimationPlayState,
        TimingFunction, format_animation_direction_list, format_animation_fill_mode_list,
        format_animation_iteration_count_list, format_animation_name_list,
        format_animation_play_state_list, format_time_list_ms, format_timing_function_list,
        format_transition_behavior_list, format_transition_property, format_transition_shorthand,
    };
    push("transition", format_transition_shorthand(&s.transitions));
    if s.transitions.is_empty() {
        push("transition-property", "all".to_owned());
        push("transition-duration", "0s".to_owned());
        push("transition-timing-function", "ease".to_owned());
        push("transition-delay", "0s".to_owned());
        push("transition-behavior", "normal".to_owned());
    } else {
        let props: Vec<String> = s.transitions.iter().map(|t| t.property.clone()).collect();
        let durs: Vec<f32> = s.transitions.iter().map(|t| t.duration_ms).collect();
        let fns: Vec<_> = s.transitions.iter().map(|t| t.timing_function).collect();
        let delays: Vec<f32> = s.transitions.iter().map(|t| t.delay_ms).collect();
        let behs: Vec<_> = s.transitions.iter().map(|t| t.behavior).collect();
        push("transition-property", format_transition_property(&props));
        push("transition-duration", format_time_list_ms(&durs));
        push(
            "transition-timing-function",
            format_timing_function_list(&fns),
        );
        push("transition-delay", format_time_list_ms(&delays));
        push(
            "transition-behavior",
            format_transition_behavior_list(&behs),
        );
    }
    if let Some(ref a) = s.animation {
        let name = format_animation_name_list(std::slice::from_ref(&a.name));
        let dur = format_time_list_ms(&[a.duration_ms]);
        let delay = format_time_list_ms(&[a.delay_ms]);
        let fill = format_animation_fill_mode_list(&[a.fill_mode]);
        let tf = format_timing_function_list(&[a.timing_function]);
        let iter = format_animation_iteration_count_list(&[a.iteration_count]);
        let dir = format_animation_direction_list(&[a.direction]);
        let play = format_animation_play_state_list(&[a.play_state]);
        push(
            "animation",
            format!("{dur} {tf} {delay} {iter} {dir} {fill} {play} {name}"),
        );
        push("animation-name", name);
        push("animation-duration", dur);
        push("animation-delay", delay);
        push("animation-fill-mode", fill);
        push("animation-timing-function", tf);
        push("animation-iteration-count", iter);
        push("animation-direction", dir);
        push("animation-play-state", play);
    } else {
        let fill = format_animation_fill_mode_list(&[AnimationFillMode::None]);
        let tf = format_timing_function_list(&[TimingFunction::Ease]);
        let iter = format_animation_iteration_count_list(&[AnimationIterationCount::Finite(1.0)]);
        let dir = format_animation_direction_list(&[AnimationDirection::Normal]);
        let play = format_animation_play_state_list(&[AnimationPlayState::Running]);
        push(
            "animation",
            format!("0s {tf} 0s {iter} {dir} {fill} {play} none"),
        );
        push("animation-name", "none".to_owned());
        push("animation-duration", "0s".to_owned());
        push("animation-delay", "0s".to_owned());
        push("animation-fill-mode", fill);
        push("animation-timing-function", tf);
        push("animation-iteration-count", iter);
        push("animation-direction", dir);
        push("animation-play-state", play);
    }
}

fn format_aspect_ratio(ratio: Option<AspectRatio>) -> String {
    match ratio {
        None => "auto".to_owned(),
        Some(r) if r.auto => format!("auto {} / 1", format_num(r.ratio)),
        Some(r) => format!("{} / 1", format_num(r.ratio)),
    }
}

pub(super) fn format_color(c: Color) -> String {
    crate::css::format_color_css(c)
}

fn format_max_length(l: Length) -> String {
    if l == Length::Auto {
        "none".to_owned()
    } else {
        format_length(l)
    }
}

pub(super) fn format_length(l: Length) -> String {
    match l {
        Length::Auto => "auto".to_owned(),
        Length::Px(px) => format_px(px),
        Length::Percent(pct) => format!("{}%", format_num(pct)),
        Length::Vw(v) => format!("{}vw", format_num(v)),
        Length::Vh(v) => format!("{}vh", format_num(v)),
        Length::Vmin(v) => format!("{}vmin", format_num(v)),
        Length::Vmax(v) => format!("{}vmax", format_num(v)),
        Length::Calc { px, pct } => {
            if px.abs() < 1e-4 {
                format!("{}%", format_num(pct))
            } else if pct.abs() < 1e-4 {
                format_px(px)
            } else {
                let sign = if px < 0.0 { "-" } else { "+" };
                format!(
                    "calc({}% {sign} {}px)",
                    format_num(pct),
                    format_num(px.abs())
                )
            }
        }
        Length::Math(id) => crate::css::format_calc(id),
        Length::MinContent => "min-content".to_owned(),
        Length::MaxContent => "max-content".to_owned(),
        Length::FitContent(None) => "fit-content".to_owned(),
        Length::FitContent(Some(id)) => format!("fit-content({})", crate::css::format_calc(id)),
    }
}

pub(super) fn format_px(n: f32) -> String {
    format!("{}px", format_num(n))
}

fn format_gap(n: f32, is_normal: bool) -> String {
    if is_normal {
        "normal".to_owned()
    } else {
        format_px(n)
    }
}

fn transform_box_size(s: &ComputedStyle, rw: &str, rh: &str) -> (f64, f64) {
    let (w, h) = (parse_px_f64(rw), parse_px_f64(rh));
    if s.border_box_sizing {
        return (w, h);
    }
    let [bt, br, bb, bl] = s.border_sides.used_widths();
    let px = s.padding.left.max(0.0) + s.padding.right.max(0.0) + bl + br;
    let py = s.padding.top.max(0.0) + s.padding.bottom.max(0.0) + bt + bb;
    (w + f64::from(px), h + f64::from(py))
}

fn parse_px_f64(value: &str) -> f64 {
    value
        .trim()
        .strip_suffix("px")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn format_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        return format!("{}", r as i64);
    }
    let s = format!("{r:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn format_grid_track_bound(bound: GridTrackBound) -> String {
    match bound {
        GridTrackBound::Px(px) => format_px(px),
        GridTrackBound::Percent(pct) => format!("{}%", format_num(pct)),
        GridTrackBound::Fr(fr) => format!("{}fr", format_num(fr)),
        GridTrackBound::Auto => "auto".to_owned(),
    }
}

fn format_grid_tracks(tracks: &[GridTrack]) -> String {
    if tracks.is_empty() {
        return "none".to_owned();
    }
    let map_track = |t: &GridTrack| match *t {
        GridTrack::Px(px) => format_px(px),
        GridTrack::Fr(fr) => format!("{}fr", format_num(fr)),
        GridTrack::Auto => "auto".to_owned(),
        GridTrack::MinMax { min, max } => {
            let (a, b) = (format_grid_track_bound(min), format_grid_track_bound(max));
            format!("minmax({a}, {b})")
        }
    };
    tracks.iter().map(map_track).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{BorderSide, BorderSideStyle, BoxEdges, TransformOrigin};

    #[test]
    fn transform_origin_uses_border_box_for_keywords() {
        let mut s = ComputedStyle {
            padding: BoxEdges {
                top: 10.0,
                right: 20.0,
                bottom: 30.0,
                left: 10.0,
            },
            transform_origin: TransformOrigin {
                x: Length::Percent(100.0),
                y: Length::Percent(50.0),
                z: 0.0,
            },
            ..ComputedStyle::default()
        };
        s.border_sides.left = BorderSide {
            width: 5.0,
            style: BorderSideStyle::Solid,
            color: None,
        };
        s.border_sides.right = BorderSide {
            width: 5.0,
            style: BorderSideStyle::Solid,
            color: None,
        };
        let data = serialize_computed_style(&s, "100px".to_owned(), "40px".to_owned(), None);
        assert_eq!(
            data.props.get("transform-origin").map(String::as_str),
            Some("140px 40px")
        );

        s.border_box_sizing = true;
        let bbox = serialize_computed_style(&s, "100px".to_owned(), "40px".to_owned(), None);
        assert_eq!(
            bbox.props.get("transform-origin").map(String::as_str),
            Some("100px 20px")
        );

        s.transform_origin.x = Length::Percent(0.0);
        let left = serialize_computed_style(&s, "100px".to_owned(), "40px".to_owned(), None);
        assert_eq!(
            left.props.get("transform-origin").map(String::as_str),
            Some("0px 20px")
        );
    }
}
