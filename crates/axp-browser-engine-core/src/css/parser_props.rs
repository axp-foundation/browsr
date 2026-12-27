//! Wave 1 CSS declaration dispatchers for backgrounds, images, effects, text, borders, and outlines.

use super::background_props::{
    BackgroundBox, BackgroundImage, BackgroundLayer, BackgroundPosition, BackgroundRepeat,
    BackgroundSize, BorderImageSpec,
};
use super::background_props_effects::{parse_clip_path, parse_filter};
use super::background_props_fmt::{
    format_background_box, format_background_repeat, format_background_size, format_length_list,
    parse_background_attachment, parse_background_clip, record_bg_longhand, record_bg_position,
};
use super::background_props_parse::{
    assemble_background_layers, parse_background_box, parse_background_image,
    parse_background_position, parse_background_position_axis_with_ctx,
    parse_background_position_with_ctx, parse_background_repeat, parse_background_size,
    parse_background_size_with_ctx, parse_border_image_outset, parse_border_image_repeat,
    parse_border_image_slice, parse_border_image_source, parse_border_image_width,
    parse_list_style_image, parse_mask_image, parse_object_fit, parse_object_position,
    parse_single_background_image,
};
use super::border_format::{
    apply_border_property, apply_border_radius_property, apply_outline_property,
    parse_box_shadows_css,
};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::text_props::{
    FontFeatureSetting, FontShorthand, FontVariant, LineHeight, TextAlign, TextDecoration,
    TextDecorationLine, TextDecorationStyle, TextShadow, VerticalAlign, parse_spacing,
    parse_text_indent,
};
use super::types::{ComputedStyle, InheritedFlags};
use super::units::LengthContext;
use super::values::{parse_linear_gradient, split_top_level_commas};

/// Dispatch Wave 1 property declarations (`Gap 1`, `Gap 2`, `Gap 5`).
///
/// Returns `true` when `property` belongs to one of these groups (even if `value` is ignored as invalid).
pub(super) fn apply_wave1_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    if super::calc_size::apply_calc_size_declaration(style, property, v, &flags.lengths) {
        return true;
    }
    if apply_gap1_declaration(style, property, raw_value, v, &flags.lengths) {
        return true;
    }
    if apply_gap2_declaration(style, flags, property, raw_value, v) {
        return true;
    }
    if apply_gap5_declaration(style, property, v, &flags.lengths) {
        return true;
    }
    super::property_table_wave1::apply_grid_placement_computed(style, property, raw_value);
    apply_gap10_declaration(style, flags, property, raw_value, v)
        || apply_gap11_declaration(style, property, raw_value)
}

fn apply_gap10_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    use super::pseudo_props::{
        ContentValue, CounterOp, ListStylePosition, ListStyleType, ParsedListStyle, QuotesSpec,
    };
    match property {
        "content" => {
            if let Some(c) = ContentValue::parse(raw_value) {
                style.content = c;
            }
        }
        "counter-reset" => {
            if let Some(ops) = CounterOp::parse_reset(raw_value) {
                style.counter_reset = ops;
            }
        }
        "counter-increment" => {
            if let Some(ops) = CounterOp::parse_increment(raw_value) {
                style.counter_increment = ops;
            }
        }
        "counter-set" => {
            if let Some(ops) = CounterOp::parse_set(raw_value) {
                style.counter_set = ops;
            }
        }
        "list-style" => {
            if let Some(parsed) = ParsedListStyle::parse(raw_value) {
                style.list_style_type = parsed.list_type;
                style.list_style_position = parsed.position;
                style.list_style_image = (!matches!(parsed.image, BackgroundImage::None))
                    .then(|| Box::new(parsed.image));
                (flags.list_style_type_set, flags.list_style_position_set) = (true, true);
            }
        }
        "list-style-type" => {
            if let Some(t) = ListStyleType::parse(raw_value) {
                (style.list_style_type, flags.list_style_type_set) = (t, true);
            }
        }
        "list-style-position" => {
            if let Some(p) = ListStylePosition::parse(v) {
                (style.list_style_position, flags.list_style_position_set) = (p, true);
            }
        }
        "quotes" => {
            if let Some(q) = QuotesSpec::parse(raw_value) {
                style.quotes = q;
            }
        }
        _ => return false,
    }
    true
}

