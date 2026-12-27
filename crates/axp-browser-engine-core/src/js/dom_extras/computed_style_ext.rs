//! CSSOM property serialization helpers for `window.getComputedStyle`.

use std::collections::HashMap;

use crate::css::{
    AspectRatio, BackgroundImage, Color, ComputedStyle, CustomPropScope, Display, FlexDirection,
    FlexWrap, FontFeatureSetting, GridTrack, GridTrackBound, Length, Position, TextShadow,
    Visibility, all_properties, format_background_box,
    format_background_position, format_background_repeat, format_background_size,
    format_border_image_repeat, format_border_radii, format_border_side, format_box_shadows,
    format_clip_path, format_corner_radius, format_filter_with_current, format_grid_auto_tracks,
    format_mask_image, format_object_fit, format_object_position, format_outline,
    format_outline_offset, format_single_background_image_with_scheme, format_transform_matrix,
    format_transform_origin,
};

use super::computed_style::ComputedStyleData;

const DEFAULT_COLOR: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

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
    let box_w = parse_px_f64(&resolved_width);
    let box_h = parse_px_f64(&resolved_height);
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
    push("row-gap", format_gap(s.row_gap, s.row_gap_is_normal));
    push("column-gap", format_gap(s.column_gap, s.column_gap_is_normal));
    push("interpolate-size", if s.interpolate_size_allow_keywords { "allow-keywords" } else { "numeric-only" }.to_owned());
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