fn apply_gap11_declaration(style: &mut ComputedStyle, property: &str, raw_value: &str) -> bool {
    use super::transitions::{
        TransitionSpec, parse_transition_behavior, parse_transition_delay,
        parse_transition_duration, parse_transition_property, parse_transition_shorthand,
        parse_transition_timing_function,
    };
    match property {
        "transition" => {
            if let Some(specs) = parse_transition_shorthand(raw_value) {
                style.transitions = specs;
            }
        }
        "transition-property" => {
            if let Some(props) = parse_transition_property(raw_value) {
                if style.transitions.len() < props.len() {
                    style
                        .transitions
                        .resize_with(props.len(), TransitionSpec::default);
                }
                for (i, spec) in style.transitions.iter_mut().enumerate() {
                    spec.property.clone_from(&props[i % props.len()]);
                }
            }
        }
        "transition-duration" => {
            if let Some(durs) = parse_transition_duration(raw_value) {
                if style.transitions.is_empty() {
                    style.transitions.push(TransitionSpec::default());
                }
                for (i, spec) in style.transitions.iter_mut().enumerate() {
                    spec.duration_ms = durs[i % durs.len()];
                }
            }
        }
        "transition-timing-function" => {
            if let Some(fns) = parse_transition_timing_function(raw_value) {
                if style.transitions.is_empty() {
                    style.transitions.push(TransitionSpec::default());
                }
                for (i, spec) in style.transitions.iter_mut().enumerate() {
                    spec.timing_function = fns[i % fns.len()];
                }
            }
        }
        "transition-delay" => {
            if let Some(delays) = parse_transition_delay(raw_value) {
                if style.transitions.is_empty() {
                    style.transitions.push(TransitionSpec::default());
                }
                for (i, spec) in style.transitions.iter_mut().enumerate() {
                    spec.delay_ms = delays[i % delays.len()];
                }
            }
        }
        "transition-behavior" => {
            if let Some(behs) = parse_transition_behavior(raw_value) {
                if style.transitions.is_empty() {
                    style.transitions.push(TransitionSpec::default());
                }
                for (i, spec) in style.transitions.iter_mut().enumerate() {
                    spec.behavior = behs[i % behs.len()];
                }
            }
        }
        _ => return false,
    }
    true
}

fn apply_gap1_declaration(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    if apply_background_longhand(style, property, raw_value, v, ctx) {
        return true;
    }
    if apply_visual_effect_decl(style, property, raw_value, v) {
        return true;
    }
    property.starts_with("border-image") && apply_border_image_decl(style, property, raw_value, v)
}

fn apply_background_longhand(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    match property {
        "background" => apply_background_shorthand_ext(style, raw_value, v),
        "background-image" => apply_background_image(style, raw_value, v),
        "background-attachment" => {
            if let Some(att) = parse_background_attachment(v) {
                record_bg_longhand(style, property, att);
            }
        }
        "background-size" => {
            if let Some(sizes) = parse_background_size_with_ctx(v, ctx) {
                record_bg_longhand(style, property, format_background_size(&sizes));
                ensure_bg_layers(style, sizes.len());
                for (i, l) in style.background_layers.iter_mut().enumerate() {
                    l.size = sizes[i % sizes.len()];
                }
            }
        }
        "background-position" => {
            if let Some(positions) = parse_background_position_with_ctx(v, ctx) {
                record_bg_position(style, &positions);
                ensure_bg_layers(style, positions.len());
                for (i, l) in style.background_layers.iter_mut().enumerate() {
                    l.position = positions[i % positions.len()];
                }
            }
        }
        "background-position-x" => apply_bg_pos_axis(style, v, true, ctx),
        "background-position-y" => apply_bg_pos_axis(style, v, false, ctx),
        "background-repeat" => {
            if let Some(repeats) = parse_background_repeat(v) {
                record_bg_longhand(style, property, format_background_repeat(&repeats));
                ensure_bg_layers(style, repeats.len());
                for (i, l) in style.background_layers.iter_mut().enumerate() {
                    l.repeat = repeats[i % repeats.len()];
                }
            }
        }
        "background-origin" => {
            if let Some(boxes) = parse_background_box(v) {
                record_bg_longhand(style, property, format_background_box(&boxes));
                ensure_bg_layers(style, boxes.len());
                for (i, l) in style.background_layers.iter_mut().enumerate() {
                    l.origin = boxes[i % boxes.len()];
                }
            }
        }
        "background-clip" => {
            if let Some(clip_fmt) = parse_background_clip(v) {
                record_bg_longhand(style, property, clip_fmt);
            }
            if let Some(boxes) = parse_background_box(v) {
                ensure_bg_layers(style, boxes.len());
                for (i, l) in style.background_layers.iter_mut().enumerate() {
                    l.clip = boxes[i % boxes.len()];
                }
            }
        }
        _ => return false,
    }
    true
}

fn apply_bg_pos_axis(style: &mut ComputedStyle, v: &str, is_x: bool, ctx: &LengthContext) {
    let Some(vals) = parse_background_position_axis_with_ctx(v, ctx) else {
        return;
    };
    let prop = if is_x {
        "background-position-x"
    } else {
        "background-position-y"
    };
    record_bg_longhand(style, prop, format_length_list(&vals));
    ensure_bg_layers(style, vals.len());
    for (i, layer) in style.background_layers.iter_mut().enumerate() {
        let len = vals[i % vals.len()];
        if is_x {
            layer.position.x = len;
        } else {
            layer.position.y = len;
        }
    }
}

fn apply_visual_effect_decl(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    match property {
        "object-fit" => {
            if let Some(fit) = parse_object_fit(v) {
                style.object_fit = fit;
            }
        }
        "object-position" => {
            if let Some(pos) = parse_object_position(v) {
                style.object_position = pos;
            }
        }
        "clip-path" => {
            if let Some(clip) = parse_clip_path(raw_value) {
                style.has_clip_path = clip.is_active();
                style.clip_path = clip;
            } else {
                style.has_clip_path = v != "none";
            }
        }
        "filter" => {
            if let Some(filters) = parse_filter(raw_value) {
                style.has_filter = !filters.is_empty();
                style.filters = filters;
            } else {
                style.has_filter = v != "none";
            }
        }
        "backdrop-filter" => {
            if let Some(filters) = parse_filter(raw_value) {
                style.backdrop_filters = filters;
            }
        }
        "mask-image" | "mask" => {
            if let Some(mask) = parse_mask_image(raw_value) {
                style.mask_image = mask.has_image().then(|| Box::new(mask));
            }
        }
        "mask-repeat" => {
            if let Some(repeats) = parse_background_repeat(v) {
                style
                    .computed_colors
                    .get_or_insert_with(Box::default)
                    .insert("mask-repeat".to_owned(), format_background_repeat(&repeats));
            }
        }
        "translate" => {
            let ctx = LengthContext {
                font_size: style.font_size,
                root_font_size: style.root_font_size,
                viewport_width: 1280.0,
                viewport_height: 720.0,
            };
            if let Some(formatted) =
                super::transform_translate::parse_translate_property(raw_value, &ctx)
            {
                if formatted == "none" {
                    if let Some(map) = &mut style.computed_colors {
                        map.remove("translate");
                    }
                } else {
                    style
                        .computed_colors
                        .get_or_insert_with(Box::default)
                        .insert("translate".to_owned(), formatted);
                }
            }
        }
        "list-style-image" => {
            if let Some(img) = parse_list_style_image(raw_value) {
                style.list_style_image =
                    (!matches!(img, BackgroundImage::None)).then(|| Box::new(img));
            }
        }
        _ => return false,
    }
    true
}

fn ensure_bg_layers(style: &mut ComputedStyle, min_len: usize) {
    if style.background_layers.len() < min_len {
        style
            .background_layers
            .resize_with(min_len, BackgroundLayer::default);
    }
}