fn populate_logical_properties(
    s: &ComputedStyle,
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
) {
    let vertical = s.writing_mode.is_vertical();
    let rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = match (vertical, s.writing_mode.is_block_rtl()) {
        (true, true) => 1usize,
        (true, false) => 3usize,
        (false, _) => 0usize,
    };
    let is = match (vertical, s.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2usize,
        (true, false) => 0usize,
        (false, true) => 1usize,
        (false, false) => 3usize,
    };
    let (be, ie) = ((bs + 2) % 4, (is + 2) % 4);
    let copy = |props: &mut HashMap<String, String>, keys: &mut Vec<String>, l: &str, p: &str| {
        if let Some(v) = props.get(p).cloned() {
            if !props.contains_key(l) {
                keys.push(l.to_owned());
            }
            props.insert(l.to_owned(), v);
        }
    };
    for (l, h, v) in [
        ("inline-size", "width", "height"), ("block-size", "height", "width"),
        ("min-inline-size", "min-width", "min-height"), ("min-block-size", "min-height", "min-width"),
        ("max-inline-size", "max-width", "max-height"), ("max-block-size", "max-height", "max-width"),
        ("overflow-inline", "overflow-x", "overflow-y"), ("overflow-block", "overflow-y", "overflow-x"),
    ] {
        copy(props, ordered_keys, l, if vertical { v } else { h });
    }
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    for (suf, idx) in [("block-start", bs), ("block-end", be), ("inline-start", is), ("inline-end", ie)] {
        let side = SIDES[idx];
        copy(props, ordered_keys, &format!("inset-{suf}"), side);
        copy(props, ordered_keys, &format!("margin-{suf}"), &format!("margin-{side}"));
        copy(props, ordered_keys, &format!("padding-{suf}"), &format!("padding-{side}"));
        for tail in ["width", "style", "color"] {
            copy(props, ordered_keys, &format!("border-{suf}-{tail}"), &format!("border-{side}-{tail}"));
        }
    }
    let corner = |b: usize, i: usize| -> &'static str {
        match if b == 0 || b == 2 { (b, i) } else { (i, b) } {
            (0, 3) => "border-top-left-radius",
            (0, 1) => "border-top-right-radius",
            (2, 3) => "border-bottom-left-radius",
            _ => "border-bottom-right-radius",
        }
    };
    for (l, b, i) in [
        ("border-start-start-radius", bs, is), ("border-start-end-radius", bs, ie),
        ("border-end-start-radius", be, is), ("border-end-end-radius", be, ie),
    ] {
        copy(props, ordered_keys, l, corner(b, i));
    }
    for (sh, a, b) in [
        ("inset-block", "inset-block-start", "inset-block-end"),
        ("inset-inline", "inset-inline-start", "inset-inline-end"),
        ("margin-block", "margin-block-start", "margin-block-end"),
        ("margin-inline", "margin-inline-start", "margin-inline-end"),
        ("padding-block", "padding-block-start", "padding-block-end"),
        ("padding-inline", "padding-inline-start", "padding-inline-end"),
        ("border-block-width", "border-block-start-width", "border-block-end-width"),
        ("border-inline-width", "border-inline-start-width", "border-inline-end-width"),
        ("border-block-style", "border-block-start-style", "border-block-end-style"),
        ("border-inline-style", "border-inline-start-style", "border-inline-end-style"),
        ("border-block-color", "border-block-start-color", "border-block-end-color"),
        ("border-inline-color", "border-inline-start-color", "border-inline-end-color"),
    ] {
        if let (Some(va), Some(vb)) = (props.get(a), props.get(b)) {
            let val = if va == vb { va.clone() } else { format!("{va} {vb}") };
            if !props.contains_key(sh) {
                ordered_keys.push(sh.to_owned());
            }
            props.insert(sh.to_owned(), val);
        }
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
        if s.visibility == Visibility::Hidden {
            "hidden"
        } else {
            "visible"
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
    push("font-family", s.font_family.clone().unwrap_or_default());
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
    push("border-width", format_px(if use_legacy { s.border_width } else { max_w }));
    push("border-top-width", format_px(if use_legacy { s.border_width } else { tw }));
    push("border-right-width", format_px(if use_legacy { s.border_width } else { rw }));
    push("border-bottom-width", format_px(if use_legacy { s.border_width } else { bw }));
    push("border-left-width", format_px(if use_legacy { s.border_width } else { lw }));
    push("border-top-style", sides.top.style.as_str().to_owned());
    push("border-right-style", sides.right.style.as_str().to_owned());
    push("border-bottom-style", sides.bottom.style.as_str().to_owned());
    push("border-left-style", sides.left.style.as_str().to_owned());
    push("border-top-color", format_color(sides.top.color.unwrap_or(cur)));
    push("border-right-color", format_color(sides.right.color.unwrap_or(cur)));
    push("border-bottom-color", format_color(sides.bottom.color.unwrap_or(cur)));
    push("border-left-color", format_color(sides.left.color.unwrap_or(cur)));
    push("border-top", format_border_side(sides.top, cur));
    push("border-right", format_border_side(sides.right, cur));
    push("border-bottom", format_border_side(sides.bottom, cur));
    push("border-left", format_border_side(sides.left, cur));
    if let Some(bc) = s.border_color {
        push("border-color", format_color(bc));
    }
    push("border-radius", format_border_radii(s.border_radii));
    push("border-top-left-radius", format_corner_radius(s.border_radii.top_left));
    push("border-top-right-radius", format_corner_radius(s.border_radii.top_right));
    push("border-bottom-right-radius", format_corner_radius(s.border_radii.bottom_right));
    push("border-bottom-left-radius", format_corner_radius(s.border_radii.bottom_left));
    push("outline", format_outline(s.outline, cur));
    push("outline-width", format_px(s.outline.used_width()));
    push("outline-style", s.outline.style.as_str().to_owned());
    push("outline-color", format_color(s.outline.color.unwrap_or(cur)));
    push("outline-offset", format_outline_offset(s.outline.offset));
    push("box-shadow", format_box_shadows(&s.box_shadows));
}

fn lookup_wave1_background_and_effect_props(
    s: &ComputedStyle,
    push: &mut impl FnMut(&str, String),
) {
    let is_dark = s
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("color-scheme"))
        .is_some_and(|v| {
            let toks: Vec<&str> = v.split_ascii_whitespace().collect();
            toks.iter().any(|t| t.eq_ignore_ascii_case("dark"))
                && !toks.iter().any(|t| t.eq_ignore_ascii_case("light"))
        });
    let lh = s.background_longhands.as_deref();
    let empty = s.background_layers.is_empty();
    let (images_fmt, def_size, def_pos, def_px, def_py, def_rep, def_orig, def_clip) = if empty {
        ("none".to_owned(), "auto".to_owned(), "0% 0%".to_owned(), "0%".to_owned(), "0%".to_owned(), "repeat".to_owned(), "padding-box".to_owned(), "border-box".to_owned())
    } else {
        let sizes: Vec<_> = s.background_layers.iter().map(|l| l.size).collect();
        let positions: Vec<_> = s.background_layers.iter().map(|l| l.position).collect();
        let repeats: Vec<_> = s.background_layers.iter().map(|l| l.repeat).collect();
        let origins: Vec<_> = s.background_layers.iter().map(|l| l.origin).collect();
        let clips: Vec<_> = s.background_layers.iter().map(|l| l.clip).collect();
        let images_fmt = s.background_layers.iter().map(|l| format_single_background_image_with_scheme(&l.image, is_dark)).collect::<Vec<_>>().join(", ");
        let pos_x = positions.iter().map(|p| format_length(p.x)).collect::<Vec<_>>().join(", ");
        let pos_y = positions.iter().map(|p| format_length(p.y)).collect::<Vec<_>>().join(", ");
        (images_fmt, format_background_size(&sizes), format_background_position(&positions), pos_x, pos_y, format_background_repeat(&repeats), format_background_box(&origins), format_background_box(&clips))
    };
    let pick_lh = |val: Option<&String>, def: &str, check: bool| -> String {
        let Some(v) = val else { return def.to_owned() };
        if empty || !check { return v.clone(); }
        let lh_it: Vec<&str> = v.split(',').map(str::trim).collect();
        let ly_it: Vec<&str> = def.split(',').map(str::trim).collect();
        if !lh_it.is_empty() && !ly_it.is_empty() && ly_it.iter().enumerate().all(|(i, x)| *x == lh_it[i % lh_it.len()]) { v.clone() } else { def.to_owned() }
    };
    let (pos_x, pos_y) = (pick_lh(lh.and_then(|l| l.position_x.as_ref()), &def_px, true), pick_lh(lh.and_then(|l| l.position_y.as_ref()), &def_py, true));
    let pos = match lh.and_then(|l| l.position.as_ref()) {
        Some(v) => pick_lh(Some(v), &def_pos, true),
        None => { let (xs, ys): (Vec<&str>, Vec<&str>) = (pos_x.split(',').map(str::trim).collect(), pos_y.split(',').map(str::trim).collect()); if xs.is_empty() || ys.is_empty() { def_pos } else { (0..xs.len().max(ys.len())).map(|i| format!("{} {}", xs[i % xs.len()], ys[i % ys.len()])).collect::<Vec<_>>().join(", ") } }
    };
    let clip_lh = lh.and_then(|l| l.clip.as_ref());
    let clip_check = clip_lh.is_some_and(|c| !c.contains("border-area") && !c.contains("text"));
    push("background-image", images_fmt);
    push("background-attachment", lh.and_then(|l| l.attachment.clone()).unwrap_or_else(|| "scroll".to_owned()));
    push("background-size", pick_lh(lh.and_then(|l| l.size.as_ref()), &def_size, true));
    push("background-position", pos);
    push("background-position-x", pos_x);
    push("background-position-y", pos_y);
    push("background-repeat", pick_lh(lh.and_then(|l| l.repeat.as_ref()), &def_rep, true));
    push("background-origin", pick_lh(lh.and_then(|l| l.origin.as_ref()), &def_orig, true));
    push("background-clip", pick_lh(clip_lh, &def_clip, clip_check));
    push("object-fit", format_object_fit(s.object_fit).to_owned());
    push("object-position", format_object_position(s.object_position));
    push("clip-path", format_clip_path(&s.clip_path));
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

fn lookup_wave1_text_props(s: &ComputedStyle, push: &mut impl FnMut(&str, String)) {
    push("line-height", s.line_height.to_css_string());
    push("text-align", s.text_align.as_str().to_owned());
    push(
        "letter-spacing",
        if s.letter_spacing.abs() < 1e-4 {
            "normal".to_owned()
        } else {
            format_px(s.letter_spacing)
        },
    );
    push(
        "word-spacing",
        if s.word_spacing.abs() < 1e-4 {
            "normal".to_owned()
        } else {
            format_px(s.word_spacing)
        },
    );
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
        s.text_decoration
            .thickness
            .map_or_else(|| "auto".to_owned(), format_px),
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
        push(
            "animation-name",
            format_animation_name_list(std::slice::from_ref(&a.name)),
        );
        push("animation-duration", format_time_list_ms(&[a.duration_ms]));
        push("animation-delay", format_time_list_ms(&[a.delay_ms]));
        push(
            "animation-fill-mode",
            format_animation_fill_mode_list(&[a.fill_mode]),
        );
        push(
            "animation-timing-function",
            format_timing_function_list(&[a.timing_function]),
        );
        push(
            "animation-iteration-count",
            format_animation_iteration_count_list(&[a.iteration_count]),
        );
        push(
            "animation-direction",
            format_animation_direction_list(&[a.direction]),
        );
        push(
            "animation-play-state",
            format_animation_play_state_list(&[a.play_state]),
        );
    } else {
        push("animation-name", "none".to_owned());
        push("animation-duration", "0s".to_owned());
        push("animation-delay", "0s".to_owned());
        push(
            "animation-fill-mode",
            format_animation_fill_mode_list(&[AnimationFillMode::None]),
        );
        push(
            "animation-timing-function",
            format_timing_function_list(&[TimingFunction::Ease]),
        );
        push(
            "animation-iteration-count",
            format_animation_iteration_count_list(&[AnimationIterationCount::Finite(1.0)]),
        );
        push(
            "animation-direction",
            format_animation_direction_list(&[AnimationDirection::Normal]),
        );
        push(
            "animation-play-state",
            format_animation_play_state_list(&[AnimationPlayState::Running]),
        );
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
    if c.a == 255 {
        return format!("rgb({}, {}, {})", c.r, c.g, c.b);
    }
    let a = format_num(f32::from(c.a) / 255.0);
    format!("rgba({}, {}, {}, {a})", c.r, c.g, c.b)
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
        Length::Calc { px, pct } => format!("calc({}% + {}px)", format_num(pct), format_num(px)),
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