fn apply_background_image(style: &mut ComputedStyle, raw_value: &str, v: &str) {
    if v == "none" {
        style.background_gradient = None;
        style.background_layers.clear();
        return;
    }
    if let Some(images) = parse_background_image(raw_value) {
        let sizes: Vec<BackgroundSize> = style.background_layers.iter().map(|l| l.size).collect();
        let positions: Vec<BackgroundPosition> =
            style.background_layers.iter().map(|l| l.position).collect();
        let repeats: Vec<BackgroundRepeat> =
            style.background_layers.iter().map(|l| l.repeat).collect();
        let origins: Vec<BackgroundBox> =
            style.background_layers.iter().map(|l| l.origin).collect();
        let clips: Vec<BackgroundBox> = style.background_layers.iter().map(|l| l.clip).collect();
        style.background_layers =
            assemble_background_layers(&images, &sizes, &positions, &repeats, &origins, &clips);
        style.background_gradient = images.iter().find_map(|img| match img {
            BackgroundImage::LinearGradient(g) => Some(g.clone()),
            _ => None,
        });
    } else if let Some(grad) =
        parse_linear_gradient(v, |c| parse_color_with_current(c, style.color))
    {
        style.background_gradient = Some(grad);
    }
}

fn apply_background_shorthand_ext(style: &mut ComputedStyle, raw_value: &str, v: &str) {
    if v == "none" {
        style.background = None;
        style.background_gradient = None;
        style.background_layers.clear();
        style.background_longhands = None;
        return;
    }
    if v == "currentcolor" {
        style.background = style.color;
        style.background_gradient = None;
        style.background_layers.clear();
        style.background_longhands = None;
        return;
    }
    if let Some(color) = parse_color_with_current(v, style.color) {
        style.background = Some(color);
        style.background_gradient = None;
        style.background_layers.clear();
        style.background_longhands = None;
        return;
    }
    if let Some(clip_fmt) = parse_background_clip(v) {
        style.background = None;
        style.background_gradient = None;
        style.background_layers.clear();
        style.background_longhands = None;
        record_bg_longhand(style, "background-clip", clip_fmt);
        return;
    }
    let mut found_color = None;
    let mut found_grad = None;
    let mut found_layers = Vec::new();
    for layer_raw in split_top_level_commas(raw_value) {
        let mut layer = BackgroundLayer::default();
        let mut has_layer_image = false;
        let mut pending_pos = Vec::new();
        let mut after_slash = false;
        for token in split_top_level_whitespace(layer_raw) {
            let lower = token.to_ascii_lowercase();
            if token == "/" {
                after_slash = true;
                continue;
            }
            if !after_slash
                && let Some(img) = parse_single_background_image(token)
                && !matches!(img, BackgroundImage::None)
            {
                if found_grad.is_none()
                    && let BackgroundImage::LinearGradient(ref g) = img
                {
                    found_grad = Some(g.clone());
                }
                layer.image = img;
                has_layer_image = true;
            } else if lower == "currentcolor" {
                found_color = style.color;
            } else if let Some(color) = parse_color_with_current(&lower, style.color) {
                found_color = Some(color);
            } else if let Some(rep) = parse_background_repeat(&lower).and_then(|mut r| r.pop()) {
                layer.repeat = rep;
            } else if after_slash
                && let Some(sz) = parse_background_size(&lower).and_then(|mut s| s.pop())
            {
                layer.size = sz;
            } else if matches!(lower.as_str(), "border-box" | "padding-box" | "content-box")
                && let Some(b) = parse_background_box(&lower).and_then(|mut bs| bs.pop())
            {
                layer.clip = b;
            } else if !after_slash {
                pending_pos.push(lower);
            }
        }
        if !pending_pos.is_empty() {
            let pos_str = pending_pos.join(" ");
            if let Some(pos) = parse_background_position(&pos_str).and_then(|mut p| p.pop()) {
                layer.position = pos;
            }
        }
        if has_layer_image {
            found_layers.push(layer);
        }
    }
    if found_grad.is_some() || found_color.is_some() || !found_layers.is_empty() {
        style.background_gradient = found_grad;
        style.background = found_color;
        style.background_layers = found_layers;
    }
}

fn apply_border_image_decl(
    style: &mut ComputedStyle,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    match property {
        "border-image-source" => {
            if let Some(src) = parse_border_image_source(raw_value) {
                if matches!(src, BackgroundImage::None) {
                    if let Some(ref mut spec) = style.border_image {
                        spec.source = BackgroundImage::None;
                    }
                } else {
                    style
                        .border_image
                        .get_or_insert_with(|| Box::new(BorderImageSpec::default()))
                        .source = src;
                }
            }
            true
        }
        "border-image-slice" => {
            if let Some((slice, slice_pct, fill)) = parse_border_image_slice(v) {
                let spec = style
                    .border_image
                    .get_or_insert_with(|| Box::new(BorderImageSpec::default()));
                spec.slice = slice;
                spec.slice_pct = slice_pct;
                spec.slice_fill = fill;
            }
            true
        }
        "border-image-width" => {
            if let Some(width) = parse_border_image_width(v) {
                style
                    .border_image
                    .get_or_insert_with(|| Box::new(BorderImageSpec::default()))
                    .width = width;
            }
            true
        }
        "border-image-outset" => {
            if let Some(outset) = parse_border_image_outset(v) {
                style
                    .border_image
                    .get_or_insert_with(|| Box::new(BorderImageSpec::default()))
                    .outset = outset;
            }
            true
        }
        "border-image-repeat" => {
            if let Some((rx, ry)) = parse_border_image_repeat(v) {
                let spec = style
                    .border_image
                    .get_or_insert_with(|| Box::new(BorderImageSpec::default()));
                spec.repeat_x = rx;
                spec.repeat_y = ry;
            }
            true
        }
        "border-image" => {
            if v == "none" {
                style.border_image = None;
            } else {
                let mut spec = BorderImageSpec::default();
                let mut found_src = false;
                for tok in split_top_level_whitespace(raw_value) {
                    if let Some(src) = parse_border_image_source(tok)
                        && !matches!(src, BackgroundImage::None)
                    {
                        spec.source = src;
                        found_src = true;
                    } else if let Some((rx, ry)) = parse_border_image_repeat(tok) {
                        spec.repeat_x = rx;
                        spec.repeat_y = ry;
                    }
                }
                if found_src {
                    style.border_image = Some(Box::new(spec));
                }
            }
            true
        }
        _ => false,
    }
}

fn apply_gap2_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    raw_value: &str,
    v: &str,
) -> bool {
    if apply_text_decoration_decl(style, property, v, &flags.lengths)
        || super::text_props::apply_text_decor_extra(style, property, raw_value, v)
    {
        return true;
    }
    match property {
        "line-height" => {
            if let Some(lh) = LineHeight::parse(v, &flags.lengths) {
                style.line_height = lh;
                flags.line_height_set = true;
            }
        }
        "text-align" => {
            if let Some(ta) = TextAlign::parse(v) {
                style.text_align = ta;
                flags.text_align_set = true;
            }
        }
        "letter-spacing" => {
            if let Some(px) = parse_spacing(v, &flags.lengths) {
                style.letter_spacing = px;
                flags.letter_spacing_set = true;
            }
        }
        "word-spacing" => {
            if let Some(px) = parse_spacing(v, &flags.lengths) {
                style.word_spacing = px;
                flags.word_spacing_set = true;
            }
        }
        "text-indent" => {
            if let Some(ind) = parse_text_indent(v, &flags.lengths) {
                style.text_indent = ind;
                flags.text_indent_set = true;
            }
        }
        "vertical-align" => {
            if let Some(va) = VerticalAlign::parse(v, &flags.lengths) {
                style.vertical_align = va;
            }
        }
        "text-shadow" => {
            if let Some(shadows) = TextShadow::parse_list(v, &flags.lengths, style.color) {
                style.text_shadows = shadows;
                flags.text_shadows_set = true;
            }
        }
        "font-variant" => {
            if let Some(fv) = FontVariant::parse(v) {
                style.font_variant = fv;
                flags.font_variant_set = true;
            }
        }
        "font-variant-east-asian" => {
            super::property_table_wave1::apply_font_variant_east_asian(style, v)
        }
        "font-feature-settings" => {
            if let Some(feats) = FontFeatureSetting::parse_list(raw_value) {
                style.font_feature_settings = feats;
                flags.font_feature_settings_set = true;
            }
        }
        "font" => apply_font_shorthand(style, flags, raw_value),
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => {
            apply_text_wrap_decl(style, property, v);
        }
        _ => return false,
    }
    true
}

fn format_text_wrap_computed(mode: &str, style_kw: &str) -> String {
    match (mode, style_kw) {
        ("wrap", "auto") => "wrap".to_owned(),
        ("wrap", s) => s.to_owned(),
        (m, "auto") => m.to_owned(),
        (m, s) => format!("{m} {s}"),
    }
}

fn apply_text_wrap_decl(style: &mut ComputedStyle, property: &str, v: &str) {
    let (new_mode, new_style) = match property {
        "text-wrap-mode" if matches!(v, "wrap" | "nowrap") => (Some(v), None),
        "text-wrap-style" if matches!(v, "auto" | "balance" | "stable" | "pretty") => {
            (None, Some(v))
        }
        "text-wrap" => {
            let Some((m, s)) = super::property_table_wave1::parse_text_wrap_tokens(v) else {
                return;
            };
            (Some(m.unwrap_or("wrap")), Some(s.unwrap_or("auto")))
        }
        _ => return,
    };
    let map = style.computed_colors.get_or_insert_with(Box::default);
    if let Some(m) = new_mode {
        map.insert("text-wrap-mode".to_owned(), m.to_owned());
    }
    if let Some(s) = new_style {
        map.insert("text-wrap-style".to_owned(), s.to_owned());
    }
    let cur_mode = map.get("text-wrap-mode").map_or("wrap", String::as_str);
    let cur_style = map.get("text-wrap-style").map_or("auto", String::as_str);
    let shorthand = format_text_wrap_computed(cur_mode, cur_style);
    map.insert("text-wrap".to_owned(), shorthand);
}

fn apply_text_decoration_decl(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    let td = &mut style.text_decoration;
    match property {
        "text-decoration" => {
            if let Some(parsed) = TextDecoration::parse(v, ctx, style.color) {
                *td = parsed;
                if let Some(map) = &mut style.computed_colors {
                    map.remove("text-decoration-thickness");
                }
            }
        }
        "text-decoration-line" => td.line = TextDecorationLine::parse(v).unwrap_or(td.line),
        "text-decoration-style" => td.style = TextDecorationStyle::parse(v).unwrap_or(td.style),
        "text-decoration-color" => td.color = parse_color_with_current(v, style.color).or(td.color),
        "text-decoration-thickness" => {
            if let Some(th) = TextDecoration::parse_thickness(v, ctx) {
                td.thickness = th;
                td.thickness_from_font = v.trim().eq_ignore_ascii_case("from-font");
                super::text_props::set_computed_decor_length(style, property, v, ctx);
            }
        }
        "text-underline-offset" => {
            if let Some(uo) = TextDecoration::parse_underline_offset(v, ctx) {
                td.underline_offset = uo;
                super::text_props::set_computed_decor_length(style, property, v, ctx);
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn apply_font_shorthand(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    raw_value: &str,
) {
    let Some(parsed) = FontShorthand::parse(raw_value, &flags.lengths, style.font_weight) else {
        return;
    };
    style.font_italic = parsed.style_italic;
    style.font_variant = parsed.variant;
    flags.font_variant_set = true;
    style.font_weight = parsed.weight;
    style.font_stretch = parsed.stretch;
    style.font_size = parsed.size_px;
    flags.font_size_set = true;
    style.line_height = parsed.line_height;
    flags.line_height_set = true;
    if let Some(family) = parsed.family {
        style.font_family = Some(family);
    }
}

fn apply_gap5_declaration(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) -> bool {
    if apply_border_property(&mut style.border_sides, property, v, style.color, ctx) {
        sync_legacy_border_fields(style);
        return true;
    }
    if apply_border_radius_property(&mut style.border_radii, property, v, None, ctx) {
        style.border_radius = style.border_radii.top_left.rx;
        return true;
    }
    if apply_outline_property(&mut style.outline, property, v, style.color, ctx) {
        return true;
    }
    if property == "box-shadow" {
        if let Some(shadows) = parse_box_shadows_css(v, style.color, ctx) {
            style.box_shadow = shadows.first().copied();
            style.box_shadows = shadows;
        }
        return true;
    }
    false
}

/// Synchronize legacy uniform `border_width` / `border_color` fields from authoritative `border_sides`.
pub(super) use super::parser_edges::{
    apply_multicol_decl, apply_overscroll_decl, sync_legacy_border_fields,
};
